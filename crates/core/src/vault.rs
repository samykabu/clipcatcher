//! Vault management (F01).
//!
//! A vault is a user-selected folder (typically a notes repository). The
//! service creates/validates the folder, ensures `clips/` and `feeds/`
//! subfolders, indexes existing `.md` files, writes new clips with stable
//! logical IDs and collision-safe filenames, and rescans reflecting external
//! edits/moves/deletions without rewriting files.
//!
//! Round-4 strategy (plan/reviews/m1-fix-strategy-r4.md):
//! - #2: every operation holds a [`ValidatedDirectory`] capability (owned OS
//!   handles + directory identity) from first probe through cleanup. String
//!   equality never authorizes a write; handle identity does.
//! - #5: scan/lookup retain readable fallback items and typed issue kinds;
//!   a broken-YAML note may hide a real id, so an unprovable id state refuses
//!   the write instead of answering "absent".
//! - #3: replacements require the caller's complete [`VaultRevision`]
//!   (size + mtime + SHA-256); cooperating writers serialize on a persistent
//!   per-user lock keyed by root identity; publication is staged once,
//!   synced, then committed with ReplaceFileW (Windows) or a preserved
//!   backup (Unix), with a typed recovery outcome on partial completion.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local, SecondsFormat, Utc};
use icu_normalizer::ComposingNormalizerBorrowed;
use icu_properties::{
    props::{DefaultIgnorableCodePoint, GeneralCategory, GeneralCategoryGroup},
    CodePointMapData, CodePointSetData,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::AppConfig;
use crate::error::{Error, Result};
use crate::frontmatter::Frontmatter;
use crate::revision::VaultRevision;

mod clip_edit;
pub mod clip_tree;
mod files;
pub use files::{MovedClip, RemovedClip};

/// A change to an optional clip property.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ClipPropertyEdit<T> {
    #[default]
    Keep,
    Set(T),
    Clear,
}

/// Property changes accompanying a guarded Markdown body save.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClipPropertyEdits {
    pub title: Option<String>,
    pub url: ClipPropertyEdit<String>,
    pub capture_date: ClipPropertyEdit<chrono::NaiveDate>,
    pub tags: Option<Vec<String>>,
    pub category: ClipPropertyEdit<String>,
    pub feed_source: ClipPropertyEdit<String>,
    pub author: ClipPropertyEdit<String>,
    pub published: ClipPropertyEdit<String>,
}

/// Properties supported by the guarded editor, in refusal order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipProperty {
    Title,
    Url,
    CaptureDate,
    Tags,
    Category,
    FeedSource,
    Author,
    Published,
}

/// Source constructs that prevent a safe property edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipEditRefusal {
    AnchorOrAlias,
    MergeAtRoot,
    AmbiguousKey,
    UnlocalizableValue,
    UnsupportedCaptureDate,
}

/// Subfolder (relative to the vault root) where clips are written.
pub const CLIPS_DIR: &str = "clips";
/// Subfolder (relative to the vault root) reserved for feed-related content.
pub const FEEDS_DIR: &str = "feeds";

const BRIDGE_CREATE_STAGE_STEM: &str = "new-bridge-clip.tmp";

/// State of the vault folder as last checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultState {
    /// Vault path set and usable.
    Ready,
    /// No vault has been chosen yet.
    NotConfigured,
    /// Vault path set but the folder is missing.
    Missing,
    /// Vault folder exists but is not writable.
    ReadOnly,
}

/// One indexed Markdown file found by a scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultItem {
    /// Stable logical item id.
    ///
    /// Legacy import policy: a note with frontmatter `id:` uses it; a note
    /// without an id is indexed with a **path-derived synthetic id**
    /// (`path-<hash>`). The synthetic id is only stable while the file stays
    /// at the same relative path — moving a legacy note changes its id, so
    /// id-based writes/lookups must not rely on synthetic ids surviving a
    /// move. Give legacy notes an explicit frontmatter `id:` to make them
    /// stable.
    pub id: String,
    /// True when `id` was derived from the relative path (no frontmatter id).
    pub synthetic_id: bool,
    /// Absolute path of the file.
    pub path: PathBuf,
    /// Path relative to the vault root, slash-separated.
    pub relative_path: String,
    /// File title from frontmatter (empty for notes without one).
    pub title: String,
    /// Last write time (unix seconds), from filesystem metadata.
    pub modified_unix: i64,
    /// Signed filesystem time for local consumers that distinguish unknown dates.
    #[serde(skip)]
    pub indexed_modified_unix: Option<i64>,
    /// Size in bytes at last index (kept consistent with [`VaultItem::revision`]).
    pub size_bytes: u64,
    /// Last write time in unix **milliseconds**, from filesystem metadata.
    pub modified_ms: i64,
    /// Complete content revision of the indexed version (round-4 #3): the
    /// token a caller must hand back to authorize a replacement. Built from
    /// ONE guarded read (parse + hash the same buffer, metadata from the
    /// same handle). A scan token returned to a caller does NOT authorize a
    /// different caller's write by itself.
    pub revision: VaultRevision,
}

/// Typed kinds of scan issues (round-4 #5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanIssueKind {
    /// A directory could not be opened (may hide files claiming any id).
    DirectoryOpenFailed,
    /// A directory entry could not be read during iteration.
    DirectoryEntryFailed,
    /// A markdown file could not be read (sharing violation, permissions).
    ReadFailed,
    /// Frontmatter parse failed; the note is indexed as a legacy fallback
    /// and its id may be hidden from lookup.
    FrontmatterParseFailed,
    /// A persistent protected-replacement recovery record is outstanding.
    RecoveryRequired,
}

/// One read/parse failure encountered while scanning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanIssue {
    /// Path that could not be read or parsed.
    pub path: PathBuf,
    /// Typed issue kind (round-4 #5).
    pub kind: ScanIssueKind,
    /// Human-readable reason.
    pub reason: String,
    /// Logical id affected by a persistent recovery record, if applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_id: Option<String>,
}

/// Result of a full vault scan: indexed items plus surfaced issues.
///
/// Scan errors are **surfaced, not hidden**: a transient read failure must not
/// look like the file was deleted, so callers can distinguish "gone" from
/// "unreadable" via [`ScanReport::issues`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanReport {
    /// Indexed files (readable Markdown, with or without clip metadata).
    pub items: Vec<VaultItem>,
    /// Files/directories that could not be read or parsed during the scan.
    pub issues: Vec<ScanIssue>,
}

/// Files read by an earlier [`VaultService::scan_changed`], by path, with the
/// size and time they had just before that read.
pub type ScanMemo = HashMap<PathBuf, ((u64, std::time::SystemTime), VaultItem)>;

impl ScanReport {
    /// Just the indexed items.
    pub fn items(&self) -> &[VaultItem] {
        &self.items
    }
}

/// Result of writing one clip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteClipResult {
    /// Logical item id (from input, or freshly generated).
    pub id: String,
    /// Absolute path of the written file.
    pub path: PathBuf,
    /// Path relative to the vault root.
    pub relative_path: String,
    /// True when an existing file with the same logical id was replaced.
    pub replaced: bool,
    /// True when the filename was disambiguated (suffix `-2`, `-3`, ...).
    pub collision_renamed: bool,
    /// Complete revision of the ACTUALLY COMMITTED version (round-4 #3):
    /// built from a guarded read of the published bytes, never adopted from
    /// a later external edit.
    pub revision: VaultRevision,
}

/// Input for writing a clip.
#[derive(Debug, Clone, Default)]
pub struct WriteClipInput {
    pub metadata: crate::web_page::PageMetadata,
    /// Logical id. When absent, one is generated. When set and a file with
    /// that id exists, the file is replaced in place (no duplicate).
    pub id: Option<String>,
    /// Clip title; also seeds the filename slug.
    pub title: String,
    /// Source URL of the clipped page.
    pub url: String,
    /// Capture timestamp. Defaults to now (UTC) when absent.
    pub date: Option<DateTime<Utc>>,
    /// Tags; defaults to empty.
    pub tags: Vec<String>,
    /// Optional category.
    pub category: Option<String>,
    /// Feed URL when the clip originated from a subscribed feed.
    pub feed_source: Option<String>,
    /// Markdown body (without frontmatter).
    pub body: String,
    /// Subdirectory inside `clips/` (e.g. a category or date bucket).
    /// Defaults to the clips root. Must stay inside the vault.
    pub subdir: Option<String>,
    /// When true, a same-id replacement proceeds even if the existing file
    /// changed since it was indexed (default false → conflict error). With
    /// no token the authorized snapshot is the version seen at the START of
    /// this operation; subsequent changes are still detected and displaced
    /// bytes preserved.
    pub overwrite: bool,
    /// Expected complete revision of the file being replaced (round-4 #3).
    /// When present, the replacement requires the current file's revision
    /// to match it exactly (hash included); a mismatch is
    /// [`Error::VaultRevisionConflict`] and the original is left intact.
    /// A revision supplied for an ABSENT id is refused (never recreate).
    pub expected_revision: Option<VaultRevision>,
}

// =====================================================================
// Directory capability (round-4 strategy #2)
// =====================================================================

/// A scoped, validated directory capability: owned OS handles + the
/// directory's identity. String equality never authorizes a write; the
/// handle identity does (round-4 #2). Handles are held for ONE operation
/// and released on every exit (RAII).
#[derive(Debug)]
pub struct ValidatedDirectory {
    #[cfg(windows)]
    handle: *mut u8,
    #[cfg(not(windows))]
    handle: std::fs::File,
    /// Display path (for errors); NOT the authority for any operation.
    path: PathBuf,
    /// Encoded identity (Windows: serial+file id; Unix: dev+ino).
    identity: String,
}

impl ValidatedDirectory {
    /// The display path.
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// The encoded identity token.
    pub fn identity(&self) -> &str {
        &self.identity
    }
}

#[cfg(windows)]
impl ValidatedDirectory {
    fn windows(handle: *mut u8, path: PathBuf, identity: (u64, [u8; 16])) -> Self {
        Self {
            handle,
            path,
            identity: crate::config::root_identity::encode(&identity),
        }
    }
}

impl Drop for ValidatedDirectory {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            crate::winfs::CloseHandle(self.handle);
        }
        // Unix: the std::fs::File closes on drop.
    }
}

/// Re-anchor an indexed note beneath the verified root and hold every
/// descendant directory guard through replacement publication.
fn revalidate_existing_leaf(
    root: &ValidatedDirectory,
    existing: &VaultItem,
) -> Result<Vec<ValidatedDirectory>> {
    let relative = existing
        .path
        .strip_prefix(root.path())
        .map_err(|_| Error::VaultPathOutside(existing.path.clone()))?;
    // Strip the final normal component as the leaf; all preceding
    // components become validated parent capabilities.
    let mut parts: Vec<_> = relative
        .components()
        .map(|component| match component {
            std::path::Component::Normal(name) => Ok(name.to_os_string()),
            _ => Err(Error::VaultPathOutside(existing.path.clone())),
        })
        .collect::<Result<Vec<_>>>()?;
    if parts.is_empty() {
        return Err(Error::VaultPathOutside(existing.path.clone()));
    }
    let leaf_name = parts.pop().ok_or_else(|| Error::VaultPathOutside(existing.path.clone()))?;

    let mut guards: Vec<ValidatedDirectory> = Vec::new();
    let mut current = root.path().to_path_buf();
    for part in &parts {
        current.push(part);
        let guard = open_validated_dir(&current)?;
        guards.push(guard);
    }

    let leaf_path = guards
        .last()
        .map(|guard| guard.path().join(&leaf_name))
        .unwrap_or_else(|| root.path().join(&leaf_name));
    if leaf_path != existing.path {
        return Err(Error::VaultIdentityMismatch { path: existing.path.clone() });
    }
    if is_reparse_point(&leaf_path)? {
        return Err(Error::VaultReparsePoint(leaf_path));
    }

    Ok(guards)
}

/// Open a directory as a capability: no-follow, no reparse allowed, no
/// FILE_SHARE_DELETE, identity verified. This is the ONLY way vault
/// operations reach a directory.
#[cfg(windows)]
fn open_validated_dir(path: &Path) -> Result<ValidatedDirectory> {
    // Round-4 flake hardening: retry the directory open while it fails with a
    // transient Windows error (an AV scanner or indexer holds the directory
    // briefly under parallel load). A definitive sharing violation is not
    // retried (it means another handle genuinely holds it).
    let handle = retry_transient_io(|| crate::winfs::open_dir_guard(path))
        .map_err(|e| {
            if crate::winfs::is_sharing_violation(&e) {
                Error::io(
                    path,
                    std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!("directory is held by another handle (sharing violation): {e}"),
                    ),
                )
            } else {
                Error::io(path, e)
            }
        })?;
    let identity = match crate::winfs::inspect_dir_handle(handle) {
        Ok(id) => id,
        Err(e) => {
            unsafe {
                crate::winfs::CloseHandle(handle);
            }
            // Seen on the handle that was opened: a link, and no access problem that may pass.
            if crate::winfs::is_link_error(&e) {
                return Err(Error::VaultReparsePoint(path.to_path_buf()));
            }
            return Err(Error::io(path, e));
        }
    };
    Ok(ValidatedDirectory::windows(handle, path.to_path_buf(), identity))
}

/// Unix: open a directory as a capability (O_RDONLY | O_DIRECTORY |
/// O_NOFOLLOW on the final component; the caller has already validated the
/// chain with no-follow descent).
#[cfg(not(windows))]
fn open_validated_dir(path: &Path) -> Result<ValidatedDirectory> {
    use nix::libc::{O_DIRECTORY, O_NOFOLLOW};
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new().read(true)
        .custom_flags(O_DIRECTORY | O_NOFOLLOW).open(path).map_err(|e| Error::io(path, e))?;
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata().map_err(|e| Error::io(path, e))?;
    let identity = crate::config::root_identity::encode(&(meta.dev(), meta.ino()));
    Ok(ValidatedDirectory {
        handle: file,
        path: path.to_path_buf(),
        identity,
    })
}

/// Encode a Windows identity tuple for comparison/config.
#[cfg(windows)]
fn encode_identity_windows(id: (u64, [u8; 16])) -> String {
    crate::config::root_identity::encode(&id)
}

pub(crate) fn file_identity(file: &fs::File) -> std::io::Result<String> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        crate::winfs::file_identity(file.as_raw_handle().cast()).map(encode_identity_windows)
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        Ok(crate::config::root_identity::encode(&(meta.dev(), meta.ino())))
    }
}

