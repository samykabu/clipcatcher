//! "Import from Obsidian": copies a vault of Obsidian into a new vault of this app. The source is only
//! read. The new vault is made first with `vault_create`, and with it its passphrase and recovery
//! key; the copy is sealed before it is written, so nothing of an encrypted vault is ever plain in it.
//!
//! The work outlives the window and, through a small record in the app folder, a restart. What was
//! copied is recognised when it goes on: every clip gets an id made from the vault and its path.
//! Until the first round is over, the new vault cannot be opened, so "Stop import" can take away
//! what was copied without touching anything of the person.
//!
//! With `into`, the copy goes into a new folder of the vault that is open instead. That vault is in use
//! meanwhile: every file is sealed with the key its place has at that moment, the import waits when the
//! vault is locked or left, and a stop removes only the files that are as the import made them.
use crate::{
    catalog::{changed, directory, failed, field, Catalog, Entry},
    services::ClipError,
};
use clipperfeed_core::{migrate, obsidian, storage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::{Duration, Instant, SystemTime},
};
use tauri::{Emitter, Manager};
use uuid::Uuid;
use vault_crypto::Vault;

type Result<T> = std::result::Result<T, ClipError>;
type Anyhow = Box<dyn std::error::Error + Send + Sync>;
/// How often the window hears of progress.
const TELL: Duration = Duration::from_millis(200);
/// So many files and links are named; the rest is counted. The report has them all.
const NAMED: usize = 200;
/// For the numbers beside the vaults that Obsidian knows.
const COUNT: Duration = Duration::from_secs(4);
/// The keys of a finished import are kept this long for "Retry". Then it asks for the passphrase.
const KEEP: Duration = Duration::from_secs(600);

/// What is needed to go on after a restart.
#[derive(Clone, Serialize, Deserialize)]
struct Record {
    source: PathBuf,
    vault: String,
    sealed: bool,
    /// The folder below the clips that it goes into, in a vault that was there before.
    #[serde(default)]
    into: Option<String>,
    /// The import made that folder.
    #[serde(default)]
    made: bool,
}
impl Record {
    /// A file of the old vault by its path below the clips.
    fn at(&self, path: &str) -> String {
        self.into.as_ref().map_or_else(|| path.to_owned(), |into| format!("{into}/{path}"))
    }
    /// Where it goes. Folders keep their names and nesting.
    fn place(&self, path: &str) -> String {
        format!("clips/{}", self.at(path))
    }
    fn token(&self, path: &str) -> Uuid {
        hashed(&self.vault, "stage", &self.at(path))
    }
}
/// The vaults that files are being brought into, with the folder. No other work may change the keys or
/// the places of their files meanwhile.
static INTO: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
fn into_now() -> MutexGuard<'static, Vec<(String, String)>> {
    INTO.lock().unwrap_or_else(|e| e.into_inner())
}
/// The folder of `vault` that files are being brought into now.
pub(crate) fn filling(vault: &str) -> Option<String> {
    into_now().iter().find(|(id, _)| id == vault).map(|(_, into)| into.clone())
}
#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Copying,
    Paused,
    Stopping,
    Done,
    /// The app ended, or the work could not go on: it waits for the person.
    Interrupted,
}
struct Missed {
    path: String,
    why: &'static str,
    note: bool,
}
struct Work {
    record: Record,
    name: String,
    phase: Phase,
    /// The first round. Later ones only bring what was missed.
    first: bool,
    done: usize,
    total: usize,
    notes: usize,
    files: usize,
    missed: Vec<Missed>,
    /// The note, and what its link names.
    broken: Vec<(String, String)>,
    problem: Option<&'static str>,
    key: Option<Arc<Vault>>,
    ended: Option<Instant>,
}
#[derive(Default)]
pub(crate) struct Import {
    work: Mutex<Option<Work>>,
    stop: AtomicBool,
    pause: AtomicBool,
    busy: AtomicBool,
}

impl Import {
    fn work(&self) -> MutexGuard<'_, Option<Work>> {
        self.work.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Files are being copied, or a stopped copy is being taken away.
    pub(crate) fn running(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }
    /// A folder that files still go into keeps its place, and so does what is above and below it.
    pub(crate) fn guard_move(&self, vault: &str, path: &str) -> Result<()> {
        let path = path.to_lowercase();
        let held = self.work().as_ref().filter(|w| w.record.vault == vault && (w.first && w.phase != Phase::Done || self.running()))
            .and_then(|w| w.record.into.as_ref().map(|into| into.to_lowercase()));
        if held.is_some_and(|into| crate::library::within(&into, &path) || crate::library::within(&path, &into)) {
            return Err(refused("vault_busy", "Files are being imported into this folder. Move it when the import is finished."));
        }
        Ok(())
    }
    /// The vault is not complete: it is neither opened nor taken off the list.
    pub(crate) fn holds(&self, vault: &str) -> bool {
        self.work().as_ref().is_some_and(|w| w.record.vault == vault && w.record.into.is_none() && (w.first && w.phase != Phase::Done || self.running()))
    }
    fn view(&self) -> Value {
        self.work().as_mut().map_or(Value::Null, |w| {
            if w.ended.is_some_and(|at| at.elapsed() > KEEP) {
                w.key = None;
            }
            let missed: Vec<_> = w.missed.iter().take(NAMED).map(|m| json!({"path":m.path,"reason":m.why,"note":m.note})).collect();
            let broken: Vec<_> = w.broken.iter().take(NAMED).map(|(note, link)| json!({"note":note,"link":link})).collect();
            let phase = match w.phase {
                Phase::Copying => "copying",
                Phase::Paused => "paused",
                Phase::Stopping => "stopping",
                Phase::Done => "done",
                Phase::Interrupted => "interrupted",
            };
            json!({"phase":phase,"vaultId":w.record.vault,"name":w.name,"into":w.record.into,"encrypted":w.record.sealed,"again":!w.first,
                "done":w.done,"total":w.total,"notes":w.notes,"attachments":w.files,
                "missed":missed,"missedCount":w.missed.len(),"brokenLinks":broken,"brokenCount":w.broken.len(),
                "problem":w.problem,"needsPassphrase":w.record.into.is_none() && w.record.sealed && w.key.is_none()})
        })
    }
    fn change(&self, with: impl FnOnce(&mut Work)) {
        if let Some(work) = self.work().as_mut() {
            with(work);
        }
    }
    /// Waits while paused. False: stop.
    fn goes(&self, tell: &dyn Fn()) -> bool {
        if self.pause.load(Ordering::Acquire) && !self.stop.load(Ordering::Acquire) {
            self.change(|w| w.phase = Phase::Paused);
            tell();
            while self.pause.load(Ordering::Acquire) && !self.stop.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(50));
            }
            self.change(|w| w.phase = Phase::Copying);
            tell();
        }
        !self.stop.load(Ordering::Acquire)
    }
}

fn record_path(c: &Catalog) -> PathBuf {
    c.base.join("obsidian-import.json")
}
fn forget_record(c: &Catalog) {
    let _ = fs::remove_file(record_path(c));
}
fn hashed(vault: &str, what: &str, path: &str) -> Uuid {
    let digest = Sha256::new().chain_update(vault).chain_update([0]).chain_update(what).chain_update([0]).chain_update(path).finalize();
    uuid::Builder::from_random_bytes(digest[..16].try_into().unwrap()).into_uuid()
}
fn refused(code: &'static str, words: &str) -> ClipError {
    ClipError::new(code, words)
}

