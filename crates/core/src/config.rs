//! Persisted app config: remembers the vault folder across restarts.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::paths;

/// Persisted application config.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppConfig {
    /// User-chosen vault root; `None` until the user picks one.
    #[serde(default)]
    pub vault_path: Option<PathBuf>,
    /// Root directory identity persisted beside `vault_path` (round-4
    /// strategy #2). Windows: volume serial + 128-bit file id, losslessly
    /// encoded. `None` on legacy path-only configs (they load, but writes
    /// require explicit reselection) and on platforms without identity
    /// support.
    #[serde(default)]
    pub vault_root_identity: Option<String>,
}

/// Persistent record of an interrupted or unverifiable vault replacement.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultRecoveryRecord {
    pub id: String,
    pub live: PathBuf,
    pub backup: PathBuf,
    pub stage: PathBuf,
    pub detail: String,
}

/// Persistent recovery records stored next to an explicit config, or in
/// app-data when the service uses the default config location.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultRecoveryList {
    #[serde(default)]
    pub records: Vec<VaultRecoveryRecord>,
}

pub fn vault_recovery_path(config_path: Option<&Path>) -> Result<PathBuf> {
    let path = match config_path {
        Some(p) => p.with_file_name("clipperfeed-vault-recovery.json"),
        None => paths::app_dir()?.join("clipperfeed-vault-recovery.json"),
    };
    Ok(path)
}

pub fn load_vault_recovery(config_path: Option<&Path>) -> Result<VaultRecoveryList> {
    let path = vault_recovery_path(config_path)?;
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
            Error::VaultRecoveryRequired {
                live: path.clone(),
                recoveries: vec![path.clone()],
                detail: format!("recovery receipt unreadable or truncated: {e}"),
            }
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(VaultRecoveryList::default()),
        Err(e) => Err(Error::VaultRecoveryRequired {
            live: path.clone(),
            recoveries: vec![path.clone()],
            detail: format!("recovery receipt read failed: {e}"),
        }),
    }
}

pub fn reconcile_vault_recovery(config_path: Option<&Path>, id: &str) -> Result<()> {
    let path = vault_recovery_path(config_path)?;
    let mut list = load_vault_recovery(config_path)?;
    let before = list.records.len();
    list.records.retain(|record| record.id != id);
    if list.records.len() == before {
        return Ok(());
    }
    let bytes = serde_json::to_vec_pretty(&list)
        .map_err(|e| Error::SerializeError(format!("vault recovery: {e}")))?;
    fs::write(&path, bytes).map_err(|e| Error::Io {
        path,
        source: e,
    })
}

pub fn save_vault_recovery(config_path: Option<&Path>, record: VaultRecoveryRecord) -> Result<()> {
    let path = vault_recovery_path(config_path)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| Error::VaultRecoveryRequired {
            live: record.live.clone(),
            recoveries: vec![record.backup.clone(), record.stage.clone(), path.clone()],
            detail: format!("recovery receipt directory could not be created: {e}"),
        })?;
    }
    let mut list = match load_vault_recovery(config_path) {
        Ok(list) => list,
        Err(Error::VaultRecoveryRequired { .. }) if path.is_file() => {
            return Err(Error::VaultRecoveryRequired {
                live: record.live.clone(),
                recoveries: vec![record.backup.clone(), record.stage.clone(), path.clone()],
                detail: "recovery receipt is unreadable or truncated; existing recovery bytes are authoritative".into(),
            });
        }
        Err(Error::VaultRecoveryRequired { detail, .. }) => {
            return Err(Error::VaultRecoveryRequired {
                live: record.live.clone(),
                recoveries: vec![record.backup.clone(), record.stage.clone(), path.clone()],
                detail: format!("recovery receipt could not be loaded: {detail}"),
            });
        }
        Err(e) => return Err(e),
    };
    list.records.retain(|existing| {
        existing.id != record.id
            || existing.live != record.live
            || existing.backup != record.backup
            || existing.stage != record.stage
    });
    list.records.push(record.clone());
    let bytes = serde_json::to_vec_pretty(&list)
        .map_err(|e| Error::SerializeError(format!("vault recovery: {e}")))?;
    fs::write(&path, bytes).map_err(|e| Error::VaultRecoveryRequired {
        live: record.live.clone(),
        recoveries: vec![record.backup.clone(), record.stage.clone(), path.clone()],
        detail: format!("recovery receipt write failed: {e}"),
    })
}