/// Identity of an existing filesystem entry (file or dir), for "did this
/// operation's stage survive substitution?" checks. None when the entry is
/// gone.
pub(crate) fn entry_identity(path: &Path) -> std::io::Result<Option<String>> {
    #[cfg(windows)]
    {
        let handle = match crate::winfs::open_file_read_guard(path) {
            Ok(h) => h,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => {
                // Try as a directory (guards are dir-only).
                match crate::winfs::open_dir_guard(path) {
                    Ok(h) => {
                        let id = crate::winfs::inspect_dir_handle(h);
                        unsafe {
                            crate::winfs::CloseHandle(h);
                        }
                        // A link has no identity here: it is never the entry that was known.
                        return Ok(id.ok().map(encode_identity_windows));
                    }
                    Err(e2) if e2.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(e2) => return Err(e2),
                }
            }
        };
        let result = crate::winfs::file_identity(handle);
        unsafe {
            crate::winfs::CloseHandle(handle);
        }
        Ok(result.ok().map(encode_identity_windows))
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::MetadataExt;
        match fs::symlink_metadata(path) {
            Ok(m) => Ok(Some(crate::config::root_identity::encode(&(m.dev(), m.ino())))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}

// =====================================================================
// Writer serialization lock (round-4 strategy #3, step 1)
// =====================================================================

/// Persistent per-user writer lock, keyed by root identity. ALL ClipCatcher
/// service instances and processes for that user use the SAME lock file
/// (even with different config paths), so cooperating writers serialize on
/// a fixed byte range. The lock file is NEVER unlinked (round-4 #3).
struct WriterLock {
    #[cfg(windows)]
    handle: *mut u8,
    #[cfg(windows)]
    locked: bool,
    #[cfg(not(windows))]
    _file: std::fs::File,
}

impl WriterLock {
    /// Acquire the writer lock for `identity` under the app-data lock dir.
    /// Bounded contention: a short bounded wait, then a busy error.
    fn acquire(identity: &str) -> Result<Self> {
        let dir = crate::paths::app_dir()?;
        fs::create_dir_all(&dir).map_err(|e| Error::io(&dir, e))?;
        // Key by the root identity so different vaults do not block each
        // other, while all writers of ONE vault share the file.
        let safe: String = identity
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let lock_path = dir.join(format!("writers-{safe}.lock"));
        // Create the lock file if needed (never unlinked afterwards).
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&lock_path)
            .map_err(|e| Error::io(&lock_path, e))?;
        #[cfg(windows)]
        {
            let wide = crate::winfs::to_wide(&lock_path);
            let handle = unsafe {
                crate::winfs::CreateFileW(
                    wide.as_ptr(),
                    0xC000_0000, // GENERIC_READ | GENERIC_WRITE
                    0,           // exclusive sharing while locking
                    std::ptr::null(),
                    3, // OPEN_EXISTING
                    0x8000_0000, // FILE_ATTRIBUTE_NORMAL
                    std::ptr::null(),
                )
            };
            if handle.is_null() || handle as isize == crate::winfs::INVALID_HANDLE_VALUE {
                return Err(Error::io(&lock_path, std::io::Error::last_os_error()));
            }
            // Fixed byte range [0, 1): the whole cooperating-writer lock.
            // Bounded contention handling (round-4 #3).
            let start = std::time::Instant::now();
            loop {
                match crate::winfs::try_lock_range(handle, 0, 1) {
                    Ok(true) => return Ok(Self { handle, locked: true }),
                    Ok(false) => {
                        if start.elapsed() >= std::time::Duration::from_secs(2) {
                            unsafe {
                                crate::winfs::CloseHandle(handle);
                            }
                            return Err(Error::VaultBusy {
                                detail: "another ClipCatcher writer holds this vault's lock".into(),
                            });
                        }
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    Err(e) => {
                        unsafe {
                            crate::winfs::CloseHandle(handle);
                        }
                        return Err(Error::io(&lock_path, e));
                    }
                }
            }
        }
        #[cfg(not(windows))]
        {
            let file = fs::OpenOptions::new().write(true).open(&lock_path)
                .map_err(|e| Error::io(&lock_path, e))?;
            let start = std::time::Instant::now();
            loop {
                match file.try_lock() {
                    Ok(()) => return Ok(Self { _file: file }),
                    Err(std::fs::TryLockError::Error(e)) => return Err(Error::io(&lock_path, e)),
                    Err(std::fs::TryLockError::WouldBlock) => {}
                }
                if start.elapsed() >= std::time::Duration::from_secs(2) {
                    return Err(Error::VaultBusy {
                        detail: "another ClipCatcher writer holds this vault's lock".into(),
                    });
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }
}

impl Drop for WriterLock {
    fn drop(&mut self) {
        #[cfg(windows)]
        if self.locked {
            // Release by RAII; do NOT unlink the lock file.
            let _ = crate::winfs::unlock_range(self.handle, 0, 1);
            unsafe {
                crate::winfs::CloseHandle(self.handle);
            }
        }
        // Unix: flock releases when the fd closes (std::fs::File drop).
    }
}

// =====================================================================
// VaultService
// =====================================================================

type PathChange = dyn Fn(&VaultService, Option<&str>, Option<&str>) -> Result<()> + Send + Sync;

/// Manages the user's vault folder.
pub struct VaultService {
    path_change: Option<Box<PathChange>>,
    /// Configured vault root AS CHOSEN (the remembered path).
    vault_path: Option<PathBuf>,
    /// Persisted root identity token (round-4 #2), if bound.
    vault_identity: Option<String>,
    /// Config path used by choose/clear (for persistence).
    config_path: Option<PathBuf>,
}

impl VaultService {
    /// Create a service. If `config_path` is given, the remembered vault is
    /// loaded from that config file; otherwise from the app-data config.
    ///
    /// The remembered path is retained AS CONFIGURED (issue 2): a path that
    /// became missing or a reparse point is refused per operation instead of
    /// silently canonicalizing into a redirect target. The persisted root
    /// identity is loaded beside the path; a legacy path-only config loads
    /// (identity None) and permits validated read-only inspection, but a
    /// write requires explicit reselection ([`Self::choose_vault`]).
    pub fn new(config_path: Option<&Path>) -> Result<Self> {
        let config = match config_path {
            Some(p) => AppConfig::load_from(p)?,
            None => AppConfig::load()?,
        };
        Ok(Self {
            path_change: None,
            vault_path: config.vault_path.clone(),
            vault_identity: config.vault_root_identity.clone(),
            config_path: config_path.map(|p| p.to_path_buf()),
        })
    }

    /// Called under the writer lock before publishing or vacating a path.
    pub fn before_path_change(&mut self, hook: Box<PathChange>) {
        self.path_change = Some(hook);
    }

    fn prepare_paths(&self, root: &Path, from: Option<&Path>, to: Option<&Path>) -> Result<()> {
        if let Some(hook) = &self.path_change {
            hook(self, from.map(|p| relative_path(root, p)).as_deref(),
                to.map(|p| relative_path(root, p)).as_deref())?;
        }
        Ok(())
    }

    /// Current vault path (as configured), if one has been chosen.
    pub fn vault_path(&self) -> Option<&Path> {
        self.vault_path.as_deref()
    }

    /// Open the root as a capability and verify the persisted identity
    /// (round-4 #2 steps 1-3). Returns the capability, or a typed error:
    /// - missing path → [`Error::VaultNotFound`]
    /// - reparse point at the path → [`Error::VaultReparsePoint`]
    /// - different identity at the same path → [`Error::VaultIdentityMismatch`]
    /// - legacy path-only config with `require_identity` →
    ///   [`Error::VaultIdentityMismatch`] (writes require reselection;
    ///   validated read-only inspection is still permitted without it).
    fn require_root_capability(&self, require_identity: bool) -> Result<ValidatedDirectory> {
        let Some(path) = self.vault_path.as_deref() else {
            return Err(Error::VaultNotFound {
                path: PathBuf::new(),
            });
        };
        if !path.exists() {
            return Err(Error::VaultNotFound {
                path: path.to_path_buf(),
            });
        }
        // Open with no-follow + identity inspection (refuses reparse points).
        let dir = open_validated_dir(path)?;
        match (&self.vault_identity, require_identity) {
            (Some(expected), _) if dir.identity != *expected => {
                return Err(Error::VaultIdentityMismatch { path: path.to_path_buf() });
            }
            (None, true) => {
                return Err(Error::VaultIdentityMismatch { path: path.to_path_buf() });
            }
            _ => {}
        }
        Ok(dir)
    }

    /// Current vault state (checked against the filesystem). Read access at
    /// the root and write access at the clips destination are checked
    /// separately; a vault that is readable but has a write-denied `clips/`
    /// still reports [`VaultState::Ready`] — writes then fail with
    /// [`Error::VaultDestinationReadOnly`]. A redirect (reparse point or
    /// identity mismatch) can NEVER report Ready (round-4 #2 step 7).
    pub fn state(&self) -> VaultState {
        match &self.vault_path {
            None => VaultState::NotConfigured,
            Some(path) => {
                if !path.exists() {
                    return VaultState::Missing;
                }
                // Validate through the SAME capability path as every write:
                // a reparse point is never Ready; an identity mismatch is
                // never Ready either.
                match open_validated_dir(path) {
                    Ok(dir) => {
                        if let Some(expected) = &self.vault_identity {
                            if dir.identity != *expected {
                                return VaultState::Missing;
                            }
                        }
                        if !is_readable_dir(&dir) {
                            return VaultState::ReadOnly;
                        }
                        VaultState::Ready
                    }
                    // A link in place of the folder is not the vault, whatever it points at.
                    Err(Error::VaultReparsePoint(_)) => VaultState::Missing,
                    Err(_) => {
                        if path.is_dir() {
                            VaultState::ReadOnly
                        } else {
                            VaultState::Missing
                        }
                    }
                }
            }
        }
    }

    /// Whether the vault root can currently be read (listed), validated
    /// through the same capability path as writes (round-4 #2 step 7: a
    /// redirect cannot report usable).
    pub fn read_available(&self) -> bool {
        match self.require_root_capability(false) {
            Ok(dir) => self.vault_identity.is_none() || is_readable_dir(&dir),
            Err(_) => false,
        }
    }

    /// Whether clips can currently be written into the vault. Checked
    /// without attempting a write, through the SAME root validation as a
    /// write (round-4 #2 step 7):
    /// - missing `clips/`: check add-subdirectory rights on the VERIFIED
    ///   root (non-mutating access check);
    /// - existing `clips/`: check file-creation rights there;
    /// - a redirect (reparse/identity mismatch) reports false.
    pub fn write_available(&self) -> bool {
        let root = match self.require_root_capability(true) {
            Ok(r) => r,
            Err(_) => return false,
        };
        let clips_path = root.path().join(CLIPS_DIR);
        #[cfg(windows)]
        {
            // clips/ present but NOT a directory (e.g. a regular file or a
            // junction squatting the name): never writable. A junction is
            // checked through the capability open (refuses reparse points).
            if clips_path.symlink_metadata().is_ok() && !clips_path.is_dir() {
                return false;
            }
            if clips_path.is_symlink() || is_reparse_point_at(&clips_path) {
                return false;
            }
            // Non-mutating access check on the clips destination (or the
            // root when clips is absent).
            let target: &Path = if clips_path.is_dir() {
                &clips_path
            } else {
                root.path()
            };
            return dir_allows_creation(target);
        }
        #[cfg(not(windows))]
        {
            // Unix: guarded CREATE_NEW probe with immediate cleanup; a
            // cleanup failure is reported as not-writable.
            if !clips_path.exists() {
                return false;
            }
            let probe = clips_path.join(format!("clipperfeed-wprobe-{}.tmp", Uuid::new_v4()));
            match fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
                Ok(_) => fs::remove_file(&probe).is_ok(),
                Err(_) => false,
            }
        }
    }

    /// Choose (or change) the vault folder. Creates the folder if it does
    /// not exist (component-wise, no-follow), ensures `clips/` and `feeds/`
    /// subfolders, persists the path AND root identity together, and
    /// returns the index of existing Markdown files. In-memory state
    /// changes only after persistence succeeds.
    ///
    /// Without an explicit `config_path` the choice goes to the config this
    /// service was opened with, so the next start finds it.
    pub fn choose_vault(&mut self, path: &Path, config_path: Option<&Path>) -> Result<ScanReport> {
        let opened_with = self.config_path.clone();
        let config_path = config_path.or(opened_with.as_deref());
        // Validate the selected root BEFORE any mutation: a reparse-point
        // root is refused (never followed); a missing folder is created
        // component-wise with no-follow checks.
        if is_reparse_point(path)? {
            return Err(Error::VaultReparsePoint(path.to_path_buf()));
        }
        if !path.is_dir() {
            create_dir_chain_no_follow(path)?;
        }
        // Capability open: refuses reparse points, verifies directory type.
        let dir = open_validated_dir(path)?;
        let root = dir.path().canonicalize().map_err(|e| Error::io(path, e))?;
        let identity = dir.identity.clone();

        // Ensure clips/ and feeds/ through component-wise descent from the
        // VERIFIED root (no unchecked create_dir_all in vault traversal).
        // The capability guard is opened on the CANONICAL root so the
        // child opens below resolve under the same verified chain.
        let root_dir = open_validated_dir(&root)?;
        let clips = root.join(CLIPS_DIR);
        ensure_child_dir(&root_dir, &clips)?;
        let feeds = root.join(FEEDS_DIR);
        ensure_child_dir(&root_dir, &feeds)?;

        // Persist the choice (path + identity together) BEFORE publishing
        // in-memory state.
        let mut config = match config_path {
            Some(p) => AppConfig::load_from(p)?,
            None => AppConfig::load()?,
        };
        config.vault_path = Some(root.clone());
        config.vault_root_identity = Some(identity.clone());
        match config_path {
            Some(p) => config.save_to(p)?,
            None => config.save()?,
        }
        self.vault_path = Some(root);
        self.vault_identity = Some(identity);
        self.config_path = config_path.map(|p| p.to_path_buf());

        self.scan()
    }

    /// Forget the configured vault (files are untouched). Clears BOTH the
    /// path and the persisted identity (round-4 #2 step 1).
    pub fn clear_vault(&mut self, config_path: Option<&Path>) -> Result<()> {
        let opened_with = self.config_path.clone();
        let config_path = config_path.or(opened_with.as_deref());
        let mut config = match config_path {
            Some(p) => AppConfig::load_from(p)?,
            None => AppConfig::load()?,
        };
        config.vault_path = None;
        config.vault_root_identity = None;
        match config_path {
            Some(p) => config.save_to(p)?,
            None => config.save()?,
        }
        self.vault_path = None;
        self.vault_identity = None;
        if config_path.is_some() {
            self.config_path = config_path.map(|p| p.to_path_buf());
        }
        Ok(())
    }

    /// Stable identity for read-only consumers, including legacy path-only vaults.
    pub fn read_vault_id(&self) -> Result<String> {
        Ok(self.require_root_capability(false)?.identity().to_owned())
    }

    /// Recursively index `.md`/`.markdown` files (case-insensitive) under
    /// the vault root. Only **read** access to the root is required — a
    /// write-denied vault can still be indexed. Every readable Markdown
    /// file is indexed, even without clip frontmatter; files that cannot be
    /// read or parsed are collected in [`ScanReport::issues`]. The scan
    /// never rewrites files. Descent never follows redirected directories
    /// (round-4 #2 step 5).
    pub fn scan(&self) -> Result<ScanReport> {
        self.scan_files(None, None)
    }

    /// [`scan`](Self::scan) for lists that are only shown: a file with the size
    /// and time in `memo` is not read again. An edit that keeps both stays
    /// unseen, so anything that writes must use `scan`.
    pub fn scan_changed(&self, memo: &mut ScanMemo) -> Result<ScanReport> {
        self.scan_files(Some(memo), None)
    }

    fn scan_files(&self, mut memo: Option<&mut ScanMemo>, readable_id: Option<&str>) -> Result<ScanReport> {
        let root = self.require_root_capability(false)?;
        let mut known = memo.as_deref_mut().map(std::mem::take).unwrap_or_default();
        let mut items = Vec::new();
        let mut issues = Vec::new();
        match crate::config::load_vault_recovery(self.config_path.as_deref()) {
            Ok(recovery) => for record in recovery.records {
                if !record.id.is_empty() {
                    issues.push(ScanIssue {
                        path: record.backup.clone(),
                        kind: ScanIssueKind::RecoveryRequired,
                        recovery_id: Some(record.id.clone()),
                        reason: format!(
                            "unresolved vault recovery for id {:?}: live={}, backup={}, stage={}; {}",
                            record.id,
                            record.live.display(),
                            record.backup.display(),
                            record.stage.display(),
                            record.detail
                        ),
                    });
                }
            },
            Err(Error::VaultRecoveryRequired { live, recoveries, detail }) => {
                issues.push(ScanIssue {
                    path: live,
                    kind: ScanIssueKind::RecoveryRequired,
                    recovery_id: None,
                    reason: format!("{detail}; recovery paths: {}", recoveries.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")),
                });
            }
            Err(e) => issues.push(ScanIssue {
                path: self.config_path.as_deref().unwrap_or_else(|| std::path::Path::new("config.json")).to_path_buf(),
                kind: ScanIssueKind::RecoveryRequired,
                reason: format!("recovery receipt could not be loaded: {e}"),
                recovery_id: None,
            }),
        }
        // Stack of (display path, capability). Each descent opens the child
        // as a capability (no-follow, identity-checked) — a redirected
        // directory is an issue, never followed.
        let root_path = root.path().to_path_buf();
        let mut stack: Vec<(PathBuf, ValidatedDirectory)> =
            vec![(root_path.clone(), root)];
        let clips_path = root_path.join(CLIPS_DIR);
        while let Some((dir_path, dir)) = stack.pop() {
            let entries = match read_dir_guarded(&dir) {
                Ok(entries) => entries,
                Err(e) => {
                    issues.push(ScanIssue {
                        path: dir_path.clone(),
                        kind: ScanIssueKind::DirectoryOpenFailed,
                        reason: format!("directory could not be opened: {e}"),
                        recovery_id: None,
                    });
                    continue;
                }
            };
            // Folders with a key of their own exist below clips/ only.
            let in_clips = crate::storage::within(&dir_path, &clips_path);
            let mut pending = Vec::new();
            for entry in entries {
                let entry = entry;
                let path = entry.path();
                let file_type = match entry.file_type() {
                    Ok(ft) => ft,
                    Err(e) => {
                        issues.push(ScanIssue {
                            path,
                            kind: ScanIssueKind::DirectoryEntryFailed,
                            reason: e.to_string(),
                            recovery_id: None,
                        });
                        continue;
                    }
                };
                // A Windows junction is a link, so is_dir() below would
                // silently skip it. Report the incomplete scan without following it.
                #[cfg(windows)]
                if std::os::windows::fs::FileTypeExt::is_symlink_dir(&file_type) {
                    issues.push(ScanIssue {
                        path,
                        kind: ScanIssueKind::DirectoryOpenFailed,
                        reason: "linked directory cannot be inspected".into(),
                        recovery_id: None,
                    });
                    continue;
                }
                // Round-13 #5: recovery classification applies to FILES only
                // and only to the writer's exact artifact shape — ordinary
                // slugs stay indexable and directories are descended normally.
                let artifact_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let recovery_artifact =
                    !file_type.is_dir() && is_recovery_artifact_name(artifact_name);
                if recovery_artifact {
                    // Round-14 defect B: recovery_id stays None. A guessed
                    // frontmatter id from the artifact bytes is not
                    // trustworthy (the round-12 commented-key layout made
                    // the parser return one id while the claimant read
                    // another); ids are reserved for persisted receipt
                    // records. Refusal is unchanged — resolve_id_in_report
                    // blocks ANY issue before matching any id.
                    issues.push(ScanIssue {
                        path: path.clone(),
                        kind: ScanIssueKind::RecoveryRequired,
                        recovery_id: None,
                        reason: "unresolved protected-replacement artifact; byte content is authoritative".into(),
                    });
                    continue;
                }
                if file_type.is_dir() {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if in_clips {
                        // A folder's own key files are no notes.
                        if name == crate::folder_keys::KEY_DIR && !crate::storage::within(&clips_path, &dir_path) {
                            continue;
                        }
                        // A locked folder is not entered: it gives no item and no
                        // issue, or every lookup by id would become uncertain.
                        if crate::folder_keys::enter(&path) == crate::folder_keys::FolderState::Locked {
                            continue;
                        }
                    }
                    // Round-17 D1: the guarded traversal DESCENDS dot
                    // directories under clips/ (legacy writes landed there
                    // before the destination rule existed). A hidden
                    // directory's CONTENTS may still be readable, and a
                    // hidden note or recovery artifact there must not be
                    // invisible — the old skip returned a confident
                    // "absent" over live hidden notes. Hidden ancestry is
                    // tracked by path component on every descent.
                    let hidden = name.starts_with('.');
                    // No-follow capability open: a symlink/junction child is
                    // an issue, never descended into (round-4 #2 step 5).
                    // Under a hidden ancestry the scan still surfaces the
                    // open failure — the content stays unobservable.
                    match open_validated_dir(&path) {
                        Ok(child) => stack.push((path, child)),
                        Err(e) if hidden => issues.push(ScanIssue {
                            path,
                            kind: ScanIssueKind::DirectoryOpenFailed,
                            reason: format!("hidden directory could not be opened: {e}"),
                            recovery_id: None,
                        }),
                        Err(e) => issues.push(ScanIssue {
                            path,
                            kind: ScanIssueKind::DirectoryOpenFailed,
                            reason: format!("subdirectory could not be validated: {e}"),
                            recovery_id: None,
                        }),
                    }
                } else if file_type.is_file() && is_markdown(&path) {
                    // Round-17 D1: a markdown file whose ancestry includes a
                    // dot directory under clips/ is hidden legacy content —
                    // inspect it without indexing and without replacement.
                    let relative = relative_path(&root_path, &path);
                    // Hidden ancestry = any DIRECTORY component (all but
                    // the file's own name) starts with a dot.
                    let hidden = Path::new(&relative)
                        .parent()
                        .map(|p| {
                            p.components()
                                .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
                        })
                        .unwrap_or(false);
                    if hidden {
                        inspect_hidden_markdown(&path, &root_path, &mut issues, readable_id)?;
                    } else {
                        let stamp = memo.as_ref().and_then(|_| {
                            // Windows already returned this no-follow metadata in the listing.
                            let meta = entry.metadata().ok()?;
                            Some((meta.len(), meta.modified().ok()?))
                        });
                        let unchanged = known.remove(&path).filter(|(old, _)| Some(*old) == stamp);
                        let indexed = match unchanged {
                            Some((_, item)) => Ok((item, None)),
                            None if crate::storage::sealed_at(&path) => {
                                pending.push((path, stamp));
                                continue;
                            }
                            None => index_markdown_file(&path, &root_path),
                        };
                        match indexed {
                            Ok((item, issue)) => {
                                if let Some(i) = issue {
                                    issues.push(i);
                                } else if let (Some(memo), Some(stamp)) = (memo.as_mut(), stamp) {
                                    memo.insert(path, (stamp, item.clone()));
                                }
                                items.push(item);
                            }
                            Err(issue) => issues.push(issue),
                        }
                    }
                }
            }
            // Join before releasing the directory guard. Each reader opens its own leaf.
            if !pending.is_empty() {
                std::thread::scope(|scope| {
                    let root = &root_path;
                    let jobs: Vec<_> = pending.chunks(pending.len().div_ceil(8)).map(|chunk|
                        scope.spawn(move || chunk.iter().map(|(path, stamp)|
                            (path, *stamp, index_markdown_file(path, root))).collect::<Vec<_>>())
                    ).collect();
                    for job in jobs {
                        for (path, stamp, result) in job.join().unwrap() {
                            match result {
                                Ok((item, issue)) => {
                                    if let Some(i) = issue {
                                        issues.push(i);
                                    } else if let (Some(memo), Some(stamp)) = (memo.as_mut(), stamp) {
                                        memo.insert(path.clone(), (stamp, item.clone()));
                                    }
                                    items.push(item);
                                }
                                Err(issue) => issues.push(issue),
                            }
                        }
                    }
                });
            }
        }
        items.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        crate::storage::prune_folders(&root_path);
        Ok(ScanReport { items, issues })
    }

    /// Look up one file by logical id. Errors with
    /// [`Error::AmbiguousVaultId`] when two files declare the same id.
    ///
    /// Round-4 #5: an issue that could hide a file claiming this id (a
    /// directory that could not be opened, a note that could not be read,
    /// or a frontmatter parse failure — the id may be hidden inside broken
    /// YAML) surfaces as [`Error::VaultLookupUncertain`] instead of a
    /// confident "none". A "not found" answer is only given when the scan
    /// was complete AND no broken note could hide the id.
    pub fn find_by_id(&self, id: &str) -> Result<Option<VaultItem>> {
        let report = self.scan()?;
        resolve_id_in_report(&report, id)
    }

    /// Look up the one readable file that claims `id`, to open and show it.
    /// A note that cannot be read or parsed does not stop this; see
    /// `resolve_readable_in_report` for what still does. Never use the answer
    /// to decide that an id is free or to create or replace a clip:
    /// [`find_by_id`](Self::find_by_id) is for that.
    pub fn find_by_id_readable(&self, id: &str) -> Result<Option<VaultItem>> {
        Ok(self.scan_readable(id, false)?.1)
    }

    fn scan_readable(&self, id: &str, to_change: bool) -> Result<(ScanReport, Option<VaultItem>)> {
        let report = self.scan_files(None, Some(id))?;
        let item = resolve_readable_in_report(&report, id, to_change)?;
        Ok((report, item))
    }

    /// Explicitly reconcile and remove an unresolved recovery receipt by ID.
    /// Call this only after the user has resolved every original/recovery artifact.
    pub fn reconcile_vault_recovery(&self, id: &str) -> Result<()> {
        crate::config::reconcile_vault_recovery(self.config_path.as_deref(), id)
    }

    /// Write a clip into the vault (round-4 strategy #3: one publication
    /// sequence).
    ///
    /// 1. Acquire the root guard + the persistent writer lock (keyed by
    ///    root identity) — cooperating ClipCatcher writers serialize.
    /// 2. Under the lock, rescan for the id and apply the decision table:
    ///    new/absent → create with no-clobber; absent + revision → refuse;
    ///    one readable note + matching revision → protected replace;
    ///    one readable note + stale/missing revision → conflict;
    ///    locked/uncertain/duplicate → typed refusal.
    /// 3. Stage once into an exclusive unique non-Markdown sibling, write
    ///    fully, flush + sync_all BEFORE publishing.
    /// 4. Replace with ReplaceFileW + a unique same-directory non-Markdown
    ///    backup of the displaced file; verify the displaced backup against
    ///    the authorized original and the published file against the
    ///    proposed bytes + id; report a typed recovery outcome on partial
    ///    completion.
    pub fn write_clip(&self, input: &WriteClipInput) -> Result<WriteClipResult> {
        self.write_clip_inner(input, None,false)
    }


    /// Edit an existing note using the path and complete revision from its guarded read.
    pub fn edit_clip(
        &self,
        id: &str,
        expected_relative_path: &str,
        expected_revision: &VaultRevision,
        body: &str,
        properties: &ClipPropertyEdits,
    ) -> Result<WriteClipResult> {
        if id.trim().is_empty() || id.contains('\0') {
            return Err(Error::InvalidClipEdit {
                property: None,
                reason: "clip ID must be nonblank and contain no NUL".into(),
            });
        }
        if expected_relative_path.contains(['\\', '\0'])
            || expected_relative_path.split('/').any(|part| matches!(part, "" | "." | ".."))
            || !Path::new(expected_relative_path).components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
        {
            return Err(Error::InvalidClipEdit {
                property: None,
                reason: "expected path must be a slash-separated vault-relative file path".into(),
            });
        }
        VaultRevision::parse(expected_revision)?;

        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        self.require_storage(&root)?;
        let recovery = crate::config::load_vault_recovery(self.config_path.as_deref())?;
        if let Some(record) = recovery.records.iter().find(|record| record.id == id) {
            return Err(Error::VaultRecoveryRequired {
                live: record.live.clone(),
                recoveries: vec![record.backup.clone(), record.stage.clone()],
                detail: record.detail.clone(),
            });
        }
        // The caller names the file and the revision it read, and both are
        // checked below, so a note elsewhere that cannot be read does not
        // stop the edit (see resolve_readable_in_report).
        let (report, existing) = self.scan_readable(id, true)?;
        let existing = existing
            .ok_or_else(|| Error::FileNotFound(root.path().join(expected_relative_path)))?;
        if existing.relative_path != expected_relative_path {
            // The file the caller means may be the one that cannot be read.
            if let Some(issue) = report.issues.first() {
                return Err(lookup_uncertain(id, issue));
            }
            return Err(Error::VaultEditPathMismatch { id: id.into() });
        }
        let parents = revalidate_existing_leaf(&root, &existing)?;
        let parent = parents.last().unwrap_or(&root);
        check_edit_parent(parent).map_err(|e| {
            if edit_write_denied(&e) && parent.path() == root.path() {
                Error::VaultReadOnly { path: parent.path().into() }
            } else {
                edit_open_error(id, parent.path(), e, true)
            }
        })?;
        let mut file = open_edit_file(&existing.path, EditAccess::Write)
            .map_err(|e| edit_open_error(id, &existing.path, e, true))?;
        let original = read_edit_snapshot(&existing.path, &mut file)?;
        if original.meta.permissions().readonly() {
            return Err(Error::VaultDestinationReadOnly { path: existing.path.clone() });
        }
        if original.revision != *expected_revision {
            return Err(edit_conflict(&existing.path));
        }
        let plain = crate::storage::decode(&existing.path, &original.bytes)?;
        let (text, frontmatter) = edit_ownership(&plain, &existing, id)?;
        let candidate = clip_edit::candidate(text, frontmatter, body, properties, || {
            let modified = original.meta.modified().map_err(|e| Error::io(&existing.path, e))?;
            let modified: DateTime<Utc> = modified.into();
            Ok(Frontmatter {
                title: note_name(&existing.path),
                date: modified.to_rfc3339_opts(SecondsFormat::AutoSi, true),
                ..Frontmatter::default()
            })
        })?;
        if candidate.as_bytes() == plain {
            return Ok(WriteClipResult {
                id: id.into(),
                path: existing.path,
                relative_path: existing.relative_path,
                replaced: false,
                collision_renamed: false,
                revision: original.revision,
            });
        }
        self.publish_edit(&existing, file, &original, &candidate)
    }

    fn publish_edit(&self, existing: &VaultItem, file: fs::File, original: &EditSnapshot, candidate: &str) -> Result<WriteClipResult> {
        let id = existing.id.as_str();
        let expected_revision = &original.revision;
        let sealed = crate::storage::encode(&existing.path, candidate.as_bytes())?;
        let staged = crate::config::stage_file(&existing.path, &sealed)
            .map_err(|e| edit_open_error(id, existing.path.parent().unwrap(), e, true))?;
        self.commit_replacement_authorized(
            id,
            existing,
            &staged,
            &sealed,
            &original.bytes,
            #[cfg(windows)]
            None,
            #[cfg(not(windows))]
            (),
            Some(EditAuthorization { file: Some(file), revision: expected_revision }),
        )
    }

    pub(crate) fn configured_vault_id(&self) -> Option<&str> {
        self.vault_identity.as_deref()
    }

    pub(crate) fn create_or_resume_bridge_clip(
        &self,
        input: &WriteClipInput,
        captured_at: &str,
        vault_id: &str,
        fresh:bool,
    ) -> Result<WriteClipResult> {
        if self.configured_vault_id() != Some(vault_id) {
            return Err(Error::VaultIdentityMismatch {
                path: self.vault_path.clone().unwrap_or_default(),
            });
        }
        self.write_clip_inner(input, Some(captured_at),fresh)
    }

    /// Remove a clip the bridge created, only while its bytes are exactly what
    /// was written. `relative` comes from the bridge receipt, never a request.
    pub(crate) fn remove_unchanged_bridge_clip(
        &self,
        sha256: &str,
        vault_id: &str,
        relative: &str,
        mut remove: impl FnMut(&Path) -> std::io::Result<()>,
    ) -> Result<ClipRemoval> {
        let root = self.require_root_capability(true)?;
        if root.identity != vault_id {
            return Err(Error::VaultIdentityMismatch { path: root.path.clone() });
        }
        let outside = || Error::VaultPathOutside(PathBuf::from(relative));
        let parts: Vec<_> = Path::new(relative)
            .components()
            .map(|part| match part {
                std::path::Component::Normal(name) => Ok(name),
                _ => Err(outside()),
            })
            .collect::<Result<_>>()?;
        let [first, folders @ .., name] = parts.as_slice() else {
            return Err(outside());
        };
        if *first != CLIPS_DIR || !is_markdown(Path::new(name)) {
            return Err(outside());
        }
        let _writer = acquire_edit_writer(&root.identity)?;
        // Hold every folder on the way down so none can be swapped for a link.
        let mut guards = Vec::with_capacity(folders.len() + 1);
        let mut current = root.path.clone();
        for part in std::iter::once(first).chain(folders) {
            current.push(part);
            if is_reparse_point(&current)? {
                return Err(Error::VaultReparsePoint(current));
            }
            match open_validated_dir(&current) {
                Ok(guard) => guards.push(guard),
                Err(Error::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(ClipRemoval::Missing);
                }
                Err(error) => return Err(error),
            }
        }
        let path = current.join(name);
        // A locked folder gives nothing up, not even to an undo.
        crate::folder_keys::refuse_locked(&root.path.join(CLIPS_DIR), &current)?;
        if is_reparse_point(&path)? {
            return Ok(ClipRemoval::Changed);
        }
        let mut file = match open_removal_file(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ClipRemoval::Missing);
            }
            Err(error) => return Err(Error::io(&path, error)),
        };
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        std::io::copy(&mut file, &mut digest).map_err(|error| Error::io(&path, error))?;
        if format!("{:x}", digest.finalize()) != sha256 {
            return Ok(ClipRemoval::Changed);
        }
        // The open file denies writers, so these are still the bytes on disk.
        // A sharing violation can happen at deletion too. Never retry on a replacement.
        let removed = retry_transient_io(|| {
            let original = file_identity(&file)?;
            if entry_identity(&path)? != Some(original) {
                return Ok(false);
            }
            remove(&path).map(|()| true)
        }).map_err(|error| {
            #[cfg(windows)]
            if crate::winfs::is_link_error(&error) {
                return Error::VaultReparsePoint(path.clone());
            }
            Error::io(&path, error)
        })?;
        if !removed {
            return Ok(ClipRemoval::Changed);
        }
        drop(file);
        if path.exists() {
            return Err(Error::io(&path, std::io::Error::other("the file is still there")));
        }
        Ok(ClipRemoval::Removed)
    }

    /// [`Self::remove_unchanged_bridge_clip`] for a clip known by its id
    /// only: a save into a folder with its own key keeps no path in any
    /// receipt, so the clip is looked up where it lies now.
    pub(crate) fn remove_unchanged_clip_by_id(
        &self,
        id: &str,
        sha256: &str,
        remove: impl FnMut(&Path) -> std::io::Result<()>,
    ) -> Result<ClipRemoval> {
        let Some(vault_id) = self.configured_vault_id().map(str::to_owned) else {
            return Err(Error::VaultNotFound { path: self.vault_path.clone().unwrap_or_default() });
        };
        let Some(item) = resolve_id_in_report(&self.scan()?, id)? else {
            return Ok(ClipRemoval::Missing);
        };
        self.remove_unchanged_bridge_clip(sha256, &vault_id, &item.relative_path, remove)
    }

    fn write_clip_inner(
        &self,
        input: &WriteClipInput,
        captured_at: Option<&str>,
        fresh:bool,
    ) -> Result<WriteClipResult> {
        if input.title.trim().is_empty() {
            return Err(Error::InvalidFeedUrl(
                "clip title must not be empty".into(),
            ));
        }
        // Round-4 #3: a revision or overwrite without a nonempty target id
        // is invalid input.
        if (input.expected_revision.is_some() || input.overwrite)
            && input.id.as_deref().map(|s| s.trim().is_empty()).unwrap_or(true)
        {
            return Err(Error::InvalidFeedUrl(
                "expected_revision/overwrite require a nonempty target id".into(),
            ));
        }
        if let Some(token) = &input.expected_revision {
            VaultRevision::parse(token)?;
        }
        let date = input.date.unwrap_or_else(Utc::now);
        let id = input
            .id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        // Step 1: root guard + writer lock keyed by root identity.
        let root = self.require_root_capability(true)?;
        let _writer = WriterLock::acquire(&root.identity)?;
        self.require_storage(&root)?;

        // Outstanding recovery is an uncertainty for this logical id and
        // must block both forced and ordinary writes until resolved.
        match crate::config::load_vault_recovery(self.config_path.as_deref()) {
            Ok(recovery) => if let Some(record) = recovery.records.iter().find(|r| r.id == id)
            {
                return Err(Error::VaultRecoveryRequired {
                    live: record.live.clone(),
                    recoveries: vec![record.backup.clone(), record.stage.clone()],
                    detail: record.detail.clone(),
                });
            },
            Err(e @ Error::VaultRecoveryRequired { .. }) => return Err(e),
            Err(e) => return Err(e),
        }

        // Round-15 defect D: apply the SHARED destination rule (the one the
        // bridge client and the host enforce) to the ORIGINAL subdir input
        // BEFORE any folder creation. A destination the core would accept
        // but the scan can never index (e.g. a dot-prefixed segment after
        // trimming, a blank segment, a leading `clips` segment) would hide
        // the note and its recovery artifacts forever — refuse it here,
        // where nothing has been created yet.
        validate_destination_segments(input.subdir.as_deref())?;

        // Step 2: rescan for the id UNDER the lock and apply the decision
        // table. The scan runs through the same validated descent.
        // A fresh random id needs no lookup. The publish is still create-only.
        if (input.id.is_none()||fresh) && crate::storage::vault_encrypted(root.path()) {
            return self.create_new_clip(&root,input,&id,date,captured_at);
        }
        let report = self.scan()?;
        let existing = if input.id.is_some() {
            // Round-13 #5: ONE unresolved-issue rule shared with lookup —
            // resolve_id_in_report refuses ANY issue before matching, so the
            // pre-check duplicates it.
            resolve_id_in_report(&report, &id)?
        } else {
            None
        };

        if let Some(existing_item) = existing {
            if captured_at.is_some() {
                // A pending receipt can outlive publication. Recover the path under the
                // writer lock without authorizing a replacement of the existing note.
                let _guards = revalidate_existing_leaf(&root, &existing_item)?;
                if crate::storage::sealed_at(&existing_item.path) {
                    let (_, snapshot) = snapshot_at(&existing_item.path, EditAccess::Read)?;
                    if crate::storage::decode(&existing_item.path, &snapshot.bytes)? != new_clip_document(input,&id,date,captured_at).as_bytes() {
                        return Err(edit_conflict(&existing_item.path));
                    }
                }
                return Ok(WriteClipResult {
                    id,
                    path: existing_item.path,
                    relative_path: existing_item.relative_path,
                    replaced: false,
                    collision_renamed: false,
                    revision: existing_item.revision,
                });
            }
            return self.replace_existing(&root, input, &id, &existing_item, date);
        }

        // Absent id.
        //
        // Round-4 decision table: revision supplied for an ABSENT id →
        // missing target. Never recreate, suffix or switch to create.
        // Round-14 #3 control: overwrite ALONE for a truly absent target
        // is also missing target (it was silently creating). But a target
        // that EXISTS in some unobservable form — a directory squatting
        // the id's filename, or an unreadable note — must keep its typed
        // failure (Io / VaultDestinationReadOnly) instead of being
        // misreported as a missing target.
        if input.expected_revision.is_some() || input.overwrite {
            if let Some(blocker) = self.find_unindexable_target_blocker(&root, input, date) {
                return Err(blocker);
            }
            return Err(Error::FileNotFound(
                root.path().join(CLIPS_DIR).join(format!("{id}.md")),
            ));
        }
        // Explicit create with a supplied id and no token is create-only.
        self.create_new_clip(&root, input, &id, date, captured_at)
    }

    /// Round-14 #3 control, round-15 defect E fix: before reporting a
    /// truly-absent target as missing, detect an unobservable target that
    /// EXISTS on disk but is invisible to the scan — a directory squatting
    /// a filename the ACTUAL create loop would use. The scan never indexes
    /// directories, so a squatting directory (e.g. a replaced target that
    /// became one) would otherwise be misreported as a missing target,
    /// hiding the real destination failure.
    ///
    /// Round-15 constraints (defect E):
    /// - STRICTLY read-only: the probe only stats; it never resolves or
    ///   creates directories (a nonexistent subdir yields no blocker — the
    ///   refusal must leave the tree unchanged).
    /// - Mirrors the create loop's collision-advance semantics: suffix N is
    ///   considered ONLY when every name base..N-1 exists as a file. An
    ///   unrelated directory at a name the loop would never reach (e.g.
    ///   `<base>-1000.md` while the base name is free) is NOT a blocker.
    /// - The id-named candidate counts only when the dir is the ONLY entry
    ///   claiming the id's filename space — a directory squatting the
    ///   id-named file that the create path could take over (the
    ///   integration.rs replaced-target scenario) is the unobservable
    ///   target.
    fn find_unindexable_target_blocker(
        &self,
        root: &ValidatedDirectory,
        input: &WriteClipInput,
        date: DateTime<Utc>,
    ) -> Option<Error> {
        // Read-only resolution of the subdir: when the requested subdir
        // does not exist (or cannot be stat'd) there is no blocker and no
        // folder may be created during the refusal.
        let subdir_dir = resolve_subdir_read_only(root, input.subdir.as_deref())?;
        // Round-17 E1: probe EXACTLY the reachable candidates the create
        // loop would use — the shared dated-title base name from the
        // REQUEST, walked B.md, B-2.md, ... The speculative `<id>.md`
        // check is REMOVED: the create loop never derives a filename from
        // the id, so an id-named directory the walk would never reach is
        // not a blocker (only a directory AT a reachable candidate is).
        for candidate in create_candidate_paths(&subdir_dir, input, date) {
            match fs::symlink_metadata(&candidate) {
                Ok(meta) if meta.is_dir() => {
                    return Some(Error::VaultDestinationReadOnly { path: candidate });
                }
                Ok(_) => continue, // confirmed FILE claimant: keep walking
                Err(_) => return None, // first free name: no blocker
            }
        }
        None
    }

    /// Protected replacement of one existing note (round-4 #3 steps 4-8).
    fn replace_existing(
        &self,
        root: &ValidatedDirectory,
        input: &WriteClipInput,
        id: &str,
        existing: &VaultItem,
        date: DateTime<Utc>,
    ) -> Result<WriteClipResult> {
        // Authorize: the caller's token, or (overwrite without token) the
        // version seen at the START of this operation.
        //
        // Round-4 flake hardening: the initial revision read (and the guarded
        // target open below) can hit a transient ERROR_ACCESS_DENIED while an
        // AV scanner or indexer holds the file briefly under parallel load; a
        // bounded retry keeps a transient hold from surfacing as a hard Io
        // error. Sharing/lock violations stay definitive (no retry).
        let authorized: VaultRevision = match (&input.expected_revision, input.overwrite) {
            (Some(token), _) => token.clone(),
            (None, true) => VaultRevision::of_path(&existing.path)?,
            (None, false) => {
                // Ordinary save without token: the target exists and the
                // caller never proved it saw the current version → conflict.
                return Err(Error::VaultRevisionConflict {
                    path: existing.path.clone(),
                });
            }
        };

        // Re-anchor the scanned leaf under the verified root before any
        // stage or publish operation. Keeping the parent capability alive
        // prevents a moved/substituted parent from being used through a
        // pathname that happens to begin with the vault root.
        let _parent_guards = revalidate_existing_leaf(root, existing)?;

        // Re-open the target through a guard and read the CURRENT bytes
        // through it: ONE handle provides bytes + metadata (round-4 #3).
        #[cfg(windows)]
        let target_handle = {
            let target = retry_transient_io(|| {
                crate::winfs::open_file_no_delete_guard(&existing.path)
            })
            .map_err(|e| -> Error {
                if crate::winfs::is_sharing_violation(&e) {
                    Error::VaultLookupUncertain {
                        id: id.to_string(),
                        reason: format!("target is held by another handle: {e}"),
                    }
                } else if e.kind() == std::io::ErrorKind::NotFound {
                    Error::FileNotFound(existing.path.clone())
                } else {
                    Error::io(&existing.path, e)
                }
            })?;
            target
        };

        let (current_bytes, displaced_bytes) = {
            #[cfg(windows)]
            let (b, d) = {
                let b = crate::winfs::read_handle_all(target_handle).map_err(|e| {
                    unsafe {
                        crate::winfs::CloseHandle(target_handle);
                    }
                    Error::io(&existing.path, e)
                })?;
                // The displaced bytes are the same buffer we authorized.
                (b.clone(), b)
            };
            #[cfg(not(windows))]
            let (b, d) = {
                let b = fs::read(&existing.path).map_err(|e| Error::io(&existing.path, e))?;
                (b.clone(), b)
            };
            (b, d)
        };
        let current_meta = fs::metadata(&existing.path).map_err(|e| Error::io(&existing.path, e))?;
        let current = VaultRevision::from_bytes_and_meta(&current_bytes, &current_meta);
        if current != authorized {
            #[cfg(windows)]
            unsafe {
                crate::winfs::CloseHandle(target_handle);
            }
            return Err(Error::VaultRevisionConflict {
                path: existing.path.clone(),
            });
        }

        // Verify the leaf still claims the requested id.
        let plain = crate::storage::decode(&existing.path, &displaced_bytes)?;
        let displaced_text = std::str::from_utf8(&plain)
            .map_err(|e| Error::io(&existing.path, std::io::Error::new(std::io::ErrorKind::InvalidData, e)))?;
        let (displaced_fm, _) = match Frontmatter::parse(displaced_text) {
            Ok(v) => v,
            Err(e) => {
                #[cfg(windows)]
                unsafe {
                    crate::winfs::CloseHandle(target_handle);
                }
                return Err(Error::VaultLookupUncertain {
                    id: id.to_string(),
                    reason: format!("target's frontmatter is no longer parseable: {e}"),
                });
            }
        };
        if displaced_fm.id.as_deref() != Some(id) {
            #[cfg(windows)]
            unsafe {
                crate::winfs::CloseHandle(target_handle);
            }
            return Err(Error::VaultLookupUncertain {
                id: id.to_string(),
                reason: "target no longer claims the requested id".into(),
            });
        }

        // Build the proposed document.
        let fm = Frontmatter {
            id: Some(id.to_string()),
            title: input.title.clone(),
            url: input.url.clone(),
            date: to_iso8601(&date),
            tags: input.tags.clone(),
            category: input.category.clone().filter(|s| !s.is_empty()),
            feed_source: input.feed_source.clone().filter(|s| !s.is_empty()),
            author: input.metadata.author.clone(),
            published: input.metadata.published.clone(),
            site: input.metadata.site.clone(),
            lang: input.metadata.lang.clone(),
            dir: input.metadata.dir.clone(),
        };
        let doc = fm.to_document(&input.body);
        let sealed = crate::storage::encode(&existing.path, doc.as_bytes())?;
        let proposed_bytes = sealed.as_slice();

        // Stage once into an exclusive unique non-Markdown sibling of the
        // target (round-4 #3 step 3).
        let staged = match crate::config::stage_file(&existing.path, proposed_bytes) {
            Ok(s) => s,
            Err(e) => {
                #[cfg(windows)]
                unsafe {
                    crate::winfs::CloseHandle(target_handle);
                }
                return Err(Error::io(&existing.path, e));
            }
        };

        // Steps 5-8: commit (platform-specific preservation semantics).
        self.commit_replacement(
            id,
            existing,
            &staged,
            proposed_bytes,
            &displaced_bytes,
            #[cfg(windows)]
            target_handle,
            #[cfg(unix)]
            (),
        )
    }

    /// Commit a staged replacement (round-4 #3 steps 5-8). Consumes the
    /// stage and the target guard handle (Windows); releases both on every
    /// exit path.
    #[cfg(windows)]
    fn commit_replacement(
        &self,
        id: &str,
        existing: &VaultItem,
        staged: &crate::config::StagedFile,
        proposed_bytes: &[u8],
        displaced_bytes: &[u8],
        target_handle: *mut u8,
    ) -> Result<WriteClipResult> {
        self.commit_replacement_authorized(
            id, existing, staged, proposed_bytes, displaced_bytes, Some(target_handle), None,
        )
    }

    #[cfg(windows)]
    fn commit_replacement_authorized(
        &self,
        id: &str,
        existing: &VaultItem,
        staged: &crate::config::StagedFile,
        proposed_bytes: &[u8],
        displaced_bytes: &[u8],
        capture_target: Option<*mut u8>,
        mut edit: Option<EditAuthorization<'_>>,
    ) -> Result<WriteClipResult> {
        // Unique same-directory non-Markdown backup name tied to the
        // operation (round-4 #3 step 5).
        let backup_name = format!(
            "clipperfeed-{}.backup-{}",
            existing
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("note"),
            Uuid::new_v4()
        );
        let backup_path = existing.path.with_file_name(&backup_name);

        if let Some(edit) = &mut edit {
            check_edit_before_publication(existing, staged, edit)?;
            // ReplaceFileW requires releasing our no-delete handle.
            drop(edit.file.take());
            #[cfg(test)]
            edit_publication_hook(EditPublicationPoint::BeforePublish, &existing.path);
        } else {
            let target_handle = capture_target.expect("capture replacement requires its target handle");
            // Re-read through the still-open target handle after staging. If an
            // editor changed the live note during staging, abandon only our stage
            // and leave the editor's exact bytes at the original path.
            let current_after_stage = match crate::winfs::read_handle_all(target_handle) {
                Ok(bytes) => bytes,
                Err(e) => {
                    unsafe { crate::winfs::CloseHandle(target_handle); }
                    let _ = staged.remove_if_still_ours();
                    return Err(Error::io(&existing.path, e));
                }
            };
            if current_after_stage != displaced_bytes {
                unsafe { crate::winfs::CloseHandle(target_handle); }
                let _ = staged.remove_if_still_ours();
                return Err(Error::VaultRevisionConflict {
                    path: existing.path.clone(),
                });
            }

            // Release the no-delete guard before ReplaceFileW: the guard's
            // share mode would block the service's own replacement. The
            // final check-to-replace gap is closed by ReplaceFileW itself
            // (atomic replace-or-fail with backup).
            unsafe {
                crate::winfs::CloseHandle(target_handle);
            }
        }

        match crate::winfs::replace_file(&existing.path, staged.path(), &backup_path) {
            crate::winfs::ReplaceOutcome::Success => {}
            crate::winfs::ReplaceOutcome::PartialMoveReplacement2 => {
                if edit.is_some() {
                    return Err(self.edit_recovery(
                        id, existing, staged, &backup_path,
                        "ReplaceFileW reported a partial replacement".into(),
                    ));
                }
                // Step 8: the original may now carry its backup name.
                // Inspect actual surviving identities before cleanup.
                let mut recoveries = Vec::new();
                if existing.path.exists() {
                    recoveries.push(existing.path.clone());
                }
                if backup_path.exists() {
                    recoveries.push(backup_path.clone());
                }
                recoveries.push(staged.path().to_path_buf());
                let recovery_detail = format!(
                        "ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 during replacement of id {id:?}; \
                         inspect surviving identities before any cleanup"
                    );
                let record = crate::config::VaultRecoveryRecord {
                    id: id.to_string(),
                    live: existing.path.clone(),
                    backup: backup_path.clone(),
                    stage: staged.path().to_path_buf(),
                    detail: recovery_detail.clone(),
                };
                if let Err(receipt_error) = crate::config::save_vault_recovery(self.config_path.as_deref(), record) {
                    return Err(receipt_error);
                }
                return Err(Error::VaultRecoveryRequired {
                    live: existing.path.clone(),
                    recoveries,
                    detail: recovery_detail,
                });
            }
            crate::winfs::ReplaceOutcome::Failed(e) => {
                if let Some(edit) = &edit {
                    let live_matches = snapshot_at(&existing.path, EditAccess::Read)
                        .is_ok_and(|(_, snapshot)| snapshot.revision == *edit.revision);
                    if !live_matches || fs::symlink_metadata(&backup_path).is_ok() {
                        return Err(self.edit_recovery(
                            id, existing, staged, &backup_path,
                            format!("failed replacement could not verify the authorized live file: {e}"),
                        ));
                    }
                    let _ = staged.remove_if_still_ours();
                    return Err(edit_open_error(id, &existing.path, e, true));
                }
                // Ordinary pre-commit failure: original intact, abandon
                // only the owned stage.
                let _ = staged.remove_if_still_ours();
                return Err(Error::io(&existing.path, e));
            }
        }

        let committed = if let Some(edit) = &edit {
            #[cfg(test)]
            edit_publication_hook(EditPublicationPoint::BeforeVerify, &existing.path);
            Some(verify_edit_publication(id, existing, &backup_path, proposed_bytes, edit.revision)
                .map_err(|detail| self.edit_recovery(id, existing, staged, &backup_path, detail))?)
        } else {
            // Step 6: verify the displaced backup against the authorized
            // original AND the published file against proposed bytes + id.
            let mut problems: Vec<String> = Vec::new();
            match fs::read(&backup_path) {
                Ok(b) if b == displaced_bytes => {}
                Ok(_) => problems.push("displaced backup does not match the authorized original".to_string()),
                Err(e) => problems.push(format!("displaced backup unreadable: {e}")),
            }
            let published = fs::read(&existing.path);
            match &published {
                Ok(b) if b == proposed_bytes => {}
                Ok(_) => problems.push("published file does not match the proposed bytes".to_string()),
                Err(e) => problems.push(format!("published file unreadable: {e}")),
            }
            if let Ok(b) = &published {
                let decoded = crate::storage::decode(&existing.path, b).unwrap_or_default();
                if let Ok(text) = std::str::from_utf8(&decoded) {
                    match Frontmatter::parse(text) {
                        Ok((fm, _)) if fm.id.as_deref() == Some(id) => {}
                        Ok(_) => problems.push("published file does not claim the id".to_string()),
                        Err(e) => problems.push(format!("published frontmatter unparseable: {e}")),
                    }
                }
            }

            if !problems.is_empty() {
                // Step 7: distinct recovery outcome. Preserve ALL potentially
                // authoritative bytes; never auto-overwrite a third edit.
                let mut recoveries = vec![backup_path.clone()];
                if existing.path.exists() {
                    recoveries.push(existing.path.clone());
                }
                let _ = staged.remove_if_still_ours();
                let detail = problems.join("; ");
                let record = crate::config::VaultRecoveryRecord {
                    id: id.to_string(),
                    live: existing.path.clone(),
                    backup: backup_path.clone(),
                    stage: staged.path().to_path_buf(),
                    detail: detail.clone(),
                };
                if let Err(receipt_error) = crate::config::save_vault_recovery(self.config_path.as_deref(), record) {
                    return Err(receipt_error);
                }
                return Err(Error::VaultRecoveryRequired {
                    live: existing.path.clone(),
                    recoveries,
                    detail,
                });
            }

            None
        };

        // Clean success: remove the (now proven redundant) backup under
        // exclusive control. The stage was consumed by ReplaceFileW.
        if backup_path.exists() {
            fs::remove_file(&backup_path).map_err(|e|Error::io(&backup_path,e))?;
        }

        // Build the committed revision from the actual published bytes.
        let (_published_guard, revision) = match committed {
            Some((guard, revision)) => (Some(guard), revision),
            None => {
                let revision = VaultRevision::of_path(&existing.path)?;
                (None, revision)
            }
        };
        Ok(WriteClipResult {
            id: id.to_string(),
            path: existing.path.clone(),
            relative_path: existing.relative_path.clone(),
            replaced: true,
            collision_renamed: false,
            revision,
        })
    }

    /// Commit a staged replacement (Unix: preserved-backup equivalent;
    /// round-4 #3 "On other platforms require an equivalent preservation
    /// mechanism").
    #[cfg(not(windows))]
    fn commit_replacement(
        &self,
        id: &str,
        existing: &VaultItem,
        staged: &crate::config::StagedFile,
        proposed_bytes: &[u8],
        displaced_bytes: &[u8],
        _target_guard: (),
    ) -> Result<WriteClipResult> {
        self.commit_replacement_authorized(
            id, existing, staged, proposed_bytes, displaced_bytes, _target_guard, None,
        )
    }

    #[cfg(not(windows))]
    fn commit_replacement_authorized(
        &self,
        id: &str,
        existing: &VaultItem,
        staged: &crate::config::StagedFile,
        proposed_bytes: &[u8],
        displaced_bytes: &[u8],
        _target_guard: (),
        mut edit: Option<EditAuthorization<'_>>,
    ) -> Result<WriteClipResult> {
        if edit.is_none() {
            let current_after_stage = match fs::read(&existing.path) {
                Ok(bytes) => bytes,
                Err(e) => {
                    let _ = staged.remove_if_still_ours();
                    return Err(Error::io(&existing.path, e));
                }
            };
            if current_after_stage != displaced_bytes {
                let _ = staged.remove_if_still_ours();
                return Err(Error::VaultRevisionConflict {
                    path: existing.path.clone(),
                });
            }

        }

        let backup_name = format!(
            "clipperfeed-{}.backup-{}",
            existing
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("note"),
            Uuid::new_v4()
        );
        let backup_path = existing.path.with_file_name(&backup_name);
        if let Some(edit) = &mut edit {
            check_edit_before_publication(existing, staged, edit)?;
            #[cfg(test)]
            edit_publication_hook(EditPublicationPoint::BeforePublish, &existing.path);
        }
        // Preserve the displaced original under the recovery name FIRST.
        if let Err(e) = fs::rename(&existing.path, &backup_path) {
            if let Some(edit) = &edit {
                if !snapshot_at(&existing.path, EditAccess::Verify)
                    .is_ok_and(|(_, snapshot)| snapshot.revision == *edit.revision)
                {
                    return Err(self.edit_recovery(
                        id, existing, staged, &backup_path,
                        format!("failed displacement could not verify the authorized live file: {e}"),
                    ));
                }
                let _ = staged.remove_if_still_ours();
                return Err(edit_open_error(id, &existing.path, e, true));
            }
            let _ = staged.remove_if_still_ours();
            return Err(Error::io(&existing.path, e));
        }
        #[cfg(test)]
        if edit.is_some() {
            edit_publication_hook(EditPublicationPoint::AfterDisplace, &existing.path);
        }
        // Publish the stage with no-clobber (hard-link claim on Unix).
        if let Err(e) = crate::config::publish_no_clobber(staged.path(), &existing.path) {
            if let Some(edit) = &edit {
                let backup_matches = snapshot_at(&backup_path, EditAccess::Verify)
                    .is_ok_and(|(_, snapshot)| snapshot.revision == *edit.revision);
                if !backup_matches || crate::config::publish_no_clobber(&backup_path, &existing.path).is_err() {
                    return Err(self.edit_recovery(
                        id, existing, staged, &backup_path,
                        format!("could not publish or safely restore the displaced note: {e}"),
                    ));
                }
                let _ = staged.remove_if_still_ours();
                return Err(edit_open_error(id, &existing.path, e, true));
            }
            // Roll back: restore the displaced original from the backup.
            let _ = fs::rename(&backup_path, &existing.path);
            let _ = staged.remove_if_still_ours();
            return Err(Error::io(&existing.path, e));
        }
        let committed = if let Some(edit) = &edit {
            #[cfg(test)]
            edit_publication_hook(EditPublicationPoint::BeforeVerify, &existing.path);
            Some(verify_edit_publication(id, existing, &backup_path, proposed_bytes, edit.revision)
                .map_err(|detail| self.edit_recovery(id, existing, staged, &backup_path, detail))?)
        } else {
            // Verify (same contract as Windows).
            let mut problems = Vec::new();
            match fs::read(&backup_path) {
                Ok(b) if b == displaced_bytes => {}
                Ok(_) => problems.push("displaced backup does not match the authorized original".to_string()),
                Err(e) => problems.push(format!("displaced backup unreadable: {e}")),
            }
            match fs::read(&existing.path) {
                Ok(b) if b == proposed_bytes => {}
                Ok(_) => problems.push("published file does not match the proposed bytes".to_string()),
                Err(e) => problems.push(format!("published file unreadable: {e}")),
            }
            if !problems.is_empty() {
                let mut recoveries = vec![backup_path.clone()];
                if existing.path.exists() {
                    recoveries.push(existing.path.clone());
                }
                let _ = staged.remove_if_still_ours();
                let detail = problems.join("; ");
                let record = crate::config::VaultRecoveryRecord {
                    id: id.to_string(),
                    live: existing.path.clone(),
                    backup: backup_path.clone(),
                    stage: staged.path().to_path_buf(),
                    detail: detail.clone(),
                };
                if let Err(receipt_error) = crate::config::save_vault_recovery(self.config_path.as_deref(), record) {
                    return Err(receipt_error);
                }
                return Err(Error::VaultRecoveryRequired {
                    live: existing.path.clone(),
                    recoveries,
                    detail,
                });
            }
            None
        };
        if backup_path.exists() {
            fs::remove_file(&backup_path).map_err(|e|Error::io(&backup_path,e))?;
        }
        let (_published_guard, revision) = match committed {
            Some((guard, revision)) => (Some(guard), revision),
            None => {
                let revision = VaultRevision::of_path(&existing.path)?;
                (None, revision)
            }
        };
        Ok(WriteClipResult {
            id: id.to_string(),
            path: existing.path.clone(),
            relative_path: existing.relative_path.clone(),
            replaced: true,
            collision_renamed: false,
            revision,
        })
    }


    fn edit_recovery(
        &self,
        id: &str,
        existing: &VaultItem,
        staged: &crate::config::StagedFile,
        backup: &Path,
        mut detail: String,
    ) -> Error {
        let recoveries = [existing.path.as_path(), backup, staged.path()]
            .into_iter()
            .filter(|path| !matches!(
                fs::symlink_metadata(path),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            ))
            .map(Path::to_path_buf)
            .collect();
        let record = crate::config::VaultRecoveryRecord {
            id: id.into(),
            live: existing.path.clone(),
            backup: backup.into(),
            stage: staged.path().into(),
            detail: detail.clone(),
        };
        if let Err(error) = crate::config::save_vault_recovery(self.config_path.as_deref(), record) {
            detail.push_str(&format!("; recovery receipt could not be saved: {error}"));
        }
        Error::VaultRecoveryRequired { live: existing.path.clone(), recoveries, detail }
    }

    /// Create a NEW clip (absent id, no expected revision): stage once,
    /// publish no-clobber, retry suffixed names only for a confirmed
    /// different filename claimant (round-4 #3 step 3).
    fn create_new_clip(
        &self,
        root: &ValidatedDirectory,
        input: &WriteClipInput,
        id: &str,
        date: DateTime<Utc>,
        captured_at: Option<&str>,
    ) -> Result<WriteClipResult> {
        let subdir_dir = self.resolve_subdir_capability(root, input.subdir.as_deref())?;
        let doc = new_clip_document(input, id, date, captured_at);

        // Claim the filename atomically, retrying the suffixed names on a
        // CONFIRMED different filename claimant (round-4 #3 step 3).
        // Round-17 E1: the candidate ORDER and generation are shared with
        // the read-only blocker probe (`create_candidate_paths`) — one
        // authority for "which filename would the create take".
        for (n, path) in create_candidate_paths(subdir_dir.path(), input, date)
            .into_iter()
            .enumerate()
        {
            self.prepare_paths(root.path(), None, Some(&path))?;
            let sealed = crate::storage::encode(&path, doc.as_bytes())?;
            let created = if captured_at.is_some() {
                create_bridge_file_staged(&path, &sealed)
            } else {
                crate::config::create_file_staged(&path, &sealed)
            };
            match created {
                Ok(()) => {
                    // Build the committed revision from the actual file.
                    let (_file, snapshot) = snapshot_at(&path, EditAccess::Read)?;
                    if snapshot.bytes != sealed || crate::storage::decode(&path, &snapshot.bytes)? != doc.as_bytes() {
                        return Err(edit_conflict(&path));
                    }
                    let revision = snapshot.revision;
                    return Ok(WriteClipResult {
                        id: id.to_string(),
                        relative_path: relative_path(&root.path(), &path),
                        path,
                        replaced: false,
                        collision_renamed: n > 0,
                        revision,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    return Err(Error::VaultDestinationReadOnly {
                        path: path.to_path_buf(),
                    });
                }
                Err(e) => return Err(Error::io(&path, e)),
            }
        }
        // Exhausted the shared candidate range (1000 confirmed file
        // claimants): the last name is the typed failure, as before.
        let path = subdir_dir
            .path()
            .join(format!("{}-1000.md", create_base_name(subdir_dir.path(), input, date)));
        Err(Error::VaultDestinationReadOnly { path })
    }

    /// Resolve and validate a user-supplied subdirectory inside `clips/`,
    /// returning a CAPABILITY (owned handles) for the resolved directory.
    /// Round-4 #2 step 5: validate the ENTIRE supplied subdirectory BEFORE
    /// creating anything; reject rooted/drive-relative paths, prefixes, dot
    /// segments, alternate streams and ambiguous Windows names; descend
    /// component-by-component keeping the ancestor chain alive.
    ///
    /// Round-15 defect D: the SHARED destination rule (bridge/host) is
    /// enforced by [`validate_destination_segments`] in `write_clip` BEFORE
    /// this runs, so the trim here can never resurrect a rejected segment.
    ///
    /// Round-19 #11 (G1): the requested name is used VERBATIM — no trim.
    /// The shared rule already rejected every segment the resolvers would
    /// refuse (blank, dot-adjacent, endpoint-space, `clips` prefix), so a
    /// name that passes validation is created and looked up EXACTLY as
    /// supplied. Trimming renamed accepted names on disk (e.g. a trailing
    /// NBSP `\u{00A0}` landed in the sibling `A` folder).
    fn resolve_subdir_capability(
        &self,
        root: &ValidatedDirectory,
        subdir: Option<&str>,
    ) -> Result<ValidatedDirectory> {
        let requested = match subdir {
            None => String::new(),
            Some(s) => s.to_string(),
        };
        if requested.is_empty() {
            let clips = root.path().join(CLIPS_DIR);
            ensure_child_dir(root, &clips)?;
            crate::folder_keys::guard_destination(&clips, &clips)?;
            return open_validated_dir(&clips);
        }
        // Lexical validation FIRST (round-4 #2 step 5): only Normal
        // components are allowed — this rejects rooted/drive-relative paths,
        // prefixes, `.`/`..` segments and anything else non-normal.
        let candidate = Path::new(&requested);
        if candidate.is_absolute()
            || candidate
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err(Error::VaultPathOutside(
                root.path().join(CLIPS_DIR).join(&requested),
            ));
        }
        for comp in candidate.components() {
            let name = comp.as_os_str().to_string_lossy();
            // Ambiguous Windows names: trailing dot/space, alternate
            // streams (':' inside a component), reserved device names.
            if name.contains(':') || name.ends_with('.') || name.ends_with(' ') || name.is_empty()
            {
                return Err(Error::VaultPathOutside(
                    root.path().join(CLIPS_DIR).join(&requested),
                ));
            }
            let upper = name.to_ascii_uppercase();
            let reserved = matches!(
                upper.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "COM2" | "COM3" | "COM4" | "COM5"
                    | "COM6" | "COM7" | "COM8" | "COM9" | "LPT1" | "LPT2" | "LPT3" | "LPT4"
                    | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
            );
            if reserved {
                return Err(Error::VaultPathOutside(
                    root.path().join(CLIPS_DIR).join(&requested),
                ));
            }
        }

        // Descend component-by-component from the verified clips/ dir,
        // opening one child at a time against its retained parent.
        let clips = root.path().join(CLIPS_DIR);
        ensure_child_dir(root, &clips)?;
        let mut current = open_validated_dir(&clips)?;
        for comp in candidate.components() {
            let child = current.path().join(comp.as_os_str());
            // A second name of a folder that is there, as `PRIVAT~1` is for
            // `Private`, is not a way into it.
            if crate::storage::second_name(&child) {
                return Err(Error::VaultPathOutside(child));
            }
            ensure_child_dir(&current, &child)?;
            current = open_validated_dir(&child)?;
            // Nothing is made or written below a locked folder.
            if crate::folder_keys::enter(&child) == crate::folder_keys::FolderState::Locked {
                return Err(Error::FolderLocked(child));
            }
        }
        crate::folder_keys::guard_destination(&clips, current.path())?;
        Ok(current)
    }
}

/// The exact text a new clip is written with.
pub(crate) fn new_clip_document(
    input: &WriteClipInput,
    id: &str,
    date: DateTime<Utc>,
    captured_at: Option<&str>,
) -> String {
    let preserve_empty = |value: &String| captured_at.is_some() || !value.is_empty();
    Frontmatter {
        id: Some(id.to_string()),
        title: input.title.clone(),
        url: input.url.clone(),
        date: captured_at.map_or_else(|| to_iso8601(&date), str::to_owned),
        tags: input.tags.clone(),
        category: input.category.clone().filter(preserve_empty),
        feed_source: input.feed_source.clone().filter(preserve_empty),
        author: input.metadata.author.clone(),
        published: input.metadata.published.clone(),
        site: input.metadata.site.clone(),
        lang: input.metadata.lang.clone(),
        dir: input.metadata.dir.clone(),
    }
    .to_document(&input.body)
}

/// What became of a clip that a caller asked to take back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClipRemoval {
    Removed,
    Changed,
    Missing,
}

/// List selectable clips folders, nested ones included, breadth first. The first
/// entry is an empty string for the implicit clips root. Omit it from the wire
/// response.
pub fn list_destinations(vault: &VaultService) -> Result<Vec<String>> {
    let tree = clip_tree::ClipsReader::open(vault)?.folder_tree();
    Ok(std::iter::once(String::new())
        .chain(tree.folders.into_iter().map(|folder| folder.path))
        .collect())
}

pub(crate) fn validate_bridge_destination_segments(subdir: Option<&str>) -> Result<()> {
    validate_destination_segments(subdir)?;
    if let Some(raw) = subdir {
        // The bridge excludes NBSP at segment endpoints. Local writes allow it.
        if raw
            .split('/')
            .any(|segment| segment.starts_with('\u{00a0}') || segment.ends_with('\u{00a0}'))
        {
            return Err(Error::VaultPathOutside(PathBuf::new()));
        }
    }
    Ok(())
}

/// Round-20: the 25 endpoint-rejected whitespace code points — the shared
/// 26-cp set from crates/native-host/src/protocol.rs
/// `SHARED_WS_CODE_POINTS` MINUS U+00A0 NBSP. NBSP is the documented G1
/// distinction: the bridge rejects NBSP at segment endpoints, but core
/// `write_clip` accepts `"A\u{00A0}"` verbatim for exact local folder
/// names (review-19 exit check). All other 25 cps are rejected at
/// endpoints in core too, matching the bridge.
///
/// U+0009..=U+000D are already rejected globally (cp < 0x20 control
/// check), so they never reach this function — but they are listed for
/// completeness of the audit table.
const ENDPOINT_WS_REJECT: [u32; 25] = [
    0x09, 0x0a, 0x0b, 0x0c, 0x0d, // C0 (already rejected globally)
    0x20,                         // SPACE
    0x85,                         // NEL
    // 0xa0 NBSP intentionally OMITTED — G1 verbatim distinction
    0x1680, // Ogham space
    0x2000, 0x2001, 0x2002, 0x2003, 0x2004, 0x2005, 0x2006, 0x2007, 0x2008,
    0x2009, 0x200a, // various spaces
    0x2028, 0x2029, // line/paragraph separator
    0x202f, // narrow no-break space
    0x205f, // medium mathematical space
    0x3000, // ideographic space
    0xfeff, // BOM / ZWNBSP
];

/// True when `seg` starts or ends with a whitespace code point in
/// `ENDPOINT_WS_REJECT` (the 25-cp endpoint set; NBSP excluded per G1).
fn seg_endpoint_ws_reject(seg: &str) -> bool {
    let Some(first) = seg.chars().next() else { return false };
    let Some(last) = seg.chars().next_back() else { return false };
    ENDPOINT_WS_REJECT.contains(&(first as u32)) || ENDPOINT_WS_REJECT.contains(&(last as u32))
}

/// Round-15 defect D: the ONE clips-relative destination rule shared with
/// the bridge client (apps/extension/src/bridge.ts `isValidDestinationPath`)
/// and the host (crates/native-host/src/protocol.rs `clips_relative_ok`).
///
/// Validates the ORIGINAL segments of the subdir input — checked BEFORE
/// trimming, exactly as the bridge splits on `/` and checks the original
/// segments. A segment is rejected when it is:
/// - empty (blank component, including leading/trailing `//`),
/// - `.` or `..` (dot segments / traversal),
/// - dot-prefixed OR dot-suffixed (hidden/odd segments; the dot-prefix
///   check covers ` .drafts` because the check runs on the ORIGINAL
///   segment — a leading space makes the segment neither empty nor
///   dot-prefixed, but after trimming it becomes a dot-prefixed folder the
///   scanner skips, so the trimmed form is rejected too),
/// - a leading `clips` segment in ANY case (paths are clips-relative
///   WITHOUT the prefix; a leading `clips` would double-prefix on disk).
///
/// Backslashes, `:` (drive prefixes) and control characters are rejected
/// here as well (the core's lexical validation already refuses them via
/// `VaultPathOutside`; mirroring the rule keeps one agreement point).
/// An empty/absent subdir means the clips root itself and is valid.
fn validate_destination_segments(subdir: Option<&str>) -> Result<()> {
    let Some(raw) = subdir else {
        return Ok(());
    };
    // Round-18 F2 (review D3): the byte limit the bridge client
    // (apps/extension/src/bridge.ts `isValidDestinationPath`), the host
    // (crates/native-host/src/protocol.rs) and the schema keyword
    // (scripts/envelope-validator.mjs) all enforce — 1..=256 UTF-8 bytes
    // on the COMPLETE supplied destination string, checked BEFORE any
    // trim/normalize/splitting. A leading space or a trailing space
    // counts toward the limit because the check runs on the raw string.
    if raw.is_empty() || raw.len() > 256 {
        return Err(Error::VaultPathOutside(PathBuf::new()));
    }
    if raw.contains('\\') || raw.contains(':') {
        return Err(Error::VaultPathOutside(PathBuf::new()));
    }
    for ch in raw.chars() {
        let cp = ch as u32;
        if cp < 0x20 || cp == 0x7f {
            return Err(Error::VaultPathOutside(PathBuf::new()));
        }
    }
    for (i, seg) in raw.split('/').enumerate() {
        let trimmed = seg.trim();
        if seg.is_empty() || trimmed.is_empty() {
            // Blank component (incl. leading/trailing `//`, whitespace-only).
            return Err(Error::VaultPathOutside(PathBuf::new()));
        }
        // Round-19 #11 (G2) + round-20: the shared endpoint-whitespace rule
        // (crates/native-host/src/protocol.rs `SHARED_WS_CODE_POINTS`): a
        // segment may not START or END with any of the 26 shared whitespace
        // code points — EXCEPT U+00A0 NBSP, which is the DOCUMENTED G1
        // distinction: the bridge rejects NBSP endpoints, but core
        // `write_clip` accepts `"A\u{00A0}"` verbatim for exact local
        // folder names (review-19 exit check: "a blanket 26-character
        // rejection in write_clip would break the requested G1 write").
        //
        // Per-char audit (bridge vs core at endpoints, after this fix):
        //   U+0009..=U+000D (C0 controls): rejected globally above (cp<0x20).
        //   U+0020 SPACE:         bridge reject / core reject (was already).
        //   U+0085 NEL:           bridge reject / core reject (this fix).
        //   U+00A0 NBSP:          bridge reject / core ACCEPT verbatim (G1).
        //   U+1680, U+2000..=U+200A, U+2028, U+2029, U+202F, U+205F,
        //   U+3000:               bridge reject / core reject (this fix).
        //   U+FEFF BOM:           bridge reject / core reject (this fix —
        //                         Rust trim does NOT strip BOM, so the
        //                         blank/dot checks missed it; round-19 #11).
        // Interior whitespace is allowed everywhere (the review's 80
        // interior-position successes are fine — interior chars are not
        // checked by the endpoint rule).
        if seg_endpoint_ws_reject(seg) {
            return Err(Error::VaultPathOutside(PathBuf::new()));
        }
        if seg == "." || seg == ".." || trimmed == "." || trimmed == ".." {
            return Err(Error::VaultPathOutside(PathBuf::new()));
        }
        // Dot-prefixed AFTER trimming: ` .drafts` would be created as
        // `.drafts` and the scanner skips dot-directories — the note and
        // any recovery artifacts would be invisible forever.
        if seg.starts_with('.') || seg.ends_with('.') || trimmed.starts_with('.') || trimmed.ends_with('.') {
            return Err(Error::VaultPathOutside(PathBuf::new()));
        }
        // Round-17 D2: the EFFECTIVE first segment — the TRIMMED form the
        // resolver actually creates — must not be `clips` in any ASCII
        // case. Checking only the raw segment let `" clips/AI"` (and
        // `" CLiPS"`, `" clips "`) double-prefix into clips/clips/.
        if i == 0 && trimmed.eq_ignore_ascii_case("clips") {
            return Err(Error::VaultPathOutside(PathBuf::new()));
        }
    }
    Ok(())
}

/// Round-17 E1: the ONE authority for the filenames the create path
/// considers, shared by `create_new_clip` (claim order) and
/// `find_unindexable_target_blocker` (read-only probe). The base name
/// comes from the REQUEST's local day and title (with the existing empty-slug
/// fallback): `YYYY-MM-DD-<slug>.md`, then `<base>-2.md` ...
/// `<base>-1000.md`. No filename is ever derived from the id.
/// The title part is shorter in a deep folder, so the path stays usable.
fn create_base_name(folder: &Path, input: &WriteClipInput, date: DateTime<Utc>) -> String {
    let taken = folder.as_os_str().to_string_lossy().encode_utf16().count() + "/YYYY-MM-DD-".len() + "-1000.md".len() + if crate::storage::sealed_at(folder) { 4 } else { 0 };
    let slug = slug_within(&input.title, MAX_SLUG.min(MAX_PATH.saturating_sub(taken)));
    let date_prefix = date.with_timezone(&Local).format("%Y-%m-%d").to_string();
    if slug.is_empty() {
        format!("clip-{date_prefix}")
    } else {
        format!("{date_prefix}-{slug}")
    }
}

/// The reachable candidate filenames in order, as full paths under
/// `subdir_dir`: `B.md`, `B-2.md`, `B-3.md`, ..., `B-1000.md`.
fn create_candidate_paths(subdir_dir: &Path, input: &WriteClipInput, date: DateTime<Utc>) -> Vec<PathBuf> {
    let base = create_base_name(subdir_dir, input, date);
    let encrypted = crate::storage::sealed_at(subdir_dir);
    (1..=1000u32)
        .map(|n| {
            let name = if n == 1 {
                format!("{base}.md")
            } else {
                format!("{base}-{n}.md")
            };
            subdir_dir.join(if encrypted { format!("{name}.age") } else { name })
        })
        .collect()
}

/// Round-15 defect E: STRICTLY read-only resolution of the subdir path.
/// Returns the existing directory's path WITHOUT creating anything: a
/// missing `clips/` or subdir yields None (the caller then treats the
/// target as absent — no folder may be created during a refusal).
/// Lexical validation mirrors `resolve_subdir_capability` (the shared
/// destination rule already ran in `write_clip`); reparse points are
/// refused as unobservable destinations.
fn resolve_subdir_read_only(root: &ValidatedDirectory, subdir: Option<&str>) -> Option<PathBuf> {
    // Absent subdir = the clips root itself (the create path's default),
    // resolved read-only here — never created during a refusal.
    // Round-19 #11 (G1): verbatim — no trim. The shared rule in
    // `validate_destination_segments` already rejected every name the
    // probes below would refuse, so the validated string is used exactly.
    let requested = subdir.unwrap_or("");
    let clips = root.path().join(CLIPS_DIR);
    if requested.is_empty() {
        // Only the clips root counts as an existing target.
        return match fs::symlink_metadata(&clips) {
            Ok(meta) if meta.is_dir() => Some(clips),
            _ => None,
        };
    }
    let candidate = Path::new(requested);
    if candidate.is_absolute()
        || candidate
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    // Same ambiguous-name refusals as the create path; a name that could
    // never be created is not an existing target.
    for comp in candidate.components() {
        let name = comp.as_os_str().to_string_lossy();
        if name.contains(':') || name.ends_with('.') || name.ends_with(' ') || name.is_empty() {
            return None;
        }
    }
    let mut current = clips;
    for comp in candidate.components() {
        current = current.join(comp.as_os_str());
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.is_dir() => {}
            _ => return None, // missing component: no blocker, no creation
        }
    }
    Some(current)
}

/// True when the directory can be listed (read access) through its guard.
fn is_readable_dir(dir: &ValidatedDirectory) -> bool {
    read_dir_guarded(dir).is_ok()
}

/// List a directory through its validated capability. The guard proves the
/// directory identity and holds no-share-delete, so a competing rename of
/// the directory fails with a sharing violation while the guard is held —
/// the listing cannot silently follow a substitute.
fn read_dir_guarded(dir: &ValidatedDirectory) -> std::io::Result<Vec<fs::DirEntry>> {
    fs::read_dir(&dir.path)?.collect::<std::result::Result<Vec<_>, _>>()
}

/// Ensure `child` (a single component directly inside `parent`'s directory)
/// exists, creating it against the retained parent. An existing
/// non-directory or reparse-point child is an error. Permission errors map
/// to [`Error::VaultDestinationReadOnly`].
fn ensure_child_dir(parent: &ValidatedDirectory, child: &Path) -> Result<()> {
    let _ = parent; // the parent guard is held for the duration of the call
    // LEXICAL reparse refusal FIRST (round-4 #2 step 5): a child that IS a
    // symlink/junction is refused before any open — the OPEN_REPARSE_POINT
    // capability open below would otherwise succeed on the link itself.
    if is_reparse_point(child)? {
        return Err(Error::VaultReparsePoint(child.to_path_buf()));
    }
    if child.exists() {
        // Validate the existing child: directory, not a reparse point.
        return open_validated_dir(child).map(|_| ());
    }
    match fs::create_dir(child) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // Raced creation: validate what is there now.
            return open_validated_dir(child).map(|_| ());
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(Error::VaultDestinationReadOnly {
                path: child.to_path_buf(),
            });
        }
        Err(e) => return Err(Error::io(child, e)),
    }
    open_validated_dir(child).map(|_| ())
}

/// Create a directory chain with no-follow checks on EVERY component
/// (round-4 #2 step 4): walk from a trusted anchor, creating one child at a
/// time; refuse reparse points at every level.
fn create_dir_chain_no_follow(path: &Path) -> Result<()> {
    let mut current = PathBuf::new();
    let mut missing = false;
    for comp in path.components() {
        current.push(comp.as_os_str());
        if missing || !current.exists() {
            missing = true;
            match fs::create_dir(&current) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    return Err(Error::VaultDestinationReadOnly { path: current });
                }
                Err(e) => return Err(Error::io(&current, e)),
            }
        }
        // Every existing component must not be a reparse point.
        if is_reparse_point(&current)? {
            return Err(Error::VaultReparsePoint(current));
        }
    }
    Ok(())
}

