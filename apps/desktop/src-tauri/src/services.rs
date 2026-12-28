//! Adapters between the desktop command DTOs and the core reader.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use clipperfeed_core::{
    discovery::DiscoveryService as CoreDiscovery, fetcher::DEFAULT_FETCH_TIMEOUT, recorder_from,
    ClassifierService, EntryView, FeedEngine, FeedStore, PollStatus, SharedFetcher, StoredEntry, SubscriptionService,
};
use serde::{Deserialize, Serialize};

/// Outcome of one on-demand poll (F03 refresh button / scheduler).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedStatus {
    /// Subscription polled.
    pub subscription_id: String,
    /// True when the fetch+parse succeeded.
    pub ok: bool,
    /// HTTP status code when the server replied (200, 304, ...).
    pub status_code: Option<u16>,
    /// Number of entries upserted by this poll.
    pub new_entries: usize,
    /// Error message when `ok` is false.
    pub error: Option<String>,
}

/// One feed entry (F03 reader view).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedEntry {
    /// Stable feed-scoped entry id.
    pub id: String,
    /// Owning subscription id.
    pub subscription_id: String,
    pub title: String,
    /// Permalink (falls back to content link per F03 rules).
    pub url: String,
    /// Feed content used for the desktop preview.
    pub summary: Option<String>,
    /// Unix seconds of publication, if known.
    pub published_at: Option<i64>,
    pub read: bool,
    pub image_url: Option<String>,
    pub authors: Vec<String>,
}

/// One discovered feed candidate (F04).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedCandidate {
    /// Resolved absolute feed URL.
    pub url: String,
    /// Feed title from the link tag or a fetch probe.
    pub title: Option<String>,
    /// "rss" | "atom" | "unknown".
    pub format: String,
    /// True when a validate fetch succeeded.
    pub validated: bool,
}

impl From<PollStatus> for FeedStatus {
    fn from(status: PollStatus) -> Self {
        Self {
            subscription_id: status.subscription_id,
            ok: status.ok,
            status_code: status.status_code,
            new_entries: status.new_entries,
            error: status.error,
        }
    }
}

impl From<&StoredEntry> for FeedEntry {
    fn from(row: &StoredEntry) -> Self {
        let entry = EntryView::from(row);
        Self {
            id: entry.id,
            subscription_id: entry.subscription_id,
            title: entry.title,
            url: entry.url,
            summary: entry.summary,
            published_at: row.explicit_published_at,
            read: entry.read,
            image_url: entry.image_url,
            authors: entry.authors,
        }
    }
}

pub struct FeedService {
    pub stop: tokio_util::sync::CancellationToken,
    pub db_path: PathBuf,
    pub subscriptions: Arc<Mutex<SubscriptionService>>,
    pub fetcher: SharedFetcher,
    pub announce: Option<(Arc<clipperfeed_plugin_host::PluginBus>, crate::UiEvents)>,
}

impl FeedService {
    pub async fn poll(&self, subscription_id: &str) -> Result<FeedStatus, String> {
        let sub = self
            .subscriptions
            .lock()
            .map_err(|e| e.to_string())?
            .get(subscription_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Subscription {subscription_id} no longer exists"))?;
        let db = self.db_path.clone();
        let fetcher = Arc::clone(&self.fetcher);
        let announce = self.announce.clone();
        let stop = self.stop.clone();
        // The core store is Send but not Sync. Drive its non-Send poll future
        // on one blocking worker, with its own WAL connection and no app locks.
        tauri::async_runtime::spawn_blocking(move || {
            let mut store = FeedStore::open(&db).map_err(|e| e.to_string())?;
            if let Some((bus, ui)) = announce {
                crate::announce_entries(&mut store, bus, ui);
            }
            let engine = FeedEngine::new(store, fetcher, DEFAULT_FETCH_TIMEOUT)
                .with_recorder(recorder_from(&db));
            tauri::async_runtime::block_on(async {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => Err("Vault closed.".into()),
                    result = engine.poll_async(&sub) => result.map(FeedStatus::from).map_err(|e|e.to_string()),
                }
            })
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

pub struct EntryService(pub Arc<Mutex<FeedStore>>);

impl EntryService {
    pub async fn list(
        &self,
        subscription_id: &str,
        unread_only: bool,
    ) -> Result<Vec<FeedEntry>, String> {
        let rows = self
            .0
            .lock()
            .map_err(|e| e.to_string())?
            .list_entries(subscription_id, unread_only)
            .map_err(|e| e.to_string())?;
        Ok(rows.iter().map(FeedEntry::from).collect())
    }

    pub async fn mark_read(&self, entry_id: &str, read: bool) -> Result<(), String> {
        let updated = self
            .0
            .lock()
            .map_err(|e| e.to_string())?
            .set_read(entry_id, read)
            .map_err(|e| e.to_string())?;
        updated
            .then_some(())
            .ok_or_else(|| format!("Entry {entry_id} no longer exists"))
    }
}

/// Shown when an address cannot be read. The cause is technical and stays out.
const ADDRESS_UNREADABLE: &str =
    "That address could not be opened. Check it, or try the home page of the site.";

#[derive(Default)]
pub struct DiscoveryService(CoreDiscovery);

impl DiscoveryService {
    #[cfg(test)]
    pub(crate) fn with_fetcher(fetcher: clipperfeed_core::discovery::Fetcher) -> Self {
        Self(CoreDiscovery::with_fetcher(fetcher))
    }

    pub async fn discover(&self, url: &str) -> Result<Vec<FeedCandidate>, String> {
        self.0
            .discover(url)
            .await
            .map(|candidates| {
                candidates
                    .into_iter()
                    .map(|candidate| FeedCandidate {
                        url: candidate.url,
                        title: candidate.title,
                        format: candidate.format,
                        validated: candidate.validated,
                    })
                    .collect()
            })
            .map_err(|_| ADDRESS_UNREADABLE.into())
    }

    pub async fn validate(&self, url: &str) -> Result<bool, String> {
        self.0.validate(url).await.map_err(|_| ADDRESS_UNREADABLE.into())
    }
}

use clipperfeed_core::{
    ClipEditRefusal, ClipProperty, ClipPropertyEdit, ClipPropertyEdits, Error, Frontmatter,
    Subscription, VaultItem, VaultRevision, VaultService, VaultState, WriteClipInput,
};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    path::{Component, Path},
};

#[derive(Debug, Clone, Serialize)]
pub struct ClipError {
    code: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    property: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<serde_json::Value>,
}

impl ClipError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            property: None,
            reason: None,
            detail: None,
        }
    }