/// Platform root-identity helpers (round-4 strategy #2, "Directory
/// capability"). Windows identity is the volume serial number plus the
/// 128-bit file id of the directory, encoded losslessly as
/// `<serial:08x>-<fileId1:016x>-<fileId2:016x>` via
/// `GetFileInformationByHandleEx(FileIdInfo)`.
#[cfg(windows)]
pub mod root_identity {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const OPEN_EXISTING: u32 = 3;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    /// Deliberately NO FILE_SHARE_DELETE (0x4): a competing ordinary
    /// open that would rename/delete the directory while we hold the
    /// identity must fail with a sharing violation.
    const FILE_SHARE_MODE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
    const FILE_READ_ATTRIBUTES: u32 = 0x0080;

    #[link(name = "Kernel32")]
    extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share_mode: u32,
            security: *const u8,
            creation: u32,
            flags: u32,
            template: *const u8,
        ) -> *mut u8;
        fn CloseHandle(handle: *mut u8) -> i32;
        fn GetFileInformationByHandleEx(
            handle: *mut u8,
            class: u32,
            buffer: *mut u8,
            buffer_size: u32,
        ) -> i32;
        fn GetFileInformationByHandle(
            handle: *mut u8,
            info: *mut ByHandleFileInformationShared,
        ) -> i32;
    }

    /// Shared layout for the classic BY_HANDLE_FILE_INFORMATION fallback.
    #[repr(C)]
    #[derive(Default)]
    pub struct ByHandleFileInformationShared {
        pub file_attributes: u32,
        pub creation_time_low: u32,
        pub creation_time_high: u32,
        pub last_access_time_low: u32,
        pub last_access_time_high: u32,
        pub last_write_time_low: u32,
        pub last_write_time_high: u32,
        pub volume_serial_number: u32,
        pub file_size_high: u32,
        pub file_size_low: u32,
        pub number_of_links: u32,
        pub index_identifier_high: u32,
        pub index_identifier_low: u32,
    }

    /// FileIdInfo (FILE_INFO_BY_HANDLE_CLASS 18).
    const FILE_INFO_ID: u32 = 18;

    /// Raw identity of the directory at `path`, refusing reparse points and
    /// non-directories. Returns `(volume_serial, file_id_128)`.
    ///
    /// Identity source: `GetFileInformationByHandleEx(FileIdInfo)` when the
    /// volume supports it; otherwise the classic
    /// `GetFileInformationByHandle` (volume serial + 64-bit file index in
    /// the high/low dwords), zero-padded to the same 128-bit shape. Both
    /// are stable for the lifetime of the directory on this volume; the
    /// fallback keeps the capability working on volumes/configurations
    /// where FileIdInfo is unavailable (observed: ERROR_INVALID_PARAMETER
    /// on some NTFS configurations even though fsutil reports file IDs).
    pub fn directory_identity(path: &Path) -> io::Result<(u64, [u8; 16])> {
        // Lexical reparse refusal FIRST: a path that IS a symlink/junction
        // is refused before any handle is opened (the OPEN_REPARSE_POINT
        // open below would otherwise succeed on the link itself).
        let meta = std::fs::symlink_metadata(path)?;
        #[cfg(windows)]
        {
            if meta.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "path is a reparse point (symlink/junction)",
                ));
            }
        }
        #[cfg(not(windows))]
        {
            if meta.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "path is a symlink",
                ));
            }
        }
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        wide.push(0);
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_MODE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null(),
            )
        };
        if handle.is_null() || handle == isize::MAX as *mut u8 {
            return Err(io::Error::last_os_error());
        }
        let result = (|| -> io::Result<(u64, [u8; 16])> {
            // FILE_BASIC_INFORMATION (class 0): four 8-byte FILETIMEs,
            // then FileAttributes u32 + padding u32 (32 bytes total).
            #[repr(C)]
            #[derive(Default)]
            struct FileBasicInfo {
                creation_time: i64,
                last_access_time: i64,
                last_write_time: i64,
                change_time: i64,
                file_attributes: u32,
                _padding: u32,
            }
            let mut basic = FileBasicInfo::default();
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    handle,
                    0, // FileBasicInformation
                    &mut basic as *mut _ as *mut u8,
                    std::mem::size_of::<FileBasicInfo>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
            if crate::winfs::is_link(handle, basic.file_attributes)? {
                return Err(crate::winfs::link_error("root is a reparse point (symlink/junction)"));
            }
            if basic.file_attributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "root path is not a directory",
                ));
            }
            // Preferred: FileIdInfo (128-bit file id).
            #[repr(C)]
            #[derive(Default)]
            struct FileIdInfo {
                volume_serial_number: u64,
                file_id: [u8; 16],
            }
            let mut id = FileIdInfo::default();
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    handle,
                    FILE_INFO_ID,
                    &mut id as *mut _ as *mut u8,
                    std::mem::size_of::<FileIdInfo>() as u32,
                )
            };
            if ok != 0 {
                return Ok((id.volume_serial_number, id.file_id));
            }
            // Fallback: classic BY_HANDLE_FILE_INFORMATION.
            let mut bh = ByHandleFileInformationShared::default();
            let ok = unsafe { GetFileInformationByHandle(handle, &mut bh as *mut _) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut file_id = [0u8; 16];
            let index = ((bh.index_identifier_high as u64) << 32) | bh.index_identifier_low as u64;
            file_id[8..16].copy_from_slice(&index.to_be_bytes());
            Ok((bh.volume_serial_number as u64, file_id))
        })();
        unsafe {
            CloseHandle(handle);
        }
        result
    }

    /// Encode a raw identity losslessly for the config file.
    ///
    /// Format: `<serial:016x>-<hi:016x>-<lo:016x>` where hi/lo are the two
    /// 64-bit halves of the 128-bit file id (big-endian bytes). Padding is
    /// ALWAYS applied so every part has a fixed width and `decode` can
    /// reject anything else.
    pub fn encode(identity: &(u64, [u8; 16])) -> String {
        let (serial, id) = identity;
        format!(
            "{serial:016x}-{hi:016x}-{lo:016x}",
            hi = u64::from_be_bytes(id[0..8].try_into().unwrap()),
            lo = u64::from_be_bytes(id[8..16].try_into().unwrap()),
        )
    }

    /// Decode a stored identity token. Rejects malformed tokens.
    ///
    /// The token is `<serial:016x>-<hi:016x>-<lo:016x>` (fixed widths, as
    /// `encode` writes). Each part must be valid hex of exactly the right
    /// width; anything else is malformed.
    pub fn decode(token: &str) -> io::Result<(u64, [u8; 16])> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "malformed identity token");
        let parts: Vec<&str> = token.split('-').collect();
        if parts.len() != 3
            || !matches!(parts[0].len(), 8 | 16)
            || parts[1].len() != 16
            || parts[2].len() != 16
        {
            return Err(invalid());
        }
        let serial = u64::from_str_radix(parts[0], 16).map_err(|_| invalid())?;
        let hi = u64::from_str_radix(parts[1], 16).map_err(|_| invalid())?;
        let lo = u64::from_str_radix(parts[2], 16).map_err(|_| invalid())?;
        let mut id = [0u8; 16];
        id[0..8].copy_from_slice(&hi.to_be_bytes());
        id[8..16].copy_from_slice(&lo.to_be_bytes());
        Ok((serial, id))
    }
}