/// When a note was made, as far as the disk knows: a copied file is "made" later than it was changed.
fn made(meta: &fs::Metadata) -> Option<SystemTime> {
    match (meta.created().ok(), meta.modified().ok()) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}
/// The whole file, as it was at one moment.
fn take(path: &Path, max: u64) -> std::result::Result<(Vec<u8>, fs::Metadata), Anyhow> {
    use io::Read;
    for _ in 0..2 {
        let file = fs::File::open(path)?;
        let before = file.metadata()?;
        if before.len() > max {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge).into());
        }
        let mut data = Vec::with_capacity(before.len() as usize);
        (&file).take(max + 1).read_to_end(&mut data)?;
        let after = fs::metadata(path)?;
        if after.len() == data.len() as u64 && after.modified().ok() == before.modified().ok() {
            return Ok((data, after));
        }
    }
    Err("changed".into())
}

/// The open vault can take a file in the folder of the import: with this key, or none in a plain place.
/// Asked before every file, because the person can lock or leave the vault, or move the folder, meanwhile.
fn ready(c: &Catalog, record: &Record, root: &Path) -> std::result::Result<Option<Arc<Vault>>, &'static str> {
    if c.active().as_deref() != Some(&record.vault) || c.locked() {
        return Err("not_open");
    }
    let dir = root.join("clips").join(record.into.as_deref().unwrap_or_default());
    if !dir.is_dir() {
        return Err("folder_gone");
    }
    match storage::key_at(&dir) {
        Ok(Some(key)) => Ok(Some(key)),
        // Never plain where it was sealed when the import began.
        Ok(None) if record.sealed => Err("not_open"),
        Ok(None) => Ok(None),
        Err(_) if storage::folder_root(&dir).is_some() => Err("folder_locked"),
        Err(_) => Err("not_open"),
    }
}

/// Copy one file. For a note, what its links name.
fn copy(record: &Record, root: &Path, file: &obsidian::File, key: Option<&Vault>) -> std::result::Result<Vec<String>, &'static str> {
    if file.online {
        return Err("online_only");
    }
    let from = record.source.join(&file.path);
    let (to, token) = (record.place(&file.path), record.token(&file.path));
    let why = |error: Anyhow| match error.downcast_ref::<io::Error>() {
        Some(e) if e.kind() == io::ErrorKind::AlreadyExists => "taken",
        Some(e) if e.kind() == io::ErrorKind::StorageFull => "no_space",
        Some(e) if e.kind() == io::ErrorKind::NotFound && !from.exists() => "gone",
        _ => migrate::reason(error.as_ref()),
    };
    let large = migrate::bring::MAX_SEALED as u64;
    if !file.note && key.is_none() && file.size > large {
        let mut open = fs::File::open(&from).map_err(|e| why(e.into()))?;
        let modified = open.metadata().ok().and_then(|meta| meta.modified().ok());
        migrate::bring::bring_large(root, &to, &mut open, modified, token).map_err(why)?;
        return Ok(vec![]);
    }
    let (data, meta) = take(&from, large).map_err(why)?;
    let modified = meta.modified().ok();
    if !file.note {
        migrate::bring::bring(root, &to, &data, modified, key, token).map_err(why)?;
        return Ok(vec![]);
    }
    let text = std::str::from_utf8(&data).map_err(|_| "not_text")?;
    let name = file.path.rsplit('/').next().unwrap_or(&file.path);
    let name = &name[..name.len() - 3];
    let date = chrono::DateTime::<chrono::Utc>::from(made(&meta).unwrap_or_else(SystemTime::now))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let convert = if record.into.is_some() { obsidian::clip_among_others } else { obsidian::clip };
    let clip = convert(text, name, &date, &hashed(&record.vault, "clip", &record.at(&file.path)).to_string());
    migrate::bring::bring(root, &to, clip.as_bytes(), modified, key, token).map_err(why)?;
    Ok(obsidian::links(text).into_iter().collect())
}

/// The work of one round, on its own thread. `only`: the files of an earlier round to try again.
fn round(c: &Catalog, import: &Import, root: &Path, only: Option<HashSet<String>>, tell: &dyn Fn()) {
    let Some((record, mut key)) = import.work().as_ref().map(|w| (w.record.clone(), w.key.clone())) else { return };
    let survey = match obsidian::survey(&record.source, || import.goes(tell)) {
        Ok(survey) => survey,
        Err(_) if import.stop.load(Ordering::Acquire) => return stopped(c, import, root, None, only.as_ref()),
        Err(_) => {
            return import.change(|w| {
                w.phase = if only.is_some() { Phase::Done } else { Phase::Interrupted };
                w.problem = Some("source_gone");
            })
        }
    };
    let names = obsidian::Names::new(survey.files.iter().map(|file| file.path.as_str()));
    let files: Vec<_> = survey.files.iter().filter(|file| only.as_ref().is_none_or(|only| only.contains(&file.path))).collect();
    import.change(|w| {
        w.total = files.len();
        w.done = 0;
        // What was missed before and is no file any more is not tried again, and not forgotten.
        w.missed.retain(|m| only.is_some() && !files.iter().any(|file| file.path == m.path));
        if only.is_none() {
            (w.notes, w.files) = (0, 0);
            w.broken.clear();
            w.missed.extend(survey.left.iter().map(|(path, why)| Missed { path: path.clone(), why, note: false }));
        }
    });
    tell();
    // The vault was closed or the folder is gone: what is left waits for the person.
    let waits = |why: &'static str| {
        if only.is_some() {
            stopped(c, import, root, Some(&survey), only.as_ref());
        } else {
            import.change(|w| { w.phase = Phase::Interrupted; w.problem = Some(why) });
        }
    };
    if only.is_none() {
        if record.into.is_some() {
            if let Err(why) = ready(c, &record, root) {
                return waits(why);
            }
        }
        for folder in &survey.folders {
            if let Err(error) = migrate::bring::folder(root, &record.place(folder)) {
                let why = migrate::reason(error.as_ref());
                import.change(|w| w.missed.push(Missed { path: folder.clone(), why, note: false }));
            }
        }
    }
    let mut said = Instant::now();
    for file in files {
        if !import.goes(tell) {
            return stopped(c, import, root, Some(&survey), only.as_ref());
        }
        if record.into.is_some() {
            key = match ready(c, &record, root) {
                Ok(key) => key,
                Err(why) => return waits(why),
            };
        }
        let found = copy(&record, root, file, key.as_deref());
        let full = matches!(found, Err("no_space"));
        import.change(|w| {
            w.done += 1;
            match found {
                Ok(links) => {
                    if file.note { w.notes += 1 } else { w.files += 1 }
                    let folder = file.path.rsplit_once('/').map_or("", |(folder, _)| folder);
                    w.broken.extend(links.into_iter().filter(|link| !names.has(folder, link)).map(|link| (file.path.clone(), link)));
                }
                Err(why) => w.missed.push(Missed { path: file.path.clone(), why, note: file.note }),
            }
        });
        if full && only.is_none() {
            // Every other file would fail the same way. It goes on from here when there is room.
            return import.change(|w| {
                w.phase = Phase::Interrupted;
                w.problem = Some("no_space");
            });
        }
        if said.elapsed() >= TELL {
            said = Instant::now();
            tell();
        }
    }
    forget_record(c);
    import.change(|w| {
        w.missed.sort_by(|a, b| (!a.note, &a.path).cmp(&(!b.note, &b.path)));
        w.phase = Phase::Done;
        w.first = false;
        w.problem = None;
        w.ended = Some(Instant::now());
    });
}