/// True when `path` is a symlink or Windows junction/reparse point. Never
/// errors (used only for advisory availability checks); a path that does
/// not exist is not a reparse point.
fn is_reparse_point_at(path: &Path) -> bool {
    is_reparse_point(path).unwrap_or(false)
}

/// True when `path` is a symlink or Windows junction/reparse point. A path
/// that does not exist yet is not a reparse point (we check before creating).
fn is_reparse_point(path: &Path) -> Result<bool> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(Error::io(path, e)),
    };
    let file_type = meta.file_type();
    #[cfg(windows)]
    {
        // Windows calls a reparse point a link only when its tag says so (symlink, junction).
        // A cloud file has a tag of its own and is read like any file.
        Ok(file_type.is_symlink())
    }
    #[cfg(not(windows))]
    {
        Ok(file_type.is_symlink())
    }
}

/// Non-mutating write-access check on a directory (round-4 #2 step 7):
/// request the needed creation rights through a guarded open WITHOUT
/// creating anything. An ACL denial fails the open (access denied / sharing
/// violation) and is reported without mutating anything.
#[cfg(windows)]
fn dir_allows_creation(dir: &Path) -> bool {
    let wide = crate::winfs::to_wide(dir);
    let handle = unsafe {
        crate::winfs::CreateFileW(
            wide.as_ptr(),
            crate::winfs::FILE_ADD_FILE | crate::winfs::FILE_ADD_SUBDIRECTORY,
            crate::winfs::FILE_SHARE_MODE,
            std::ptr::null(),
            3, // OPEN_EXISTING
            crate::winfs::FILE_FLAG_BACKUP_SEMANTICS | crate::winfs::FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null(),
        )
    };
    if handle.is_null() || handle as isize == crate::winfs::INVALID_HANDLE_VALUE {
        return false;
    }
    unsafe {
        crate::winfs::CloseHandle(handle);
    }
    true
}