/// Non-Windows platforms: device/inode identity, hex-encoded.
#[cfg(not(windows))]
pub mod root_identity {
    use std::io;
    use std::path::Path;

    /// Raw identity of the directory at `path` (device, inode).
    pub fn directory_identity(path: &Path) -> io::Result<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path)?;
        if !meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "root path is not a directory",
            ));
        }
        Ok((meta.dev(), meta.ino()))
    }

    pub fn encode(identity: &(u64, u64)) -> String {
        format!("{:016x}-{:016x}", identity.0, identity.1)
    }

    pub fn decode(token: &str) -> io::Result<(u64, u64)> {
        let parts: Vec<&str> = token.split('-').collect();
        if parts.len() != 2 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "malformed identity token"));
        }
        let dev = u64::from_str_radix(parts[0], 16)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "malformed dev"))?;
        let ino = u64::from_str_radix(parts[1], 16)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "malformed ino"))?;
        Ok((dev, ino))
    }
}

impl AppConfig {
    /// Load config from the app-data config file. A missing file yields the
    /// default config; a corrupt file also yields default (backed up aside).
    pub fn load() -> Result<Self> {
        Self::load_from(&paths::config_path()?)
    }

    /// Load config from an explicit path (used by tests and overrides).
    pub fn load_from(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let config: AppConfig = serde_json::from_str(&text).map_err(|e| {
                    Error::SerializeError(format!("config parse failed at {}: {e}", path.display()))
                })?;
                Ok(config)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(AppConfig::default()),
            Err(err) => Err(Error::io(path, err)),
        }
    }

    /// Write config to the app-data config file (atomic replace).
    pub fn save(&self) -> Result<()> {
        self.save_to(&paths::config_path()?)
    }

    /// Write config to an explicit path (atomic replace).
    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| Error::SerializeError(e.to_string()))?;
        atomic_write(path, text.as_bytes())
    }
}

