//! Notes that another program puts into a protected folder after it was protected: a file dropped
//! in Explorer, one a sync client brings, one saved there by an editor. The conversion job reads
//! the folder once, so without this they would stay readable.
//!
//! Every protected folder that was unlocked once on this computer is looked at every few seconds,
//! as long as the vault is unlocked. A note that has come to rest is sealed:
//!
//! - In an open folder by the same journaled steps as in the job: the sealed copy is written and
//!   read back before the readable file goes.
//! - In a locked folder with the folder's public key, into the folder's inbox
//!   ([`crate::inbox::arrive`]). The next unlock puts it where it was dropped.
//!
//! The notes the owner left readable when protecting the folder stay as they are. A note whose
//! sealed name is taken gets the next free one, and both are kept.
//!
//! The window hears of it in `folder-arrivals`; `app.db` keeps the last lines of what was done.
use super::*;
use std::{
    collections::{HashMap, HashSet},
    time::SystemTime,
};

/// A note is sealed when it is the same in two looks, so this is also how long it must rest.
const LOOK: Duration = Duration::from_secs(3);
/// When a note that could not be sealed is tried again without having changed. One that another
/// program has open is tried as soon as it is closed.
const AGAIN: Duration = Duration::from_secs(60);
/// How often the window hears of work that goes on.
const TELL: Duration = Duration::from_millis(200);
/// At most so many notes are named in one event.
const NAMED: usize = 200;
/// At most so many lines are kept of a folder's past.
const LINES: i64 = 50;

type Stamp = (u64, Option<SystemTime>);

/// The folder as the disk spells it, below `clips/`. The file scan compares paths letter by letter.
fn spelled(e: &Entry, path: &str) -> Result<String> {
    let real = e.path.join(rel(path)).canonicalize().map_err(failed)?;
    let mut parts: Vec<_> = real
        .components()
        .rev()
        .take(path.split('/').count())
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    parts.reverse();
    let real = parts.join("/");
    if real.to_lowercase() != path.to_lowercase() {
        return Err(conflict());
    }
    Ok(real)
}

struct Found {
    note: String,
    stamp: Stamp,
    /// Reading it would download it.
    online: bool,
}

/// Every readable note in the folder, by its path in the folder. Links are not followed, and a
/// directory with key files of its own is not entered.
fn plain_notes(root: &Path) -> Result<Vec<Found>> {
    let mut found = Vec::new();
    let mut dirs = vec![(root.to_owned(), String::new())];
    while let Some((dir, prefix)) = dirs.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if prefix.is_empty() => return Err(failed(error)),
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string()) else {
                continue;
            };
            let path = format!("{prefix}{name}");
            if kind.is_dir() {
                if !name.eq_ignore_ascii_case(folder_keys::KEY_DIR)
                    && !entry.path().join(folder_keys::KEY_DIR).exists()
                {
                    dirs.push((entry.path(), format!("{path}/")));
                }
            } else if kind.is_file() && name.to_lowercase().ends_with(".md") {
                if let Ok(meta) = entry.metadata() {
                    found.push(Found { note: path, stamp: (meta.len(), meta.modified().ok()), online: migrate::online_only(&meta) });
                }
            }
        }
    }
    Ok(found)
}

fn journal(c: &Catalog, e: &Entry, id: Uuid) -> Result<Connection> {
    let dir = directory(&c.base, &e.vault_id)?
        .join("folders")
        .join(id.to_string());
    fs::create_dir_all(&dir).map_err(failed)?;
    let db = migrate::journal(&dir.join("arrivals.db")).map_err(failed)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS left_readable(path TEXT PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS begun(one INTEGER PRIMARY KEY CHECK(one=1));",
    )
    .map_err(failed)?;
    Ok(db)
}