fn create_bridge_file_staged(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if path.exists() && !path.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "target is not a file",
        ));
    }
    // A pending SQLite row holds the source bytes, so an interrupted create
    // stage can be ignored on retry. Replacement stages still need recovery.
    let stage = crate::config::stage_file(&path.with_file_name(BRIDGE_CREATE_STAGE_STEM), bytes)?;
    let published = retry_transient_io(|| crate::config::publish_no_clobber(stage.path(), path));
    if published.is_err() {
        let _ = stage.remove_if_still_ours();
    }
    published
}

/// True when `name` is EXACTLY the shape the writer emits for a
/// protected-replacement artifact (round-13 #5, round-14 defect A fix):
/// `clipperfeed-<original filename>.backup-<uuid>` or
/// `clipperfeed-<original filename>.stage-<uuid>`, where `<uuid>` is
/// lowercase 8-4-4-4-12 hex. The ORIGINAL filename may itself contain a
/// marker (`report.backup-old.md`), so the match takes the LAST occurrence
/// of `.backup-` whose suffix parses as the exact UUID shape; failing that,
/// the last `.stage-`. A loose substring or first-occurrence match would
/// misclassify ordinary clips (e.g. the slug `<date>-database-backup-guide.md`
/// from the title "Database Backup Guide") and hide their contents.
fn is_recovery_artifact_name(name: &str) -> bool {
    // The writer emits exactly two artifact shapes:
    //   clipperfeed-<original filename>.backup-<uuid>   (commit_replacement)
    //   clipperfeed-<original filename>.stage-<uuid>    (stage_file)
    // with the UUID lowercase 8-4-4-4-12 hex (Uuid::new_v4()). Round-14
    // defect A: the original filename itself may contain `.backup-` or
    // `.stage-`, so scan for the LAST occurrence of each marker whose
    // suffix parses as the exact UUID shape — a first-occurrence split
    // would cut at the embedded marker and miss genuine artifacts.
    let Some(rest) = name.strip_prefix("clipperfeed-") else {
        return false;
    };
    if rest
        .strip_prefix(BRIDGE_CREATE_STAGE_STEM)
        .and_then(|suffix| suffix.strip_prefix(".stage-"))
        .is_some_and(is_uuid_shape)
    {
        return false;
    }
    last_marker_with_uuid_suffix(rest, ".backup-").or(last_marker_with_uuid_suffix(rest, ".stage-")).is_some()
}