/// Outcome of a stage-then-publish cycle (round-4 strategy #3).
///
/// Splitting staging from publication lets the vault decide what to do with
/// the staged bytes AFTER the target's state was re-checked under the
/// writer lock: publish with no-clobber (creation), or abandon the stage
/// (conflict) without ever touching the target.
pub enum StageOutcome {
    /// The stage was published onto the target (no-clobber).
    Published,
    /// The stage was abandoned (target occupied, or the caller chose not
    /// to publish). The stage file is removed; the target is untouched.
    Abandoned,
}

/// Stage `bytes` into an exclusive, unique non-Markdown sibling of `path`
/// (CREATE_NEW — never truncates an existing temp), fully written, flushed
/// and `sync_all`-ed, then publish with an atomic no-clobber step.
///
/// Returns [`StageOutcome::Published`] on success, or an io error. On any
/// failure the owned stage is removed and only that entry: a reparse or
/// substituted leaf is an error, never silently published over.
///
/// A target that already exists as a regular file is reported as
/// `AlreadyExists` so the caller can retry with the next suffix or handle
/// the conflict; a target that exists as something else is a hard error.
pub fn create_file_staged(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    // Round-4 flake hardening: retry the whole stage+publish while it fails
    // with a TRANSIENT Windows error (AV/indexer holds the dir or a name
    // briefly under parallel load). AlreadyExists is the collision signal the
    // CALLER handles by suffixing, so it is never retried here.
    let mut attempt = 0;
    loop {
        match stage_file(path, bytes) {
            Ok(staged) => match publish_no_clobber(staged.path(), path) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    let _ = staged.remove_if_still_ours();
                    let code = e.raw_os_error();
                    let transient = matches!(code, Some(5) | Some(6) | Some(32) | Some(33));
                    if transient && attempt < 6 {
                        attempt += 1;
                        std::thread::sleep(std::time::Duration::from_millis(15));
                        continue;
                    }
                    return Err(e);
                }
            },
            Err(e) => {
                let code = e.raw_os_error();
                let transient = matches!(code, Some(5) | Some(6) | Some(32) | Some(33));
                if transient && attempt < 6 {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(15));
                    continue;
                }
                return Err(e);
            }
        }
    }
}

