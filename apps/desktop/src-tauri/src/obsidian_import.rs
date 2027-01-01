//! "Import from Obsidian": copies a vault of Obsidian into a new vault of this app. The source is only
//! read. The new vault is made first with `vault_create`, and with it its passphrase and recovery
//! key; the copy is sealed before it is written, so nothing of an encrypted vault is ever plain in it.
//!
//! The work outlives the window and, through a small record in the app folder, a restart. What was
//! copied is recognised when it goes on: every clip gets an id made from the vault and its path.
//! Until the first round is over, the new vault cannot be opened, so "Stop import" can take away
//! what was copied without touching anything of the person.
use crate::{
    catalog::{changed, directory, failed, field, Catalog, Entry},
    services::ClipError,
};
use clipperfeed_core::{migrate, obsidian};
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
    /// The vault is not complete: it is neither opened nor taken off the list.
    pub(crate) fn holds(&self, vault: &str) -> bool {
        self.work().as_ref().is_some_and(|w| w.record.vault == vault && (w.first && w.phase != Phase::Done || self.running()))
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
            json!({"phase":phase,"vaultId":w.record.vault,"name":w.name,"encrypted":w.record.sealed,"again":!w.first,
                "done":w.done,"total":w.total,"notes":w.notes,"attachments":w.files,
                "missed":missed,"missedCount":w.missed.len(),"brokenLinks":broken,"brokenCount":w.broken.len(),
                "problem":w.problem,"needsPassphrase":w.record.sealed && w.key.is_none()})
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
/// Where a file of the old vault goes. Folders keep their names and nesting below the clips.
fn place(path: &str) -> String {
    format!("clips/{path}")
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

/// Copy one file. For a note, what its links name.
fn copy(source: &Path, root: &Path, vault: &str, file: &obsidian::File, key: Option<&Vault>) -> std::result::Result<Vec<String>, &'static str> {
    if file.online {
        return Err("online_only");
    }
    let from = source.join(&file.path);
    let (to, token) = (place(&file.path), hashed(vault, "stage", &file.path));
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
    let clip = obsidian::clip(text, name, &date, &hashed(vault, "clip", &file.path).to_string());
    migrate::bring::bring(root, &to, clip.as_bytes(), modified, key, token).map_err(why)?;
    Ok(obsidian::links(text).into_iter().collect())
}

/// The work of one round, on its own thread. `only`: the files of an earlier round to try again.
fn round(c: &Catalog, import: &Import, root: &Path, only: Option<HashSet<String>>, tell: &dyn Fn()) {
    let Some((record, key)) = import.work().as_ref().map(|w| (w.record.clone(), w.key.clone())) else { return };
    let survey = match obsidian::survey(&record.source, || import.goes(tell)) {
        Ok(survey) => survey,
        Err(_) if import.stop.load(Ordering::Acquire) => return stopped(c, import, root, None, only.is_some()),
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
    if only.is_none() {
        for folder in &survey.folders {
            if let Err(error) = migrate::bring::folder(root, &place(folder)) {
                let why = migrate::reason(error.as_ref());
                import.change(|w| w.missed.push(Missed { path: folder.clone(), why, note: false }));
            }
        }
    }
    let mut said = Instant::now();
    for file in files {
        if !import.goes(tell) {
            return stopped(c, import, root, Some(&survey), only.is_some());
        }
        let found = copy(&record.source, root, &record.vault, file, key.as_deref());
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
fn stopped(c: &Catalog, import: &Import, root: &Path, survey: Option<&obsidian::Survey>, again: bool) {
    if again {
        // The files that were not reached are still missed.
        let named: HashSet<String> = import.work().as_ref().map(|w| w.missed.iter().map(|m| m.path.clone()).collect()).unwrap_or_default();
        let rest: Vec<_> = survey.map(|s| &s.files[..]).unwrap_or_default().iter()
            .filter(|file| !named.contains(&file.path) && !root.join(place(&file.path)).exists() && !root.join(place(&file.path) + ".age").exists()).collect();
        return import.change(|w| {
            w.missed.extend(rest.into_iter().map(|file| Missed { path: file.path.clone(), why: "stopped", note: file.note }));
            w.phase = Phase::Done;
        });
    }
    import.change(|w| w.phase = Phase::Stopping);
    let Some(record) = import.work().as_ref().map(|w| w.record.clone()) else { return };
    match take_away(c, &record, root, survey) {
        Ok(()) => {
            forget_record(c);
            *import.work() = None;
        }
        Err(_) => import.change(|w| {
            w.phase = Phase::Interrupted;
            w.problem = Some("not_removed");
        }),
    }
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
        migrate::bring::take_back(root, &place(&file.path), record.sealed, hashed(&record.vault, "stage", &file.path)).map_err(failed)?;
    }
    for folder in survey.folders.iter().rev() {
        // Refused by the system when something is in it.
        let _ = fs::remove_dir(root.join(place(folder)));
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
    let started = std::thread::Builder::new().name("obsidian-import".into()).spawn(move || {
        let (c, import) = (handle.state::<Catalog>(), handle.state::<Import>());
        let tell = || { let _ = handle.emit("obsidian-import", import.view()); };
        round(&c, &import, &root, only, &tell);
        import.busy.store(false, Ordering::Release);
        tell();
        if let Ok(vaults) = crate::catalog::summaries(&c) {
            let _ = handle.emit("vaults-changed", json!({"vaults":vaults}));
        }
        // A retry can bring notes into the vault that is open.
        let open = import.work().as_ref().is_some_and(|w| c.active().as_deref() == Some(&w.record.vault));
        if open {
            if let Ok(state) = handle.state::<crate::AppStateHandle>().clone_state() {
                state.library.vault_changed();
                crate::library::documents::hub::changed(&handle, &["clips", "folders", "tags"]);
            }
        }
    });
    if started.is_err() {
        import.busy.store(false, Ordering::Release);
        import.change(|w| w.phase = Phase::Interrupted);
        return Err(failed("thread"));
    }
    Ok(())
}

/// At the start of the app: an import that was cut off goes on. An encrypted one waits for its passphrase.
pub(crate) fn resume(app: &tauri::AppHandle) {
    let c = app.state::<Catalog>();
    let Some(record) = fs::read(record_path(&c)).ok().and_then(|data| serde_json::from_slice::<Record>(&data).ok()) else { return };
    let Ok(entry) = c.entry(&record.vault) else { return forget_record(&c) };
    let sealed = record.sealed;
    *app.state::<Import>().work() = Some(fresh(record, &entry, None, Phase::Interrupted));
    if !sealed {
        let _ = launch(app, entry.path, None);
    }
}
fn fresh(record: Record, entry: &Entry, key: Option<Arc<Vault>>, phase: Phase) -> Work {
    Work { record, name: entry.name.clone(), phase, first: true, done: 0, total: 0, notes: 0, files: 0, missed: vec![], broken: vec![], problem: None, key, ended: None }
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
    Ok(json!({"path":path,"name":base_name(path),"isObsidian":path.join(".obsidian").is_dir(),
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
    let clips = root.join("clips");
    if c.active().as_deref() == Some(&entry.vault_id) || clips.exists() && fs::read_dir(&clips).map_err(failed)?.next().is_some() {
        return Err(refused("invalid_input", "An import needs a new, empty vault."));
    }
    if import.running() || import.work().as_ref().is_some_and(|w| w.first && w.phase != Phase::Done) {
        return Err(refused("vault_busy", "Another import is not finished yet."));
    }
    let key = key_for(c, &entry, r)?;
    let record = Record { source, vault: entry.vault_id.clone(), sealed: key.is_some() };
    let path = record_path(c);
    let stage = path.with_extension("new");
    fs::write(&stage, serde_json::to_vec(&record).map_err(failed)?).and_then(|()| fs::rename(&stage, &path)).map_err(failed)?;
    *import.work() = Some(fresh(record, &entry, key, Phase::Copying));
    Ok(entry.path)
}

/// Everything that was left out or is broken, as text.
fn report(w: &Work) -> String {
    let mut text = format!("Import from Obsidian: {}\r\nFrom {}\r\n\r\n{} notes and {} attachments imported{}.\r\n", w.name, w.record.source.display(),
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
            let (record, key, phase, missed) = now.ok_or_else(|| refused("not_found", "There is no import to go on with."))?;
            let entry = c.entry(&record.vault)?;
            let key = match key {
                None if record.sealed => key_for(&c, &entry, r)?,
                key => key,
            };
            if record.sealed && key.is_none() {
                return Err(changed());
            }
            import.change(|w| w.key = key);
            launch(app, entry.path, (phase == Phase::Done).then_some(missed))?;
        }
        "obsidian_import_stop" => {
            import.stop.store(true, Ordering::Release);
            // One that waits for the person has no thread that would hear it.
            if !import.busy.swap(true, Ordering::AcqRel) {
                let pending = import.work().as_ref().filter(|w| w.phase == Phase::Interrupted).map(|w| (w.record.vault.clone(), !w.first));
                if let Some((vault, again)) = pending {
                    match c.entry(&vault) {
                        Ok(entry) => stopped(&c, &import, &entry.path, None, again),
                        Err(_) => { forget_record(&c); *import.work() = None; }
                    }
                }
                import.busy.store(false, Ordering::Release);
                let _ = app.emit("vaults-changed", json!({"vaults":crate::catalog::summaries(&c)?}));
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
            copy(&s.source, &root, &e.vault_id, note, key.as_deref()).unwrap();
            assert!(record_path(&s.c).exists());
            assert!(start(&s, &e).is_err());
            round(&s.c, &s.import, &root, None, &|| ());
            assert_eq!(s.import.view()["missedCount"], 1, "{}", s.import.view());

            let (s, e) = set(sealed);
            let root = start(&s, &e).unwrap();
            round(&s.c, &s.import, &root, None, &|| ());
            s.import.change(|w| { w.first = true; w.phase = Phase::Copying });
            stopped(&s.c, &s.import, &root, Some(&survey), false);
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
        assert!(scan(&s.c, None, &json!({"path":s.source.parent().unwrap().join("New")})).is_err());
        // The folder of the first vault is proposed, written as people write it.
        assert!(!found["saveIn"].as_str().unwrap().starts_with(r"\\?\"), "{found}");
        for inside in [s.source.clone(), s.source.canonicalize().unwrap().join("Work")] {
            assert!(scan(&s.c, None, &json!({"path":s.source,"saveIn":inside})).is_err());
        }
    }
}