/// Position of the LAST occurrence of `marker` in `rest` such that the
/// prefix before it is nonempty and the suffix after it is exactly the
/// lowercase 8-4-4-4-12 hex UUID shape.
fn last_marker_with_uuid_suffix(rest: &str, marker: &str) -> Option<usize> {
    let mut start = 0;
    while let Some(pos) = rest[start..].find(marker) {
        let cut = start + pos;
        if cut > 0 && is_uuid_shape(&rest[cut + marker.len()..]) {
            return Some(cut);
        }
        start = cut + marker.len();
    }
    None
}

/// Lowercase 8-4-4-4-12 hex UUID shape, exactly as `Uuid::new_v4()` prints.
fn is_uuid_shape(s: &str) -> bool {
    let groups = [8usize, 4, 4, 4, 12];
    let total = groups.iter().sum::<usize>() + groups.len() - 1;
    if s.len() != total {
        return false;
    }
    let bytes = s.as_bytes();
    let mut pos = 0;
    for (g, &len) in groups.iter().enumerate() {
        if g > 0 {
            if bytes[pos] != b'-' {
                return false;
            }
            pos += 1;
        }
        if !bytes[pos..pos + len].iter().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
            return false;
        }
        pos += len;
    }
    true
}

/// True when the path is a Markdown file by extension, case-insensitive
/// (`.md` or `.markdown`).
fn is_markdown(path: &Path) -> bool {
    if path.extension().is_some_and(|e|e.eq_ignore_ascii_case("age")) {
        return path.file_stem().is_some_and(|n|Path::new(n).extension().is_some_and(|e|e.eq_ignore_ascii_case("md")));
    }
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let lower = e.to_ascii_lowercase();
            lower == "md" || lower == "markdown"
        })
        .unwrap_or(false)
}