/// Round-4 flake hardening: retry an IO operation a bounded number of times
/// while it fails with a TRANSIENT Windows error under AV/indexer load. The
/// definitive `NotFound`/`AlreadyExists` are never retried here. Sharing and
/// lock violations are retried because under heavy AV load they can be
/// transient; a truly-held file keeps failing all attempts and surfaces the
/// last error.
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

/// A staged file: an owned entry created exclusively by this operation.
pub(crate) struct StagedFile {
    path: PathBuf,
    /// Identity token (Windows file id / unix dev+ino) captured right after
    /// creation, so cleanup removes only the entry THIS operation created.
    created_identity: Option<String>,
}

/// A move must know the identity of the new file before staging any plaintext.
pub(crate) fn create_file_tracked(path: &Path, bytes: &[u8]) -> std::io::Result<String> {
    let staged = stage(path, bytes, true)?;
    if let Err(e) = publish_no_clobber(staged.path(), path) {
        let _ = staged.remove_if_still_ours();
        return Err(e);
    }
    Ok(staged.created_identity.expect("identity required before writing"))
}

impl StagedFile {
    /// Remove the staged file, but only if it is still the entry we created
    /// (identity match). A substituted leaf is left alone and reported.
    pub fn remove_if_still_ours(&self) -> std::io::Result<()> {
        if let Some(expected) = &self.created_identity {
            let current = crate::vault::entry_identity(&self.path)?;
            if current.as_deref() != Some(expected.as_str()) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "staged file was substituted before cleanup; left in place for recovery",
                ));
            }
        }
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

/// Stage `bytes` into an exclusive unique sibling of `path` WITHOUT
/// publishing. The stage name is non-Markdown (never indexed), created with
/// CREATE_NEW so an existing temp is never truncated. The caller owns the
/// returned [`StagedFile`] through sync and (potential) publication.
pub(crate) fn stage_file(path: &Path, bytes: &[u8]) -> std::io::Result<StagedFile> {
    stage(path, bytes, false)
}

fn stage(path: &Path, bytes: &[u8], require_identity: bool) -> std::io::Result<StagedFile> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no parent dir"))?;
    // A target that already exists as a NON-regular file (e.g. a directory
    // squatting the name) is a hard error; a regular-file target is the
    // caller's collision to handle and is checked by the CALLER before
    // staging (replacement stages against an existing target by design).
    if path.exists() && !path.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "target exists and is not a regular file",
        ));
    }
    // Note: temp names must not start with '.' on Windows, and must not end
    // in .md/.markdown (round-4: recovery/stage files stay outside
    // Markdown indexing).
    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp_name = format!("clipperfeed-{}.stage-{}", stem, uuid::Uuid::new_v4());
    let tmp = parent.join(tmp_name);
    // CREATE_NEW via OpenOptions::create_new(true): exclusive creation.
    // Round-4 flake hardening: a bounded retry absorbs transient
    // ERROR_ACCESS_DENIED / ERROR_INVALID_HANDLE raised by an AV scanner or
    // indexer holding the directory/file briefly under parallel load.
    let mut file = retry_transient_io(|| std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp))?;
    let created_identity = if require_identity {
        Some(crate::vault::file_identity(&file)?)
    } else {
        crate::vault::entry_identity(&tmp).ok().flatten()
    };
    let staged = StagedFile { path: tmp, created_identity };
    use std::io::Write;
    match file.write_all(bytes).and_then(|()| file.flush()).and_then(|()| file.sync_all()) {
        Ok(()) => {}
        Err(e) => {
            drop(file);
            let _ = staged.remove_if_still_ours();
            return Err(e);
        }
    }
    drop(file);
    Ok(staged)
}