    pub(crate) fn detail(mut self,value:serde_json::Value)->Self{ self.detail=Some(value);self }
    pub(crate) fn contract(self)->Self{
        match self.code {
          "folder_locked"|"folder_damaged"|"already_exists"|"conflict"|"not_found"|"vault_changed"|"vault_locked"|"vault_busy"|"vault_unavailable"|"vault_read_only"|"unsupported"|"not_allowed"|"offline"|"cancelled"|"timeout"|"stale_cursor"|"name_too_long"=>self,
          "job_running"=>Self::new("vault_busy","A PDF is being prepared."),
          "plugin_unavailable"|"permission_denied"=>Self::new("not_allowed","Check plugin permissions."),
          "job_unavailable"|"file_missing"=>Self::new("not_found","The file or job is unavailable."),
          "revision_conflict"=>Self::new("conflict","Read the file again before saving."),
          "read_only"=>Self::new("vault_read_only","This file is read-only."),
          "clip_unavailable"|"category_unavailable"|"subscription_unavailable"|"entry_unavailable"|"target_unavailable"=>Self::new("not_found","Item not found."),
          "invalid_input"|"invalid_clip_edit"=>Self::new("invalid_input","Check the supplied details."),
          _=>Self::new("storage_failure","The operation could not be completed.")
        }
    }
    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    pub fn other(error: impl std::fmt::Display) -> Self {
        Self::new("io", error.to_string())
    }

    #[cfg(test)]
    pub(crate) fn classifier(self) -> Self {
        match self.code {
            "invalid_input" | "clip_unavailable" | "category_unavailable" | "subscription_unavailable"
            | "revision_conflict" | "read_only" | "storage_failure" | "timeout" => self,
            "target_unavailable" | "vault_unavailable" => Self::unavailable(),
            "invalid_clip_edit" | "unsupported_property_edit" =>
                Self::new("invalid_input", "The requested category edit cannot be applied."),
            _ => Self::new("storage_failure", "Classifier data is unavailable. Try again."),
        }
    }

    pub(crate) fn unavailable() -> Self {
        Self::new(
            "clip_unavailable",
            "The clip moved or changed. Rescan the vault and select it again.",
        )
    }
}

type ClipResult<T> = Result<T, ClipError>;

#[derive(Debug, Serialize)]
pub struct ClipCard {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) relative_path: String,
    pub(crate) folder: String,
    pub(crate) captured_date: Option<String>,
    modified_unix: i64,
    size_bytes: u64,
    pub(crate) tags: Vec<String>,
    pub(crate) category: Option<String>,
    pub(crate) feed_source: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ClipDocument {
    #[serde(flatten)]
    pub(crate) card: ClipCard,
    pub(crate) frontmatter: Frontmatter,
    pub(crate) markdown: String,
    pub(crate) revision: VaultRevision,
    classifier_key: Option<String>,
    confirmed_category_id: Option<uuid::Uuid>,
    #[serde(skip)]
    pub(crate) classifier_snapshot: String,
    pub(crate) read_only: bool,
    /// The clip lies in a protected folder. Nothing of it goes to the classifier, a plugin or a
    /// store on disk: it has no classifier key and no text for the classifier.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) sealed: bool,
}

/// A path as people write it, without the Windows `\\?\` prefix.
pub(crate) fn shown_path(path: &Path) -> String {
    let shown = path.display().to_string();
    match shown.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => shown.strip_prefix(r"\\?\").map(str::to_owned).unwrap_or(shown),
    }
}

pub(crate) fn vault_root(vault: &VaultService) -> ClipResult<&Path> {
    match vault.state() {
        VaultState::NotConfigured => Err(ClipError::new(
            "not_configured",
            "Choose a vault folder in Settings.",
        )),
        VaultState::Missing => Err(ClipError::new(
            "missing",
            "Reconnect the vault folder in Settings.",
        )),
        VaultState::ReadOnly if !vault.read_available() => Err(ClipError::new(
            "read_only",
            "The vault folder cannot be read.",
        )),
        _ => vault
            .vault_path()
            .ok_or_else(|| ClipError::new("not_configured", "Choose a vault folder in Settings.")),
    }
}

#[cfg(windows)]
fn open_bound(path: &Path, directory: bool, share_write: bool) -> std::io::Result<File> {
    use std::os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    };
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFinalPathNameByHandleW(
            handle: *mut std::ffi::c_void,
            path: *mut u16,
            len: u32,
            flags: u32,
        ) -> u32;
    }
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const REPARSE_POINT: u32 = 0x0400;
    let file = OpenOptions::new()
        .read(true)
        .share_mode(if share_write { 3 } else { 1 })
        .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    let mut resolved = vec![0; 32_768];
    // The handle is live and resolved has room for the supplied UTF-16 length.
    let length = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            resolved.as_mut_ptr(),
            resolved.len() as u32,
            0,
        )
    } as usize;
    if length == 0 || length >= resolved.len() {
        return Err(std::io::Error::last_os_error());
    }
    let final_path = std::ffi::OsString::from_wide(&resolved[..length]);
    if meta.file_attributes() & REPARSE_POINT != 0
        || (directory && !meta.is_dir())
        || (!directory && !meta.is_file())
        || Path::new(&final_path) != path
    {
        return Err(std::io::Error::other("Vault path was redirected"));
    }
    Ok(file)
}

#[cfg(target_os = "linux")]
fn open_bound(path: &Path, directory: bool, _share_write: bool) -> std::io::Result<File> {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    const NO_FOLLOW: i32 = 0x20000;
    const NON_BLOCKING: i32 = 0x800;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(NO_FOLLOW | NON_BLOCKING)
        .open(path)?;
    let meta = file.metadata()?;
    let final_path = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) || final_path != path {
        return Err(std::io::Error::other("Vault path was redirected"));
    }
    Ok(file)
}

#[cfg(target_os = "macos")]
fn open_bound(path: &Path, directory: bool, _share_write: bool) -> std::io::Result<File> {
    use std::os::{
        fd::AsRawFd,
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    };
    extern "C" {
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }
    const GET_PATH: i32 = 50;
    const NO_FOLLOW: i32 = 0x100;
    const NON_BLOCKING: i32 = 4;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(NO_FOLLOW | NON_BLOCKING)
        .open(path)?;
    let meta = file.metadata()?;
    let mut resolved = [0u8; 1024];
    // F_GETPATH writes at most PATH_MAX bytes for this live descriptor.
    if unsafe { fcntl(file.as_raw_fd(), GET_PATH, resolved.as_mut_ptr()) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    let length = resolved
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(resolved.len());
    let final_path = Path::new(std::ffi::OsStr::from_bytes(&resolved[..length]));
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) || final_path != path {
        return Err(std::io::Error::other("Vault path was redirected"));
    }
    Ok(file)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn open_bound(_path: &Path, _directory: bool, _share_write: bool) -> std::io::Result<File> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "Guarded vault reads are unavailable on this system",
    ))
}