/// Format a timestamp as ISO 8601 with timezone, second precision.
pub fn to_iso8601(dt: &DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// mtime in unix milliseconds, from filesystem metadata.
pub(crate) fn mtime_ms_of(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug)]
enum RawIdClaimant {
    Reliable(String),
    NoId,
    Uncertain,
}

fn raw_frontmatter_claimant(text: &str) -> RawIdClaimant {
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.lines();
    if lines.next().map(|line| line.trim_end()) != Some("---") {
        return RawIdClaimant::NoId;
    }

    let mut flow_stack = Vec::<char>::new();
    let mut block_scalar_indent: Option<usize> = None;
    let mut top_level_ids = Vec::<String>::new();
    let mut has_uncertain_id = false;
    let mut has_nested_structure = false;
    let mut malformed_tags = false;
    let mut seen_frontmatter_line = false;
    let mut uniform_indentation = true;
    let mut uniform_indent_level: Option<usize> = None;
    let mut explicit_key_pending = false;

    for line in lines {
        let line = line.trim_end();
        if line == "---" || line == "..." {
            break;
        }

        let indent = line.len() - line.trim_start_matches(|ch| ch == ' ' || ch == '\t').len();
        let trimmed = line.trim_start_matches(|ch| ch == ' ' || ch == '\t');

        seen_frontmatter_line = true;
        if uniform_indent_level.is_none() && indent > 0 {
            uniform_indent_level = Some(indent);
        }
        if indent == 0 {
            uniform_indentation = false;
        }

        if let Some(parent_indent) = block_scalar_indent {
            if indent > parent_indent {
                continue;
            }
            block_scalar_indent = None;
        }

        if trimmed.is_empty() {
            continue;
        }
        if indent > 0 {
            has_nested_structure = true;
        }

        if explicit_key_pending && indent == 0 && trimmed.starts_with(':') {
            explicit_key_pending = false;
            let value = trimmed[1..].trim();
            if value.is_empty() {
                has_uncertain_id = true;
            } else {
                let comment = yaml_comment_index(value, 0).is_some();
                let escaped = value.contains('\\');
                if comment || escaped {
                    has_uncertain_id = true;
                } else {
                    match serde_yaml::from_str::<String>(value) {
                        Ok(id) if !id.trim().is_empty() => top_level_ids.push(id),
                        _ => has_uncertain_id = true,
                    }
                }
            }
        } else if indent == 0 && matches!(trimmed, "? id" | "? \"id\"" | "? 'id'") {
            explicit_key_pending = true;
        }

        if let Some((key, value)) = split_yaml_mapping(trimmed) {
            if indent == 0
                && key.as_deref().is_some()
                && key.as_deref() != Some("tags")
                && key.as_deref() != Some("id")
                && (value.contains('{') || value.contains('['))
            {
                has_nested_structure = true;
            }
            if key.as_deref() == Some("tags")
                && (indent == 0
                    || uniform_indent_level.is_some_and(|level| indent == level))
            {
                let tags_value = value.trim_start();
                if tags_value.starts_with('[') && !tags_value.starts_with("[]") {
                    malformed_tags = true;
                }
            }
            if flow_stack.is_empty()
                && key.as_deref() == Some("id")
                && (indent == 0
                    || uniform_indent_level.is_some_and(|level| indent == level))
            {
                let value = value.trim();
                if value.is_empty() {
                    has_uncertain_id = true;
                } else {
                    let comment = yaml_comment_index(value, 0).is_some();
                    let escaped = value.contains('\\');
                    if comment || escaped {
                        has_uncertain_id = true;
                    } else if value.starts_with('"') || value.starts_with('\'') {
                        match serde_yaml::from_str::<String>(value) {
                            Ok(id) if !id.trim().is_empty() => top_level_ids.push(id),
                            _ => has_uncertain_id = true,
                        }
                    } else {
                        match serde_yaml::from_str::<String>(value) {
                            Ok(id) if !id.trim().is_empty() => top_level_ids.push(id),
                            _ => has_uncertain_id = true,
                        }
                    }
                }
            }

            let scalar = value.trim_start();
            if scalar.starts_with('|') || scalar.starts_with('>') {
                block_scalar_indent = Some(indent);
            }
        }

        let mut quote: Option<char> = None;
        let mut escaped = false;
        let mut chars = line.char_indices().peekable();
        while let Some((idx, ch)) = chars.next() {
            if let Some(q) = quote {
                if escaped {
                    escaped = false;
                } else if ch == '\\' && q == '"' {
                    escaped = true;
                } else if ch == q {
                    quote = None;
                }
                continue;
            }

            if ch == '"' {
                quote = Some(ch);
                continue;
            }
            if ch == '\'' {
                let starts_quote = idx == 0
                    || line[..idx].chars().next_back().is_some_and(|c| c.is_whitespace() || matches!(c, ':' | '{' | '[' | ','));
                if starts_quote {
                    quote = Some(ch);
                    continue;
                }
            }
            if ch == '#' {
                let comment = idx == 0
                    || line[..idx].chars().rev().next().is_some_and(char::is_whitespace);
                if comment {
                    break;
                }
            }

            match ch {
                '{' => {
                    let prefix = line[..idx].trim_end();
                    let prev = prefix.chars().next_back();
                    if prev.is_none_or(|c| matches!(c, ':' | '{' | '[' | ',')) {
                        flow_stack.push('{');
                    }
                }
                '[' => {
                    let prefix = line[..idx].trim_end();
                    let prev = prefix.chars().next_back();
                    if prev.is_none_or(|c| matches!(c, ':' | '{' | '[' | ',')) {
                        flow_stack.push('[');
                    }
                }
                '}' => {
                    if flow_stack.last() == Some(&'{') {
                        flow_stack.pop();
                    } else {
                        flow_stack.clear();
                    }
                }
                ']' => {
                    if flow_stack.last() == Some(&'[') {
                        flow_stack.pop();
                    } else if !flow_stack.is_empty() {
                        flow_stack.clear();
                    }
                }
                _ => {}
            }
        }
    }

    let mut independent_ids = Vec::<String>::new();
    let mut independent_flow = Vec::<char>::new();
    for (line_no, line) in text.lines().enumerate().skip(1) {
        let line = line.trim_end();
        if line == "---" || line == "..." {
            break;
        }
        let indent = line.len() - line.trim_start_matches(|ch| ch == ' ' || ch == '\t').len();
        let trimmed = line.trim_start_matches(|ch| ch == ' ' || ch == '\t');

        if let Some((key, value)) = split_yaml_mapping(trimmed) {
            let is_uniform_root = uniform_indent_level.is_some_and(|level| indent == level);
            if key.as_deref() == Some("id")
                && independent_flow.is_empty()
                && (indent == 0 || (uniform_indentation && is_uniform_root))
            {
                match serde_yaml::from_str::<String>(value.trim()) {
                    Ok(id) if !id.trim().is_empty() => independent_ids.push(id),
                    _ => {}
                }
            }
        }

        let mut quote: Option<char> = None;
        let mut escaped = false;
        for (idx, ch) in line.char_indices() {
            if let Some(q) = quote {
                if escaped {
                    escaped = false;
                } else if ch == '\\' && q == '"' {
                    escaped = true;
                } else if ch == q {
                    quote = None;
                }
            } else if ch == '"' {
                quote = Some(ch);
            } else if ch == '{' {
                let prefix = line[..idx].trim_end();
                let prev = prefix.chars().next_back();
                if prev.is_none_or(|c| matches!(c, ':' | '{' | '[' | ',')) {
                    independent_flow.push('{');
                }
            } else if ch == '}' && independent_flow.last() == Some(&'{') {
                independent_flow.pop();
            }
        }
        let _ = line_no;
    }
    if !independent_ids.is_empty() {
        top_level_ids = independent_ids;
    }

    if (seen_frontmatter_line && uniform_indentation && malformed_tags)
        || explicit_key_pending
        || has_uncertain_id
        || top_level_ids.len() > 1
    {
        RawIdClaimant::Uncertain
    } else if let Some(id) = top_level_ids.pop() {
        RawIdClaimant::Reliable(id)
    } else if has_nested_structure {
        RawIdClaimant::NoId
    } else if !malformed_tags && flow_stack.is_empty() && block_scalar_indent.is_none() {
        RawIdClaimant::NoId
    } else {
        RawIdClaimant::Uncertain
    }
}

fn split_yaml_mapping(line: &str) -> Option<(Option<String>, &str)> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' && q == '"' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == ':' {
            let raw_key = line[..idx].trim();
            let key = if raw_key.is_empty() {
                None
            } else {
                serde_yaml::from_str::<String>(raw_key).ok()
            };
            return Some((key, &line[idx + 1..]));
        }
    }
    None
}

fn yaml_comment_index(text: &str, start: usize) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (offset, ch) in text[start..].char_indices() {
        let idx = start + offset;
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' && q == '"' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '#' && (idx == start || text[..idx].chars().rev().next().is_some_and(char::is_whitespace)) {
            return Some(idx);
        }
    }
    None
}


// The Windows lock file is opened with exclusive sharing. Contention can
// surface while opening it, before the existing byte-range lock can wait.
fn acquire_edit_writer(identity: &str) -> Result<WriterLock> {
    #[cfg(windows)]
    {
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match WriterLock::acquire(identity) {
                Err(Error::Io { source, .. }) if crate::winfs::is_sharing_violation(&source) => {
                    if Instant::now() >= deadline {
                        return Err(Error::VaultBusy {
                            detail: "another ClipCatcher writer holds this vault's lock".into(),
                        });
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                result => return result,
            }
        }
    }
    #[cfg(not(windows))]
    WriterLock::acquire(identity)
}

struct EditAuthorization<'a> {
    file: Option<fs::File>,
    revision: &'a VaultRevision,
}

struct EditSnapshot {
    bytes: Vec<u8>,
    meta: fs::Metadata,
    revision: VaultRevision,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditAccess {
    Write,
    Read,
    Verify,
}

fn edit_conflict(path: &Path) -> Error {
    Error::VaultRevisionConflict { path: path.into() }
}

fn edit_write_denied(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    if crate::winfs::is_sharing_violation(error) {
        return false;
    }
    matches!(error.kind(), std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem)
        || cfg!(windows) && error.raw_os_error() == Some(19) // ERROR_WRITE_PROTECT
}

fn edit_open_error(id: &str, path: &Path, error: std::io::Error, write: bool) -> Error {
    #[cfg(windows)]
    if crate::winfs::is_sharing_violation(&error) {
        return Error::VaultLookupUncertain {
            id: id.into(),
            reason: format!("edit target is held by another handle: {error}"),
        };
    }
    let _ = id;
    if error.kind() == std::io::ErrorKind::NotFound {
        Error::FileNotFound(path.into())
    } else if write && edit_write_denied(&error) {
        Error::VaultDestinationReadOnly { path: path.into() }
    } else {
        Error::io(path, error)
    }
}

/// Whether nothing can be written into this folder. Windows does not enforce the read-only attribute
/// of a folder, and OneDrive sets it on the folders it syncs, so there the access itself is asked for.
pub fn folder_read_only(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_DELETE: u32 = 0x0000_0004;
        fs::OpenOptions::new()
            .access_mode(crate::winfs::FILE_ADD_FILE)
            .share_mode(crate::winfs::FILE_SHARE_MODE | FILE_SHARE_DELETE)
            .custom_flags(crate::winfs::FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .is_err_and(|error| edit_write_denied(&error))
    }
    #[cfg(not(windows))]
    {
        path.metadata().is_ok_and(|meta| meta.permissions().readonly())
    }
}

#[cfg(windows)]
fn check_edit_parent(parent: &ValidatedDirectory) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let _probe = retry_transient_io(|| fs::OpenOptions::new()
        .access_mode(crate::winfs::FILE_ADD_FILE)
        .share_mode(crate::winfs::FILE_SHARE_MODE)
        .custom_flags(crate::winfs::FILE_FLAG_BACKUP_SEMANTICS | crate::winfs::FILE_FLAG_OPEN_REPARSE_POINT)
        .open(parent.path()))?;
    Ok(())
}

#[cfg(not(windows))]
fn check_edit_parent(parent: &ValidatedDirectory) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn faccessat(dirfd: i32, path: *const std::ffi::c_char, mode: i32, flags: i32) -> i32;
    }
    // The directory capability pins the object used for the permission probe.
    const W_OK: i32 = 2;
    const X_OK: i32 = 1;
    const AT_EACCESS: i32 = 0x200;
    if parent.handle.metadata()?.permissions().readonly() {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    // SAFETY: The directory FD is live and "." is a NUL-terminated C string.
    if unsafe { faccessat(parent.handle.as_raw_fd(), c".".as_ptr(), W_OK | X_OK, AT_EACCESS) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn open_edit_file(path: &Path, access: EditAccess) -> std::io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const DELETE: u32 = 0x0001_0000;
    let rights = crate::winfs::GENERIC_READ
        | if access == EditAccess::Write { GENERIC_WRITE | DELETE } else { 0 };
    // Keep the edit target pinned through staging. Verification also denies write sharing.
    let share = if access == EditAccess::Verify {
        crate::winfs::FILE_SHARE_READ
    } else {
        crate::winfs::FILE_SHARE_MODE
    };
    retry_transient_io(|| fs::OpenOptions::new()
        .access_mode(rights)
        .share_mode(share)
        .custom_flags(crate::winfs::FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path))
}

#[cfg(not(windows))]
fn open_edit_file(path: &Path, access: EditAccess) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    use nix::libc::{O_NOFOLLOW, O_NONBLOCK};
    fs::OpenOptions::new().read(true).write(access == EditAccess::Write)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK).open(path)
}

/// Read access that denies writers and still allows the file to be recycled.
fn open_removal_file(path: &Path) -> std::io::Result<fs::File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_DELETE: u32 = 4;
        retry_transient_io(|| fs::OpenOptions::new()
            .read(true)
            .share_mode(crate::winfs::FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(crate::winfs::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path))
    }
    #[cfg(not(windows))]
    fs::File::open(path)
}