impl StagedFile {
    /// The staged file's path (for publication).
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Rename `from` onto `to` failing when `to` exists (no-clobber).
///
/// Issue 3 (rereview-2): the old Unix branch checked existence and renamed
/// as SEPARATE steps, so a competing file appearing in between could be
/// replaced. Publication is now atomic no-clobber on both platforms:
/// - Windows: `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING` fails when
///   the target exists (kept as-is).
/// - Unix: `std::fs::rename` overwrites, so it is NOT used. Instead the temp
///   is HARD-LINKED onto the target (`link(2)` fails with EEXIST when the
///   target exists — an atomic no-clobber claim), then the temp is unlinked.
///   A hard link needs no extra privilege and works across the same
///   directory (temp and target share a parent by construction).
pub(crate) fn publish_no_clobber(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "Kernel32")]
        extern "system" {
            fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
        }
        // No flags: MoveFileEx without MOVEFILE_REPLACE_EXISTING fails when
        // the target exists (no-clobber publication).
        let mut from_w: Vec<u16> = from.as_os_str().encode_wide().collect();
        from_w.push(0);
        let mut to_w: Vec<u16> = to.as_os_str().encode_wide().collect();
        to_w.push(0);
        let ok = unsafe { MoveFileExW(from_w.as_ptr(), to_w.as_ptr(), 0) };
        if ok != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(not(windows))]
    {
        // Hard link = atomic no-clobber claim of the target name: link(2)
        // fails with EEXIST when the target exists. std::fs::rename would
        // OVERWRITE on Unix, so it is not used here.
        match hard_link(from, to) {
            Ok(()) => {
                // The target now holds the content; remove the temp name.
                let _ = fs::remove_file(from);
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
}

/// Create a hard link at `to` pointing at `from`. Fails with
/// [`std::io::ErrorKind::AlreadyExists`] when `to` exists.
///
/// Round-4 strategy #3: the previous implementation called `libc::link`
/// WITHOUT a direct `libc` dependency (a static Unix build regression).
/// `std::fs::hard_link` is the standard-library equivalent; both names are
/// safely anchored by the caller's validated directory guards.
#[cfg(not(windows))]
fn hard_link(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::hard_link(from, to)
}

/// Write bytes to `path` atomically: temp file in the same directory, then
/// replace the target in one step. On failure the target is left untouched
/// (no remove-then-copy fallback).
///
/// Replacement is a single rename onto the target (`MoveFileEx` with
/// REPLACE_EXISTING on Windows). If that fails — e.g. the target is open
/// elsewhere — the temp is removed and an error is returned; the original is
/// never deleted first.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::NotSupported(format!("no parent dir for {}", path.display())))?;
    // Note: temp names must not start with '.' on Windows.
    let tmp_name = format!(
        "clipperfeed-{}.tmp-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file"),
        uuid::Uuid::new_v4()
    );
    let tmp = parent.join(tmp_name);
    write_file_flushed(&tmp, bytes).map_err(|e| Error::io(&tmp, e))?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(Error::io(path, e))
        }
    }
}

/// Write bytes to a file, flush it, SYNC the file data, then sync the
/// directory entry.
///
/// Issue 3 (rereview-2): the old version flushed (user-space buffer only)
/// and closed without syncing — on a crash the published file could be
/// empty or partial. `File::sync_all` pushes the data to stable storage
/// before publication; the directory sync (POSIX) then makes the rename
/// itself durable.
fn write_file_flushed(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    file.write_all(bytes)?;
    file.flush()?;
    file.sync_all()?;
    drop(file);
    sync_dir(path.parent().unwrap_or(path))
}

/// Best-effort directory sync so a rename survives a crash (POSIX).
///
/// Round-4 flake fix: the previous version used `fs::File::open(dir)?`
/// WITHOUT `#[cfg(unix)]`, so on Windows it opened the directory with
/// GENERIC_READ (share mode read|write|delete) and called `sync_all` on
/// the resulting handle — an invalid-handle error (6) that surfaced as an
/// Io error from config saves and note publication under parallel test
/// load. Windows directory durability is covered by the file sync above
/// plus MoveFileEx/ReplaceFileW atomicity; the directory sync is a POSIX
/// concern only.
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        fs::File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
    Ok(())
}