pub(crate) fn guarded_file(vault: &VaultService, path: &Path) -> ClipResult<(Vec<File>, File)> {
    guarded_file_with_sharing(vault, path, true)
}

fn guarded_file_with_sharing(vault: &VaultService, path: &Path, share_write: bool) -> ClipResult<(Vec<File>, File)> {
    let root = vault_root(vault)?;
    let parent = path
        .parent()
        .filter(|parent| parent.starts_with(root))
        .ok_or_else(ClipError::unavailable)?;
    let mut dirs = parent
        .ancestors()
        .take_while(|dir| dir.starts_with(root))
        .collect::<Vec<_>>();
    dirs.reverse();
    // Keep the root and parent capabilities live while the indexed file is open.
    let guards = dirs
        .into_iter()
        .map(|dir| open_bound(dir, true, true))
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|_| ClipError::unavailable())?;
    let file = open_bound(path, false, share_write).map_err(|_| ClipError::unavailable())?;
    if !vault.read_available() {
        return Err(ClipError::unavailable());
    }
    Ok((guards, file))
}

fn nonempty(value: String) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

pub(crate) fn document(vault: &VaultService, item: VaultItem) -> ClipResult<ClipDocument> {
    let (_guards, mut file) = guarded_file(vault, &item.path)?;
    let before = file.metadata().map_err(ClipError::other)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(ClipError::other)?;
    let meta = file.metadata().map_err(ClipError::other)?;
    let revision = VaultRevision::from_bytes_and_meta(&bytes, &meta);
    if before.len() != meta.len() || before.modified().ok() != meta.modified().ok()
        || revision != item.revision
    {
        return Err(ClipError::unavailable());
    }
    let bytes = clipperfeed_core::storage::decode(&item.path, &bytes).map_err(ClipError::other)?;
    let text = String::from_utf8(bytes).map_err(ClipError::other)?;
    let (frontmatter, markdown, classifier_snapshot) = match Frontmatter::parse_preserving_body(&text) {
        Ok((frontmatter, yaml, body)) => {
            let snapshot = VaultService::classifier_snapshot(&frontmatter.title, yaml);
            (frontmatter, body.to_owned(), snapshot)
        }
        Err(_) => {
            let body = text.trim_start_matches('\u{feff}');
            (Frontmatter::default(), body.to_owned(), String::new())
        }
    };
    let relative_path = item.relative_path.replace('\\', "/");
    let folder = relative_path
        .rsplit_once('/')
        .map_or("", |(folder, _)| folder)
        .to_owned();
    let title = if item.synthetic_id && item.title.trim().is_empty() {
        item.path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    } else {
        item.title
    };
    let captured_date = nonempty(frontmatter.date.clone()).or_else(|| {
        if !item.synthetic_id {
            return None;
        }
        let mtime = meta.modified().ok()?;
        Some(clipperfeed_core::vault::to_iso8601(&mtime.into()))
    });
    let sealed = crate::sealed_folders::holds(&item.path);
    Ok(ClipDocument {
        classifier_key: vault.classifier_scope().filter(|_| !sealed).map(|scope| scope + &item.id),
        confirmed_category_id: None,
        classifier_snapshot: if sealed { String::new() } else { classifier_snapshot },
        sealed,
        card: ClipCard {
            id: item.id,
            title,
            relative_path,
            folder,
            captured_date,
            modified_unix: item.modified_unix,
            size_bytes: item.size_bytes,
            tags: frontmatter
                .tags
                .iter()
                .cloned()
                .filter_map(nonempty)
                .collect(),
            category: frontmatter.category.clone().and_then(nonempty),
            feed_source: frontmatter.feed_source.clone().and_then(nonempty),
        },
        frontmatter,
        markdown,
        revision,
        read_only: vault.state() == VaultState::ReadOnly || meta.permissions().readonly(),
    })
}

pub fn read_clips(
    vault: &VaultService,
    scope: Option<&str>,
    group_by: Option<&str>,
    classifier: Option<&ClassifierService>,
) -> ClipResult<Vec<ClipCard>> {
    vault_root(vault)?;
    let group = group_by.unwrap_or("folder");
    if !matches!(group, "folder" | "tags" | "category") {
        return Err(ClipError::new(
            "invalid_group",
            "Group clips by folder, tags or category.",
        ));
    }
    let mut cards = Vec::new();
    let report = vault.scan().map_err(ClipError::other)?;
    if let (Some(classifier), Some(scope)) = (classifier, vault.classifier_scope()) {
        // Listing remains available while classifier evidence is being repaired.
        let _ = reconcile_scan(vault, classifier, &scope, &report, &classifier_index(&report), None);
    }
    for item in report.items {
        let card = match document(vault, item) {
            Ok(document) => document.card,
            Err(error) if error.code == "clip_unavailable" => continue,
            Err(error) => return Err(error),
        };
        let included = scope.is_none_or(|scope| match group {
            "tags" => {
                if card.tags.is_empty() {
                    scope.is_empty()
                } else {
                    card.tags.iter().any(|tag| tag == scope)
                }
            }
            "category" => card.category.as_deref().unwrap_or_default() == scope,
            _ => {
                card.folder == scope
                    || card
                        .folder
                        .strip_prefix(scope)
                        .is_some_and(|rest| rest.starts_with('/'))
            }
        });
        if included {
            cards.push(card);
        }
    }
    Ok(cards)
}

/// The one readable file of this clip, to show it. A note elsewhere that
/// cannot be read does not stop a clip from opening.
fn indexed_item(vault: &VaultService, id: &str) -> ClipResult<VaultItem> {
    vault_root(vault)?;
    vault
        .find_by_id_readable(id)
        .map_err(ClipError::other)?
        .ok_or_else(ClipError::unavailable)
}

pub fn read_clip(vault: &VaultService, id: &str) -> ClipResult<ClipDocument> {
    document(vault, indexed_item(vault, id)?)
}

impl ClipDocument {
    fn reconcile(&mut self, classifier: &ClassifierService) -> ClipResult<()> {
        if let Some(key) = &self.classifier_key {
            self.confirmed_category_id = classifier
                .reconcile_clip(key, self.card.category.as_deref(), &self.classifier_snapshot)
                .map_err(ClipError::other)?;
        }
        Ok(())
    }