fn read_edit_snapshot(path: &Path, file: &mut fs::File) -> Result<EditSnapshot> {
    use std::io::{Read, Seek};
    let meta = file.metadata().map_err(|e| Error::io(path, e))?;
    #[cfg(windows)]
    {
        if meta.file_type().is_symlink() {
            return Err(Error::VaultReparsePoint(path.into()));
        }
    }
    if !meta.is_file() {
        return Err(Error::VaultPathOutside(path.into()));
    }
    if crate::storage::sealed_at(path) && meta.len()>vault_crypto::MAX_FILE as u64 {
        return Err(Error::NotSupported("Encrypted file too large.".into()));
    }
    let modified = meta.modified().map_err(|e| Error::io(path, e))?;
    let mut bytes = Vec::new();
    file.rewind().and_then(|_| file.read_to_end(&mut bytes)).map_err(|e| Error::io(path, e))?;
    let after = file.metadata().map_err(|e| Error::io(path, e))?;
    if modified != after.modified().map_err(|e| Error::io(path, e))?
        || meta.len() != after.len() || after.len() != bytes.len() as u64
    {
        return Err(edit_conflict(path));
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::MetadataExt;
        let named = fs::symlink_metadata(path).map_err(|e| Error::io(path, e))?;
        if !named.is_file() || named.dev() != after.dev() || named.ino() != after.ino()
            || meta.ctime() != after.ctime() || meta.ctime_nsec() != after.ctime_nsec()
        {
            return Err(edit_conflict(path));
        }
    }
    let revision = VaultRevision::from_bytes_and_meta(&bytes, &after);
    Ok(EditSnapshot { bytes, meta: after, revision })
}

fn edit_ownership<'a>(bytes: &'a [u8], existing: &VaultItem, id: &str) -> Result<(&'a str, Option<Frontmatter>)> {
    let uncertain = |reason| Error::VaultLookupUncertain { id: id.into(), reason };
    let text = std::str::from_utf8(bytes).map_err(|e| uncertain(format!("target is not UTF-8: {e}")))?;
    let fm = if clip_edit::has_fence(text) {
        Some(Frontmatter::parse(text)
            .map_err(|e| uncertain(format!("target's frontmatter is no longer parseable: {e}")))?.0)
    } else {
        None
    };
    let explicit = fm.as_ref().and_then(|fm| fm.id.as_deref()).filter(|id| !id.trim().is_empty());
    let matches = match explicit {
        Some(explicit) => !existing.synthetic_id && explicit == id,
        None => existing.synthetic_id && synthetic_id(&existing.relative_path) == id,
    };
    if !matches {
        return Err(uncertain("target no longer claims the requested id".into()));
    }
    Ok((text, fm))
}

fn check_edit_before_publication(
    existing: &VaultItem,
    staged: &crate::config::StagedFile,
    edit: &mut EditAuthorization<'_>,
) -> Result<()> {
    #[cfg(test)]
    edit_publication_hook(EditPublicationPoint::BeforeCheck, &existing.path);
    let file = edit.file.as_mut().expect("edit guard is held through the publication check");
    let result = read_edit_snapshot(&existing.path, file).and_then(|original| {
        if original.revision == *edit.revision {
            Ok(())
        } else {
            Err(edit_conflict(&existing.path))
        }
    });
    if result.is_err() {
        let _ = staged.remove_if_still_ours();
    }
    result
}

fn snapshot_at(path: &Path, access: EditAccess) -> Result<(fs::File, EditSnapshot)> {
    let mut file = open_edit_file(path, access).map_err(|e| Error::io(path, e))?;
    let snapshot = read_edit_snapshot(path, &mut file)?;
    Ok((file, snapshot))
}

fn verify_edit_publication(
    id: &str,
    existing: &VaultItem,
    backup: &Path,
    candidate: &[u8],
    authorized: &VaultRevision,
) -> std::result::Result<(fs::File, VaultRevision), String> {
    let (_backup_guard, displaced) = snapshot_at(backup, EditAccess::Verify)
        .map_err(|e| format!("displaced backup could not be verified: {e}"))?;
    if displaced.revision != *authorized {
        return Err("displaced backup does not match the authorized revision".into());
    }
    let (guard, published) = snapshot_at(&existing.path, EditAccess::Verify)
        .map_err(|e| format!("published file could not be verified: {e}"))?;
    if published.bytes != candidate {
        return Err("published file does not match the proposed bytes".into());
    }
    edit_ownership(&crate::storage::decode(&existing.path, &published.bytes).map_err(|e|e.to_string())?, existing, id)
        .map_err(|e| format!("published file ownership could not be verified: {e}"))?;
    #[cfg(test)]
    edit_publication_hook(EditPublicationPoint::AfterFinalRead, &existing.path);
    Ok((guard, published.revision))
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditPublicationPoint {
    BeforeCheck,
    BeforePublish,
    #[cfg(not(windows))]
    AfterDisplace,
    BeforeVerify,
    AfterFinalRead,
}

#[cfg(test)]
type EditPublicationHook = Box<dyn FnMut(EditPublicationPoint, &Path)>;

#[cfg(test)]
thread_local! {
    static EDIT_PUBLICATION_HOOK: std::cell::RefCell<Option<EditPublicationHook>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn edit_publication_hook(point: EditPublicationPoint, path: &Path) {
    EDIT_PUBLICATION_HOOK.with_borrow_mut(|hook| {
        if let Some(hook) = hook {
            hook(point, path);
        }
    });
}

fn resolve_id_in_report(report: &ScanReport, id: &str) -> Result<Option<VaultItem>> {
    // Round-13 #5: ONE unresolved-issue rule shared with the write path —
    // ANY unresolved ScanIssue (recovery including unscoped/orphan artifacts,
    // frontmatter parse failures, read/directory issues) makes a positive
    // lookup for ANY requested id uncertain. Recovery issues block
    // regardless of recovery_id: a backup may claim `other` while still
    // hiding an authoritative id for the requested one, and a guessed id is
    // not trustworthy enough to scope it away.
    if let Some(issue) = report.issues.first() {
        return Err(lookup_uncertain(id, issue));
    }
    claimant_in_report(report, id)
}

fn lookup_uncertain(id: &str, issue: &ScanIssue) -> Error {
    Error::VaultLookupUncertain {
        id: id.to_string(),
        reason: match issue.kind {
            ScanIssueKind::FrontmatterParseFailed => {
                format!("a malformed frontmatter claimant may have the requested id: {}", issue.reason)
            }
            _ => format!("scan incomplete: {}: {}", issue.path.display(), issue.reason),
        },
    }
}

/// Resolve an existing file only. Creation, overwrite, ID reuse and save
/// retries require a complete scan and always use resolve_id_in_report.
/// Reads (including pictures and plugins) need one visible claimant. Edits
/// also check the caller's path and revision. Rename checks the folder and
/// revision. Move checks the allowed source and snapshot under the writer
/// lock. Removal verifies the scanned revision and preserves bytes for undo.
/// A malformed note can be viewed, but its fallback ID cannot authorize changes.
fn resolve_readable_in_report(report: &ScanReport, id: &str, to_change: bool) -> Result<Option<VaultItem>> {
    // The guarded scan already rejected hidden claims on this ID.
    let blocking = report.issues.iter().find(|issue| !matches!(
        issue.kind, ScanIssueKind::ReadFailed | ScanIssueKind::FrontmatterParseFailed
    ));
    if let Some(issue) = blocking {
        return Err(lookup_uncertain(id, issue));
    }
    let Some(item) = claimant_in_report(report, id)? else {
        return match report.issues.first() {
            Some(issue) => Err(lookup_uncertain(id, issue)),
            None => Ok(None),
        };
    };
    if to_change {
        if let Some(issue) = report.issues.iter().find(|issue| issue.path == item.path) {
            return Err(lookup_uncertain(id, issue));
        }
    }
    Ok(Some(item))
}

fn claimant_in_report(report: &ScanReport, id: &str) -> Result<Option<VaultItem>> {
    let matched_items: Vec<VaultItem> = report.items.iter()
        .filter(|item| item.id == id)
        .cloned()
        .collect();
    match matched_items.len() {
        0 => Ok(None),
        1 => Ok(Some(matched_items[0].clone())),
        _ => Err(Error::AmbiguousVaultId {
            id: id.to_string(),
            paths: matched_items.iter().map(|item| item.path.clone()).collect(),
        }),
    }
}

/// Round-17 D1: inspect ONE markdown file under a hidden ancestry
/// (a dot directory under clips/) WITHOUT indexing it and WITHOUT any
/// mutation. Legacy writes landed hidden notes and recovery artifacts
/// there before the destination rule existed; an invisible note still
/// claims its id, so a confident "absent" would allow ID reuse and a
/// duplicate.
///
/// - A hidden file matching [`is_recovery_artifact_name`] is
///   `RecoveryRequired` with `recovery_id=None` (only persisted receipts
///   supply recovery IDs — a guessed id from artifact bytes is not
///   trustworthy, round-14 defect B).
/// - A hidden note whose frontmatter parse FAILS is an UNRESOLVED issue
///   at its path EVEN WHEN the raw-claimant fallback recovers no id
///   (round-18 F1 / review D1): the old code discarded the error in that
///   case and returned a confident "absent", permitting ID reuse. A
///   recovered root id also blocks a readable lookup for that id.
/// - A hidden note that PARSES cleanly WITH a nonempty root logical id is
///   also an UNRESOLVED issue at its path (round-17 D1): the id may be
///   reclaimed by a normal save while the hidden note survives.
/// - Read, metadata and parse failures are surfaced, never swallowed.
/// - Unrelated hidden content — plain Markdown (no `---` fence) or a
///   cleanly parsed note without a nonempty root id — is ignored.
fn inspect_hidden_markdown(path: &Path, root: &Path, issues: &mut Vec<ScanIssue>, readable_id: Option<&str>) -> Result<()> {
    // Guarded read on both platforms: one handle provides the bytes
    // (same discipline as index_markdown_file). A read failure is a
    // surfaced issue, never a silent skip.
    #[cfg(windows)]
    let bytes = {
        let handle = match crate::winfs::open_file_read_guard(path) {
            Ok(h) => h,
            Err(e) => {
                issues.push(ScanIssue {
                    path: path.to_path_buf(),
                    kind: ScanIssueKind::ReadFailed,
                    reason: format!("hidden note read failed: {e}"),
                    recovery_id: None,
                });
                return Ok(());
            }
        };
        let bytes = match crate::winfs::read_handle_all(handle) {
            Ok(b) => b,
            Err(e) => {
                unsafe {
                    crate::winfs::CloseHandle(handle);
                }
                issues.push(ScanIssue {
                    path: path.to_path_buf(),
                    kind: ScanIssueKind::ReadFailed,
                    reason: format!("hidden note read failed: {e}"),
                    recovery_id: None,
                });
                return Ok(());
            }
        };
        unsafe {
            crate::winfs::CloseHandle(handle);
        }
        bytes
    };
    #[cfg(not(windows))]
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            issues.push(ScanIssue {
                path: path.to_path_buf(),
                kind: ScanIssueKind::ReadFailed,
                reason: format!("hidden note read failed: {e}"),
                recovery_id: None,
            });
            return Ok(());
        }
    };
    let Ok(plain) = crate::storage::decode(path, &bytes) else {
        issues.push(ScanIssue {path:path.into(),kind:ScanIssueKind::ReadFailed,reason:"Unknown origin".into(),recovery_id:None});
        return Ok(());
    };
    let text = match std::str::from_utf8(&plain) {
        Ok(t) => t,
        Err(e) => {
            issues.push(ScanIssue {
                path: path.to_path_buf(),
                kind: ScanIssueKind::ReadFailed,
                reason: format!("hidden note is not valid UTF-8: {e}"),
                recovery_id: None,
            });
            return Ok(());
        }
    };
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if is_recovery_artifact_name(name) {
        issues.push(ScanIssue {
            path: path.to_path_buf(),
            kind: ScanIssueKind::RecoveryRequired,
            recovery_id: None,
            reason: "unresolved protected-replacement artifact under a hidden folder; byte content is authoritative".into(),
        });
        return Ok(());
    }
    // Issue detection matches the parser exactly (same rule as the
    // visible path): a frontmatter attempt only when the FIRST line
    // (BOM-trimmed, trailing whitespace trimmed) is exactly "---".
    let first_line = text
        .trim_start_matches('\u{feff}')
        .lines()
        .next()
        .unwrap_or("")
        .trim_end();
    let parse_result = if first_line == "---" {
        Frontmatter::parse(text)
    } else {
        Ok((Frontmatter::default(), String::new()))
    };
    // Round-18 F1 (review D1): a FAILED frontmatter attempt is ALWAYS an
    // unresolved issue, even when the raw fallback recovers no id — the
    // old code discarded the error in that case and returned a confident
    // "absent", permitting ID reuse. The visible scanner
    // (index_markdown_file) preserves the error independently; this
    // mirrors it. A frontmatter attempt only counts when the first line
    // (BOM-trimmed, trailing-whitespace-trimmed) is exactly "---"; plain
    // Markdown without that fence is not an attempt and stays ignored.
    let parse_failed = parse_result.is_err();
    let mut fm = match &parse_result {
        Ok((fm, _body)) => fm.clone(),
        Err(_) => Frontmatter::default(),
    };
    if fm.id.is_none() && parse_failed {
        // Broken YAML: the raw claimant may still reveal a root id — the
        // note is unresolved either way, but a recovered id makes the
        // reason more specific.
        match raw_frontmatter_claimant(text) {
            RawIdClaimant::Reliable(id) => fm.id = Some(id),
            RawIdClaimant::Uncertain => fm.id = None,
            RawIdClaimant::NoId => {}
        }
    }
    let relative = relative_path(root, path);
    let id = fm.id.filter(|s| !s.trim().is_empty());
    let reason = match id.as_deref() {
        Some(id) => format!(
            "unresolved hidden note claiming id {id:?} at {relative}; legacy hidden content is kept out of normal replacement until reconciled on disk"
        ),
        None if parse_failed => format!(
            "unresolved hidden note with malformed frontmatter at {relative}; the id may be hidden, so lookup stays uncertain until reconciled on disk"
        ),
        None => return Ok(()),
    };
    let issue = ScanIssue {
        path: path.to_path_buf(),
        kind: ScanIssueKind::FrontmatterParseFailed,
        reason,
        recovery_id: None,
    };
    // Hidden notes never enter the visible claimant list.
    if let Some(requested) = readable_id {
        if id.as_deref() == Some(requested) {
            return Err(lookup_uncertain(requested, &issue));
        }
    }
    issues.push(issue);
    Ok(())
}

/// Index one markdown file through a guarded read: ONE handle provides the
/// bytes (parse + hash the same buffer) and the metadata (round-4 #3).
/// Returns (item, optional frontmatter issue). A read failure is returned
/// as an Err(ScanIssue) — the caller collects it, never drops it.
fn index_markdown_file(path: &Path, root: &Path) -> std::result::Result<(VaultItem, Option<ScanIssue>), ScanIssue> {
    if crate::storage::sealed_at(path) && fs::symlink_metadata(path).is_ok_and(|m| m.len()>vault_crypto::MAX_FILE as u64){
        return Err(ScanIssue{path:path.into(),kind:ScanIssueKind::ReadFailed,reason:"Encrypted file too large".into(),recovery_id:None});
    }
    #[cfg(windows)]
    let (bytes, meta) = {
        let handle = crate::winfs::open_file_read_guard(path).map_err(|e| ScanIssue {
            path: path.to_path_buf(),
            kind: ScanIssueKind::ReadFailed,
            reason: format!("read failed: {e}"),
            recovery_id: None,
        })?;
        let bytes = match crate::winfs::read_handle_all(handle) {
            Ok(b) => b,
            Err(e) => {
                unsafe {
                    crate::winfs::CloseHandle(handle);
                }
                return Err(ScanIssue {
                    path: path.to_path_buf(),
                    kind: ScanIssueKind::ReadFailed,
                    reason: format!("read failed: {e}"),
                    recovery_id: None,
                });
            }
        };
        let meta = fs::metadata(path).map_err(|e| ScanIssue {
            path: path.to_path_buf(),
            kind: ScanIssueKind::ReadFailed,
            reason: format!("metadata failed: {e}"),
            recovery_id: None,
        })?;
        unsafe {
            crate::winfs::CloseHandle(handle);
        }
        (bytes, meta)
    };
    #[cfg(not(windows))]
    let (bytes, meta) = {
        let bytes = fs::read(path).map_err(|e| ScanIssue {
            path: path.to_path_buf(),
            kind: ScanIssueKind::ReadFailed,
            reason: format!("read failed: {e}"),
            recovery_id: None,
        })?;
        let meta = fs::metadata(path).map_err(|e| ScanIssue {
            path: path.to_path_buf(),
            kind: ScanIssueKind::ReadFailed,
            reason: format!("metadata failed: {e}"),
            recovery_id: None,
        })?;
        (bytes, meta)
    };

    let plain = crate::storage::decode(path, &bytes).map_err(|_|ScanIssue {
        path:path.into(),kind:ScanIssueKind::ReadFailed,reason:"Unknown origin".into(),recovery_id:None
    })?;
    let text = match std::str::from_utf8(&plain) {
        Ok(t) => t,
        Err(e) => {
            return Err(ScanIssue {
                path: path.to_path_buf(),
                kind: ScanIssueKind::ReadFailed,
                reason: format!("read failed: not valid UTF-8: {e}"),
                recovery_id: None,
            });
        }
    };

    // Issue detection matches the parser exactly (round-3 lesson): a
    // frontmatter attempt only when the FIRST line (BOM-trimmed, trailing
    // whitespace trimmed) is exactly "---".
    let first_line = text
        .trim_start_matches('\u{feff}')
        .lines()
        .next()
        .unwrap_or("")
        .trim_end();
    let fm_attempt = first_line == "---";
    let (mut fm, fm_issue) = if fm_attempt {
        match Frontmatter::parse_preserving_body(text) {
            Ok((frontmatter, _, _)) => (frontmatter, None),
            Err(e) => (Frontmatter::default(), Some(ScanIssue {
                path: path.to_path_buf(),
                kind: ScanIssueKind::FrontmatterParseFailed,
                reason: format!("frontmatter parse failed: {e}"),
                recovery_id: None,
            })),
        }
    } else {
        (Frontmatter::default(), None)
    };
    // Round-13 #5: trust a SUCCESSFUL parse. A cleanly parsed note with no
    // top-level id (e.g. only a nested `source: id:`) gets the synthetic
    // path-based id — the raw fallback must never rescue a parsed note,
    // because that yields a false non-synthetic claim (two-path ambiguity).
    // The raw fallback stays ONLY for parse-failed notes.
    let parsed_ok = fm_issue.is_none();
    if fm.id.is_none() && !parsed_ok {
        match raw_frontmatter_claimant(text) {
            RawIdClaimant::Reliable(id) => fm.id = Some(id),
            RawIdClaimant::Uncertain => fm.id = None,
            RawIdClaimant::NoId => {}
        }
    }

    let relative = relative_path(root, path);
    let (id, synthetic) = match fm.id.clone().filter(|s| !s.trim().is_empty()) {
        Some(id) => (id, false),
        None => (synthetic_id(&relative), true),
    };
    let revision = VaultRevision::from_bytes_and_meta(&bytes, &meta);
    Ok((
        VaultItem {
            id,
            synthetic_id: synthetic,
            path: path.to_path_buf(),
            relative_path: relative,
            title: fm.title,
            modified_unix: revision.modified_ms / 1000,
            indexed_modified_unix: meta.modified().ok().map(|time| chrono::DateTime::<chrono::Utc>::from(time).timestamp()),
            size_bytes: revision.size_bytes,
            modified_ms: revision.modified_ms,
            revision: revision.clone(),
        },
        fm_issue,
    ))
}

/// The title of a note that gives none: its file name, without the endings
/// of Markdown and of encryption.
pub fn note_name(path: &Path) -> String {
    let sealed = path.extension().is_some_and(|end| end.eq_ignore_ascii_case("age"));
    let stem = path.file_stem().unwrap_or_default();
    let stem = if sealed { Path::new(stem).file_stem().unwrap_or(stem) } else { stem };
    stem.to_string_lossy().into_owned()
}

/// Comparison key only. Keep the actual spelling for display and file access.
pub fn path_key(path: &str) -> String {
    if !cfg!(windows) { return path.to_owned(); }
    // Windows case mapping is one-to-one, so e.g. ß must not alias SS.
    path.chars().map(|ch| {
        let mut upper = ch.to_uppercase();
        let first = upper.next().unwrap();
        if upper.next().is_none() { first } else { ch }
    }).collect()
}