/// "Stop import". A first round leaves nothing behind; a later one only ends.
/// `only`: the files of a later round.
fn stopped(c: &Catalog, import: &Import, root: &Path, survey: Option<&obsidian::Survey>, only: Option<&HashSet<String>>) {
    if let Some(only) = only {
        // The files that were not reached are still missed.
        let Some((record, named)) = import.work().as_ref().map(|w| (w.record.clone(), w.missed.iter().map(|m| m.path.clone()).collect::<HashSet<_>>())) else { return };
        let rest: Vec<_> = survey.map(|s| &s.files[..]).unwrap_or_default().iter()
            .filter(|file| only.contains(&file.path) && !named.contains(&file.path))
            .filter(|file| !root.join(record.place(&file.path)).exists() && !root.join(record.place(&file.path) + ".age").exists()).collect();
        return import.change(|w| {
            w.missed.extend(rest.into_iter().map(|file| Missed { path: file.path.clone(), why: "stopped", note: file.note }));
            w.phase = Phase::Done;
        });
    }
    import.change(|w| w.phase = Phase::Stopping);
    let Some((record, said)) = import.work().as_ref().map(|w| (w.record.clone(), w.problem)) else { return };
    let end = || {
        forget_record(c);
        *import.work() = None;
    };
    match if record.into.is_some() { take_out(c, &record, root, survey) } else { take_away(c, &record, root, survey).map(|()| true) } {
        Ok(true) => end(),
        // Told once that the files stay, the person stopped again.
        Ok(false) if said == Some("kept") => end(),
        Ok(false) => import.change(|w| {
            w.phase = Phase::Interrupted;
            w.problem = Some("kept");
        }),
        Err(_) => import.change(|w| {
            w.phase = Phase::Interrupted;
            w.problem = Some("not_removed");
        }),
    }
}

/// Remove what was brought into a folder of a vault in use: the files that are as the import made them,
/// and the folders that are empty then. What the person changed or added stays. False: without the old
/// vault nobody can say which files those are, and nothing was removed.
fn take_out(c: &Catalog, record: &Record, root: &Path, survey: Option<&obsidian::Survey>) -> Result<bool> {
    let found;
    let survey = match survey {
        Some(survey) => survey,
        None => match obsidian::survey(&record.source, || true) {
            Ok(survey) => { found = survey; &found }
            Err(_) => return Ok(false),
        },
    };
    let _serial = c.privacy.wait_turn();
    c.entry(&record.vault)?;
    for file in &survey.files {
        let modified = fs::metadata(record.source.join(&file.path)).ok().and_then(|meta| meta.modified().ok());
        migrate::bring::take_back_unchanged(root, &record.place(&file.path), modified, record.token(&file.path)).map_err(failed)?;
    }
    for folder in survey.folders.iter().rev() {
        // Refused by the system when something is in it.
        let _ = fs::remove_dir(root.join(record.place(folder)));
    }
    if let Some(into) = record.into.as_ref().filter(|_| record.made) {
        let _ = fs::remove_dir(root.join("clips").join(into));
    }
    Ok(true)
}

/// Remove the unfinished copy: the files it made, its folders when nothing else is in them, and the
/// vault itself when nothing was ever put into it from elsewhere.
fn take_away(c: &Catalog, record: &Record, root: &Path, survey: Option<&obsidian::Survey>) -> Result<()> {
    let found;
    let survey = match survey {
        Some(survey) => Some(survey),
        // Without the old vault (a drive that is gone) the copy is found by its own names.
        None => {
            found = obsidian::survey(&record.source, || true).ok();
            found.as_ref()
        }
    };
    let _serial = c.privacy.wait_turn();
    let entry = c.entry(&record.vault)?;
    if c.active().as_deref() == Some(&record.vault) {
        return Err(changed());
    }
    let Some(survey) = survey else { return Err(refused("vault_unavailable", "The Obsidian vault cannot be found.")) };
    for file in &survey.files {
        migrate::bring::take_back(root, &record.place(&file.path), record.sealed, record.token(&file.path)).map_err(failed)?;
    }
    for folder in survey.folders.iter().rev() {
        // Refused by the system when something is in it.
        let _ = fs::remove_dir(root.join(record.place(folder)));
    }
    // The two folders that every new vault has.
    for name in ["clips", "feeds"] {
        let _ = fs::remove_dir(root.join(name));
    }
    let filled = |dir: &Path| fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some());
    let others = fs::read_dir(root).map_err(failed)?.any(|entry| entry.map_or(true, |entry| entry.file_name() != ".clipperfeed"));
    if others || filled(&root.join(".clipperfeed/inbox")) || c.waiting(&entry) > 0 {
        return Ok(());
    }
    crate::hello::forget(&record.vault);
    crate::device::remove(c, &record.vault)?;
    {
        let db = c.db.lock().map_err(failed)?;
        let tx = db.unchecked_transaction().map_err(failed)?;
        for (table, column) in [("vaults", "id"), ("pins", "id"), ("hello", "id"), ("inbox", "vault"), ("inbox_meta", "vault")] {
            tx.execute(&format!("DELETE FROM {table} WHERE {column}=?"), [&record.vault]).map_err(failed)?;
        }
        tx.commit().map_err(failed)?;
    }
    fs::remove_dir_all(root.join(".clipperfeed")).map_err(failed)?;
    let _ = fs::remove_dir(root);
    let _ = fs::remove_dir_all(directory(&c.base, &record.vault)?);
    Ok(())
}

fn launch(app: &tauri::AppHandle, root: PathBuf, only: Option<HashSet<String>>) -> Result<()> {
    let import = app.state::<Import>();
    if import.busy.swap(true, Ordering::AcqRel) {
        return Err(refused("vault_busy", "An import is already running."));
    }
    import.stop.store(false, Ordering::Release);
    import.pause.store(false, Ordering::Release);
    import.change(|w| {
        w.phase = Phase::Copying;
        w.problem = None;
        w.ended = None;
    });
    let handle = app.clone();
    let vault = import.work().as_ref().map(|w| w.record.vault.clone()).unwrap_or_default();
    let id = vault.clone();
    let started = std::thread::Builder::new().name("obsidian-import".into()).spawn(move || {
        let (c, import) = (handle.state::<Catalog>(), handle.state::<Import>());
        let tell = || { let _ = handle.emit("obsidian-import", import.view()); };
        round(&c, &import, &root, only, &tell);
        release(&id);
        import.busy.store(false, Ordering::Release);
        refresh(&handle, &c, &id);
        tell();
    });
    if started.is_err() {
        release(&vault);
        import.busy.store(false, Ordering::Release);
        import.change(|w| w.phase = Phase::Interrupted);
        return Err(failed("thread"));
    }
    Ok(())
}