    fn update_evidence(
        &mut self,
        classifier: &ClassifierService,
        category: Option<uuid::Uuid>,
    ) -> ClipResult<Option<clipperfeed_core::ClassifierConfirmedLabel>> {
        // The category is in the file. The classifier learns nothing from a protected folder.
        if self.sealed {
            return Ok(None);
        }
        let Some(key) = &self.classifier_key else { return Err(ClipError::unavailable()) };
        let Some(category) = category else {
            self.reconcile(classifier)?;
            return Ok(None);
        };
        let mut label = classifier.set_clip_label(key, category, &self.classifier_snapshot)
            .map_err(ClipError::other)?;
        label.clip_path.clone_from(&self.card.relative_path);
        Ok(Some(label))
    }
}

pub fn open_clip(
    vault: &VaultService,
    classifier: &ClassifierService,
    id: &str,
    record_read: bool,
) -> ClipResult<ClipDocument> {
    let mut clip = read_clip(vault, id)?;
    let reconciled = clip.reconcile(classifier);
    if !record_read {
        return Ok(clip);
    }
    reconciled?;
    if let Some(category) = clip.confirmed_category_id {
        classifier.record_activity_if_enabled(category, "open").map_err(ClipError::other)?;
    }
    Ok(clip)
}

pub(crate) fn key_item<'a>(vault: &VaultService, key: &'a str) -> ClipResult<&'a str> {
    let scope = vault.classifier_scope().ok_or_else(ClipError::unavailable)?;
    key.strip_prefix(&scope)
        .filter(|id| !id.trim().is_empty() && id.len() <= 1024 && !id.contains('\0'))
        .ok_or_else(ClipError::unavailable)
}

pub(crate) fn classifier_document(vault: &VaultService, key: &str) -> ClipResult<ClipDocument> {
    read_clip(vault, key_item(vault, key)?)
}

/// Resolve the candidate and reconcile its active vault from the same scan.
pub(crate) fn prepare_classifier(
    vault: &VaultService,
    classifier: &ClassifierService,
    key: &str,
    revision: Option<&VaultRevision>,
) -> ClipResult<ClipDocument> {
    let id = key_item(vault, key)?;
    let scope = vault.classifier_scope().ok_or_else(ClipError::unavailable)?;
    let report = vault.scan().map_err(|error| edit_error(vault, error))?;
    let index = classifier_index(&report);
    let item = index.get(id).copied().flatten().ok_or_else(ClipError::unavailable)?;
    let clip = document(vault, item.clone())?;
    if clip.sealed { return Err(ClipError::unavailable()); }
    if revision.is_some_and(|revision| revision != &clip.revision) {
        return Err(ClipError::new("revision_conflict", "Reload the clip before reclassifying it."));
    }
    reconcile_scan(vault, classifier, &scope, &report, &index, Some(&clip))?;
    Ok(clip)
}

fn classifier_index(report: &clipperfeed_core::ScanReport) -> std::collections::HashMap<&str, Option<&VaultItem>> {
    let failed: std::collections::HashSet<_> = report.issues.iter().map(|issue| &issue.path).collect();
    let mut items = std::collections::HashMap::new();
    for item in &report.items {
        let established = (!failed.contains(&item.path)).then_some(item);
        items.entry(item.id.as_str()).and_modify(|entry| *entry = None).or_insert(established);
    }
    for issue in &report.issues {
        if let Some(id) = &issue.recovery_id {
            items.insert(id, None);
        }
    }
    items
}