fn relative_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Deterministic pseudo-id for files that have no frontmatter id. Uses a hash
/// of the relative path so the same file maps to the same id across scans.
fn synthetic_id(relative_path: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    relative_path.hash(&mut hasher);
    format!("path-{:016x}", hasher.finish())
}

/// Longest slug, in UTF-16 units as Windows counts them. It is at most 180
/// bytes, so the name also fits where the limit is 255 bytes.
const MAX_SLUG: usize = 60;
/// Longest full path that every Windows program can open.
const MAX_PATH: usize = 259;

/// Turn a title into a filename-safe slug: lowercase letters and digits of any
/// script with their combining marks, `-` for everything else, trimmed, capped
/// in length. Reserved names such as `con` are safe behind the date prefix.
pub fn slugify(title: &str) -> String {
    slug_within(title, MAX_SLUG)
}

fn slug_within(title: &str, max: usize) -> String {
    let categories = CodePointMapData::<GeneralCategory>::new();
    let letter_or_digit = GeneralCategoryGroup::Letter.union(GeneralCategoryGroup::Number);
    // Direction marks, joiners and fillers show nothing, so they leave no gap.
    let invisible = CodePointSetData::new::<DefaultIgnorableCodePoint>();
    let visible: String = title.chars().filter(|ch| !invisible.contains(*ch)).collect();
    let text = visible.to_lowercase();
    let text = ComposingNormalizerBorrowed::new_nfc().normalize(&text);

    let mut out = String::new();
    let mut units = 0;
    // Where the last letter or digit starts; its marks follow it.
    let mut last = 0;
    let mut in_word = false;
    for ch in text.chars() {
        let category = categories.get(ch);
        let mark = matches!(category, GeneralCategory::NonspacingMark | GeneralCategory::SpacingMark);
        if mark && !in_word {
            continue; // nothing to sit on
        }
        let keep = mark || letter_or_digit.contains(category);
        if !keep && !in_word {
            continue;
        }
        if !mark {
            last = out.len();
        }
        let ch = if keep { ch } else { '-' };
        units += ch.len_utf16();
        if units > max {
            out.truncate(last);
            break;
        }
        out.push(ch);
        in_word = keep;
    }
    if out.ends_with('-') {
        out.pop();
    }
    out
}

/// Round-4 flake hardening: retry an IO operation a bounded number of times
/// while it fails with a TRANSIENT Windows error under AV/indexer load. The
/// error must implement `Debug` so the retry can inspect the OS code; the
/// definitive `NotFound` is never retried. Sharing/lock violations are
/// retried because under heavy AV load they can be transient; a truly-held
/// file keeps failing all attempts and surfaces the last error.
fn retry_transient_io<T>(mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut attempt = 0;
    loop {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) => {
                // ERROR_ACCESS_DENIED(5), ERROR_INVALID_HANDLE(6),
                // ERROR_SHARING_VIOLATION(32), ERROR_LOCK_VIOLATION(33).
                let code = e.raw_os_error();
                let transient = matches!(code, Some(5) | Some(6) | Some(32) | Some(33));
                if !transient || attempt >= 6 {
                    return Err(e);
                }
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
        }
    }
}

/// Map of id -> item, handy for rescan diffing in the UI layer. Duplicate
/// ids are **not** collapsed: an id claimed by more than one file is a
/// conflict and is reported via [`Error::AmbiguousVaultId`].
pub fn index_by_id(items: &[VaultItem]) -> std::result::Result<HashMap<String, VaultItem>, Error> {
    let mut map: HashMap<String, VaultItem> = HashMap::new();
    let mut ambiguous: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for item in items {
        match map.insert(item.id.clone(), item.clone()) {
            Some(first) => {
                ambiguous
                    .entry(item.id.clone())
                    .or_insert_with(|| vec![first.path])
                    .push(item.path.clone());
            }
            None => {}
        }
    }
    if let Some((id, paths)) = ambiguous.into_iter().next() {
        return Err(Error::AmbiguousVaultId { id, paths });
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// OneDrive sets the attribute on the folders it syncs, and files are written there all the same.
    #[cfg(windows)]
    #[test]
    fn the_read_only_attribute_of_a_folder_does_not_make_it_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let attribute = |on: bool| {
            let mut permissions = fs::metadata(dir.path()).unwrap().permissions();
            permissions.set_readonly(on);
            fs::set_permissions(dir.path(), permissions).unwrap();
        };
        attribute(true);
        assert!(fs::metadata(dir.path()).unwrap().permissions().readonly());
        let read_only = folder_read_only(dir.path());
        let written = fs::write(dir.path().join("note.md"), "text");
        attribute(false);
        assert!(!read_only);
        written.unwrap();
        // Gone is not read-only: the vault is then told as missing.
        assert!(!folder_read_only(&dir.path().join("gone")));
    }

    #[test]
    fn a_new_file_is_named_after_the_local_day() {
        let (dir, config) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let config = config.path().join("config.json");
        let mut vault = VaultService::new(Some(&config)).unwrap();
        vault.choose_vault(dir.path(), Some(&config)).unwrap();
        // Between them, these times fall on another UTC day in most time zones.
        for time in ["2026-12-22T00:30:00Z", "2026-12-22T21:30:00Z", "2026-12-22T23:30:00Z"] {
            let at = DateTime::parse_from_rfc3339(time).unwrap();
            let saved = vault.write_clip(&WriteClipInput {
                title: "Night".into(),
                url: "https://example.com/a".into(),
                date: Some(at.with_timezone(&Utc)),
                ..Default::default()
            }).unwrap();
            let day = at.with_timezone(&Local).format("%Y-%m-%d");
            assert!(saved.relative_path.starts_with(&format!("clips/{day}-night")), "{time}: {}", saved.relative_path);
            let note = fs::read_to_string(&saved.path).unwrap();
            assert!(note.contains(&to_iso8601(&at.with_timezone(&Utc))), "{note}");
        }
    }

    #[test]
    fn slugify_basic() {
        assert_eq!(slugify("Hello, World! (2026)"), "hello-world-2026");
        assert_eq!(slugify("  ---  "), "");
    }

    #[test]
    fn slugs_keep_the_letters_of_every_script() {
        for (title, slug) in [
            ("Ünïcödé Title", "ünïcödé-title"),
            ("U\u{308}ni", "üni"),
            ("كيف تقرأ أكثر؟ (دليل ٢٠٢٦)", "كيف-تقرأ-أكثر-دليل-٢٠٢٦"),
            ("مُحَمَّد، هنا", "مُحَمَّد-هنا"),
            ("مراجعة iPhone 17: هل يستحق؟", "مراجعة-iphone-17-هل-يستحق"),
            ("\u{202b}ملف\u{202c} \u{200f}fdp.exe\u{2066}", "ملف-fdp-exe"),
            ("می\u{200c}خواهم", "میخواهم"),
            ("a\u{34f}\u{3164}\u{fe0f}b", "ab"),
            ("हिन्दी 日本語", "हिन्दी-日本語"),
            ("e\u{34f}\u{301}", "é"),
            ("- \u{64e}\u{301} x", "x"),
            ("a:b*c?d\"e<f>g|h/i\\j\u{0}k.", "a-b-c-d-e-f-g-h-i-j-k"),
            ("？！… 😀 ---", ""),
        ] {
            assert_eq!(slugify(title), slug, "{title:?}");
        }
    }

    #[test]
    fn slugs_are_cut_between_whole_characters() {
        let units = |text: &str| text.encode_utf16().count();
        assert_eq!(slugify(&"كتاب ".repeat(40)), "كتاب-".repeat(12).trim_end_matches('-'));
        assert_eq!(units(&slugify(&"𠮷".repeat(99))), 60);
        // The letter goes with its marks when they do not all fit.
        assert_eq!(slugify(&format!("{}بَّ", "a".repeat(58))), "a".repeat(58));
        assert_eq!(slugify(&format!("a{}", "\u{64e}".repeat(99))), "");
    }

    #[test]
    fn a_deep_folder_shortens_the_name_to_a_path_windows_opens() {
        let input = WriteClipInput { title: "عنوان طويل ".repeat(20), ..Default::default() };
        for depth in [10, 180, 200, 238] {
            let folder = PathBuf::from("d".repeat(depth));
            let last = create_candidate_paths(&folder, &input, Utc::now()).pop().unwrap();
            let units = last.to_string_lossy().encode_utf16().count();
            assert!(units <= MAX_PATH, "{depth}: {units}");
            assert_eq!(last.to_string_lossy().contains("عنوان"), depth < 230, "{depth}");
        }
    }

    #[test]
    fn iso8601_has_timezone() {
        let dt = DateTime::parse_from_rfc3339("2026-12-11T09:30:00+03:00")
            .unwrap()
            .with_timezone(&Utc);
        let s = to_iso8601(&dt);
        assert!(s.ends_with('Z') || s.contains('+') || s.contains('-'));
        assert!(s.starts_with("2026-12-11"));
    }

    #[cfg(not(windows))]
    #[test]
    fn staged_editor_edit_conflicts_and_preserves_full_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault-e3.md");
        let original = b"---\nid: e3-id\ntitle: Original\n---\nOriginal body\n";
        fs::write(&path, original).unwrap();

        let staged = crate::config::stage_file(&path, b"proposed staged bytes").unwrap();
        let editor = b"---\nid: e3-id\ntitle: Editor wins\n---\nExact editor bytes including emoji: \xf0\x9f\x98\x80\n";
        fs::write(&path, editor).unwrap();

        let meta = fs::metadata(&path).unwrap();
        let revision = VaultRevision::from_bytes_and_meta(editor, &meta);
        let existing = VaultItem {
            id: "e3-id".to_string(),
            synthetic_id: false,
            path: path.clone(),
            relative_path: "vault-e3.md".to_string(),
            title: "Editor wins".to_string(),
            modified_unix: revision.modified_ms / 1000,
            indexed_modified_unix: meta.modified().ok().map(|time| chrono::DateTime::<chrono::Utc>::from(time).timestamp()),
            size_bytes: revision.size_bytes,
            modified_ms: revision.modified_ms,
            revision,
        };
        let service = VaultService::new(None).unwrap();
        let err = service
            .commit_replacement(
                "e3-id",
                &existing,
                &staged,
                b"proposed staged bytes",
                original,
                (),
            )
            .unwrap_err();

        assert!(matches!(err, Error::VaultRevisionConflict { .. }), "got {err:?}");
        assert_eq!(fs::read(&path).unwrap(), editor);
        assert!(!staged.path().exists());
    }

    // ---- Round-4 unit tests (Windows acceptance target) ----

    #[cfg(windows)]
    #[test]
    fn root_identity_roundtrips_and_detects_substitution() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rootdir");
        fs::create_dir(&path).unwrap();
        let id = crate::config::root_identity::directory_identity(&path).unwrap();
        let token = crate::config::root_identity::encode(&id);
        eprintln!("token = {token:?}");
        let decoded = crate::config::root_identity::decode(&token);
        eprintln!("decode = {decoded:?}");
        let decoded = decoded.unwrap();
        assert_eq!(id, decoded);

        // A different directory has a different identity.
        let other = dir.path().join("other");
        fs::create_dir(&other).unwrap();
        let id2 = crate::config::root_identity::directory_identity(&other).unwrap();
        assert_ne!(id, id2);

        // A reparse point at the path is refused.
        let link = dir.path().join("link");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&path)
            .status();
        if matches!(status, Ok(s) if s.success()) {
            let err = crate::config::root_identity::directory_identity(&link);
            assert!(err.is_err(), "a junction must be refused");
        }
    }

    #[cfg(windows)]
    #[test]
    fn validated_directory_guard_denies_competing_rename() {
        // V3-style probe: while the ROOT capability is held (no
        // FILE_SHARE_DELETE on the root handle), an ordinary rename of the
        // ROOT itself fails with a sharing violation; after release it
        // succeeds. (A child rename needs a delete-share on the CHILD, not
        // on the parent — the guard's no-share-delete protects the guarded
        // directory itself.)
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().join("vault");
        fs::create_dir_all(vault.join(CLIPS_DIR)).unwrap();
        let root = open_validated_dir(&vault).unwrap();

        let rename_ok = fs::rename(&vault, dir.path().join("vault-moved")).is_ok();
        assert!(
            !rename_ok,
            "the guard must deny competing rename/delete opens (no FILE_SHARE_DELETE)"
        );
        drop(root);
        assert!(fs::rename(&vault, dir.path().join("vault-moved2")).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn writer_lock_serializes_two_writers_on_same_identity() {
        // Two WriterLocks on the same identity: the second must fail
        // (bounded busy ~2s) while the first is held, and succeed after.
        let identity = "00000001-0000000000000000-0000000000000000";
        let first = WriterLock::acquire(identity).unwrap();
        let second = WriterLock::acquire(identity);
        assert!(second.is_err(), "second writer must be refused while held");
        drop(first);
        let third = WriterLock::acquire(identity);
        assert!(third.is_ok(), "after release the lock must be acquirable");
    }

    #[test]
    fn resolve_id_in_report_uncertainty() {
        // Round-4 #5: a frontmatter-parse issue with no indexed match makes
        // "absent" unprovable.
        let report = ScanReport {
            items: vec![],
            issues: vec![ScanIssue {
                path: PathBuf::from("x.md"),
                kind: ScanIssueKind::FrontmatterParseFailed,
                reason: "broken".into(),
                recovery_id: None,
            }],
        };
        let err = resolve_id_in_report(&report, "orig").unwrap_err();
        assert!(matches!(err, Error::VaultLookupUncertain { .. }), "{err:?}");

        // A complete clean scan with no match proves absence.
        let clean = ScanReport {
            items: vec![],
            issues: vec![],
        };
        assert!(resolve_id_in_report(&clean, "orig").unwrap().is_none());
    }
}

#[cfg(test)]
mod crash_battery_tests {
    //! RS-7 crash-injection battery (Decision 5 / US3). Uses the crate's
    //! test-only EDIT_PUBLICATION_HOOK to intervene at publication points and
    //! assert the typed outcome + deterministic reopen state.

    use super::{
        ClipPropertyEdits, EditPublicationPoint, Error, ScanIssueKind, VaultService,
        EDIT_PUBLICATION_HOOK, CLIPS_DIR,
    };
    use std::fs;

    /// A markdown note with an explicit frontmatter id (test-local helper).
    fn note(id: &str, title: &str, body: &str) -> String {
        format!("---\nid: {id}\ntitle: {title}\n---\n\n{body}\n")
    }

    /// Drive an edit through the publication pipeline with a hook that
    /// intervenes at `intervene_at`, then assert the typed outcome and the
    /// post-reopen scan issue kinds.
    fn crash_battery(
        intervene_at: EditPublicationPoint,
        intervene: impl Fn(&std::path::Path) + Send + Sync + 'static,
    ) -> (Option<Error>, Vec<ScanIssueKind>) {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.json");
        let root = tmp.path().join("vault");
        fs::create_dir(&root).unwrap();
        let path = root.join(format!("{CLIPS_DIR}/note.md"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, note("crash-clip", "Original", "original body")).unwrap();

        let mut vault = VaultService::new(Some(&config)).unwrap();
        vault.choose_vault(&root, Some(&config)).unwrap();
        let item = vault.find_by_id("crash-clip").unwrap().unwrap();

        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                EDIT_PUBLICATION_HOOK.with_borrow_mut(|slot| *slot = None);
            }
        }
        let _reset = Reset;
        EDIT_PUBLICATION_HOOK.with_borrow_mut(|slot| {
            *slot = Some(Box::new(move |point: EditPublicationPoint, p: &std::path::Path| {
                if point == intervene_at {
                    intervene(p);
                }
            }));
        });

        let outcome = vault.edit_clip(
            &item.id,
            &item.relative_path,
            &item.revision,
            "candidate body\n",
            &ClipPropertyEdits::default(),
        );
        let err = outcome.err();

        EDIT_PUBLICATION_HOOK.with_borrow_mut(|slot| *slot = None);
        let mut reopened = VaultService::new(Some(&config)).unwrap();
        reopened.choose_vault(&root, Some(&config)).unwrap();
        let report = reopened.scan().unwrap();
        let kinds = report.issues.iter().map(|i| i.kind).collect::<Vec<_>>();
        (err, kinds)
    }

    /// Decision 5 (US3 AS1): a competing external write in the publication gap
    /// yields the typed recovery outcome; on reopen the recovery record is
    /// surfaced and the live content is preserved (recoverable, not lost).
    #[test]
    fn crash_in_publication_gap_yields_typed_recovery_and_preserves_bytes() {
        let (err, kinds) = crash_battery(EditPublicationPoint::BeforePublish, |path| {
            fs::write(path, note("crash-clip", "Original", "COMPETING EXTERNAL")).unwrap();
        });
        let err = err.expect("a publication-gap intervention must produce a typed error");
        assert!(
            matches!(err, Error::VaultRecoveryRequired { .. }),
            "expected VaultRecoveryRequired, got {err:?}"
        );
        assert!(
            kinds.contains(&ScanIssueKind::RecoveryRequired),
            "reopen must surface RecoveryRequired, got {kinds:?}"
        );
    }

    /// Decision 5 (US3 AS3): determinism - the SAME intervention at the SAME
    /// stage produces the SAME typed outcome across repeated runs.
    #[test]
    fn crash_injection_is_deterministic_across_runs() {
        let first = crash_battery(EditPublicationPoint::BeforePublish, |path| {
            fs::write(path, note("crash-clip", "Original", "COMPETING EXTERNAL")).unwrap();
        });
        let second = crash_battery(EditPublicationPoint::BeforePublish, |path| {
            fs::write(path, note("crash-clip", "Original", "COMPETING EXTERNAL")).unwrap();
        });
        assert!(
            matches!(first.0, Some(Error::VaultRecoveryRequired { .. })),
            "first run: expected VaultRecoveryRequired, got {:?}", first.0
        );
        assert!(
            matches!(second.0, Some(Error::VaultRecoveryRequired { .. })),
            "second run: expected VaultRecoveryRequired, got {:?}", second.0
        );
        assert_eq!(
            first.1.contains(&ScanIssueKind::RecoveryRequired),
            second.1.contains(&ScanIssueKind::RecoveryRequired),
            "the reopen recovery state must be deterministic across runs"
        );
    }

    /// Decision 5 (US3): a clean edit (no intervention) commits and reopens
    /// with NO recovery record - the post-commit state is clean.
    #[test]
    fn clean_edit_commits_without_recovery_record() {
        let (err, kinds) = crash_battery(EditPublicationPoint::AfterFinalRead, |_path| {});
        assert!(err.is_none(), "a clean edit must succeed, got {err:?}");
        assert!(
            !kinds.contains(&ScanIssueKind::RecoveryRequired),
            "a clean commit must not leave a recovery record, got {kinds:?}"
        );
    }
}

mod manifest;
pub use manifest::{KeyedFolder, PrivateDirectory};
mod sealed;
pub use sealed::{FolderSecret, FolderTicket};

#[path = "migrate/mod.rs"]
pub mod migrate;

const PICTURE_TYPES: &[(&str,&str)] = &[
    ("image/png","png"), ("image/jpeg","jpg"), ("image/gif","gif"),
    ("image/webp","webp"), ("image/avif","avif"), ("image/bmp","bmp"), ("image/x-icon","ico"),
];
pub fn picture_suffix(mime: &str) -> Option<&'static str> {
    PICTURE_TYPES.iter().find(|(kind,_)| *kind == mime).map(|(_,ext)| *ext)
}
/// A file name with the ending of a picture this app shows.
pub fn picture_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| picture_extension(ext))
}
fn picture_extension(ext: &str) -> bool {
    PICTURE_TYPES.iter().any(|(_,suffix)| ext.eq_ignore_ascii_case(suffix))
        || ext.eq_ignore_ascii_case("jpeg") || ext.eq_ignore_ascii_case("svg")
}