fn release(vault: &str) {
    into_now().retain(|(id, _)| id != vault);
}
/// The window reads the vaults again, and the clips when it is the open vault that got or lost some.
fn refresh(app: &tauri::AppHandle, c: &Catalog, vault: &str) {
    if c.active().as_deref() == Some(vault) && !c.locked() {
        if let Ok(state) = app.state::<crate::AppStateHandle>().clone_state() {
            state.library.vault_changed();
            crate::library::documents::hub::changed(app, &["clips", "folders", "tags"]);
        }
    }
    if let Ok(vaults) = crate::catalog::summaries(c) {
        let _ = app.emit("vaults-changed", json!({"vaults":vaults}));
    }
}

/// At the start of the app: an import that was cut off goes on. An encrypted one waits for its passphrase.
pub(crate) fn resume(app: &tauri::AppHandle) {
    let c = app.state::<Catalog>();
    let Some(record) = fs::read(record_path(&c)).ok().and_then(|data| serde_json::from_slice::<Record>(&data).ok()) else { return };
    let Ok(entry) = c.entry(&record.vault) else { return forget_record(&c) };
    let (sealed, into) = (record.sealed, record.into.is_some());
    let mut work = fresh(record, &entry, None, Phase::Interrupted);
    if into {
        // It goes on by itself only when its vault is open again already.
        let _serial = c.privacy.wait_turn();
        match hold(&c, &mut work.record, &entry) {
            Ok(()) => {}
            Err(_) => {
                work.problem = Some("not_open");
                *app.state::<Import>().work() = Some(work);
                return;
            }
        }
    }
    *app.state::<Import>().work() = Some(work);
    if into || !sealed {
        let _ = launch(app, entry.path, None);
    }
}
fn fresh(record: Record, entry: &Entry, key: Option<Arc<Vault>>, phase: Phase) -> Work {
    let name = record.into.as_ref().map_or(entry.name.as_str(), |into| into.rsplit('/').next().unwrap_or(into)).to_owned();
    Work { record, name, phase, first: true, done: 0, total: 0, notes: 0, files: 0, missed: vec![], broken: vec![], problem: None, key, ended: None }
}

/// The folder where Obsidian keeps its settings on this computer.
fn settings_folder() -> Option<PathBuf> {
    let home = |name: &str| std::env::var_os(name).filter(|path| !path.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        home("APPDATA").map(|path| path.join("obsidian"))
    } else if cfg!(target_os = "macos") {
        home("HOME").map(|path| path.join("Library/Application Support/obsidian"))
    } else {
        home("XDG_CONFIG_HOME").or_else(|| home("HOME").map(|path| path.join(".config"))).map(|path| path.join("obsidian"))
    }
}
/// Obsidian holds a file (Windows) or a link (elsewhere) in its settings folder while it runs.
fn obsidian_runs(settings: &Path) -> bool {
    ["lockfile", "SingletonLock"].iter().any(|name| fs::symlink_metadata(settings.join(name)).is_ok())
}
fn known(settings: Option<&Path>) -> Vec<obsidian::Known> {
    let Some(dir) = settings else { return vec![] };
    let runs = obsidian_runs(dir);
    let mut known = fs::read_to_string(dir.join("obsidian.json")).map(|text| obsidian::known(&text)).unwrap_or_default();
    known.iter_mut().for_each(|vault| vault.open &= runs);
    known
}
fn same_folder(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}
fn base_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |name| name.to_string_lossy().into_owned())
}

fn vaults(settings: Option<&Path>) -> Value {
    let until = Instant::now() + COUNT;
    Value::Array(known(settings).into_iter().map(|vault| {
        let survey = obsidian::survey(&vault.path, || Instant::now() < until);
        let missing = !vault.path.is_dir();
        let counts = survey.ok().map(|s| (s.notes(), s.files.len() - s.notes()));
        json!({"path":vault.path,"name":base_name(&vault.path),"missing":missing,"openNow":vault.open,
            "lastOpenedAt":vault.opened.map(|at| at / 1000),"notes":counts.map(|c| c.0),"attachments":counts.map(|c| c.1)})
    }).collect())
}
/// The nearest folder that is there, for the room on its drive.
fn standing(path: &Path) -> Option<&Path> {
    path.ancestors().find(|path| path.is_dir())
}
fn scan(c: &Catalog, settings: Option<&Path>, r: &Value) -> Result<Value> {
    let path = Path::new(field(r, "path")?);
    if !path.is_absolute() || !path.is_dir() {
        return Err(refused("vault_unavailable", "Choose an existing folder."));
    }
    // Used here as it is ("Use the same folder"), it is still a vault of Obsidian and can be copied.
    let ours = fs::read(path.join(".clipperfeed/vault.json")).ok();
    if ours.as_ref().is_some_and(|data| !path.join(".obsidian").is_dir() || vault_crypto::VaultInfo::parse(data).is_ok()) {
        return Err(refused("invalid_input", "This folder is a ClipCatcher vault already. Use “Open folder as vault”."));
    }
    let survey = obsidian::survey(path, || true).map_err(|_| refused("vault_unavailable", "The folder cannot be read."))?;
    let save = r["saveIn"].as_str().filter(|path| !path.is_empty()).map(PathBuf::from)
        .or_else(|| c.list().ok().and_then(|list| list.first().and_then(|e| e.path.parent().map(Path::to_owned))))
        .or_else(|| path.parent().map(Path::to_owned)).unwrap_or_default();
    // Compared as the disk spells them: the list of vaults has Windows paths in their long form.
    let inside = match (standing(&save).map(Path::canonicalize), path.canonicalize()) {
        (Some(Ok(save)), Ok(path)) => save.starts_with(path),
        _ => save.starts_with(path),
    };
    if inside {
        return Err(refused("invalid_input", "Save the new vault outside the Obsidian vault."));
    }
    let free = standing(&save).and_then(|path| migrate::space(path).ok());
    let top: Vec<_> = survey.folders.iter().filter(|folder| !folder.contains('/')).take(4).collect();
    Ok(json!({"path":path,"name":base_name(path),"topFolders":top,"isObsidian":path.join(".obsidian").is_dir(),
        "openNow":known(settings).iter().any(|vault| vault.open && same_folder(&vault.path, path)),
        "notes":survey.notes(),"attachments":survey.files.len() - survey.notes(),"folders":survey.folders.len(),"canvases":survey.canvases(),
        "onlineOnly":survey.files.iter().filter(|file| file.online).count(),"sizeBytes":survey.bytes(),
        "saveIn":crate::services::shown_path(&save),"freeBytes":free,"fits":free.is_none_or(|free| free > survey.bytes().saturating_add(64 << 20))}))
}

fn key_for(c: &Catalog, entry: &Entry, r: &Value) -> Result<Option<Arc<Vault>>> {
    if !c.protected(entry) {
        return Ok(None);
    }
    let phrase = field(r, "passphrase").map_err(|_| refused("wrong_secret", "Type the passphrase of the new vault."))?;
    Ok(Some(Arc::new(c.authenticate(entry, &json!({"kind":"passphrase","passphrase":phrase}))?)))
}