fn reconcile_scan(
    vault: &VaultService,
    classifier: &ClassifierService,
    scope: &str,
    report: &clipperfeed_core::ScanReport,
    index: &std::collections::HashMap<&str, Option<&VaultItem>>,
    candidate: Option<&ClipDocument>,
) -> ClipResult<()> {
    let sync_error = |_| ClipError::new("storage_failure", "Could not verify classifier evidence. Try again.");
    let mut observed = Vec::new();
    let mut missing = Vec::new();
    let mut uncertain = Vec::new();
    for (key, verified_hash) in classifier.clip_verifications(scope).map_err(sync_error)? {
        let id = &key[scope.len()..];
        match index.get(id) {
            // What was learnt from a clip before its folder was protected goes.
            Some(Some(item)) if crate::sealed_folders::holds(&item.path) => missing.push(key),
            Some(Some(item)) => {
                // The guarded vault scan already hashed these exact Markdown bytes.
                if verified_hash.as_deref() == Some(&item.revision.content_hash) {
                    continue;
                }
                if let Some(clip) = candidate.filter(|clip| clip.card.id == id) {
                    observed.push((key, clip.card.category.clone(), clip.classifier_snapshot.clone(), clip.revision.content_hash.clone()));
                } else if let Ok(clip) = document(vault, (*item).clone()) {
                    observed.push((key, clip.card.category, clip.classifier_snapshot, clip.revision.content_hash));
                } else {
                    uncertain.push(key);
                }
            }
            None if report.issues.is_empty() => missing.push(key),
            _ => uncertain.push(key),
        }
    }
    classifier.reconcile_vault(
        observed.iter().map(|(key, category, text, hash)| (key.as_str(), category.as_deref(), text.as_str(), hash.as_str())),
        &missing, &uncertain,
    ).map_err(sync_error)
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum EvidenceSync {
    Synced,
    Pending { warning: ClipError },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipEditOutcome {
    pub(crate) revision: VaultRevision,
    pub(crate) evidence_sync: EvidenceSync,
}

pub(crate) struct ClipLabelOutcome {
    pub(crate) edit: ClipEditOutcome,
    pub(crate) label: Option<clipperfeed_core::ClassifierConfirmedLabel>,
}

fn finish_evidence(
    revision: VaultRevision,
    result: ClipResult<Option<clipperfeed_core::ClassifierConfirmedLabel>>,
) -> ClipLabelOutcome {
    let (evidence_sync, label) = match result {
        Ok(label) => (EvidenceSync::Synced, label),
        Err(_) => (EvidenceSync::Pending {
            warning: ClipError::new("storage_failure", "Saved to the vault. Classifier evidence could not sync. Try again."),
        }, None),
    };
    ClipLabelOutcome { edit: ClipEditOutcome { revision, evidence_sync }, label }
}

fn sync_committed_clip(
    vault: &VaultService,
    classifier: &ClassifierService,
    id: &str,
    revision: &VaultRevision,
    category_id: Option<uuid::Uuid>,
) -> ClipResult<Option<clipperfeed_core::ClassifierConfirmedLabel>> {
    let mut clip = read_clip(vault, id)?;
    if &clip.revision != revision {
        return Err(ClipError::unavailable());
    }
    clip.update_evidence(classifier, category_id)
}

pub(crate) fn change_clip_label(
    vault: &VaultService,
    classifier: &ClassifierService,
    key: &str,
    revision: &VaultRevision,
    category_id: Option<uuid::Uuid>,
) -> ClipResult<ClipLabelOutcome> {
    let clip = classifier_document(vault, key)?;
    if &clip.revision != revision {
        return Err(ClipError::new("revision_conflict", "Reload the clip before changing its category."));
    }
    let category = category_id.map(|id| {
        classifier.list_categories().map_err(ClipError::other)?
            .into_iter().find(|category| category.id == id)
            .ok_or_else(|| ClipError::new("category_unavailable", "This category no longer exists."))
    }).transpose()?;
    let properties = ClipPropertyEdits {
        category: category.map_or(ClipPropertyEdit::Clear, |category| ClipPropertyEdit::Set(category.name)),
        ..Default::default()
    };
    let saved = vault.edit_clip(&clip.card.id, &clip.card.relative_path, revision, &clip.markdown, &properties)
        .map_err(|error| edit_error(vault, error))?;
    let synced = sync_committed_clip(vault, classifier, &clip.card.id, &saved.revision, category_id);
    Ok(finish_evidence(saved.revision, synced))
}

#[derive(Debug, Default, Deserialize)]
#[serde(tag = "operation", content = "value", rename_all = "snake_case", deny_unknown_fields)]
enum PropertyEdit {
    #[default]
    Keep,
    Set(String),
    Clear,
}

impl From<PropertyEdit> for ClipPropertyEdit<String> {
    fn from(edit: PropertyEdit) -> Self {
        match edit {
            PropertyEdit::Keep => Self::Keep,
            PropertyEdit::Set(value) => Self::Set(value),
            PropertyEdit::Clear => Self::Clear,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct PropertyEdits {
    title: Option<String>,
    url: PropertyEdit,
    capture_date: PropertyEdit,
    tags: Option<Vec<String>>,
    category: PropertyEdit,
    feed_source: PropertyEdit,
    author: PropertyEdit,
    published: PropertyEdit,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipEditRequest {
    id: String,
    classifier_key: Option<String>,
    expected_relative_path: String,
    expected_revision: VaultRevision,
    body: String,
    properties: PropertyEdits,
}

fn property_name(property: ClipProperty) -> &'static str {
    match property {
        ClipProperty::Title => "title",
        ClipProperty::Url => "url",
        ClipProperty::CaptureDate => "capture_date",
        ClipProperty::Tags => "tags",
        ClipProperty::Category => "category",
        ClipProperty::FeedSource => "feed_source",
        ClipProperty::Author => "author",
        ClipProperty::Published => "published",
    }
}

pub(crate) fn edit_error(vault: &VaultService, error: Error) -> ClipError {
    match error {
        Error::FolderLocked(_) => ClipError::new("folder_locked","Unlock this folder first."),
        Error::FolderDamaged(_) => ClipError::new("folder_damaged","Check the key files for this folder."),
        Error::VaultRevisionConflict { .. } =>
            ClipError::new("revision_conflict", "This file changed on disk."),
        Error::VaultReadOnly { .. } | Error::VaultDestinationReadOnly { .. } =>
            ClipError::new("read_only", "The vault or this clip is read-only."),
        Error::VaultNotFound { .. } | Error::VaultIdentityMismatch { .. } =>
            ClipError::new("vault_unavailable", "Reconnect or reselect the vault in Settings."),
        Error::VaultReparsePoint(ref path) if vault.vault_path() == Some(path.as_path()) =>
            ClipError::new("vault_unavailable", "Reselect the vault in Settings."),
        Error::FileNotFound(_) | Error::VaultEditPathMismatch { .. } =>
            ClipError::new("target_unavailable", "This clip moved or is missing. Rescan the vault and select it again."),
        Error::AmbiguousVaultId { .. } | Error::VaultLookupUncertain { .. }
        | Error::VaultPathOutside(_) | Error::VaultReparsePoint(_) =>
            ClipError::new("target_unavailable", format!("{error}. Review the vault, then rescan and select the clip again.")),
        Error::VaultEditUnsupported { property, reason } => {
            let (code, message) = match reason {
                ClipEditRefusal::AnchorOrAlias => ("anchor_or_alias", "This property uses a YAML anchor or alias."),
                ClipEditRefusal::MergeAtRoot => ("merge_at_root", "The YAML properties use a root merge."),
                ClipEditRefusal::AmbiguousKey => ("ambiguous_key", "The YAML has multiple entries for this property."),
                ClipEditRefusal::UnlocalizableValue => ("unlocalizable_value", "This change cannot preserve the surrounding YAML."),
                ClipEditRefusal::UnsupportedCaptureDate => ("unsupported_capture_date", "The stored capture date has an unsupported format."),
            };
            ClipError {
                property: Some(property_name(property)),
                reason: Some(code.into()),
                detail: None,
                ..ClipError::new("unsupported_property_edit", message)
            }
        }
        Error::InvalidClipEdit { property, reason } => ClipError {
            property: property.map(property_name),
            reason: Some(reason.clone()),
            detail: None,
            ..ClipError::new("invalid_clip_edit", reason)
        },
        Error::SerializeError(ref reason) if reason.starts_with("malformed vault revision token") =>
            ClipError::new("invalid_clip_edit", reason),
        Error::VaultBusy { .. } => ClipError::new("vault_busy", error.to_string()),
        Error::VaultRecoveryRequired { ref detail, .. } =>
            ClipError::new("recovery_required", format!("{error}. {detail}")),
        _ => ClipError::other(error),
    }
}

pub fn edit_clip(vault: &VaultService, request: ClipEditRequest, classifier: Option<&ClassifierService>) -> ClipResult<ClipEditOutcome> {
    if let Some(key) = &request.classifier_key {
        if key_item(vault, key)? != request.id {
            return Err(ClipError::unavailable());
        }
    }
    let fields = request.properties;
    let properties = ClipPropertyEdits {
        title: fields.title,
        url: fields.url.into(),
        capture_date: match fields.capture_date {
            PropertyEdit::Keep => ClipPropertyEdit::Keep,
            PropertyEdit::Clear => ClipPropertyEdit::Clear,
            PropertyEdit::Set(value) => ClipPropertyEdit::Set(value.parse().map_err(|_| {
                edit_error(vault, Error::InvalidClipEdit {
                    property: Some(ClipProperty::CaptureDate),
                    reason: "Enter a calendar date in YYYY-MM-DD format.".into(),
                })
            })?),
        },
        tags: fields.tags,
        category: fields.category.into(),
        feed_source: fields.feed_source.into(),
        author: fields.author.into(),
        published: fields.published.into(),
    };
    // Setting the property to a managed category explicitly confirms it.
    // Free-form category values still work as Markdown properties.
    let category = match (classifier, &properties.category) {
        (Some(classifier), ClipPropertyEdit::Set(name)) => classifier.list_categories()
            .map_err(ClipError::other)?.into_iter().find(|category| category.name == name.trim())
            .map(|category| category.id),
        _ => None,
    };
    let saved = vault.edit_clip(
        &request.id, &request.expected_relative_path, &request.expected_revision, &request.body, &properties,
    ).map_err(|error| edit_error(vault, error))?;
    let synced = classifier.map_or(Ok(None), |classifier| {
        sync_committed_clip(vault, classifier, &request.id, &saved.revision, category)
    });
    Ok(finish_evidence(saved.revision, synced).edit)
}

pub fn reveal_clip(vault: &VaultService, id: &str) -> ClipResult<()> {
    let item = indexed_item(vault, id)?;
    let (_guards, _file) = guarded_file(vault, &item.path)?;
    open::that(item.path.parent().ok_or_else(ClipError::unavailable)?).map_err(ClipError::other)
}

pub fn open_clip_attachment(vault: &VaultService, id: &str, target: &str) -> ClipResult<()> {
    let item = indexed_item(vault, id)?;
    let root = vault_root(vault)?;
    let mut path = item
        .path
        .parent()
        .ok_or_else(ClipError::unavailable)?
        .to_path_buf();
    for part in Path::new(target).components() {
        match part {
            Component::Normal(name) if !name.to_string_lossy().contains(':') => path.push(name),
            Component::CurDir => (),
            Component::ParentDir if path != root => {
                path.pop();
            }
            _ => return Err(ClipError::unavailable()),
        }
    }
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(
        extension.as_str(),
        "png" | "jpeg" | "jpg" | "gif" | "webp" | "avif" | "bmp"
    ) {
        return Err(ClipError::new(
            "unsupported_attachment",
            "Choose a supported image attachment.",
        ));
    }
    let (_guards, _file) = guarded_file(vault, &path)?;
    open::that(path).map_err(ClipError::other)
}

#[derive(Deserialize, Serialize)]
pub(crate) struct AdmittedRssClip {
    #[serde(default)]
    metadata: clipperfeed_core::web_page::PageMetadata,
    id: String,
    captured_secs: u64,
    title: String,
    url: String,
    category: Option<String>,
    feed_source: String,
    markdown: String,
    /// Path under Clips. Receipts from earlier versions have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
}

impl AdmittedRssClip {
    #[cfg(test)]
    pub(crate) fn new(sub: Subscription, entry: FeedEntry) -> Self {
        Self::capture(sub, entry, false)
    }

    pub(crate) fn capture(sub: Subscription, entry: FeedEntry, whole_page: bool) -> Self {
        Self {
            metadata: clipperfeed_core::web_page::PageMetadata::from_feed_at(
                &entry.authors, entry.published_at, sub.title.as_deref(), entry.summary.as_deref(), Some(&entry.url)),
            id: format!("rss-{}", uuid::Uuid::new_v4()),
            captured_secs: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default().as_secs(),
            title: nonempty(entry.title).unwrap_or_else(|| "Untitled entry".to_owned()),
            markdown: clipperfeed_core::web_page::capture_markdown(&entry.summary.unwrap_or_default(), whole_page, &entry.url),
            url: entry.url,
            category: sub.topic.and_then(nonempty),
            feed_source: sub.feed_url,
            folder: None,
        }
    }

    pub(crate) fn into_folder(mut self, folder: &str) -> Self {
        self.folder = nonempty(folder.to_owned());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RssSavedClip {
    pub(crate) clip_id: String,
    pub(crate) relative_path: String,
}

pub(crate) fn save_clip(vault: &VaultService, admitted: AdmittedRssClip) -> ClipResult<RssSavedClip> {
    let date = std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(admitted.captured_secs))
        .ok_or_else(|| ClipError::new("storage_failure", "Save receipt is unavailable."))?.into();
    let input = WriteClipInput {
        metadata: admitted.metadata,
        id: Some(admitted.id.clone()),
        title: admitted.title,
        url: admitted.url,
        date: Some(date),
        category: admitted.category,
        feed_source: Some(admitted.feed_source),
        body: admitted.markdown,
        subdir: admitted.folder,
        ..Default::default()
    };
    let (clip_id, relative_path) = match vault.write_clip(&input) {
        Ok(saved) => (saved.id, saved.relative_path),
        Err(Error::VaultRevisionConflict { .. }) => {
            // Resuming a save decides by id, so the strict lookup stays here.
            vault_root(vault)?;
            let item = vault.find_by_id(&admitted.id).map_err(ClipError::other)?
                .ok_or_else(ClipError::unavailable)?;
            let (_guard, mut file) = guarded_file(vault, &item.path)?;
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).map_err(ClipError::other)?;
            let revision = VaultRevision::from_bytes_and_meta(&bytes, &file.metadata().map_err(ClipError::other)?);
            let bytes = clipperfeed_core::storage::decode(&item.path,&bytes).map_err(ClipError::other)?;
            let expected = Frontmatter {
                id: input.id,
                title: input.title,
                url: input.url,
                date: clipperfeed_core::vault::to_iso8601(&date),
                tags: input.tags,
                category: input.category,
                feed_source: input.feed_source.filter(|source| !source.is_empty()),
                author: input.metadata.author,
                published: input.metadata.published,
                site: input.metadata.site,
                lang: input.metadata.lang,
                dir: input.metadata.dir,
            }.to_document(&input.body);
            if revision != item.revision || bytes != expected.as_bytes() {
                return Err(ClipError::new("revision_conflict", "Could not resume this save because the clip changed."));
            }
            (item.id, item.relative_path)
        }
        Err(error) => return Err(edit_error(vault, error)),
    };
    Ok(RssSavedClip { clip_id, relative_path })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipperfeed_core::{
        feed::parse_feed, fetcher::FetchResult, AddSubscriptionInput, FetchOutcome,
    };

    #[tokio::test]
    async fn manual_poll_and_entry_commands_share_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("feeds.db");
        let subscriptions = Arc::new(Mutex::new(SubscriptionService::open(&db_path).unwrap()));
        let sub = subscriptions
            .lock()
            .unwrap()
            .add(&AddSubscriptionInput {
                feed_url: "https://example.test/feed.xml".into(),
                title: None,
                topic: None,
                poll_interval_minutes: None,
            })
            .unwrap();
        let entries = EntryService(Arc::new(Mutex::new(FeedStore::open(&db_path).unwrap())));
        let feed = FeedService {
            stop: Default::default(),
            announce: None,
            db_path,
            subscriptions: Arc::clone(&subscriptions),
            fetcher: Arc::new(|_, _, _| {
                Box::pin(async {
                    let report = parse_feed(br#"<rss version="2.0" xmlns:dc="http://purl.org/dc/elements/1.1/"><channel><title>Test</title><link>https://example.test/</link><description>Feed</description><item><guid>test-id</guid><title>Test Entry</title><link>https://example.test/1</link><description>Preview</description><dc:creator>Mara Chen</dc:creator><enclosure url="https://example.test/hero.png" type="image/png" length="64"/></item></channel></rss>"#)?;
                    Ok(FetchResult {
                        outcome: FetchOutcome::Success {
                            etag: None,
                            last_modified: None,
                            new_entries: 0,
                            updated_entries: 0,
                        },
                        entries: report.entries,
                        skipped_unidentifiable: 0,
                        status_code: Some(200),
                    })
                })
            }),
        };
        assert!(feed.poll("missing").await.is_err());
        let status = feed.poll(&sub.id).await.unwrap();
        assert!(status.ok);
        assert_eq!(status.new_entries, 1);
        assert!(subscriptions
            .lock()
            .unwrap()
            .get(&sub.id)
            .unwrap()
            .unwrap()
            .last_fetched_at
            .is_some());
        let rows = entries.list(&sub.id, true).await.unwrap();
        assert_eq!(rows[0].title, "Test Entry");
        assert_eq!(rows[0].authors, ["Mara Chen"]);
        assert_eq!(
            rows[0].image_url.as_deref(),
            Some("https://example.test/hero.png")
        );
        entries.mark_read(&rows[0].id, true).await.unwrap();
        assert!(entries.list(&sub.id, true).await.unwrap().is_empty());
        assert!(entries.list(&sub.id, false).await.unwrap()[0].read);
        assert!(entries.mark_read("missing", true).await.is_err());
    }

    #[tokio::test]
    async fn discovery_refuses_non_web_urls_without_network() {
        let service = DiscoveryService::default();
        assert!(service.discover("file:///feed.xml").await.is_err());
        assert!(service.validate("file:///feed.xml").await.is_err());
    }

    #[tokio::test]
    async fn an_unreadable_address_is_explained_in_plain_words() {
        let missing = DiscoveryService::with_fetcher(Arc::new(|url: &str| {
            let final_url = url.to_owned();
            Box::pin(async move {
                Ok(clipperfeed_core::discovery::FetchedPage { status: 404, body: vec![], content_type: None, final_url })
            })
        }));
        // The real fetcher refuses private addresses without any traffic.
        for service in [missing, DiscoveryService::default()] {
            let said = service.discover("http://127.0.0.1:9/feed?token=secret").await.unwrap_err();
            assert_eq!(said, "That address could not be opened. Check it, or try the home page of the site.");
        }
        let refused = DiscoveryService::default().validate("http://127.0.0.1:9/feed?token=secret").await;
        assert_eq!(refused.unwrap_err(), ADDRESS_UNREADABLE);
    }

    #[test]
    fn clip_list_and_read_use_indexed_ids_and_keep_legacy_notes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vault");
        let capture = root.join("clips").join("Research");
        let journal = root.join("Journal");
        std::fs::create_dir_all(&capture).unwrap();
        std::fs::create_dir_all(&journal).unwrap();
        std::fs::write(capture.join("report.md"),
            "---\r\nid: report\r\ntitle: Report title\r\nurl: https://example.test/report\r\ndate: '2026-12-16'\r\ntags: [Research, Notes]\r\ncategory: Work\r\nfeed_source: https://example.test/feed.xml\r\n---\r\n# Report\r\n").unwrap();
        let mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_750_000_000);
        for (name, markdown) in [
            ("Legacy note.md", "\u{feff}Old clip\r\n"),
            ("Fenced legacy.md", "---\ncategory: Demo\n---\nOld clip\n"),
        ] {
            let path = journal.join(name);
            std::fs::write(&path, markdown).unwrap();
            File::options().write(true).open(path).unwrap().set_modified(mtime).unwrap();
        }
        let outside = dir.path().join("outside.md");
        std::fs::write(&outside, "Outside the vault").unwrap();
        let mut vault = VaultService::new(Some(&dir.path().join("config.json"))).unwrap();
        assert_eq!(
            read_clips(&vault, None, None, None).unwrap_err().code,
            "not_configured"
        );
        vault.choose_vault(&root, None).unwrap();

        let all = read_clips(&vault, None, None, None).unwrap();
        assert_eq!(all.len(), 3);
        let clips = read_clips(&vault, Some("clips"), Some("folder"), None).unwrap();
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].folder, "clips/Research");
        assert_eq!(clips[0].relative_path, "clips/Research/report.md");
        assert_eq!(clips[0].captured_date.as_deref(), Some("2026-12-16"));
        assert_eq!(
            read_clips(&vault, Some("Notes"), Some("tags"), None).unwrap()[0].id,
            "report"
        );
        assert_eq!(
            read_clips(&vault, Some("Work"), Some("category"), None).unwrap()[0].id,
            "report"
        );
        let report = read_clip(&vault, "report").unwrap();
        assert_eq!(report.frontmatter.url, "https://example.test/report");
        assert_eq!(report.markdown, "# Report\r\n");
        for (title, body) in [("Legacy note", "Old clip\r\n"), ("Fenced legacy", "Old clip\n")] {
            let path = format!("Journal/{title}.md");
            let legacy = all.iter().find(|clip| clip.relative_path == path).unwrap();
            assert_eq!(legacy.title, title);
            assert_eq!(legacy.modified_unix, 1_750_000_000);
            assert_eq!(legacy.captured_date.as_deref(), Some("2025-06-15T15:06:40Z"));
            let doc = read_clip(&vault, &legacy.id).unwrap();
            assert_eq!(doc.card.title, legacy.title);
            assert_eq!(doc.card.captured_date, legacy.captured_date);
            assert!(doc.frontmatter.title.is_empty() && doc.frontmatter.date.is_empty());
            assert_eq!(doc.markdown, body);
        }
        assert_eq!(
            read_clip(&vault, &outside.to_string_lossy())
                .unwrap_err()
                .code,
            "clip_unavailable"
        );
        assert!(open_clip_attachment(&vault, "report", "../../../outside.png").is_err());

        std::fs::remove_file(capture.join("report.md")).unwrap();
        assert_eq!(
            read_clip(&vault, "report").unwrap_err().code,
            "clip_unavailable"
        );
        std::fs::rename(&root, dir.path().join("removed-vault")).unwrap();
        assert_eq!(read_clips(&vault, None, None, None).unwrap_err().code, "missing");
    }

    #[test]
    fn guarded_clip_edit_round_trips_rich_editor_markdown() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vault");
        std::fs::create_dir(&root).unwrap();
        let mut vault = VaultService::new(Some(&dir.path().join("config.json"))).unwrap();
        vault.choose_vault(&root, None).unwrap();
        let path = root.join("Round trip.md");
        let header = "---\r\nid: roundtrip\r\ntitle: Round trip # keep comment\r\n---\r\n";
        for (original, edited) in [
            (
                "Opening [linked label](https://example.test/item) and closing.\n",
                "Opening [**linked label**](https://example.test/item) and closing.\n",
            ),
            (
                "Opening [**Important**](https://example.test/item \"Link title\") with doubled  spaces.\r\n\r\n![ ](figure.png)\r\n",
                "My Opening [**Important**](https://example.test/item \"Link title\") with doubled  spaces.\r\n\r\n![ ](figure.png)\r\n",
            ),
            (
                "A note.\n\n| Left | Right |\n| :--- | ---: |\n| One | Two |\n",
                "A note.\n\n| Left | Right |\n| :--- | ---: |\n| One A | Two |\n",
            ),
            ("A\rX\nB\n", "A\rP\rQ\r\n\nB\n"),
            ("A \\*\u{301} B\n", "A  B\n"),
            ("A\rX\nB\n", "A\r\n\nB\n"),
        ] {
            std::fs::write(&path, format!("{header}{original}")).unwrap();
            let doc = read_clip(&vault, "roundtrip").unwrap();
            assert_eq!(doc.markdown, original);
            let request = serde_json::from_value(serde_json::json!({
                "id": doc.card.id, "expected_relative_path": doc.card.relative_path,
                "expected_revision": doc.revision, "body": edited, "properties": {},
            })).unwrap();
            edit_clip(&vault, request, None).unwrap();
            assert_eq!(read_clip(&vault, "roundtrip").unwrap().markdown, edited);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{header}{edited}"));
        }
    }

    #[test]
    fn guarded_clip_edit_exposes_revision_and_maps_refusal_conflict_and_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vault");
        std::fs::create_dir_all(root.join("clips")).unwrap();
        let path = root.join("clips/Report.md");
        let original = concat!(
            "---\r\nid: report\r\ntitle: Report\r\n",
            "url: https://example.test/report\r\ndate: '2026-12-16T10:30:00+03:00'\r\n",
            "tags: [Research]\r\ncategory: &topic Work\r\nother: *topic\r\n---\r\nOld body\r\n",
        );
        std::fs::write(&path, original).unwrap();
        let mut vault = VaultService::new(Some(&dir.path().join("config.json"))).unwrap();
        vault.choose_vault(&root, None).unwrap();
        let doc = read_clip(&vault, "report").unwrap();
        assert_eq!(doc.card.relative_path, "clips/Report.md");
        assert_eq!(doc.markdown, "Old body\r\n");
        assert_eq!(doc.revision, VaultRevision::of_path(&path).unwrap());
        assert!(!doc.read_only);

        let request = |properties| {
            serde_json::from_value(serde_json::json!({
                "id": doc.card.id, "expected_relative_path": doc.card.relative_path,
                "expected_revision": doc.revision, "body": "New body\r\n", "properties": properties,
            })).unwrap()
        };
        let error = edit_clip(&vault, request(serde_json::json!({
            "category": {"operation": "set", "value": "Personal"},
        })), None).unwrap_err();
        assert_eq!(error.code, "unsupported_property_edit");
        assert_eq!(error.property, Some("category"));
        assert_eq!(error.reason.as_deref(), Some("anchor_or_alias"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

        let mut wrong_path = request(serde_json::json!({}));
        wrong_path.expected_relative_path = "clips/Wrong.md".into();
        assert_eq!(edit_clip(&vault, wrong_path, None).unwrap_err().code, "target_unavailable");

        edit_clip(&vault, request(serde_json::json!({})), None).unwrap();
        let latest = read_clip(&vault, "report").unwrap();
        assert_eq!(latest.markdown, "New body\r\n");
        assert_eq!(latest.frontmatter.url, doc.frontmatter.url);
        assert_eq!(latest.revision, VaultRevision::of_path(&path).unwrap());
        assert_ne!(latest.revision, doc.revision);
        assert_eq!(edit_clip(&vault, request(serde_json::json!({})), None).unwrap_err().code, "revision_conflict");

        let mut clear = request(serde_json::json!({
            "url": {"operation": "clear"}, "capture_date": {"operation": "set", "value": "2026-12-19"},
        }));
        clear.expected_revision = latest.revision;
        edit_clip(&vault, clear, None).unwrap();
        let saved = read_clip(&vault, "report").unwrap();
        assert!(saved.frontmatter.url.is_empty());
        assert_eq!(saved.frontmatter.date, "2026-12-19T10:30:00+03:00");
        assert!(std::fs::read_to_string(&path).unwrap().contains("category: &topic Work\r\nother: *topic"));

        let permissions = std::fs::metadata(&path).unwrap().permissions();
        let mut read_only = permissions.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&path, read_only).unwrap();
        let read = read_clip(&vault, "report");
        let mut guarded = request(serde_json::json!({}));
        guarded.expected_revision = saved.revision;
        let refused = edit_clip(&vault, guarded, None);
        std::fs::set_permissions(&path, permissions).unwrap();
        assert!(read.unwrap().read_only);
        assert_eq!(refused.unwrap_err().code, "read_only");
    }
}

pub(crate) fn check_destination(catalog: Option<&crate::catalog::Catalog>, path: &std::path::Path) -> Result<(), ClipError> {
    let invalid = || ClipError::new("invalid_input","Choose a folder outside the encrypted vault.");
    let parent=path.parent().ok_or_else(invalid)?.canonicalize().map_err(|_|invalid())?;
    if !path.is_absolute() || match catalog {
        Some(c) => c.protected_destination(&parent)?,
        None => clipperfeed_core::storage::sealed_at(&parent),
    } {
        return Err(invalid());
    }
    Ok(())
}