/// The notes that stay readable, in lower case, by their path in the folder. Worked out once:
/// from the job that protected the folder here, or, for a folder protected on another computer,
/// from what is readable now. Nobody can tell there which of them were left by choice.
fn left_readable(c: &Catalog, e: &Entry, root: &Path, id: Uuid) -> Result<HashSet<String>> {
    let mut db = journal(c, e, id)?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(failed)?;
    let begun: bool = tx
        .query_row("SELECT EXISTS(SELECT 1 FROM begun)", [], |r| r.get(0))
        .map_err(failed)?;
    if !begun {
        // The folder may have been renamed since: the job knows it by its old path.
        let was: Option<String> = c
            .db
            .lock()
            .map_err(failed)?
            .query_row(
                "SELECT path FROM folder_jobs WHERE vault=? AND id=?",
                params![e.vault_id, id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(failed)?;
        let job = directory(&c.base, &e.vault_id)?
            .join("folders")
            .join(id.to_string())
            .join("job.db");
        let left: Vec<String> = match was {
            Some(was) if job.try_exists().map_err(failed)? => {
                let prefix = format!("{}/", rel(&was)).to_lowercase();
                let job = migrate::journal(&job).map_err(failed)?;
                let mut stmt = job
                    .prepare("SELECT path FROM work WHERE outcome='skipped'")
                    .map_err(failed)?;
                let paths = stmt
                    .query_map([], |r| r.get::<_, String>(0))
                    .map_err(failed)?
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(failed)?;
                paths
                    .iter()
                    .filter_map(|path| path.to_lowercase().strip_prefix(&prefix).map(String::from))
                    .collect()
            }
            _ => plain_notes(root)?
                .into_iter()
                .map(|found| found.note.to_lowercase())
                .collect(),
        };
        for path in left {
            tx.execute("INSERT OR IGNORE INTO left_readable VALUES(?)", [path])
                .map_err(failed)?;
        }
        tx.execute("INSERT INTO begun VALUES(1)", []).map_err(failed)?;
    }
    let left = tx
        .prepare("SELECT path FROM left_readable")
        .map_err(failed)?
        .query_map([], |r| r.get(0))
        .map_err(failed)?
        .collect::<rusqlite::Result<_>>()
        .map_err(failed)?;
    tx.commit().map_err(failed)?;
    Ok(left)
}

/// How many notes in the unlocked folder are readable although nobody chose that.
pub(super) fn readable(c: &Catalog, e: &Entry, path: &str, id: Uuid) -> Result<usize> {
    let root = e.path.join(rel(path));
    let left = left_readable(c, e, &root, id)?;
    Ok(plain_notes(&root)?
        .iter()
        .filter(|found| !left.contains(&found.note.to_lowercase()))
        .count())
}

/// Seal `notes`, paths in the folder, and the pictures only they show. A note whose sealed name
/// is taken by another one is not touched. Returns how many files were sealed.
fn seal(
    c: &Catalog,
    e: &Entry,
    path: &str,
    key: &Vault,
    notes: &[String],
    go: impl Fn() -> bool + Sync,
) -> Result<i64> {
    let folder = rel(path);
    let wanted: Vec<String> = notes.iter().map(|note| format!("{folder}/{note}")).collect();
    let mut db = journal(c, e, key.info().id())?;
    let exists = |path: &str| e.path.join(path).try_exists().unwrap_or(true);
    // What a crash interrupted goes on where it stopped. The rest of the last run is history.
    let unfinished: Vec<String> = {
        db.execute("DELETE FROM work WHERE outcome='converted'", [])
            .map_err(failed)?;
        let mut stmt = db.prepare("SELECT path FROM work").map_err(failed)?;
        let rows = stmt.query_map([], |r| r.get(0)).map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)?
    };
    for path in &unfinished {
        if !exists(path) && !exists(&format!("{path}.age")) {
            db.execute("DELETE FROM work WHERE path=?", [path]).map_err(failed)?;
        }
    }
    let mut plan = scan(e, path, false, &wanted)?;
    plan.items.retain(|item| {
        item.reason.is_none()
            && if item.path.to_lowercase().ends_with(".md") {
                wanted.contains(&item.path)
            } else {
                unfinished.contains(&item.path) || !exists(&format!("{}.age", item.path))
            }
    });
    for item in &plan.items {
        db.execute(
            "UPDATE work SET outcome=NULL,reason=NULL WHERE path=? AND outcome='failed'",
            [&item.path],
        )
        .map_err(failed)?;
    }
    let engine = Run { root: &e.path, export: None, old: None, new: Some(key) };
    engine.reconcile(&mut db, plan).map_err(failed)?;
    engine
        .execute_in(
            &mut db,
            migrate::Scope { only: Some(&folder), skip: &[] },
            |_, _| go(),
        )
        .map_err(failed)?;
    count(&db, "converted")
}

/// What became of one note that was to be sealed.
enum Done {
    /// Under this name now, when its own was taken.
    Sealed(Option<String>),
    /// Still readable, under this name, and why.
    Left(String, &'static str),
}

/// Seal notes of the open folder. One whose sealed name is taken by another note gets the next free
/// name first. Notes the work did not come to, because it was stopped, are not in the answer.
fn seal_open(
    c: &Catalog,
    e: &Entry,
    path: &str,
    key: &Vault,
    notes: &[String],
    go: impl Fn() -> bool + Sync,
) -> Result<Vec<(String, Done)>> {
    let folder = rel(path);
    let at = |note: &str| format!("{folder}/{note}");
    let exists = |note: &str| e.path.join(at(note)).try_exists().unwrap_or(true);
    // The name of one that was interrupted half way is taken by itself.
    let begun: HashSet<String> = journal(c, e, key.info().id())?
        .prepare("SELECT path FROM work WHERE phase!='planned' AND outcome IS NOT 'converted'")
        .map_err(failed)?
        .query_map([], |r| r.get(0))
        .map_err(failed)?
        .collect::<rusqlite::Result<_>>()
        .map_err(failed)?;
    let mut done = Vec::new();
    let mut named = Vec::new();
    for note in notes {
        if !go() {
            return Ok(done);
        }
        let now = if begun.contains(&at(note)) {
            note.clone()
        } else {
            match migrate::settle(&e.path, &at(note), key) {
                Ok(migrate::Settled::Free) => note.clone(),
                Ok(migrate::Settled::Same) => {
                    done.push((note.clone(), Done::Sealed(None)));
                    continue;
                }
                Ok(migrate::Settled::Renamed(next)) => {
                    next.strip_prefix(&format!("{folder}/")).ok_or_else(conflict)?.to_owned()
                }
                Err(error) => {
                    done.push((note.clone(), Done::Left(note.clone(), migrate::reason(&*error))));
                    continue;
                }
            }
        };
        named.push((note.clone(), now));
    }
    let wanted: Vec<String> = named.iter().map(|(_, now)| now.clone()).collect();
    seal(c, e, path, key, &wanted, &go)?;
    let stopped = !go();
    let db = journal(c, e, key.info().id())?;
    for (note, now) in named {
        let renamed = (now != note).then(|| now.clone());
        if !exists(&now) {
            done.push((note, Done::Sealed(renamed)));
        } else if !stopped {
            let why = migrate::free(&e.path, &at(&now)).err().map(|error| migrate::reason(&*error));
            let noted: Option<String> = db
                .query_row("SELECT reason FROM work WHERE path=? AND outcome='failed'", [at(&now)], |r| r.get(0))
                .optional()
                .map_err(failed)?
                .flatten();
            let why = why.or(match noted.as_deref() {
                Some("in_use") => Some("in_use"),
                Some("too_long") => Some("too_long"),
                Some("unreadable") => Some("unreadable"),
                _ => None,
            });
            done.push((note, Done::Left(now, why.unwrap_or("changed_during"))));
        }
    }
    Ok(done)
}

/// Seal notes of a locked folder, and the pictures only they show, into its inbox.
fn seal_locked(
    c: &Catalog,
    e: &Entry,
    path: &str,
    notes: &[String],
    go: impl Fn() -> bool,
) -> Result<Vec<(String, Done)>> {
    let folder = rel(path);
    let wanted: Vec<String> = notes.iter().map(|note| format!("{folder}/{note}")).collect();
    let service = c.service(e)?;
    // The pictures go first: a note that is gone shows them to nobody.
    let pictures = scan(e, path, false, &wanted)?
        .items
        .into_iter()
        .filter(|item| item.reason.is_none() && !item.keep && !item.path.to_lowercase().ends_with(".md"))
        .filter(|item| e.path.join(format!("{}.age", item.path)).try_exists().is_ok_and(|there| !there))
        .filter_map(|item| item.path.strip_prefix(&format!("{folder}/")).map(String::from));
    let mut done = Vec::new();
    for file in pictures.collect::<Vec<_>>().iter().chain(notes) {
        // A job that starts, and whoever files clips, comes before this. The next look goes on.
        let Ok(_control) = CONTROL.try_lock() else { break };
        if !go() || crate::migration::running() || allow_folder(c, e).is_err() {
            break;
        }
        let Ok(_inbox) = c.privacy.inbox.try_lock() else { break };
        let sealed = match migrate::hold(&e.path, &format!("{folder}/{file}"), crate::inbox::ARRIVAL_MAX) {
            Ok(held) => match crate::inbox::arrive(c, e, &service, path, file, held.data()) {
                Ok(()) => held.remove().map_err(|error| migrate::reason(&*error)),
                Err(error) if json!(error)["code"] == "folder_locked" => Err("needs_unlock"),
                Err(_) => Err("changed_during"),
            },
            // It fits into the folder, and not into the inbox of a locked one.
            Err(error) => Err(match migrate::reason(&*error) {
                "too_large" => "needs_unlock",
                why => why,
            }),
        };
        if notes.contains(file) {
            done.push((file.clone(), match sealed {
                Ok(()) => Done::Sealed(None),
                Err(why) => Done::Left(file.clone(), why),
            }));
        }
    }
    Ok(done)
}

/// What [`seal_locked`] did, for the tests of the inbox.
#[cfg(test)]
pub(crate) fn seal_dropped(c: &Catalog, e: &Entry, path: &str, notes: &[String]) -> Result<Vec<(String, Option<&'static str>)>> {
    Ok(seal_locked(c, e, path, notes, || true)?
        .into_iter()
        .map(|(note, done)| (note, match done {
            Done::Sealed(_) => None,
            Done::Left(_, why) => Some(why),
        }))
        .collect())
}

/// What was seen in the looks before this one.
#[derive(Default)]
struct Watch {
    /// When a note was last tried in vain, and why.
    seen: HashMap<(Uuid, String), (Stamp, Option<(Instant, &'static str)>)>,
    left: HashMap<Uuid, HashSet<String>>,
    /// The notes that wait, as the window was last told.
    told: HashMap<Uuid, Vec<(String, &'static str)>>,
    /// The session it was told in: a new one knows nothing of it.
    epoch: i64,
}
impl Watch {
    /// The notes in the folder that are to be sealed now. `now`: also those that were tried.
    fn rested(&mut self, c: &Catalog, e: &Entry, path: &str, id: Uuid, now: bool) -> Result<Vec<String>> {
        let root = e.path.join(rel(path));
        if let std::collections::hash_map::Entry::Vacant(slot) = self.left.entry(id) {
            slot.insert(left_readable(c, e, &root, id)?);
        }
        let left = &self.left[&id];
        let mut before = HashMap::new();
        self.seen.retain(|(folder, note), seen| {
            if *folder == id {
                before.insert(note.clone(), *seen);
            }
            *folder != id
        });
        let mut rested = Vec::new();
        for Found { note, stamp, online } in plain_notes(&root)? {
            if left.contains(&note.to_lowercase()) {
                continue;
            }
            let mut tried = None;
            if online {
                tried = Some((Instant::now(), "online_only"));
            } else if let Some((_, last)) = before.get(&note).filter(|(was, _)| *was == stamp) {
                tried = *last;
                if last.is_none_or(|(at, why)| {
                    now || at.elapsed() >= AGAIN
                        || why == "in_use" && migrate::free(&e.path, &format!("{}/{note}", rel(path))).is_ok()
                }) {
                    rested.push(note.clone());
                }
            }
            self.seen.insert((id, note), (stamp, tried));
        }
        rested.sort();
        Ok(rested)
    }
    /// Some of `notes` are tried for the first time. Nothing is said of the others unless it works.
    fn fresh(&self, id: Uuid, notes: &[String]) -> bool {
        notes.iter().any(|note| self.seen.get(&(id, note.clone())).is_some_and(|seen| seen.1.is_none()))
    }
    fn tried(&mut self, e: &Entry, path: &str, id: Uuid, done: &[(String, Done)]) {
        for (note, done) in done {
            self.seen.remove(&(id, note.clone()));
            if let Done::Left(now, why) = done {
                if let Ok(meta) = fs::symlink_metadata(e.path.join(rel(path)).join(now)) {
                    self.seen.insert((id, now.clone()), ((meta.len(), meta.modified().ok()), Some((Instant::now(), why))));
                }
            }
        }
    }
    /// The notes that wait for something, and for what.
    fn held(&self, id: Uuid) -> Vec<(String, &'static str)> {
        let mut held: Vec<_> = self
            .seen
            .iter()
            .filter(|((folder, _), _)| *folder == id)
            .filter_map(|((_, note), (_, tried))| tried.map(|(_, why)| (note.clone(), why)))
            .collect();
        held.sort();
        held
    }
}

/// Says to the window, and to Windows when there is no window to see, what happens in one folder.
/// A locked folder has no names in what is said.
struct Teller<'a> {
    app: &'a tauri::AppHandle,
    vault: &'a str,
    path: &'a str,
    id: Uuid,
    locked: bool,
}
impl Teller<'_> {
    fn say(&self, phase: &str, done: usize, total: usize, held: usize, items: Vec<Value>) {
        let _ = self.app.emit(
            "folder-arrivals",
            json!({"vaultId":self.vault,"path":self.path,"folderId":self.id.to_string(),"locked":self.locked,
                "phase":phase,"done":done,"total":total,"held":held,
                "items":if self.locked { Vec::new() } else { items.into_iter().take(NAMED).collect() }}),
        );
        crate::notice::arrivals(
            self.app,
            crate::notice::Arrivals {
                id: self.id,
                path: self.path.into(),
                locked: self.locked,
                phase: phase.into(),
                done,
                total,
                held,
            },
        );
    }
}
fn item(path: &str, state: &str, reason: Option<&str>, kept: Option<&str>) -> Value {
    json!({"path":path,"state":state,"reason":reason,"keptAs":kept})
}

/// A line in the folder's past. Lines of the same kind that follow each other closely are one.
fn remember(c: &Catalog, e: &Entry, id: &str, kind: &str, count: usize, locked: bool, name: Option<&str>) -> Result<()> {
    let db = c.db.lock().map_err(failed)?;
    let now = chrono::Utc::now().timestamp();
    let joined = name.is_none()
        && db.execute(
            "UPDATE arrivals SET count=count+?4,at=?5 WHERE rowid=(SELECT max(rowid) FROM arrivals WHERE vault=?1 AND folder=?2)
             AND kind=?3 AND locked=?6 AND at>?5-60",
            params![e.vault_id, id, kind, count as i64, now, locked],
        )
        .map_err(failed)? > 0;
    if !joined {
        db.execute(
            "INSERT INTO arrivals(vault,folder,at,kind,count,locked,name) VALUES(?,?,?,?,?,?,?)",
            params![e.vault_id, id, now, kind, count as i64, locked, name],
        )
        .map_err(failed)?;
        db.execute(
            "DELETE FROM arrivals WHERE vault=?1 AND folder=?2 AND rowid NOT IN
             (SELECT rowid FROM arrivals WHERE vault=?1 AND folder=?2 ORDER BY rowid DESC LIMIT ?3)",
            params![e.vault_id, id, LINES],
        )
        .map_err(failed)?;
    }
    Ok(())
}
/// A note came in under a name that was taken, and is sealed as `name`, its path in the folder.
pub(crate) fn kept_both(c: &Catalog, e: &Entry, id: &str, name: &str) -> Result<()> {
    remember(c, e, id, "kept_both", 1, false, Some(name))
}
/// What was sealed in the folder lately, newest first.
pub(crate) fn recent(c: &Catalog, e: &Entry, id: &str) -> Result<Vec<Value>> {
    let db = c.db.lock().map_err(failed)?;
    let mut stmt = db
        .prepare("SELECT at,kind,count,locked,name FROM arrivals WHERE vault=? AND folder=? ORDER BY rowid DESC LIMIT 20")
        .map_err(failed)?;
    let rows = stmt
        .query_map(params![e.vault_id, id], |r| {
            Ok(json!({"at":r.get::<_, i64>(0)?,"kind":r.get::<_, String>(1)?,"count":r.get::<_, i64>(2)?,
                "locked":r.get::<_, bool>(3)?,"name":r.get::<_, Option<String>>(4)?}))
        })
        .map_err(failed)?;
    rows.collect::<rusqlite::Result<_>>().map_err(failed)
}

fn look(app: &tauri::AppHandle, watch: &mut Watch, now: bool) -> Result<()> {
    let c = app.state::<Catalog>();
    // Taken first: a lock that begins later stops the work below.
    let (epoch, stops) = (c.session_epoch(), STOPS.load(Ordering::Acquire));
    let closing = || {
        STOPS.load(Ordering::Acquire) != stops
            || c.switching.load(Ordering::Acquire)
            || c.locked()
            || c.session_epoch() != epoch
    };
    let Some(id) = c.active().filter(|_| !closing() && !crate::migration::running()) else {
        return Ok(());
    };
    if watch.epoch != epoch {
        watch.told.clear();
        watch.epoch = epoch;
    }
    let e = c.entry(&id)?;
    let folders = c
        .db
        .lock()
        .map_err(failed)?
        .prepare("SELECT path,id FROM folders WHERE vault=? AND state='protected'")
        .map_err(failed)?
        .query_map([&id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(failed)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(failed)?;
    for (path, id) in folders {
        // One folder that cannot be read does not keep the others from their turn.
        let _ = id.parse().map_err(failed).and_then(|id| folder(app, &c, &e, watch, &path, id, now, epoch, &closing));
        if closing() {
            break;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn folder(
    app: &tauri::AppHandle,
    c: &Catalog,
    e: &Entry,
    watch: &mut Watch,
    path: &str,
    id: Uuid,
    now: bool,
    epoch: i64,
    closing: &(impl Fn() -> bool + Sync),
) -> Result<()> {
    validate(path)?;
    let root = e.path.join(rel(path));
    let open = || storage::folder_key(&root).filter(|key| key.info().id() == id);
    // Without a pin this computer has never opened the folder: whose key it has is not known.
    let Some(pin) = c.pin(&id.to_string())? else { return Ok(()) };
    let path = &spelled(e, path)?;
    let notes = watch.rested(c, e, path, id, now)?;
    let locked = open().is_none();
    let teller = Teller { app, vault: &e.vault_id, path, id, locked };
    let waits = |held: &[(String, &'static str)]| -> Vec<Value> {
        held.iter().map(|(note, why)| item(note, "held", Some(why), None)).collect()
    };
    if notes.is_empty() {
        // One that waited was closed, deleted or moved by its owner meanwhile.
        let held = watch.held(id);
        if watch.told.get(&id).map_or(!held.is_empty(), |told| *told != held) {
            teller.say(if held.is_empty() { "idle" } else { "held" }, 0, held.len(), held.len(), waits(&held));
            watch.told.insert(id, held);
        }
        return Ok(());
    }
    let fresh = now || watch.fresh(id, &notes);
    let total = notes.len();
    // How far it is, is read from the disk: a note is done when its readable file is gone.
    let progress = || {
        let gone: Vec<bool> = notes.iter().map(|note| !root.join(note).try_exists().unwrap_or(true)).collect();
        let done = gone.iter().filter(|gone| **gone).count();
        let mut busy = 0;
        let items = notes.iter().zip(&gone).map(|(note, gone)| {
            item(note, if *gone { "done" } else { busy += 1; if busy <= 2 { "working" } else { "next" } }, None, None)
        }).collect();
        teller.say("working", done, total, 0, items);
    };
    let last = Mutex::new(Instant::now());
    let pause = if total > 1000 { TELL * 5 } else { TELL };
    let go = || {
        if let Ok(mut last) = last.try_lock() {
            if fresh && last.elapsed() >= pause {
                progress();
                *last = Instant::now();
            }
        }
        !closing() && open().is_some() != locked
    };
    let done = if locked {
        if fresh {
            progress();
        }
        seal_locked(c, e, path, &notes, go)?
    } else {
        // Nothing waits for this, so this waits for nothing: what is busy now is free at the next
        // look. `CONTROL` keeps a job from starting meanwhile.
        let Ok(_control) = CONTROL.try_lock() else { return Ok(()) };
        if crate::migration::running() || allow_folder(c, e).is_err() {
            return Ok(());
        }
        let state = app.state::<crate::AppStateHandle>().clone_state().map_err(failed)?;
        let Ok(vault) = state.vault.try_lock() else { return Ok(()) };
        c.check_session(&e.vault_id, epoch)?;
        let Some(key) = open().filter(|_| !closing()) else { return Ok(()) };
        if vault.portable_id().map_err(failed)? != e.vault_id
            || &vault.keyed_folder_info(path).map_err(failed)? != key.info()
            || &pin != key.info()
        {
            return Ok(());
        }
        if fresh {
            progress();
        }
        let done = seal_open(c, e, path, &key, &notes, go);
        state.library.vault_changed();
        done?
    };
    watch.tried(e, path, id, &done);
    let sealed = done.iter().filter(|(_, done)| matches!(done, Done::Sealed(_))).count();
    if sealed > 0 {
        remember(c, e, &id.to_string(), "encrypted", sealed, locked, None)?;
        for (_, done) in &done {
            if let Done::Sealed(Some(name)) = done {
                kept_both(c, e, &id.to_string(), name)?;
            }
        }
    }
    if c.session_epoch() != epoch {
        return Ok(());
    }
    let held = watch.held(id);
    if fresh || sealed > 0 || watch.told.get(&id) != Some(&held) {
        let mut items: Vec<Value> = done
            .iter()
            .filter_map(|(note, done)| match done {
                Done::Sealed(kept) => Some(item(note, "done", None, kept.as_deref())),
                Done::Left(..) => None,
            })
            .collect();
        items.extend(waits(&held));
        let phase = if held.is_empty() && sealed == 0 { "idle" } else if held.is_empty() { "done" } else { "held" };
        teller.say(phase, sealed, sealed + held.len(), held.len(), items);
        watch.told.insert(id, held);
    }
    if sealed > 0 && !closing() {
        crate::library::documents::hub::changed(app, &["folders", "clips", "tags", "categories", "home"]);
        if locked {
            crate::inbox::tell(app, c, e);
        }
    }
    Ok(())
}

/// "Try now", and the wait between two looks.
static NOW: (Mutex<bool>, std::sync::Condvar) = (Mutex::new(false), std::sync::Condvar::new());

/// The notes that wait are tried at once.
#[tauri::command]
pub(crate) fn folder_arrivals_retry() {
    *NOW.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
    NOW.1.notify_all();
}

/// Runs as long as the app. An error is the folder's state of this moment; the next look asks again.
pub(crate) fn watch(app: &tauri::AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let mut watch = Watch::default();
        loop {
            let now = {
                let asked = NOW.0.lock().unwrap_or_else(|e| e.into_inner());
                let (mut asked, _) = NOW.1.wait_timeout_while(asked, LOOK, |asked| !*asked).unwrap_or_else(|e| e.into_inner());
                std::mem::take(&mut *asked)
            };
            let _ = look(&app, &mut watch, now);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder {
        _tmp: tempfile::TempDir,
        c: Catalog,
        e: Entry,
        root: PathBuf,
        key: Vault,
    }
    /// A folder protected on this computer, with `left` left readable by choice.
    fn protected(left: &[&str]) -> Folder {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let e = c.register(&tmp.path().join("vault"), None).unwrap();
        let root = e.path.join("clips/Private");
        fs::create_dir_all(&root).unwrap();
        for note in left {
            fs::write(root.join(note), b"left").unwrap();
        }
        let key = Vault::generate(Uuid::new_v4()).unwrap();
        let task = Task {
            path: "Private".into(),
            id: key.info().id(),
            stage: "done".into(),
            job: json!({"vaultId":e.vault_id,"kind":"folder_protect","phase":"done"}),
        };
        let dir = task.dir(&c, &e).unwrap();
        fs::create_dir_all(&dir).unwrap();
        let mut db = migrate::journal(&dir.join("job.db")).unwrap();
        migrate::prepare(&mut db, &scan(&e, "Private", false, &[]).unwrap().items).unwrap();
        task.save(&c, "done", None).unwrap();
        Folder { _tmp: tmp, c, e, root, key }
    }
    impl Folder {
        fn rested(&self, watch: &mut Watch) -> Vec<String> {
            watch.rested(&self.c, &self.e, "Private", self.key.info().id(), false).unwrap()
        }
        fn seal(&self, notes: &[&str]) -> i64 {
            let notes: Vec<_> = notes.iter().map(|n| n.to_string()).collect();
            seal(&self.c, &self.e, "Private", &self.key, &notes, || true).unwrap()
        }
        /// Each note with the name it got, or why it was left.
        fn drop_in(&self, notes: &[&str]) -> Vec<(String, String)> {
            let notes: Vec<_> = notes.iter().map(|n| n.to_string()).collect();
            seal_open(&self.c, &self.e, "Private", &self.key, &notes, || true)
                .unwrap()
                .into_iter()
                .map(|(note, done)| (note, match done {
                    Done::Sealed(now) => now.unwrap_or_default(),
                    Done::Left(_, why) => format!("left: {why}"),
                }))
                .collect()
        }
        fn opened(&self, name: &str) -> Vec<u8> {
            match self.key.open(&fs::read(self.root.join(name)).unwrap()).unwrap() {
                vault_crypto::Opened::Verified(data) => data.to_vec(),
                _ => panic!("not sealed by this folder"),
            }
        }
    }

    #[test]
    fn a_dropped_note_is_sealed_and_a_note_left_by_choice_is_not() {
        let f = protected(&["left.md"]);
        let mut watch = Watch::default();
        assert!(f.rested(&mut watch).is_empty());
        fs::create_dir(f.root.join("Sub")).unwrap();
        fs::write(f.root.join("dropped.md"), "# No properties\r\n").unwrap();
        fs::write(f.root.join("Sub/deep.MD"), "deep ![](shown.png)").unwrap();
        fs::write(f.root.join("Sub/shown.png"), b"picture").unwrap();
        fs::write(f.root.join("other.txt"), b"text").unwrap();
        // Seen once it may still be written to.
        assert!(f.rested(&mut watch).is_empty());
        let notes = f.rested(&mut watch);
        assert_eq!(notes, ["Sub/deep.MD", "dropped.md"]);
        assert_eq!(readable(&f.c, &f.e, "Private", f.key.info().id()).unwrap(), 2);
        assert_eq!(f.seal(&["Sub/deep.MD", "dropped.md"]), 3);
        assert_eq!(f.opened("dropped.md.age"), b"# No properties\r\n");
        assert_eq!(f.opened("Sub/deep.MD.age"), b"deep ![](shown.png)");
        assert_eq!(f.opened("Sub/shown.png.age"), b"picture");
        for gone in ["dropped.md", "Sub/deep.MD", "Sub/shown.png"] {
            assert!(!f.root.join(gone).exists(), "{gone}");
        }
        assert_eq!(fs::read(f.root.join("left.md")).unwrap(), b"left");
        assert!(f.root.join("other.txt").exists());
        assert_eq!(readable(&f.c, &f.e, "Private", f.key.info().id()).unwrap(), 0);
        assert!(f.rested(&mut watch).is_empty());
    }

    #[test]
    fn a_note_that_still_changes_waits() {
        let f = protected(&[]);
        let mut watch = Watch::default();
        for text in ["a", "ab", "abc"] {
            fs::write(f.root.join("n.md"), text).unwrap();
            assert!(f.rested(&mut watch).is_empty());
        }
        assert_eq!(f.rested(&mut watch), ["n.md"]);
        // One that failed is not tried at every look, but again once it changes.
        let id = f.key.info().id();
        assert!(watch.fresh(id, &["n.md".into()]));
        watch.tried(&f.e, "Private", id, &[("n.md".into(), Done::Left("n.md".into(), "unreadable"))]);
        assert!(f.rested(&mut watch).is_empty());
        assert!(!watch.fresh(id, &["n.md".into()]));
        assert_eq!(watch.held(id), [("n.md".to_string(), "unreadable")]);
        // "Try now" does not wait, and neither does a file another program had open and closed.
        assert_eq!(watch.rested(&f.c, &f.e, "Private", id, true).unwrap(), ["n.md"]);
        watch.tried(&f.e, "Private", id, &[("n.md".into(), Done::Left("n.md".into(), "in_use"))]);
        assert_eq!(f.rested(&mut watch), ["n.md"]);
        watch.tried(&f.e, "Private", id, &[("n.md".into(), Done::Left("n.md".into(), "unreadable"))]);
        fs::write(f.root.join("n.md"), "abcd").unwrap();
        assert!(f.rested(&mut watch).is_empty());
        assert_eq!(f.rested(&mut watch), ["n.md"]);
    }

    #[test]
    fn a_taken_name_keeps_both_notes() {
        let f = protected(&[]);
        let all = |names: &[(&str, &str)]| -> Vec<_> { names.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() };
        fs::write(f.root.join("n.md"), "first").unwrap();
        assert_eq!(f.drop_in(&["n.md"]), all(&[("n.md", "")]));
        fs::write(f.root.join("n.md"), "second").unwrap();
        fs::write(f.root.join("other.md"), "other").unwrap();
        assert_eq!(f.drop_in(&["n.md", "other.md"]), all(&[("n.md", "n 2.md"), ("other.md", "")]));
        assert_eq!(f.opened("n.md.age"), b"first");
        assert_eq!(f.opened("n 2.md.age"), b"second");
        // The same note again is the one that is there.
        fs::write(f.root.join("n.md"), "first").unwrap();
        assert_eq!(f.drop_in(&["n.md"]), all(&[("n.md", "")]));
        assert_eq!(fs::read_dir(&f.root).unwrap().filter(|e| e.as_ref().unwrap().path().is_file()).count(), 3);
        assert_eq!(readable(&f.c, &f.e, "Private", f.key.info().id()).unwrap(), 0);
        assert_eq!(f.drop_in(&["gone.md"]).len(), 1);
    }

    #[test]
    fn the_past_of_a_folder_joins_what_follows_closely() {
        let f = protected(&[]);
        let id = f.key.info().id().to_string();
        for n in [2, 3] {
            remember(&f.c, &f.e, &id, "encrypted", n, false, None).unwrap();
        }
        kept_both(&f.c, &f.e, &id, "n 2.md").unwrap();
        remember(&f.c, &f.e, &id, "encrypted", 1, true, None).unwrap();
        let past: Vec<_> = recent(&f.c, &f.e, &id).unwrap().iter()
            .map(|line| (line["kind"].as_str().unwrap().to_owned(), line["count"].as_i64().unwrap(), line["locked"] == true, line["name"].as_str().map(String::from)))
            .collect();
        assert_eq!(past, [
            ("encrypted".into(), 1, true, None),
            ("kept_both".into(), 1, false, Some("n 2.md".into())),
            ("encrypted".into(), 5, false, None),
        ]);
        for _ in 0..60 {
            kept_both(&f.c, &f.e, &id, "x.md").unwrap();
        }
        let lines: i64 = f.c.db.lock().unwrap().query_row("SELECT count(*) FROM arrivals", [], |r| r.get(0)).unwrap();
        assert_eq!(lines, LINES);
    }

    #[test]
    fn stopped_work_changes_nothing_and_goes_on_later() {
        let f = protected(&[]);
        fs::write(f.root.join("n.md"), "text").unwrap();
        let notes = ["n.md".to_string()];
        assert_eq!(seal(&f.c, &f.e, "Private", &f.key, &notes, || false).unwrap(), 0);
        assert_eq!(fs::read(f.root.join("n.md")).unwrap(), b"text");
        assert!(!f.root.join("n.md.age").exists());
        assert_eq!(f.seal(&["n.md"]), 1);
        assert_eq!(f.opened("n.md.age"), b"text");
    }

    #[test]
    fn what_was_left_readable_is_remembered_after_a_rename_and_on_another_computer() {
        let mut f = protected(&["left.md"]);
        let to = f.e.path.join("clips/Renamed");
        fs::rename(&f.root, &to).unwrap();
        f.root = to;
        fs::write(f.root.join("new.md"), "new").unwrap();
        let id = f.key.info().id();
        let left = left_readable(&f.c, &f.e, &f.root, id).unwrap();
        assert_eq!(left, HashSet::from(["left.md".to_string()]));

        // No job here: what is readable at the first look stays, what comes later does not.
        let id = Uuid::new_v4();
        let all = HashSet::from(["left.md".to_string(), "new.md".to_string()]);
        assert_eq!(left_readable(&f.c, &f.e, &f.root, id).unwrap(), all);
        fs::write(f.root.join("later.md"), "later").unwrap();
        assert_eq!(left_readable(&f.c, &f.e, &f.root, id).unwrap(), all);
        assert_eq!(readable(&f.c, &f.e, "Renamed", id).unwrap(), 1);
    }
}