/// The open vault can take the files of `record` now. From here until [`release`] no other work changes
/// the keys or places of its files. The turn of the session is the caller's.
fn hold(c: &Catalog, record: &mut Record, entry: &Entry) -> Result<()> {
    if c.active().as_deref() != Some(&entry.vault_id) {
        return Err(refused("vault_locked", "Open the vault first."));
    }
    if c.locked() {
        return Err(c.refusal());
    }
    if clipperfeed_core::vault::folder_read_only(&entry.path) {
        return Err(refused("vault_read_only", "This vault is read-only. Nothing can be imported into it."));
    }
    if crate::migration::running() {
        return Err(refused("vault_busy", "The files of this vault are being changed. Import when that is finished."));
    }
    crate::migration::folder_job::allow_folder(c, entry)?;
    let into = record.into.clone().unwrap_or_default();
    migrate::bring::guard(&entry.path, &into).map_err(|_| refused("folder_locked", "Unlock the folder first."))?;
    // What it is now: the vault may have been encrypted or made plain since the import was cut off.
    let dir = entry.path.join("clips").join(&into);
    record.sealed = storage::key_at(&dir).map_err(|_| refused("folder_locked", "Unlock the folder first."))?.is_some();
    if c.protected(entry) && !record.sealed {
        return Err(changed());
    }
    let mut all = into_now();
    all.retain(|(id, _)| *id != entry.vault_id);
    all.push((entry.vault_id.clone(), into));
    Ok(())
}
fn keep_record(c: &Catalog, record: &Record) -> Result<()> {
    let path = record_path(c);
    let stage = path.with_extension("new");
    fs::write(&stage, serde_json::to_vec(record).map_err(failed)?).and_then(|()| fs::rename(&stage, &path)).map_err(failed)
}
/// As [`prepare`], for a new folder of the open vault.
fn prepare_into(c: &Catalog, import: &Import, source: PathBuf, entry: Entry, into: &str) -> Result<PathBuf> {
    if !migrate::bring::valid_folder(into) {
        return Err(refused("invalid_input", "Choose another name for the folder."));
    }
    let _serial = c.privacy.wait_turn();
    if import.running() || import.work().as_ref().is_some_and(|w| w.first && w.phase != Phase::Done) {
        return Err(refused("vault_busy", "Another import is not finished yet."));
    }
    let dir = entry.path.join("clips").join(into);
    let made = !dir.exists();
    if !made && !fs::read_dir(&dir).is_ok_and(|mut files| files.next().is_none()) {
        return Err(refused("already_exists", "A folder with that name is already there, with files in it. Nothing is mixed into it, so choose another name."));
    }
    let mut record = Record { source, vault: entry.vault_id.clone(), sealed: false, into: Some(into.into()), made };
    hold(c, &mut record, &entry)?;
    let begun = migrate::bring::folder(&entry.path, &format!("clips/{into}")).map_err(failed).and_then(|()| keep_record(c, &record));
    if let Err(error) = begun {
        release(&entry.vault_id);
        return Err(error);
    }
    *import.work() = Some(fresh(record, &entry, None, Phase::Copying));
    Ok(entry.path)
}

/// The checks of a start, and its record. What comes back is where the copy goes.
fn prepare(c: &Catalog, import: &Import, r: &Value) -> Result<PathBuf> {
    let source = Path::new(field(r, "path")?);
    let source = source.is_absolute().then(|| source.canonicalize().ok()).flatten()
        .ok_or_else(|| refused("vault_unavailable", "The Obsidian vault cannot be found."))?;
    let entry = c.entry(field(r, "vaultId")?)?;
    let root = entry.path.canonicalize().map_err(failed)?;
    if root.starts_with(&source) || source.starts_with(&root) {
        return Err(refused("invalid_input", "Choose a folder outside the Obsidian vault."));
    }
    if !r["into"].is_null() {
        return prepare_into(c, import, source, entry, field(r, "into")?);
    }
    let clips = root.join("clips");
    if c.active().as_deref() == Some(&entry.vault_id) || clips.exists() && fs::read_dir(&clips).map_err(failed)?.next().is_some() {
        return Err(refused("invalid_input", "An import needs a new, empty vault."));
    }
    if import.running() || import.work().as_ref().is_some_and(|w| w.first && w.phase != Phase::Done) {
        return Err(refused("vault_busy", "Another import is not finished yet."));
    }
    let key = key_for(c, &entry, r)?;
    let record = Record { source, vault: entry.vault_id.clone(), sealed: key.is_some(), into: None, made: false };
    keep_record(c, &record)?;
    *import.work() = Some(fresh(record, &entry, key, Phase::Copying));
    Ok(entry.path)
}

/// Everything that was left out or is broken, as text.
fn report(w: &Work) -> String {
    let into = w.record.into.as_ref().map(|into| format!("Into the folder {into}\r\n")).unwrap_or_default();
    let mut text = format!("Import from Obsidian: {}\r\nFrom {}\r\n{into}\r\n{} notes and {} attachments imported{}.\r\n", w.name, w.record.source.display(),
        w.notes, w.files, if w.record.sealed { ", encrypted" } else { "" });
    if !w.missed.is_empty() {
        text += &format!("\r\nNot copied: {}\r\n", w.missed.len());
        for m in &w.missed {
            text += &format!("  {}: {}\r\n", m.path, reason_words(m.why));
        }
    }
    if !w.broken.is_empty() {
        text += &format!("\r\nLinks to notes that do not exist: {}\r\n", w.broken.len());
        for (note, link) in &w.broken {
            text += &format!("  {note}: {link}\r\n");
        }
    }
    text
}
fn reason_words(why: &str) -> &'static str {
    match why {
        "online_only" => "only online",
        "not_text" => "not UTF-8 text",
        "in_use" => "in use by another program",
        "too_large" => "too large to encrypt",
        "too_long" => "the path is too long",
        "link" => "a link to another place",
        "taken" => "a different file with this name is already there",
        "gone" => "no longer there",
        "name" => "the name cannot be read",
        "no_space" => "the disk is full",
        "stopped" => "the import was stopped",
        "changed_during" => "changed while it was copied",
        _ => "could not be read",
    }
}

