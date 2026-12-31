//! Save as PDF: runs a plugin's folder action as a job, prints the document it
//! makes and saves the file where the user chose.
//!
//! One PDF is made at a time, on its own thread, so it goes on while the user
//! reads. Logs and events of this module never carry article text.

pub mod commands;
mod desk;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use clipperfeed_core::{VaultService, CLIPS_DIR};
use clipperfeed_pdf_output::print::{print, remove_folder, PrintError, PrintJob, PRINT_TIMEOUT};
use clipperfeed_pdf_output::sanitize::{page, without_links};
use clipperfeed_pdf_output::save;
use clipperfeed_plugin_host::{HostError, JobGrant, PluginRuntime, RuntimeError};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};

use crate::library::{within, ClipRow};
use crate::services::{self, ClipError};
use crate::AppState;
use desk::{lock, Desk, PicturePlace};

type Reply<T> = Result<T, ClipError>;

const MAX_CLIPS: usize = 2000;
const MAX_TITLE: usize = 200;
/// The app is built with the hash of the plugin it comes with.
#[cfg(any(windows, test))]
pub(crate) const BUNDLED_HASH: &str = include_str!("../../../../../plugins/clip-to-pdf/dist/bundle.sha256");
#[cfg(windows)]
const BUNDLED_FOLDER: &str = "plugins/clip-to-pdf";

/// How the document looks. Remembered for next time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfLook {
    pub paper: Paper,
    pub cover: bool,
    pub contents: bool,
    pub pictures: bool,
    pub source_address: bool,
    pub new_page: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Paper {
    A4,
    Letter,
}

impl Default for PdfLook {
    fn default() -> Self {
        Self { paper: Paper::A4, cover: true, contents: true, pictures: true, source_address: true, new_page: true }
    }
}

