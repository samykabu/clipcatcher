//! Folders with a key of their own. One question is answered here for every
//! caller that must know whether a folder's content may be shown or written.
//!
//! A folder says on disk that it has a key: it holds `.clipperfeed/folder.json`
//! with its id and public key, in the format of a vault's `vault.json`. Every
//! walk of the vault asks [`enter`] before it goes into a folder, so the list
//! of folders in [`crate::storage`] follows the disk: a folder renamed in
//! Explorer is found at its new place and is locked there, and one whose key
//! files are gone stays closed.

use crate::{storage, vault::CLIPS_DIR, Error, Result};
use std::{
    fs,
    io::Read,
    path::{Component, Path},
};
use uuid::Uuid;
use vault_crypto::{VaultInfo, MAX_METADATA};

/// The folder's own directory for its key files, named as the vault's.
pub const KEY_DIR: &str = ".clipperfeed";
/// Its presence, with a valid content, makes the folder one with its own key.
pub const MARKER: &str = "folder.json";
/// The two wrapped copies of the folder's secret, in `KEY_DIR/keys`.
pub const WRAPS: [&str; 2] = ["passphrase.age", "recovery.age"];

/// What a folder under `clips/` is to a caller.
///
/// A folder whose key files are missing or wrong counts as `Locked`: nothing
/// in it is read or written until it is repaired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderState {
    /// No key of its own. The vault's rules apply.
    Normal,
    /// It has its own key and the key is not in memory. It holds nothing for
    /// any caller: no title, no count, no clip.
    Locked,
    /// It has its own key and the owner has unlocked it.
    Open,
}

/// The one rule for a folder's password. Its wrapped key lies in the folder
/// and travels with every copy, so a short password could be guessed on
/// another computer. `vault_crypto` refuses fewer than five words by itself.
pub fn check_password(password: &str) -> Result<()> {
    let words: std::collections::HashSet<_> = password.split_whitespace().collect();
    if words.len() < 5 || password.chars().count() < 20 || password.len() > 1024 {
        return Err(Error::NotSupported(
            "Use at least five different random words and 20 characters.".into(),
        ));
    }
    Ok(())
}

/// What a directory says about itself on disk.
pub(crate) enum Mark {
    /// Nothing: a folder like any other.
    None,
    /// Its own id and public key.
    Keyed(VaultInfo),
    /// Key files without a valid `folder.json`, or something in their place
    /// that is not a directory.
    Damaged,
}

fn small_file(path: &Path, max: usize) -> Option<Vec<u8>> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max as u64 {
        return None;
    }
    let mut data = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(max as u64 + 1)
        .read_to_end(&mut data)
        .ok()?;
    (data.len() <= max).then_some(data)
}

/// The bytes of a folder's `folder.json`, when it is there and of a sane size.
pub(crate) fn marker_bytes(dir: &Path) -> Option<Vec<u8>> {
    small_file(&dir.join(KEY_DIR).join(MARKER), MAX_METADATA)
}

pub(crate) fn mark(dir: &Path) -> Mark {
    let own = dir.join(KEY_DIR);
    match fs::symlink_metadata(&own) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Mark::None,
        // A link, a file or a directory that cannot be looked at is never trusted.
        Err(_) => return Mark::Damaged,
        Ok(meta) if !meta.is_dir() => return Mark::Damaged,
        Ok(_) => {}
    }
    if let Some(info) = marker_bytes(dir).and_then(|raw| VaultInfo::parse(&raw).ok()) {
        return Mark::Keyed(info);
    }
    // A vault inside the folder tree has the same directory with its own
    // `vault.json`. That is a vault, not a folder that lost its marker.
    let exists = |name: &str| fs::symlink_metadata(own.join(name)).is_ok();
    if exists("vault.json") && !exists(MARKER) {
        return Mark::None;
    }
    if exists(MARKER) || exists("keys") || exists("inbox") {
        return Mark::Damaged;
    }
    Mark::None
}

/// A file sealed as a clip lies directly in `dir`.
fn holds_sealed_clips(dir: &Path) -> bool {
    sealed_clips(dir, None)
}

/// How many folders deep a look below a folder goes. A tree deeper than
/// this counts as holding sealed clips: the answer that writes nothing.
const DEPTH: usize = 32;

/// A file sealed as a clip lies in `dir` or, with `below`, in a folder at
/// most that many levels under it. Links are not followed. A folder below
/// that has key files of its own answers for itself and is not looked into,
/// and neither is a key directory.
fn sealed_clips(dir: &Path, below: Option<usize>) -> bool {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => return e.kind() != std::io::ErrorKind::NotFound,
    };
    entries.into_iter().any(|entry| {
        let Ok(entry) = entry else { return true };
        let Ok(kind) = entry.file_type() else { return true };
        if kind.is_file() {
            return entry.file_name().to_string_lossy().to_ascii_lowercase().ends_with(".md.age");
        }
        let Some(left) = below else { return false };
        if !kind.is_dir() || entry.file_name() == KEY_DIR || !matches!(mark(&entry.path()), Mark::None) {
            return false;
        }
        left == 0 || sealed_clips(&entry.path(), Some(left - 1))
    })
}