fn run(app: &tauri::AppHandle, cmd: &str, r: &Value) -> Result<Value> {
    let (c, import) = (app.state::<Catalog>(), app.state::<Import>());
    let settings = settings_folder();
    match cmd {
        "obsidian_vaults" => return Ok(vaults(settings.as_deref())),
        "obsidian_scan" => return scan(&c, settings.as_deref(), r),
        "obsidian_import_state" => {}
        "obsidian_import_start" => launch(app, prepare(&c, &import, r)?, None)?,
        "obsidian_import_pause" => import.pause.store(true, Ordering::Release),
        "obsidian_import_resume" | "obsidian_import_retry" if import.running() => import.pause.store(false, Ordering::Release),
        "obsidian_import_resume" | "obsidian_import_retry" => {
            let now = import.work().as_ref().map(|w| (w.record.clone(), w.key.clone(), w.phase, w.missed.iter().map(|m| m.path.clone()).collect::<HashSet<_>>()));
            let (mut record, key, phase, missed) = now.ok_or_else(|| refused("not_found", "There is no import to go on with."))?;
            let entry = c.entry(&record.vault)?;
            if let Some(into) = &record.into {
                if !entry.path.join("clips").join(into).is_dir() {
                    return Err(refused("not_found", "The folder of the import is not there any more. Put it back, or stop the import."));
                }
                let _serial = c.privacy.wait_turn();
                hold(&c, &mut record, &entry)?;
                import.change(|w| w.record = record);
            } else {
                let key = match key {
                    None if record.sealed => key_for(&c, &entry, r)?,
                    key => key,
                };
                if record.sealed && key.is_none() {
                    return Err(changed());
                }
                import.change(|w| w.key = key);
            }
            launch(app, entry.path, (phase == Phase::Done).then_some(missed))?;
        }
        "obsidian_import_stop" => {
            import.stop.store(true, Ordering::Release);
            // One that waits for the person has no thread that would hear it.
            if !import.busy.swap(true, Ordering::AcqRel) {
                let pending = import.work().as_ref().filter(|w| w.phase == Phase::Interrupted).map(|w| (w.record.vault.clone(), !w.first));
                if let Some((vault, again)) = &pending {
                    match c.entry(vault) {
                        Ok(entry) => stopped(&c, &import, &entry.path, None, again.then(HashSet::new).as_ref()),
                        Err(_) => { forget_record(&c); *import.work() = None; }
                    }
                }
                let vault = pending.map(|(vault, _)| vault).unwrap_or_default();
                release(&vault);
                import.busy.store(false, Ordering::Release);
                refresh(app, &c, &vault);
            }
        }
        "obsidian_import_dismiss" => {
            let mut work = import.work();
            if work.as_ref().is_some_and(|w| w.phase == Phase::Done) && !import.running() {
                *work = None;
            }
        }
        "obsidian_import_report" => {
            let to = Path::new(field(r, "path")?);
            let parent = to.parent().and_then(|dir| dir.canonicalize().ok()).ok_or_else(|| refused("invalid_input", "Choose where to save the report."))?;
            if c.protected_destination(&parent)? {
                return Err(refused("invalid_input", "The report is plain text. Save it outside encrypted vaults."));
            }
            let text = import.work().as_ref().map(report).ok_or_else(|| refused("not_found", "There is no report any more."))?;
            fs::write(to, text).map_err(|_| refused("storage_failure", "The report could not be saved there."))?;
            return Ok(Value::Null);
        }
        _ => return Err(changed()),
    }
    let view = import.view();
    let _ = app.emit("obsidian-import", &view);
    Ok(view)
}

macro_rules! commands {($($cmd:ident),*) => {$(
#[tauri::command]
pub(crate) async fn $cmd(app: tauri::AppHandle, request: Value) -> Result<Value> {
    tauri::async_runtime::spawn_blocking(move || run(&app, stringify!($cmd), &request)).await.map_err(failed)?
}
)*}}
commands!(
    obsidian_vaults, obsidian_scan, obsidian_import_state, obsidian_import_start, obsidian_import_pause, obsidian_import_resume,
    obsidian_import_stop, obsidian_import_retry, obsidian_import_dismiss, obsidian_import_report
);

#[cfg(test)]
mod tests {
    use super::*;
    const PHRASE: &str = "river candle orbit velvet tunnel";

    struct Set { _tmp: tempfile::TempDir, c: Catalog, source: PathBuf, import: Import }
    fn set(sealed: bool) -> (Set, Entry) {
        let tmp = tempfile::tempdir().unwrap();
        // Not canonicalized: SQLite does not open the `\\?\` paths this gives on Windows.
        let base = tmp.path().to_owned();
        let source = base.join("Second brain");
        for (path, text) in [
            (".obsidian/app.json", &b"{}"[..]), (".trash/old.md", b"gone"),
            ("Welcome.md", b"---\ntags: [start]\n---\nSee [[Plan]] and [[Nowhere]].\n"),
            ("Work/Plan.md", b"# Plan\n![[pic.png]]\n"), ("Work/bad.md", b"\xff\xfe\x00"),
            ("Files/pic.png", b"\x89PNG"), ("Files/doc.pdf", b"%PDF"),
        ] {
            fs::create_dir_all(source.join(path).parent().unwrap()).unwrap();
            fs::write(source.join(path), text).unwrap();
        }
        fs::create_dir(source.join("Empty")).unwrap();
        fs::create_dir(base.join("app")).unwrap();
        let c = Catalog::open(&base.join("app")).unwrap();
        let mut request = json!({"name":"New","path":base.join("New")});
        if sealed { request["passphrase"] = PHRASE.into(); }
        let made = crate::catalog::vault_record(&c, "vault_create", request).unwrap();
        let entry = c.entry(made["vault"]["id"].as_str().unwrap()).unwrap();
        (Set { _tmp: tmp, c, source, import: Import::default() }, entry)
    }
    fn files(root: &Path) -> Vec<(String, Vec<u8>)> {
        let mut found: Vec<_> = obsidian::survey(root, || true).unwrap().files.into_iter()
            .map(|file| { let data = fs::read(root.join(&file.path)).unwrap(); (file.path, data) }).collect();
        found.sort();
        found
    }
    fn start(s: &Set, e: &Entry) -> Result<PathBuf> {
        prepare(&s.c, &s.import, &json!({"path":s.source,"vaultId":e.vault_id,"passphrase":PHRASE}))
    }

    #[test]
    fn a_vault_comes_over_and_the_old_one_is_as_it_was() {
        for sealed in [false, true] {
            let (s, e) = set(sealed);
            let before = files(&s.source);
            let root = start(&s, &e).unwrap();
            assert!(s.import.holds(&e.vault_id));
            round(&s.c, &s.import, &root, None, &|| ());
            let view = s.import.view();
            assert_eq!((view["phase"].as_str(), view["notes"].as_u64(), view["attachments"].as_u64()), (Some("done"), Some(2), Some(2)), "{view}");
            assert_eq!(view["missed"], json!([{"path":"Work/bad.md","reason":"not_text","note":true}]));
            assert_eq!(view["brokenLinks"], json!([{"note":"Welcome.md","link":"Nowhere"}]));
            assert_eq!(files(&s.source), before);
            assert!(!record_path(&s.c).exists() && !s.import.holds(&e.vault_id));
            let end = if sealed { ".age" } else { "" };
            let names: Vec<_> = files(&root).into_iter().map(|(path, _)| path).collect();
            assert_eq!(names, ["Files/doc.pdf", "Files/pic.png", "Welcome.md", "Work/Plan.md"].map(|path| format!("clips/{path}{end}")));
            assert!(root.join("clips/Empty").is_dir() && !root.join("clips/.trash").exists());
            let data = fs::read(root.join(format!("clips/Welcome.md{end}"))).unwrap();
            let key = s.import.work().as_ref().unwrap().key.clone();
            let text = match key { Some(key) => match key.open(&data).unwrap() { vault_crypto::Opened::Verified(text) => text.to_vec(), _ => panic!("not verified") }, None => data };
            let text = String::from_utf8(text).unwrap();
            let (head, _, body) = clipperfeed_core::Frontmatter::parse_preserving_body(&text).unwrap();
            assert_eq!((head.title.as_str(), head.tags), ("Welcome", vec!["start".to_owned()]));
            assert_eq!(body, "See [[Plan]] and [[Nowhere]].\n");
            assert!(report(s.import.work().as_ref().unwrap()).contains("Work/bad.md: not UTF-8 text"));

            // "Retry" brings the one that was missed, and nothing else.
            fs::write(s.source.join("Work/bad.md"), "good now").unwrap();
            s.import.change(|w| w.phase = Phase::Copying);
            round(&s.c, &s.import, &root, Some(["Work/bad.md".to_owned()].into()), &|| ());
            let view = s.import.view();
            assert_eq!((view["notes"].as_u64(), view["missedCount"].as_u64(), view["total"].as_u64()), (Some(3), Some(0), Some(1)));
        }
    }