/// What the user wants in the PDF: a folder, or the clips they selected.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "kind")]
pub enum PdfSource {
    /// Path under Clips. Empty means all clips.
    Folder { path: String },
    Clips { ids: Vec<String> },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfClip {
    id: String,
    title: String,
    /// Path under Clips.
    folder: String,
    date: String,
    site: String,
    rtl: bool,
    /// In a folder inside the chosen one.
    nested: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfPrepared {
    title: String,
    /// Where the clips come from, as shown on the cover. Empty for a selection.
    from: String,
    file_name: String,
    save_folder: String,
    /// Newest first.
    clips: Vec<PdfClip>,
    look: PdfLook,
}

/// The document the user asked for.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PdfDocument {
    pub plugin_id: String,
    pub command: String,
    pub title: String,
    #[serde(default)]
    pub from: String,
    /// In the order of the document.
    pub clip_ids: Vec<String>,
    pub look: PdfLook,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfPreview {
    style: String,
    cover: String,
    contents: String,
    clip: String,
}

/// What to do when the file is already there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Existing {
    Ask,
    KeepBoth,
    Replace,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PdfOrder {
    pub document: PdfDocument,
    pub folder: String,
    pub file_name: String,
    pub existing: Existing,
    /// With `Replace`: the `replace_token` of the answer that asked. It names
    /// the file the user saw; any other file under the name is kept.
    #[serde(default)]
    pub replace_token: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum PdfStarted {
    Started { job: PdfJob },
    /// Nothing was started: a file with this name exists.
    #[serde(rename_all = "camelCase")]
    FileExists { file_name: String, free_name: String, replace_token: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PdfPhase {
    /// Reading clips.
    Reading,
    /// Printing and saving.
    Saving,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedClip {
    id: String,
    title: String,
    reason: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfJob {
    started_at: i64,
    id: String,
    phase: PdfPhase,
    /// Clips read so far, and all clips.
    done: usize,
    total: usize,
    /// The clip that is being read.
    clip_title: String,
    file_name: String,
    folder: String,
    /// Clips in the finished file.
    clips: usize,
    pages: u32,
    bytes: u64,
    skipped: Vec<SkippedClip>,
    /// Pictures that are not in the vault. Their description is shown instead.
    missing_pictures: usize,
    error: Option<String>,
}

impl PdfJob {
    pub(crate) fn running(&self) -> bool {
        matches!(self.phase, PdfPhase::Reading | PdfPhase::Saving)
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    folder: Option<PathBuf>,
    look: PdfLook,
    /// The folder in which a PDF is being replaced. Still here at the next
    /// start: the app was killed meanwhile, and the replace is ended there.
    #[serde(skip_serializing_if = "Option::is_none")]
    replacing: Option<PathBuf>,
}

#[derive(Clone, PartialEq)]
struct FileIdentity {
    file: (u64, u64),
    created: std::time::SystemTime,
    modified: std::time::SystemTime,
    len: u64,
}

impl FileIdentity {
    /// Of an open file, so it can't be another one a moment later.
    fn of(handle: &std::fs::File) -> Option<Self> {
        let meta = handle.metadata().ok()?;
        if !meta.is_file() { return None; }
        #[cfg(windows)]
        let file = {
            let info = winapi_util::file::information(handle).ok()?;
            (info.volume_serial_number(), info.file_index())
        };
        #[cfg(unix)]
        let file = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        Some(FileIdentity { file, created: meta.created().ok()?, modified: meta.modified().ok()?, len: meta.len() })
    }

    /// For the window to hand back with Replace. It says nothing about the content.
    fn token(&self) -> String {
        let nanos = |time: std::time::SystemTime| time.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        format!("{:x}-{:x}-{:x}-{:x}-{:x}", self.file.0, self.file.1, nanos(self.created), nanos(self.modified), self.len)
    }

    fn is(&self, token: &str) -> bool {
        self.token() == token
    }
}

fn identity(path: &Path) -> Option<FileIdentity> {
    if !std::fs::symlink_metadata(path).ok()?.is_file() { return None; }
    // Closed again at once: an open file can't be replaced on Windows.
    FileIdentity::of(&std::fs::File::open(path).ok()?)
}

/// Everything a job needs, kept so it can be made again.
#[derive(Clone)]
struct Plan {
    document: PdfDocument,
    folder: PathBuf,
    target: PathBuf,
    replace: Option<FileIdentity>,
}

struct Record {
    job: PdfJob,
    plan: Plan,
    rows: Vec<Arc<ClipRow>>,
    cancel: Arc<AtomicBool>,
    /// Keep the published file identity for retries.
    saved: Option<(PathBuf, Option<FileIdentity>)>,
}

type Notify = Box<dyn Fn(&PdfJob) + Send + Sync>;

struct Inner {
    runtime: Arc<PluginRuntime>,
    vault: Arc<Mutex<VaultService>>,
    work: PathBuf,
    settings_file: PathBuf,
    settings: Mutex<Settings>,
    picked: Mutex<Option<PathBuf>>,
    /// Clips the options screen shows, so a preview needn't scan the vault.
    shown: Mutex<HashMap<String, Arc<ClipRow>>>,
    record: Mutex<Option<Record>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    notify: Notify,
    protected: Box<dyn Fn(&Path) -> Reply<bool> + Send + Sync>,
}

#[derive(Clone)]
pub struct PdfJobs(Arc<Inner>);

/// Install the bundled plugin and get ready to make PDFs. Called before the
/// runtime loads plugins. A problem here never keeps the app from starting.
pub fn setup(app: &tauri::AppHandle, data_dir: &Path, runtime: &Arc<PluginRuntime>) {
    #[cfg(windows)]
    if let Err(error) = install_bundled(app, runtime) {
        eprintln!("[pdf] the bundled plugin could not be installed: {error}");
    }
    let Ok(state) = app.state::<crate::AppStateHandle>().clone_state() else { return };
    let window = app.clone();
    // The session: the window hears of its PDFs also after a protected folder was locked.
    let epoch = app.state::<crate::catalog::Catalog>().session_epoch();
    let notify: Notify = Box::new(move |job| {
        let c = window.state::<crate::catalog::Catalog>();
        if c.locked() || c.session_epoch() != epoch { return; }
        let value = crate::library::documents::hub::output::pdf_job_value(serde_json::json!(job), &window.state::<crate::catalog::Catalog>());
        let _ = window.emit("job-changed", serde_json::json!({"job":value}));
    });
    let handle = app.clone();
    let jobs = PdfJobs::new(data_dir, Arc::clone(runtime), state.vault, notify,
        move |path| handle.state::<crate::catalog::Catalog>().protected_destination(path));
    app.state::<crate::session::Slot<PdfJobs>>().set(jobs);
}

#[cfg(windows)]
fn install_bundled(app: &tauri::AppHandle, runtime: &PluginRuntime) -> Result<(), String> {
    let folder = app
        .path()
        .resolve(BUNDLED_FOLDER, tauri::path::BaseDirectory::Resource)
        .map_err(|e| e.to_string())?;
    runtime.store().sync_bundled(&folder, BUNDLED_HASH.trim()).map(|_| ()).map_err(|e| e.to_string())
}

fn refused(message: &str) -> ClipError {
    ClipError::new("invalid_input", message)
}

fn file_problem(error: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match error.kind() {
        PermissionDenied => "ClipCatcher can’t write here. Choose another folder, or close the file if it is open.",
        StorageFull => "The disk is full.",
        NotFound | NotADirectory => "The folder is not there any more. Choose another one.",
        InvalidInput => "The folder’s path is too long. Choose another folder.",
        // Windows: another program has the file open.
        _ if matches!(error.raw_os_error(), Some(32 | 33)) => "The file is open in another program. Close it and try again.",
        _ => "ClipCatcher could not write the file. Choose another folder and try again.",
    }
    .into()
}

/// Where PDFs of an encrypted vault go: a folder beside the vault. It is named after the product,
/// so one made under the earlier name, ClipperFeed, stays in use and the files stay together.
fn exports_beside(parent: &Path) -> PathBuf {
    let (now, earlier) = (parent.join("ClipCatcher Exports"), parent.join("ClipperFeed Exports"));
    if earlier.is_dir() && !now.is_dir() { earlier } else { now }
}

fn date_of(row: &ClipRow) -> String {
    row.saved_at.as_deref().and_then(|date| date.get(..10)).unwrap_or_default().to_owned()
}

fn folder_of(row: &ClipRow) -> &str {
    row.folder.as_deref().unwrap_or_default()
}

impl PdfJobs {
    pub(crate) fn new(
        data_dir: &Path, runtime: Arc<PluginRuntime>, vault: Arc<Mutex<VaultService>>, notify: Notify,
        protected: impl Fn(&Path) -> Reply<bool> + Send + Sync + 'static,
    ) -> Self {
        let work = data_dir.join("pdf-work");
        // What a crash left behind. Listed now, so a new job's folder is safe.
        let leftover: Vec<_> = std::fs::read_dir(&work).into_iter().flatten().flatten().collect();
        std::thread::spawn(move || {
            for entry in leftover {
                remove_folder(&entry.path(), Duration::from_secs(5));
            }
        });
        let settings_file = data_dir.join("pdf.json");
        let settings: Settings = crate::read_json(&settings_file).unwrap_or_default();
        let interrupted = settings.replacing.clone();
        let jobs = Self(Arc::new(Inner {
            runtime,
            vault,
            work,
            settings_file,
            settings: Mutex::new(settings),
            picked: Mutex::new(None),
            shown: Default::default(),
            record: Default::default(),
            worker: Default::default(),
            notify,
            protected: Box::new(protected),
        }));
        // Killed while a PDF was being replaced: the old file gets its name
        // back, or goes if the new one got there.
        if let Some(folder) = interrupted {
            save::recover(&folder);
            jobs.replacing(None);
        }
        jobs
    }

    /// Note, before a replace and after it, where it happens.
    fn replacing(&self, folder: Option<&Path>) {
        let mut settings = lock(&self.0.settings);
        settings.replacing = folder.map(Path::to_owned);
        let _ = crate::update_json(&self.0.settings_file, |saved: &mut Settings| {
            saved.replacing = settings.replacing.clone();
        });
    }

    // Only this session may use the directory returned by the PDF chooser.
    pub(crate) fn picked_folder(&self, folder: PathBuf) {
        *lock(&self.0.picked) = Some(folder);
    }

    /// `Exports` in the vault, or `ClipCatcher Exports` beside an encrypted one, until the user
    /// chooses another folder.
    pub(crate) fn save_folder(&self) -> Reply<PathBuf> {
        if let Some(folder) = lock(&self.0.settings).folder.clone().filter(|folder| folder.is_dir()) {
            return Ok(folder);
        }
        let vault = lock(&self.0.vault);
        let root=services::vault_root(&vault)?;
        if clipperfeed_core::storage::vault_encrypted(root){
            return root.parent().map(|p| exports_beside(&PathBuf::from(services::shown_path(p)))).ok_or_else(||refused("Choose a folder outside the vault."));
        }
        Ok(PathBuf::from(services::shown_path(root)).join("Exports"))
    }

    pub(crate) fn remember(&self, change: impl FnOnce(&mut PathBuf, &mut PdfLook)) {
        let mut settings = lock(&self.0.settings);
        let mut folder = settings.folder.clone().unwrap_or_default();
        change(&mut folder, &mut settings.look);
        settings.folder = (!folder.as_os_str().is_empty()).then_some(folder);
        let _ = crate::update_json(&self.0.settings_file, |saved: &mut Settings| {
            saved.folder = settings.folder.clone();
            saved.look = settings.look.clone();
        });
    }

    pub(crate) fn prepare(&self, state: &AppState, source: &PdfSource) -> Reply<PdfPrepared> {
        let guard = lock(&state.vault);
        let rows = state.library.rows(&guard)?;
        let (chosen, title, from, top): (Vec<_>, String, String, &str) = match source {
            PdfSource::Folder { path } => {
                let chosen = rows.iter()
                    .filter(|row| row.folder.as_deref().is_some_and(|folder| within(folder, path)))
                    .collect();
                let shown = if path.is_empty() { CLIPS_DIR.to_owned() } else { path.replace('/', " / ") };
                let name = path.rsplit('/').next().filter(|name| !name.is_empty()).unwrap_or("Clips");
                (chosen, name.to_owned(), shown, path)
            }
            PdfSource::Clips { ids } => {
                let ids: HashSet<&str> = ids.iter().map(String::as_str).collect();
                let chosen: Vec<_> = rows.iter().filter(|row| ids.contains(row.id.as_str())).collect();
                let title = match chosen.as_slice() {
                    [one] => one.title.clone(),
                    _ => "Selected clips".into(),
                };
                (chosen, title, String::new(), "")
            }
        };
        if chosen.is_empty() {
            return Err(ClipError::new("nothing_chosen", "There are no clips here."));
        }
        if chosen.len() > MAX_CLIPS {
            return Err(refused("One PDF can hold 2,000 clips. Choose a smaller folder."));
        }
        let selection = matches!(source, PdfSource::Clips { .. });
        *lock(&self.0.shown) = chosen.iter().map(|row| (row.id.clone(), Arc::clone(row))).collect();
        drop(guard);
        let title: String = title.chars().take(MAX_TITLE).collect();
        Ok(PdfPrepared {
            file_name: save::file_name(&title),
            title,
            from,
            save_folder: self.save_folder()?.display().to_string(),
            clips: chosen.into_iter().map(|row| PdfClip {
                id: row.id.clone(),
                title: row.title.clone(),
                folder: folder_of(row).to_owned(),
                date: date_of(row),
                site: url::Url::parse(&row.url).ok()
                    .and_then(|url| url.host_str().map(|host| host.trim_start_matches("www.").to_owned()))
                    .unwrap_or_default(),
                rtl: row.rtl,
                nested: !selection && folder_of(row) != top,
            }).collect(),
            look: lock(&self.0.settings).look.clone(),
        })
    }

    /// The rows of the clips in a document, in its order.
    fn rows(&self, state: &AppState, document: &PdfDocument) -> Reply<Vec<Arc<ClipRow>>> {
        let title = document.title.trim();
        if title.is_empty() || title.chars().count() > MAX_TITLE || document.from.chars().count() > 1000 {
            return Err(refused("Give the document a title of up to 200 characters."));
        }
        let ids = &document.clip_ids;
        let unique: HashSet<&String> = ids.iter().collect();
        if ids.is_empty() || ids.len() > MAX_CLIPS || unique.len() != ids.len() {
            return Err(refused("Choose between 1 and 2,000 clips."));
        }
        let find = |known: &HashMap<String, Arc<ClipRow>>| {
            ids.iter().map(|id| known.get(id).cloned()).collect::<Option<Vec<_>>>()
        };
        if let Some(rows) = find(&lock(&self.0.shown)) {
            return Ok(rows);
        }
        let rows = state.library.rows(&lock(&state.vault))?;
        find(&rows.iter().map(|row| (row.id.clone(), Arc::clone(row))).collect())
            .ok_or_else(|| ClipError::new("clips_changed", "Some of these clips moved or were deleted. Open Save as PDF again."))
    }

    /// Cover, contents and the first clip, made by the plugin itself, so the
    /// preview can't differ from the file.
    pub(crate) fn preview(&self, state: &AppState, document: &PdfDocument, sample: &str) -> Reply<PdfPreview> {
        let rows = self.rows(state, document)?;
        let row = rows.iter().find(|row| row.id == sample).ok_or_else(|| refused("Choose a clip in the document."))?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let desk = Arc::new(Desk::new(Arc::clone(&self.0.vault), [Arc::clone(row)], cancelled, PicturePlace::inline()));
        let job = OpenJob::start(&self.0.runtime, document, HashSet::from([sample.to_owned()]), Arc::clone(&desk))
            .map_err(|reason| ClipError::new("plugin_unavailable", reason))?;
        let number = rows.iter().position(|row| row.id == sample).unwrap_or(0) + 1;
        let shown: Vec<_> = rows.iter().enumerate().map(|(i, row)| (i + 1, Arc::clone(row))).collect();
        for step in [start_step(document, 1), clip_step(document, number, row), finish_step(document, &shown)] {
            if let Err(reason) = job.step(&step) {
                // The next preview reads the vault again.
                lock(&self.0.shown).clear();
                return Err(ClipError::new("preview_failed", reason));
            }
        }
        drop(job);
        let draft = desk.take();
        Ok(PdfPreview {
            style: draft.style,
            cover: without_links(&draft.cover),
            contents: without_links(&draft.contents),
            clip: without_links(&draft.body),
        })
    }

    pub(crate) fn start(&self, state: &AppState, order: PdfOrder) -> Reply<PdfStarted> {
        let mut worker = lock(&self.0.worker);
        self.wait_for_worker(&mut worker)?;
        let rows = self.rows(state, &order.document)?;
        let folder = PathBuf::from(&order.folder);
        // Only the folder the hub offered or the user picked in the system's dialog.
        if lock(&self.0.picked).as_ref() != Some(&folder) && folder != self.save_folder()?
            && crate::library::documents::settings(state)?["exportFolder"].as_str() != Some(order.folder.as_str()) {
            return Err(ClipError::new("choose_folder", "Choose the folder again."));
        }
        let problem = |error: std::io::Error| ClipError::new("folder_unavailable", file_problem(&error));
        std::fs::create_dir_all(&folder).map_err(problem)?;
        let name = save::file_name(&order.file_name);
        let wanted = save::full_path(&folder, &name).map_err(problem)?;
        let shown = |path: &Path| path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let free = || save::free_path(&folder, &name).map_err(problem);
        let (target, replace) = match order.existing {
            _ if !wanted.exists() => (wanted, None),
            // Only the file the question was about. Any other one is kept.
            Existing::Replace => match identity(&wanted) {
                Some(there) if order.replace_token.as_deref().is_some_and(|token| there.is(token)) => (wanted.clone(), Some(there)),
                _ => (free()?, None),
            },
            Existing::KeepBoth => (free()?, None),
            Existing::Ask => {
                // A folder under this name has no token, and Replace keeps it.
                let replace_token = identity(&wanted).map(|there| there.token()).unwrap_or_default();
                return Ok(PdfStarted::FileExists { file_name: shown(&wanted), free_name: shown(&free()?), replace_token });
            }
        };
        self.remember(|_, look| *look = order.document.look.clone());
        let plan = Plan { document: order.document, folder, target, replace };
        self.launch(&mut worker, plan, rows, Vec::new()).map(|job| PdfStarted::Started { job })
    }

    /// Make the last PDF again, with the clips as they are now. Its own file is
    /// replaced when nobody changed it since; otherwise the new one gets a new name.
    pub(crate) fn retry(&self, state: &AppState, job_id: &str) -> Reply<PdfJob> {
        let mut worker = lock(&self.0.worker);
        self.wait_for_worker(&mut worker)?;
        let (mut plan, old_rows) = {
            let record = lock(&self.0.record);
            let record = record.as_ref().filter(|record| record.job.id == job_id)
                .ok_or_else(|| ClipError::new("job_unavailable", "Open Save as PDF again."))?;
            let mut plan = record.plan.clone();
            if let Some((path, saved)) = &record.saved {
                let same = saved.clone().filter(|old| identity(path).as_ref() == Some(old));
                plan.target = path.clone();
                plan.replace = same;
            }
            (plan, record.rows.clone())
        };
        if plan.replace.is_none() && plan.target.exists() {
            let name = plan.target.file_name().unwrap_or_default().to_string_lossy().into_owned();
            plan.target = save::free_path(&plan.folder, &name)
                .map_err(|error| ClipError::new("folder_unavailable", file_problem(&error)))?;
        }
        lock(&self.0.shown).clear();
        state.library.vault_changed();
        // Clips deleted since are reported; the others are read again.
        let rows = state.library.rows(&lock(&state.vault))?;
        let present: HashSet<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        let gone: Vec<_> = old_rows.iter().filter(|row| !present.contains(row.id.as_str()))
            .map(|row| skipped(row, GONE.into())).collect();
        let mut document = plan.document.clone();
        document.clip_ids.retain(|id| present.contains(id.as_str()));
        if document.clip_ids.is_empty() {
            return Err(ClipError::new("clips_changed", "These clips are no longer in the vault."));
        }
        let rows = self.rows(state, &document)?;
        let job = self.launch(&mut worker, plan, rows, gone)?;
        // The next try reports the missing ones too.
        if let Some(record) = lock(&self.0.record).as_mut() {
            record.rows = old_rows;
        }
        Ok(job)
    }

    /// A cancelled job needs a moment to clean up; a running one is an error.
    fn wait_for_worker(&self, worker: &mut Option<JoinHandle<()>>) -> Reply<()> {
        if lock(&self.0.record).as_ref().is_some_and(|record| record.job.running()) {
            return Err(ClipError::new("job_running", "ClipCatcher is already making a PDF."));
        }
        if let Some(worker) = worker.take() {
            let _ = worker.join();
        }
        Ok(())
    }

    fn launch(&self, worker: &mut Option<JoinHandle<()>>, plan: Plan, rows: Vec<Arc<ClipRow>>, gone: Vec<SkippedClip>) -> Reply<PdfJob> {
        let mut plan = plan;
        let folder = plan.folder.canonicalize()
            .map_err(|error| ClipError::new("folder_unavailable",file_problem(&error)))?;
        if (self.0.protected)(&folder)? {
            return Err(refused("Save the PDF outside the vault."));
        }
        plan.target = folder.join(plan.target.file_name().ok_or_else(|| refused("Choose a PDF file."))?);
        plan.folder = folder;
        // Find out now, not after reading three hundred clips.
        let part = save::Part::new(&plan.folder);
        std::fs::File::create_new(part.path())
            .map_err(|error| ClipError::new("folder_unavailable", file_problem(&error)))?;
        drop(part);
        if !self.0.runtime.is_loaded(&plan.document.plugin_id) {
            return Err(ClipError::new("plugin_unavailable", TURNED_OFF));
        }
        let job = PdfJob {
            id: uuid::Uuid::new_v4().to_string(),
            started_at: chrono::Utc::now().timestamp(),
            phase: PdfPhase::Reading,
            done: 0,
            total: rows.len(),
            clip_title: rows.first().map(|row| row.title.clone()).unwrap_or_default(),
            file_name: plan.target.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            folder: services::shown_path(&plan.folder),
            clips: 0,
            pages: 0,
            bytes: 0,
            skipped: gone,
            missing_pictures: 0,
            error: None,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        *lock(&self.0.record) =
            Some(Record { job: job.clone(), plan: plan.clone(), rows: rows.clone(), cancel: Arc::clone(&cancel), saved: None });
        (self.0.notify)(&job);
        let (jobs, id) = (self.clone(), job.id.clone());
        *worker = Some(std::thread::spawn(move || {
            let work = jobs.0.work.join(&id);
            let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| jobs.make(&id, &plan, &rows, &cancel, &work)))
                .unwrap_or_else(|_| Err("Something went wrong while making the PDF.".into()));
            if let Err(reason) = made {
                // After Cancel the job is already marked, and this changes nothing.
                jobs.update(&id, |job| {
                    job.phase = PdfPhase::Failed;
                    job.error = Some(reason);
                });
            }
            // Not even a slow computer should keep the next job waiting for long.
            // What is still in use then goes with the next job.
            remove_folder(&work, Duration::from_secs(10));
            for entry in std::fs::read_dir(&jobs.0.work).into_iter().flatten().flatten() {
                remove_folder(&entry.path(), Duration::ZERO);
            }
        }));
        Ok(job)
    }

    /// Change the job and tell the window. False when it was cancelled.
    fn update(&self, id: &str, change: impl FnOnce(&mut PdfJob)) -> bool {
        let job = {
            let mut record = lock(&self.0.record);
            let Some(record) = record.as_mut().filter(|record| record.job.id == id && record.job.running()) else {
                return false;
            };
            change(&mut record.job);
            record.job.clone()
        };
        (self.0.notify)(&job);
        true
    }

    fn make(&self, id: &str, plan: &Plan, rows: &[Arc<ClipRow>], cancel: &Arc<AtomicBool>, work: &Path) -> Result<(), String> {
        const STOPPED: &str = "Cancelled.";
        let document = &plan.document;
        let place = if rows.iter().any(|row| row.sealed()) || clipperfeed_core::storage::vault_encrypted(&self.0.settings_file.with_file_name("vault.db")){
            PicturePlace::inline()
        }else{PicturePlace::files(work.join("pictures")).map_err(|error| file_problem(&error))?};
        let desk = Arc::new(Desk::new(Arc::clone(&self.0.vault), rows.iter().cloned(), Arc::clone(cancel), place));
        let grant = rows.iter().map(|row| row.id.clone()).collect();
        let job = OpenJob::start(&self.0.runtime, document, grant, Arc::clone(&desk))?;
        job.step(&start_step(document, rows.len()))?;

        let mut included = Vec::with_capacity(rows.len());
        for (i, row) in rows.iter().enumerate() {
            if !self.update(id, |job| {
                job.done = i;
                job.clip_title = row.title.clone();
            }) {
                return Err(STOPPED.into());
            }
            match job.step(&clip_step(document, i + 1, row)) {
                Ok(()) => included.push((i + 1, Arc::clone(row))),
                Err(_) if cancel.load(Ordering::SeqCst) => return Err(STOPPED.into()),
                Err(_) if !self.0.runtime.is_loaded(&document.plugin_id) => return Err(TURNED_OFF.into()),
                Err(reason) => {
                    self.update(id, |job| job.skipped.push(skipped(row, reason)));
                }
            }
        }
        if included.is_empty() {
            return Err("None of the clips could be used.".into());
        }
        job.step(&finish_step(document, &included))?;
        drop(job); // the grant ends here, before printing

        let draft = desk.take();
        drop(desk);
        let saving = self.update(id, |job| {
            job.phase = PdfPhase::Saving;
            job.done = job.total;
            job.clip_title.clear();
            job.missing_pictures = draft.missing_pictures;
        });
        if !saving {
            return Err(STOPPED.into());
        }
        let body = [draft.cover, draft.contents, draft.body].concat();
        let part = save::Part::new(&plan.folder);
        let printed = print(PrintJob {
            html: page(document.title.trim(), &draft.style, &body),
            pictures: &work.join("pictures"),
            output: part.path(),
            profile: &work.join("browser"),
            cancel,
            timeout: PRINT_TIMEOUT,
        });
        drop(body);
        printed.map_err(|error| {
            // The reason is technical and holds no article text.
            eprintln!("[pdf] printing: {error}");
            match error {
                PrintError::Cancelled => STOPPED,
                PrintError::TimedOut => "This took too long. Try fewer clips.",
                PrintError::Unavailable(_) => "ClipCatcher needs the Microsoft Edge WebView2 Runtime to make a PDF.",
                PrintError::Failed(_) => "The PDF could not be made. Try fewer clips, or leave out the pictures.",
            }
        })?;
        let bytes = std::fs::read(part.path()).map_err(|error| file_problem(&error))?;
        let pages = save::page_count(&bytes).filter(|pages| *pages > 0).ok_or("The PDF could not be made. Try again.")?;
        let len = bytes.len() as u64;
        drop(bytes);

        if plan.replace.is_some() {
            self.replacing(Some(&plan.folder));
        }
        // Whatever way this ends, the replace is over then.
        struct Over<'a>(&'a PdfJobs, bool);
        impl Drop for Over<'_> {
            fn drop(&mut self) {
                if self.1 { self.0.replacing(None); }
            }
        }
        let replacement = Over(self, plan.replace.is_some());
        // The last moment to cancel. From here on the file stays.
        let mut record = lock(&self.0.record);
        let Some(record_now) = record.as_mut().filter(|record| record.job.id == id && record.job.running()) else {
            return Err(STOPPED.into());
        };
        let mut target = plan.target.clone();
        // Our own handle follows the file to its name. Its identity is read after
        // the move: Windows gives a reused name the creation time of the old file.
        let ours = std::fs::File::open(part.path()).ok();
        let taken = || std::io::Error::from(std::io::ErrorKind::AlreadyExists);
        // The old file, when it was moved aside and someone else then took the name.
        let mut aside = None;
        let mut result = match &plan.replace {
            // Checked on the open file, which then can't be exchanged before the move.
            Some(approved) => match part.replace(&target, |there| FileIdentity::of(there).as_ref() == Some(approved)) {
                Ok(save::Replaced::Done) => Ok(()),
                Ok(save::Replaced::Kept) => Err(taken()),
                Ok(save::Replaced::Taken(old)) => {
                    aside = Some(old);
                    Err(taken())
                }
                Err(error) => Err(error),
            },
            None => part.publish(&target),
        };
        for _ in 0..3 {
            if !result.as_ref().is_err_and(|error| error.kind() == std::io::ErrorKind::AlreadyExists) { break; }
            // Someone made or changed a file with this name while the job ran. It is kept.
            let name = plan.target.file_name().unwrap_or_default().to_string_lossy().into_owned();
            target = save::free_path(&plan.folder, &name).map_err(|error| file_problem(&error))?;
            result = part.publish(&target);
        }
        if let Err(error) = result {
            drop(record);
            // The old file goes back to its name, or stays beside it.
            drop(aside);
            return Err(file_problem(&error));
        }
        // The new PDF is safe under a free name: the one it was to replace goes.
        if let Some(old) = aside {
            old.discard();
        }
        let saved = ours.as_ref().and_then(FileIdentity::of);
        drop(ours);
        // Clear the recovery marker before status readers or listeners can see Done.
        drop(replacement);
        let job = &mut record_now.job;
        job.phase = PdfPhase::Done;
        job.file_name = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
        job.clips = included.len();
        job.pages = pages;
        job.bytes = len;
        let job = job.clone();
        record_now.saved = Some((target, saved));
        drop(record);
        (self.0.notify)(&job);
        Ok(())
    }

    pub(crate) fn status(&self) -> Option<PdfJob> {
        lock(&self.0.record).as_ref().map(|record| record.job.clone())
    }

    pub(crate) fn cancel(&self, job_id: &str) -> Option<PdfJob> {
        let cancel = lock(&self.0.record).as_ref()
            .filter(|record| record.job.id == job_id).map(|record| Arc::clone(&record.cancel))?;
        if self.update(job_id, |job| job.phase = PdfPhase::Cancelled) {
            cancel.store(true, Ordering::SeqCst);
            self.0.runtime.close_job(job_id);
        }
        self.status()
    }

    pub(crate) fn purge_folders(&self) {
        let mut worker = lock(&self.0.worker);
        lock(&self.0.shown).retain(|_, row| !row.sealed());
        let mut slot = lock(&self.0.record);
        if !slot.as_ref().is_some_and(|r| r.rows.iter().any(|row| row.sealed())) { return; }
        let record = slot.take().unwrap();
        record.cancel.store(true, Ordering::SeqCst);
        drop(slot);
        self.0.runtime.close_job(&record.job.id);
        if let Some(handle) = worker.take() { let _ = handle.join(); }
    }

    /// The app is closing.
    pub fn stop(&self) {
        if let Some(job) = self.status() {
            self.cancel(&job.id);
        }
        let worker = lock(&self.0.worker).take();
        let patience = Instant::now() + Duration::from_secs(5);
        while worker.as_ref().is_some_and(|worker| !worker.is_finished()) && Instant::now() < patience {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The file of a finished job. The window never names a path itself.
    fn saved_file(&self, job_id: &str) -> Reply<PathBuf> {
        lock(&self.0.record).as_ref()
            .filter(|record| record.job.id == job_id)
            .and_then(|record| record.saved.as_ref())
            .map(|(path, ..)| path.clone())
            .filter(|path| path.is_file())
            .ok_or_else(|| ClipError::new("file_unavailable", "The file is not there any more."))
    }
}

fn skipped(row: &ClipRow, reason: String) -> SkippedClip {
    SkippedClip { id: row.id.clone(), title: row.title.clone(), reason }
}

const GONE: &str = "The file is no longer in the vault.";
const TURNED_OFF: &str = "The plugin is turned off. Turn it on in Settings, Plugins.";

/// An open grant. It closes when this is dropped, whatever happens.
struct OpenJob {
    runtime: Arc<PluginRuntime>,
    desk: Arc<Desk>,
    id: String,
    plugin_id: String,
}

impl OpenJob {
    fn start(
        runtime: &Arc<PluginRuntime>, document: &PdfDocument, clip_ids: HashSet<String>, desk: Arc<Desk>,
    ) -> Result<Self, String> {
        let id = uuid::Uuid::new_v4().to_string();
        let valid_for = Duration::from_secs(60 + 5 * clip_ids.len() as u64);
        runtime
            .open_job(
                JobGrant {
                    job_id: id.clone(),
                    plugin_id: document.plugin_id.clone(),
                    command: document.command.clone(),
                    clip_ids,
                    valid_for,
                },
                Arc::clone(&desk) as Arc<_>,
            )
            .map_err(|_| TURNED_OFF.to_owned())?;
        Ok(Self { runtime: Arc::clone(runtime), desk, id, plugin_id: document.plugin_id.clone() })
    }

    /// One call. What it handed over counts only when all of it worked.
    fn step(&self, payload: &serde_json::Value) -> Result<(), String> {
        self.desk.begin();
        match self.runtime.run_job_step(&self.id, &self.plugin_id, payload.to_string().as_bytes()) {
            Ok(()) => {
                self.desk.keep();
                Ok(())
            }
            Err(error) => Err(self.desk.reason().unwrap_or_else(|| {
                match error {
                    RuntimeError::Job(HostError::QuotaExceeded) => "The document is too large. Try fewer clips.",
                    // Out of memory or out of time.
                    RuntimeError::Sandbox(_) => "This clip is too long.",
                    _ => "The plugin could not use this clip.",
                }
                .into()
            })),
        }
    }
}

impl Drop for OpenJob {
    fn drop(&mut self) {
        self.runtime.close_job(&self.id);
    }
}

fn options(document: &PdfDocument) -> serde_json::Value {
    let mut options = serde_json::to_value(&document.look).unwrap_or_default();
    options["title"] = document.title.trim().into();
    options["from"] = document.from.as_str().into();
    options["date"] = chrono::Local::now().format("%Y-%m-%d").to_string().into();
    options
}

fn clip_info(number: usize, row: &ClipRow) -> serde_json::Value {
    serde_json::json!({
        "itemId": row.id, "number": number, "title": row.title, "url": row.url,
        "date": date_of(row), "folder": folder_of(row),
    })
}

fn start_step(document: &PdfDocument, clips: usize) -> serde_json::Value {
    serde_json::json!({ "step": "start", "options": options(document), "clipCount": clips })
}

fn clip_step(document: &PdfDocument, number: usize, row: &ClipRow) -> serde_json::Value {
    serde_json::json!({ "step": "clip", "options": options(document), "clip": clip_info(number, row) })
}

fn finish_step(document: &PdfDocument, clips: &[(usize, Arc<ClipRow>)]) -> serde_json::Value {
    let clips: Vec<_> = clips.iter().map(|(number, row)| clip_info(*number, row)).collect();
    serde_json::json!({ "step": "finish", "options": options(document), "clips": clips })
}