/// Asked by every walk before it goes into `dir`, a folder below `clips/`.
/// It reads the folder's mark and brings the list of folders in line with it.
///
/// `Locked` means: do not go in. Not for the vault's root or `clips/` itself.
pub fn enter(dir: &Path) -> FolderState {
    match mark(dir) {
        Mark::Keyed(info) => {
            storage::meet_folder(dir, Some(info.id()));
        }
        Mark::Damaged => {
            storage::meet_folder(dir, None);
        }
        Mark::None => {
            // The folder had a key and its mark is gone. With sealed clips
            // still in it or anywhere below it, it stays closed; an empty or
            // new folder of the same name is a folder like any other again.
            if storage::folder_root(dir).is_some_and(|root| same_dir(&root, dir)) {
                if sealed_clips(dir, Some(DEPTH)) {
                    storage::meet_folder(dir, None);
                } else {
                    storage::forget_folder(dir);
                }
            }
        }
    }
    match storage::folder_open(dir) {
        None => FolderState::Normal,
        Some(true) => FolderState::Open,
        Some(false) => FolderState::Locked,
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    storage::within(a, b) && storage::within(b, a)
}

/// The state of `folder`, a path relative to `clips/` with `/` between its
/// parts, in the vault at `vault_root`. A folder inside a folder that has a
/// key answers as that folder does. A path that is not a plain folder path
/// answers `Locked`.
pub fn folder_state(vault_root: &Path, folder: &str) -> FolderState {
    let mut dir = vault_root.join(CLIPS_DIR);
    let mut state = FolderState::Normal;
    for part in Path::new(folder).components() {
        let Component::Normal(name) = part else {
            return FolderState::Locked;
        };
        dir.push(name);
        match enter(&dir) {
            FolderState::Locked => return FolderState::Locked,
            FolderState::Open => state = FolderState::Open,
            FolderState::Normal => {}
        }
    }
    state
}

/// The id of the folder with its own key that `path` lies in.
pub fn folder_id_at(path: &Path) -> Option<Uuid> {
    storage::folder_id(path)
}

/// Refuse `dir`, at or below `clips`, when it is a locked folder or lies in
/// one. The answer is read from the disk on the way down.
pub(crate) fn refuse_locked(clips: &Path, dir: &Path) -> Result<()> {
    let mut current = clips.to_path_buf();
    if let Ok(rest) = dir.strip_prefix(clips) {
        for part in rest.components() {
            current.push(part);
            if enter(&current) == FolderState::Locked {
                return Err(Error::FolderLocked(current));
            }
        }
    }
    Ok(())
}

/// Whether a clip may be written into `dir`, a folder at or below `clips`.
/// A locked or damaged folder takes nothing. Neither does a folder that
/// looks like one whose key files were lost, as on a computer that never saw
/// them: a plain clip there would look protected and not be. Such a folder
/// - holds clips sealed with a key the app does not have, or
/// - lies in a folder that holds them, or
/// - has them somewhere below it, since it may be the folder that was sealed.
///
/// A folder beside those is not held back, and `clips` itself is asked only
/// about the files directly in it: one file dropped into a folder must not
/// stop every save.
pub(crate) fn guard_destination(clips: &Path, dir: &Path) -> Result<()> {
    let mut current = clips.to_path_buf();
    let mut above = Vec::new();
    if let Ok(rest) = dir.strip_prefix(clips) {
        for part in rest.components() {
            current.push(part);
            if enter(&current) == FolderState::Locked {
                return Err(Error::FolderLocked(current));
            }
            above.push(current.clone());
        }
    }
    if storage::sealed_at(dir) {
        return Ok(());
    }
    let here = above.pop();
    if let Some(odd) = above.into_iter().find(|folder| holds_sealed_clips(folder)) {
        return Err(Error::FolderDamaged(odd));
    }
    if sealed_clips(dir, here.map(|_| DEPTH)) {
        return Err(Error::FolderDamaged(dir.into()));
    }
    Ok(())
}

/// A wrap file that at least looks like one. Whether it opens is known only
/// with the secret.
pub(crate) fn wrap_well_formed(data: &[u8]) -> bool {
    data.len() <= vault_crypto::MAX_WRAP
        && data.starts_with(b"age-encryption.org/v1\n")
        && data.windows(5).any(|w| w == b"\n--- ")
}