    #[test]
    fn a_cut_off_import_goes_on_and_a_stopped_one_leaves_nothing() {
        for sealed in [false, true] {
            let (s, e) = set(sealed);
            let root = start(&s, &e).unwrap();
            // Cut off: one note is there, and the record.
            let survey = obsidian::survey(&s.source, || true).unwrap();
            let key = s.import.work().as_ref().unwrap().key.clone();
            let note = survey.files.iter().find(|file| file.path == "Welcome.md").unwrap();
            let record = s.import.work().as_ref().unwrap().record.clone();
            copy(&record, &root, note, key.as_deref()).unwrap();
            assert!(record_path(&s.c).exists());
            assert!(start(&s, &e).is_err());
            round(&s.c, &s.import, &root, None, &|| ());
            assert_eq!(s.import.view()["missedCount"], 1, "{}", s.import.view());

            let (s, e) = set(sealed);
            let root = start(&s, &e).unwrap();
            round(&s.c, &s.import, &root, None, &|| ());
            s.import.change(|w| { w.first = true; w.phase = Phase::Copying });
            stopped(&s.c, &s.import, &root, Some(&survey), None);
            assert!(s.import.view().is_null(), "{}", s.import.view());
            assert!(!root.exists(), "{:?}", std::process::Command::new("find").arg(&root).output());
            assert!(s.c.list().unwrap().is_empty());
            assert!(s.c.pin(&e.vault_id).unwrap().is_none());
            assert_eq!(files(&s.source).len(), 5);
        }
    }

    #[test]
    fn what_someone_else_put_there_stays_when_the_import_is_stopped() {
        let (s, e) = set(false);
        let root = start(&s, &e).unwrap();
        fs::create_dir_all(root.join("clips/Work")).unwrap();
        fs::write(root.join("clips/Work/mine.md"), "mine").unwrap();
        s.import.stop.store(true, Ordering::Release);
        round(&s.c, &s.import, &root, None, &|| ());
        assert_eq!(files(&root), [("clips/Work/mine.md".to_owned(), b"mine".to_vec())]);
        assert_eq!(s.c.list().unwrap().len(), 1);
    }

    /// The vault is the open one, with a note of the person in it.
    fn opened(sealed: bool) -> (Set, Entry, Option<Arc<Vault>>) {
        let (s, e) = set(sealed);
        let key = key_for(&s.c, &e, &json!({"passphrase":PHRASE})).unwrap();
        *s.c.active.lock().unwrap() = Some(e.vault_id.clone());
        s.c.privacy.locked.store(false, Ordering::Release);
        unlock(&s, &e, key.clone());
        migrate::bring::bring(&e.path, "clips/Research/mine.md", b"mine", None, key.as_deref(), Uuid::new_v4()).unwrap();
        fs::write(s.source.join("Work/Own.md"), "---\nid: 7b0c5c3e-4f0e-4d59-9c5a-2f6a4f0f1a11\n---\nOwn\n").unwrap();
        (s, e, key)
    }
    fn unlock(s: &Set, e: &Entry, key: Option<Arc<Vault>>) {
        if s.c.protected(e) {
            storage::bind(&e.path, &s.c.base.join("vaults").join(&e.vault_id).join("vault.db"), key);
        }
    }
    fn into(s: &Set, e: &Entry, folder: &str) -> Result<PathBuf> {
        prepare(&s.c, &s.import, &json!({"path":s.source,"vaultId":e.vault_id,"into":folder}))
    }
    const DEST: &str = "Research/Second brain";
    fn clip_names(e: &Entry) -> Vec<String> {
        files(&e.path).into_iter().map(|(path, _)| path.trim_end_matches(".age").to_owned()).filter(|path| path.starts_with("clips/")).collect()
    }

    #[test]
    fn a_vault_comes_into_a_folder_of_the_open_one_with_its_folders() {
        for sealed in [false, true] {
            let (s, e, key) = opened(sealed);
            let before = files(&s.source);
            let root = into(&s, &e, DEST).unwrap();
            // In use meanwhile, but its files stay where they are and keep their keys.
            assert!(!s.import.holds(&e.vault_id));
            for path in ["Research", "research/second brain", "Research/Second brain/Work"] {
                assert!(s.import.guard_move(&e.vault_id, path).is_err(), "{path}");
            }
            s.import.guard_move(&e.vault_id, "Research/Second").unwrap();
            s.import.guard_move("other", "Research").unwrap();
            assert_eq!(filling(&e.vault_id).as_deref(), Some(DEST));
            assert!(crate::migration::folder_job::allow_folder(&s.c, &e).is_err());
            round(&s.c, &s.import, &root, None, &|| ());
            release(&e.vault_id);
            let view = s.import.view();
            assert_eq!((&view["phase"], &view["notes"], &view["attachments"], &view["missedCount"]), (&json!("done"), &json!(3), &json!(2), &json!(1)), "{view}");
            assert_eq!((&view["name"], &view["into"], &view["encrypted"], &view["needsPassphrase"]), (&json!("Second brain"), &json!(DEST), &json!(sealed), &json!(false)));
            assert_eq!(files(&s.source), before);
            assert_eq!(clip_names(&e), ["Research/Second brain/Files/doc.pdf", "Research/Second brain/Files/pic.png", "Research/Second brain/Welcome.md",
                "Research/Second brain/Work/Own.md", "Research/Second brain/Work/Plan.md", "Research/mine.md"].map(|path| format!("clips/{path}")));
            assert!(e.path.join("clips").join(DEST).join("Empty").is_dir());
            let end = if sealed { ".age" } else { "" };
            let data = fs::read(e.path.join(format!("clips/{DEST}/Work/Own.md{end}"))).unwrap();
            assert_eq!(data.starts_with(b"---"), !sealed);
            let text = match key { Some(key) => match key.open(&data).unwrap() { vault_crypto::Opened::Verified(text) => text.to_vec(), _ => panic!("not verified") }, None => data };
            let text = String::from_utf8(text).unwrap();
            assert!(text.contains("obsidian_id: 7b0c5c3e") && !text.contains("\nid: 7b0c5c3e"), "{text}");
            s.import.guard_move(&e.vault_id, "Research").unwrap();
            crate::migration::folder_job::allow_folder(&s.c, &e).unwrap();
            assert!(report(s.import.work().as_ref().unwrap()).contains(DEST));
            assert_eq!(json!(into(&s, &e, DEST).unwrap_err())["code"], "already_exists");
        }
    }

    #[test]
    fn a_locked_vault_gets_nothing_and_the_import_goes_on_later() {
        let (s, e, key) = opened(true);
        let root = into(&s, &e, DEST).unwrap();
        unlock(&s, &e, None);
        round(&s.c, &s.import, &root, None, &|| ());
        assert_eq!((&s.import.view()["phase"], &s.import.view()["problem"]), (&json!("interrupted"), &json!("not_open")));
        assert_eq!(clip_names(&e), ["clips/Research/mine.md"]);
        unlock(&s, &e, key);
        *s.c.active.lock().unwrap() = None;
        round(&s.c, &s.import, &root, None, &|| ());
        assert_eq!(s.import.view()["problem"], "not_open");
        *s.c.active.lock().unwrap() = Some(e.vault_id.clone());
        // The record of an import that was cut off is enough to go on.
        release(&e.vault_id);
        let mut record: Record = serde_json::from_slice(&fs::read(record_path(&s.c)).unwrap()).unwrap();
        hold(&s.c, &mut record, &e).unwrap();
        *s.import.work() = Some(fresh(record, &e, None, Phase::Copying));
        round(&s.c, &s.import, &root, None, &|| ());
        assert_eq!((&s.import.view()["phase"], clip_names(&e).len()), (&json!("done"), 6));
        assert!(files(&e.path).iter().all(|(path, _)| !path.starts_with("clips/") || path.ends_with(".age")));
        // The folder that is gone is not made again.
        fs::remove_dir_all(e.path.join("clips").join(DEST)).unwrap();
        s.import.change(|w| w.first = true);
        round(&s.c, &s.import, &root, None, &|| ());
        assert_eq!(s.import.view()["problem"], "folder_gone");
        release(&e.vault_id);
    }

    #[test]
    fn a_stop_takes_back_only_what_the_import_brought() {
        for sealed in [false, true] {
            let (s, e, _) = opened(sealed);
            let root = into(&s, &e, DEST).unwrap();
            round(&s.c, &s.import, &root, None, &|| ());
            let end = if sealed { ".age" } else { "" };
            fs::write(e.path.join(format!("clips/{DEST}/Work/Plan.md{end}")), "changed by me").unwrap();
            fs::write(e.path.join(format!("clips/{DEST}/Files/new.md{end}")), "new").unwrap();
            s.import.change(|w| { w.first = true; w.phase = Phase::Copying });
            // Without the old vault nothing is removed; the second stop ends it.
            let away = s.source.with_file_name("away");
            fs::rename(&s.source, &away).unwrap();
            stopped(&s.c, &s.import, &root, None, None);
            assert_eq!((s.import.view()["problem"].as_str(), clip_names(&e).len()), (Some("kept"), 7));
            fs::rename(&away, &s.source).unwrap();
            stopped(&s.c, &s.import, &root, None, None);
            assert!(s.import.view().is_null() && !record_path(&s.c).exists());
            assert_eq!(clip_names(&e), ["Research/Second brain/Files/new.md", "Research/Second brain/Work/Plan.md", "Research/mine.md"].map(|path| format!("clips/{path}")));
            assert_eq!(s.c.list().unwrap().len(), 1);
            release(&e.vault_id);

            // Nothing of it was touched: the folder goes too, and the one above it stays.
            let root = into(&s, &e, "Research/Again").unwrap();
            round(&s.c, &s.import, &root, None, &|| ());
            s.import.change(|w| { w.first = true; w.phase = Phase::Copying });
            stopped(&s.c, &s.import, &root, None, None);
            assert!(!e.path.join("clips/Research/Again").exists() && e.path.join("clips/Research").is_dir());
            release(&e.vault_id);
        }
    }

    #[test]
    fn a_folder_that_cannot_take_an_import_is_refused() {
        let (s, e, _) = opened(false);
        let ask = |folder: &str| into(&s, &e, folder).map(|_| ()).map_err(|e| json!(e)["code"].as_str().unwrap().to_owned()).unwrap_err();
        for name in ["", "../out", "A/.hidden", "CON", "a?"] {
            assert_eq!(ask(name), "invalid_input", "{name}");
        }
        assert_eq!(ask("Research"), "already_exists");
        s.c.privacy.locked.store(true, Ordering::Release);
        assert_eq!(ask(DEST), "vault_locked");
        s.c.privacy.locked.store(false, Ordering::Release);
        *s.c.active.lock().unwrap() = None;
        assert_eq!(ask(DEST), "vault_locked");
        assert!(!record_path(&s.c).exists() && s.import.view().is_null() && filling(&e.vault_id).is_none());
        assert!(!e.path.join("clips").join(DEST).exists());
    }

    #[test]
    fn a_start_is_refused_where_it_could_do_harm() {
        let (s, e) = set(true);
        let ask = |path: &Path, phrase: &str| prepare(&s.c, &s.import, &json!({"path":path,"vaultId":e.vault_id,"passphrase":phrase})).map(|_| ()).map_err(|e| json!(e)["code"].as_str().unwrap().to_owned()).unwrap_err();
        assert_eq!(ask(&e.path.join("none"), PHRASE), "vault_unavailable");
        assert_eq!(ask(e.path.parent().unwrap(), PHRASE), "invalid_input");
        assert_eq!(ask(&s.source, "five other words that fail"), "wrong_secret");
        assert!(!record_path(&s.c).exists() && s.import.view().is_null());
        fs::create_dir_all(e.path.join("clips")).unwrap();
        fs::write(e.path.join("clips/a.md"), "a").unwrap();
        assert_eq!(ask(&s.source, PHRASE), "invalid_input");
    }

    #[test]
    fn the_vaults_of_obsidian_are_listed_and_looked_at() {
        let (s, _) = set(false);
        let settings = s.source.parent().unwrap().join("obsidian");
        fs::create_dir(&settings).unwrap();
        assert_eq!(vaults(Some(&settings)), json!([]));
        fs::write(settings.join("obsidian.json"), json!({"vaults":{"a":{"path":s.source,"ts":1700000000000i64,"open":true},"b":{"path":s.source.join("none"),"ts":1}}}).to_string()).unwrap();
        let list = vaults(Some(&settings));
        assert_eq!((&list[0]["name"], &list[0]["notes"], &list[0]["attachments"], &list[0]["openNow"], &list[0]["lastOpenedAt"]),
            (&json!("Second brain"), &json!(3), &json!(2), &json!(false), &json!(1700000000)));
        assert_eq!((&list[1]["missing"], &list[1]["notes"]), (&json!(true), &Value::Null));
        fs::write(settings.join("lockfile"), "").unwrap();
        let found = scan(&s.c, Some(&settings), &json!({"path":s.source})).unwrap();
        assert_eq!((&found["openNow"], &found["isObsidian"], &found["folders"], &found["canvases"], &found["fits"]), (&json!(true), &json!(true), &json!(3), &json!(0), &json!(true)));
        assert_eq!(found["topFolders"], json!(["Empty", "Files", "Work"]));
        assert!(scan(&s.c, None, &json!({"path":s.source.parent().unwrap().join("New")})).is_err());
        // The folder of the first vault is proposed, written as people write it.
        assert!(!found["saveIn"].as_str().unwrap().starts_with(r"\\?\"), "{found}");
        for inside in [s.source.clone(), s.source.canonicalize().unwrap().join("Work")] {
            assert!(scan(&s.c, None, &json!({"path":s.source,"saveIn":inside})).is_err());
        }
    }
}
