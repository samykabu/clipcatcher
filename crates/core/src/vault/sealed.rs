//! The key files of a folder with its own key: making them, opening the
//! folder with one of them, closing it, and a spare copy on this computer.
//! No clip is converted here.
use super::*;
use crate::folder_keys::{self, FolderState, Mark, KEY_DIR, MARKER, WRAPS};
use std::sync::Arc;
use vault_crypto::{Vault, VaultInfo, MAX_METADATA, MAX_WRAP};

/// Taken before a folder is unlocked and handed back with the key. The folder
/// opens only if nothing locked it in between.
pub struct FolderTicket {
    dir: PathBuf,
    id: Uuid,
    locks: u64,
}

/// What opens a folder.
pub enum FolderSecret<'a> {
    Password(&'a str),
    RecoveryKey(&'a str),
    /// The folder's key itself, which the caller got from Windows Hello.
    Key(Vault),
}

fn refused(reason: &str) -> Error {
    Error::NotSupported(reason.into())
}

/// A folder with a key lies somewhere below `dir`. Links are not followed.
fn keyed_below(dir: &Path, depth: usize) -> bool {
    if depth > 32 {
        return true;
    }
    fs::read_dir(dir).into_iter().flatten().flatten().any(|entry| {
        let path = entry.path();
        entry.file_type().is_ok_and(|kind| kind.is_dir())
            && entry.file_name() != KEY_DIR
            && (!matches!(folder_keys::mark(&path), Mark::None) || keyed_below(&path, depth + 1))
    })
}

fn spare_file(spare: &Path, name: &str, max: usize) -> Option<Vec<u8>> {
    let path = spare.join(name);
    let meta = fs::symlink_metadata(&path).ok()?;
    (meta.is_file() && meta.len() <= max as u64).then(|| fs::read(&path).ok())?
}

/// A plain file of at most `max` bytes: no link, no directory.
fn plain_file(path: &Path, max: usize) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() <= max as u64)
}

/// `name` is one of a folder's three key files, or what a write of one that
/// did not end left beside it (`config::create_file_staged`).
fn key_file_name(name: &str, allowed: &[&str]) -> bool {
    allowed.contains(&name)
        || name.strip_prefix("clipperfeed-").is_some_and(|rest| {
            allowed.iter().any(|file| {
                rest.strip_prefix(file)
                    .and_then(|tail| tail.strip_prefix(".stage-").or_else(|| tail.strip_prefix(".tmp-")))
                    .is_some_and(is_uuid_shape)
            })
        })
}

/// `dir`, a `.clipperfeed.new-<uuid>` directory, holds nothing but key files
/// this app wrote: `folder.json` and `keys/` with the two wraps.
fn only_key_files(dir: &Path) -> bool {
    let listed = |dir: &Path| fs::read_dir(dir).and_then(|entries| entries.collect::<std::io::Result<Vec<_>>>());
    let Ok(entries) = listed(dir) else { return false };
    entries.iter().all(|entry| {
        let (path, name) = (entry.path(), entry.file_name());
        let name = name.to_string_lossy();
        if name == "keys" {
            return fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir())
                && !is_reparse_point(&path).unwrap_or(true)
                && listed(&path).is_ok_and(|wraps| {
                    wraps.iter().all(|wrap| {
                        key_file_name(&wrap.file_name().to_string_lossy(), &WRAPS) && plain_file(&wrap.path(), MAX_WRAP)
                    })
                });
        }
        key_file_name(&name, &[MARKER]) && plain_file(&path, MAX_METADATA)
    })
}

impl VaultService {
    /// A crash while a folder got its key can leave its key files under their
    /// first name, `.clipperfeed.new-<uuid>`, in the folder. Such a directory
    /// is removed when it holds nothing but those key files; anything else
    /// stays. Returns how many were removed. No clip was converted by then.
    pub fn clear_folder_key_stages(&self, folder: &str) -> Result<usize> {
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        let Ok((_held, dir)) = self.keyed_folder(&root, folder) else { return Ok(0) };
        let mut removed = 0;
        let prefix = format!("{KEY_DIR}.new-");
        for entry in fs::read_dir(&dir).map_err(|e| Error::io(&dir, e))?.flatten() {
            let name = entry.file_name();
            let Some(token) = name.to_str().and_then(|name| name.strip_prefix(&prefix)) else { continue };
            let path = entry.path();
            let is_dir = fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir());
            if !is_uuid_shape(token) || !is_dir || is_reparse_point(&path)? {
                continue;
            }
            let stage = open_validated_dir(&path)?;
            let keys = path.join("keys");
            let wraps = if keys.try_exists().map_err(|e| Error::io(&keys,e))? {
                let Ok(guard) = open_validated_dir(&keys) else { continue };
                Some(guard)
            } else { None };
            if !only_key_files(&path) { continue; }
            // Never recursively delete a directory that could have received another file
            // since inspection. Remove only the known names, then the empty directories.
            for (dir,allowed,max) in [(&keys,WRAPS.as_slice(),MAX_WRAP),(&path,&[MARKER][..],MAX_METADATA)] {
                if dir == &keys && wraps.is_none() {continue}
                for file in fs::read_dir(dir).map_err(|e| Error::io(dir,e))? {
                    let file = file.map_err(|e| Error::io(dir,e))?;
                    if key_file_name(&file.file_name().to_string_lossy(),allowed) && plain_file(&file.path(),max) {
                        fs::remove_file(file.path()).map_err(|e| Error::io(file.path(),e))?;
                    }
                }
            }
            if wraps.is_some() {
                drop(wraps);
                fs::remove_dir(&keys).map_err(|e| Error::io(&keys,e))?;
            }
            drop(stage);
            fs::remove_dir(&path).map_err(|e| Error::io(&path,e))?;
            removed += 1;
        }
        Ok(removed)
    }

    /// The last step of taking a folder's key away, when no file in it is
    /// sealed with that key any more: its two wraps go, then its empty inbox,
    /// and `folder.json` last, so a crash on the way leaves a folder that
    /// still says it has a key. Safe to call again after such a crash.
    ///
    /// Refused while something else lies among the key files or a save still
    /// waits in the inbox: nothing is removed then.
    pub fn retire_folder_keys(&self, folder: &str) -> Result<()> {
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        let (_held, dir) = self.keyed_folder(&root, folder)?;
        let own = dir.join(KEY_DIR);
        let listed = |dir: &Path| -> Result<Vec<PathBuf>> {
            match fs::read_dir(dir) {
                Ok(entries) => entries.map(|e| e.map(|e| e.path())).collect::<std::io::Result<_>>().map_err(|e| Error::io(dir, e)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
                Err(e) => Err(Error::io(dir, e)),
            }
        };
        if fs::symlink_metadata(&own).is_ok() {
            if is_reparse_point(&own)? {
                return Err(Error::VaultReparsePoint(own));
            }
            let _own = open_validated_dir(&own)?;
            let (keys, inbox) = (own.join("keys"), own.join("inbox"));
            let mut guards = vec![];
            for sub in [&keys, &inbox] {
                if fs::symlink_metadata(sub).is_ok() {
                    guards.push(open_validated_dir(sub)?);
                }
            }
            // Everything is looked at before anything goes.
            let name = |path: &Path| path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let wraps = listed(&keys)?;
            if let Some(odd) = wraps.iter().find(|path| !key_file_name(&name(path), &WRAPS) || !plain_file(path, MAX_WRAP)) {
                return Err(edit_conflict(odd));
            }
            if let Some(waiting) = listed(&inbox)?.first() {
                return Err(edit_conflict(waiting));
            }
            let rest = listed(&own)?;
            if let Some(odd) = rest.iter().find(|path| {
                !matches!(name(path).as_str(), "keys" | "inbox") && !(key_file_name(&name(path), &[MARKER]) && plain_file(path, MAX_METADATA))
            }) {
                return Err(edit_conflict(odd));
            }
            for path in wraps {
                fs::remove_file(&path).map_err(|e| Error::io(&path, e))?;
            }
            drop(guards);
            for sub in [&keys, &inbox] {
                match fs::remove_dir(sub) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(Error::io(sub, e)),
                    _ => {}
                }
            }
            // The marker last: until it is gone the folder counts as one with its own key.
            let marker = own.join(MARKER);
            for path in rest.iter().filter(|path| !matches!(name(path).as_str(), "keys" | "inbox") && **path != marker).chain([&marker]) {
                match fs::remove_file(path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(Error::io(path, e)),
                    _ => {}
                }
            }
            drop(_own);
            fs::remove_dir(&own).map_err(|e| Error::io(&own, e))?;
        }
        crate::storage::forget_folder(&dir);
        Ok(())
    }

    /// `folder` held open from the vault's root down. Nothing is created.
    fn keyed_folder(&self, root: &ValidatedDirectory, folder: &str) -> Result<(Vec<ValidatedDirectory>, PathBuf)> {
        if folder.is_empty() {
            return Err(refused("The whole vault cannot be a protected folder."));
        }
        validate_bridge_destination_segments(Some(folder))?;
        let held = files::open_parents(root, &format!("{CLIPS_DIR}/{folder}"))?;
        let dir = held.last().map(|d| d.path().to_path_buf()).ok_or_else(|| Error::VaultPathOutside(folder.into()))?;
        Ok((held, dir))
    }

    /// Give `folder` a key of its own: write its two wrapped keys and, last,
    /// its `folder.json`. No clip is converted. The folder is open afterwards.
    ///
    /// The caller made `key` and both wraps in memory and has seen the
    /// recovery key typed back. The key files appear in the folder all at
    /// once: they are written under another name and renamed into place.
    pub fn seal_folder(&self, folder: &str, key: Arc<Vault>, passphrase_wrap: &[u8], recovery_wrap: &[u8]) -> Result<()> {
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        self.require_storage(&root)?;
        let (_held, dir) = self.keyed_folder(&root, folder)?;
        // One key for one path: none above, none here, none below.
        let mut above = root.path().join(CLIPS_DIR);
        for part in Path::new(folder).components() {
            above.push(part);
            if !matches!(folder_keys::mark(&above), Mark::None) || folder_keys::enter(&above) != FolderState::Normal {
                return Err(refused("This folder is a protected folder or lies in one."));
            }
        }
        if keyed_below(&dir, 0) {
            return Err(refused("This folder contains a protected folder."));
        }
        if !folder_keys::wrap_well_formed(passphrase_wrap) || !folder_keys::wrap_well_formed(recovery_wrap) {
            return Err(refused("Invalid key file."));
        }
        let info = key.info().clone();
        let marker = info.json();
        let own = dir.join(KEY_DIR);
        let stage = dir.join(format!("{KEY_DIR}.new-{}", Uuid::new_v4()));
        let write = || -> Result<()> {
            let keys = stage.join("keys");
            fs::create_dir(&stage).map_err(|e| Error::io(&stage, e))?;
            fs::create_dir(&keys).map_err(|e| Error::io(&keys, e))?;
            let files = [
                (keys.join(WRAPS[0]), passphrase_wrap),
                (keys.join(WRAPS[1]), recovery_wrap),
                (stage.join(MARKER), marker.as_slice()),
            ];
            for (path, data) in &files {
                crate::config::create_file_staged(path, data).map_err(|e| Error::io(path, e))?;
            }
            // What is on the disk is what was made, before anything depends on it.
            for (path, data) in &files {
                if fs::read(path).map_err(|e| Error::io(path, e))? != *data {
                    return Err(edit_conflict(path));
                }
            }
            super::retry_transient_io(|| files::rename_no_clobber(&stage, &own)).map_err(|e| Error::io(&own, e))
        };
        if let Err(error) = write() {
            let _ = fs::remove_dir_all(&stage);
            return Err(error);
        }
        crate::storage::bind_folder(&dir, Some(info.id()), Some(key));
        Ok(())
    }

    /// Delete a folder with its own key. It must be open and hold nothing but
    /// its key files: no clip, no picture, no folder, and no save that waits
    /// in its inbox.
    ///
    /// Its deleted clips are sealed with its key and can be restored for 30
    /// days, so the key files are not thrown away: they are copied to
    /// `retired`, a directory in the app's own data, read back from there,
    /// and only then removed with the folder. [`Self::revive_folder`] puts
    /// them back. The caller clears `retired` when the folder has no deleted
    /// clips, or when the last of them is gone.
    pub fn retire_folder(&self, folder: &str, retired: &Path) -> Result<Uuid> {
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        self.require_storage(&root)?;
        let (mut held, dir) = self.keyed_folder(&root, folder)?;
        let own = dir.join(KEY_DIR);
        let marker = folder_keys::marker_bytes(&dir);
        let info = match (folder_keys::folder_state(root.path(), folder), folder_keys::mark(&dir)) {
            (FolderState::Normal, _) => return Err(refused("This folder is not a protected folder.")),
            (FolderState::Locked, _) => return Err(Error::FolderLocked(dir)),
            (FolderState::Open, Mark::Keyed(info)) => info,
            // A folder inside a protected folder is deleted as any folder is.
            (FolderState::Open, _) => return Err(refused("This folder lies in a protected folder.")),
        };
        let not_empty = |path: &Path| Error::io(path, std::io::ErrorKind::DirectoryNotEmpty.into());
        let names = |dir: &ValidatedDirectory| -> Result<Vec<(String, fs::FileType)>> {
            read_dir_guarded(dir).map_err(|e| Error::io(dir.path(), e))?.into_iter().map(|entry| {
                let kind = entry.file_type().map_err(|e| Error::io(&entry.path(), e))?;
                Ok((entry.file_name().to_string_lossy().into_owned(), kind))
            }).collect()
        };
        if names(held.last().unwrap())?.iter().any(|(name, _)| name != KEY_DIR) {
            return Err(not_empty(&dir));
        }
        let own_dir = open_validated_dir(&own)?;
        let keys = own.join("keys");
        let mut wraps = Vec::new();
        for (name, kind) in names(&own_dir)? {
            match name.as_str() {
                MARKER if kind.is_file() => {}
                "keys" if kind.is_dir() => {
                    let keys_dir = open_validated_dir(&keys)?;
                    for (name, kind) in names(&keys_dir)? {
                        if !kind.is_file() || !WRAPS.contains(&name.as_str()) {
                            return Err(not_empty(&keys));
                        }
                        wraps.push(name);
                    }
                }
                "inbox" if kind.is_dir() => {
                    let inbox = own.join("inbox");
                    if !names(&open_validated_dir(&inbox)?)?.is_empty() {
                        return Err(refused("Clips are waiting in this folder."));
                    }
                }
                _ => return Err(not_empty(&own)),
            }
        }

        // The copy is whole and on the disk before anything leaves the folder.
        let marker = marker.filter(|raw| VaultInfo::parse(raw).is_ok_and(|read| read == info))
            .ok_or_else(|| edit_conflict(&own.join(MARKER)))?;
        let kept = retired.join("keys");
        fs::create_dir_all(&kept).map_err(|e| Error::io(&kept, e))?;
        let mut copies = vec![(retired.join(MARKER), marker)];
        for name in &wraps {
            let wrap = manifest::bounded(&keys.join(name), MAX_WRAP)?;
            if !folder_keys::wrap_well_formed(&wrap) {
                return Err(Error::FolderDamaged(dir));
            }
            copies.push((kept.join(name), wrap));
        }
        for (path, data) in &copies {
            crate::config::atomic_write(path, data)?;
        }
        for (path, data) in &copies {
            if fs::read(path).map_err(|e| Error::io(path, e))? != *data {
                return Err(edit_conflict(path));
            }
        }

        let gone = |result: std::io::Result<()>, path: &Path| match result {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(Error::io(path, error)),
            _ => Ok(()),
        };
        for name in &wraps {
            gone(fs::remove_file(keys.join(name)), &keys.join(name))?;
        }
        gone(fs::remove_file(own.join(MARKER)), &own.join(MARKER))?;
        drop(own_dir);
        for part in [keys, own.join("inbox"), own] {
            gone(fs::remove_dir(&part), &part)?;
        }
        // Only the folder itself is let go; the ones above it stay held.
        drop(held.pop());
        fs::remove_dir(&dir).map_err(|e| Error::io(&dir, e))?;
        crate::storage::forget_folder(&dir);
        Ok(info.id())
    }

    /// Put back a folder that [`Self::retire_folder`] deleted, from its key
    /// files in `retired`, so that one of its deleted clips can be restored.
    /// It comes back empty and locked; `retired` is left as it is.
    ///
    /// `pin` is what this computer remembers of the folder: key files that
    /// say anything else are not used. A folder that is there again under
    /// this name is accepted only when it is empty.
    pub fn revive_folder(&self, folder: &str, pin: &VaultInfo, retired: &Path) -> Result<()> {
        let marker = spare_file(retired, MARKER, MAX_METADATA).ok_or_else(|| Error::FileNotFound(retired.join(MARKER)))?;
        pin.check_pin(&marker).map_err(|_| Error::VaultIdentityMismatch { path: retired.join(MARKER) })?;
        let wraps: Vec<_> = WRAPS.iter()
            .filter_map(|name| Some((*name, spare_file(&retired.join("keys"), name, MAX_WRAP).filter(|data| folder_keys::wrap_well_formed(data))?)))
            .collect();
        if folder.is_empty() {
            return Err(refused("The whole vault cannot be a protected folder."));
        }
        validate_bridge_destination_segments(Some(folder))?;
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        self.require_storage(&root)?;
        // One key for one path: none above, and what is there now holds nothing.
        let dir = root.path().join(CLIPS_DIR).join(folder);
        let mut above = root.path().join(CLIPS_DIR);
        for part in Path::new(folder).components() {
            above.push(part);
            let here = above == dir;
            match (folder_keys::mark(&above), folder_keys::enter(&above)) {
                (Mark::Keyed(info), _) if here && *pin == info => {
                    return Ok(());
                }
                (Mark::None, FolderState::Normal) => {}
                _ => return Err(refused("This folder is a protected folder or lies in one.")),
            }
        }
        let target = self.destination(&root, folder)?;
        if !read_dir_guarded(&target).map_err(|e| Error::io(&dir, e))?.is_empty() {
            return Err(Error::io(&dir, std::io::ErrorKind::AlreadyExists.into()));
        }
        let own = target.path().join(KEY_DIR);
        let stage = target.path().join(format!("{KEY_DIR}.new-{}", Uuid::new_v4()));
        let write = || -> Result<()> {
            let keys = stage.join("keys");
            fs::create_dir(&stage).map_err(|e| Error::io(&stage, e))?;
            fs::create_dir(&keys).map_err(|e| Error::io(&keys, e))?;
            let files: Vec<_> = wraps.iter().map(|(name, data)| (keys.join(name), data.as_slice()))
                .chain([(stage.join(MARKER), marker.as_slice())]).collect();
            for (path, data) in &files {
                crate::config::create_file_staged(path, data).map_err(|e| Error::io(path, e))?;
            }
            for (path, data) in &files {
                if fs::read(path).map_err(|e| Error::io(path, e))? != *data {
                    return Err(edit_conflict(path));
                }
            }
            super::retry_transient_io(|| files::rename_no_clobber(&stage, &own)).map_err(|e| Error::io(&own, e))
        };
        if let Err(error) = write() {
            let _ = fs::remove_dir_all(&stage);
            return Err(error);
        }
        // Known again, and closed: the key is not in memory.
        folder_keys::enter(target.path());
        crate::storage::lock_folder(target.path());
        Ok(())
    }

    /// The id and public key a folder states in its `folder.json`.
    pub fn keyed_folder_info(&self, folder: &str) -> Result<VaultInfo> {
        let root = self.require_root_capability(false)?;
        let (_held, dir) = self.keyed_folder(&root, folder)?;
        match folder_keys::mark(&dir) {
            Mark::Keyed(info) => Ok(info),
            Mark::Damaged => Err(Error::FolderDamaged(dir)),
            Mark::None => Err(Error::FileNotFound(dir.join(KEY_DIR).join(MARKER))),
        }
    }

    /// Open a folder with its password, its recovery key or its key.
    ///
    /// `pin` is what this computer remembers of the folder. With a pin, a
    /// `folder.json` that says anything else is refused, whatever opens it.
    /// Without one this is the first time here: the secret must fit the
    /// public key in `folder.json`, and the caller then keeps that as the pin.
    ///
    /// Unwrapping a password takes long. A lock that arrives meanwhile (the
    /// folder's own, its vault's, the window closing) wins: the folder stays
    /// closed and this answers `FolderLocked`.
    pub fn unlock_folder(&self, folder: &str, pin: Option<&VaultInfo>, with: FolderSecret<'_>) -> Result<Arc<Vault>> {
        let ticket = self.folder_ticket(folder)?;
        let key = self.folder_key(folder, pin, with)?;
        self.admit_folder(ticket, key.clone())?;
        Ok(key)
    }

    /// The first step of an unlock, before anything slow (a password, a
    /// prompt of Windows Hello): remembers how often the folder was locked.
    pub fn folder_ticket(&self, folder: &str) -> Result<FolderTicket> {
        let root = self.require_root_capability(false)?;
        let (_held, dir) = self.keyed_folder(&root, folder)?;
        let id = match folder_keys::mark(&dir) {
            Mark::Keyed(info) => info.id(),
            Mark::Damaged => return Err(Error::FolderDamaged(dir)),
            Mark::None => return Err(Error::FileNotFound(dir.join(KEY_DIR).join(MARKER))),
        };
        // The walk that tells the list of folders about this one.
        let mut current = root.path().join(CLIPS_DIR);
        for part in Path::new(folder).components() {
            current.push(part);
            folder_keys::enter(&current);
        }
        let locks = crate::storage::folder_ticket(&dir).ok_or_else(|| Error::FolderDamaged(dir.clone()))?;
        Ok(FolderTicket { dir, id, locks })
    }

    /// The last step of an unlock: the folder opens with `key`, unless it
    /// was locked, moved or changed since `ticket` was taken.
    pub fn admit_folder(&self, ticket: FolderTicket, key: Arc<Vault>) -> Result<()> {
        if key.info().id() != ticket.id || !crate::storage::bind_folder_if(&ticket.dir, ticket.id, key, ticket.locks) {
            return Err(Error::FolderLocked(ticket.dir));
        }
        Ok(())
    }

    /// The key of a folder, from its password, its recovery key or the key
    /// itself, checked as [`unlock_folder`](Self::unlock_folder) says. The
    /// folder is not opened: for a change of password, a new recovery key,
    /// Windows Hello, and as the middle step of an unlock.
    pub fn folder_key(&self, folder: &str, pin: Option<&VaultInfo>, with: FolderSecret<'_>) -> Result<Arc<Vault>> {
        let root = self.require_root_capability(false)?;
        let (_held, dir) = self.keyed_folder(&root, folder)?;
        let own = dir.join(KEY_DIR);
        let raw = folder_keys::marker_bytes(&dir).ok_or_else(|| Error::FolderDamaged(dir.clone()))?;
        let info = VaultInfo::parse(&raw).map_err(|_| Error::FolderDamaged(dir.clone()))?;
        if let Some(pin) = pin {
            pin.check_pin(&raw).map_err(|_| Error::VaultIdentityMismatch { path: own.join(MARKER) })?;
        }
        let _own = open_validated_dir(&own)?;
        let wrap = |name: &str| -> Result<Vec<u8>> {
            let keys = own.join("keys");
            let _keys = open_validated_dir(&keys)?;
            manifest::bounded(&keys.join(name), MAX_WRAP)
        };
        let key = match with {
            FolderSecret::Password(password) => info.unlock_passphrase(password, &wrap(WRAPS[0])?),
            FolderSecret::RecoveryKey(text) => info.unlock_recovery(text.trim(), &wrap(WRAPS[1])?),
            FolderSecret::Key(key) if *key.info() == info => Ok(key),
            FolderSecret::Key(_) => Err(vault_crypto::Error::Unlock),
        }
        .map_err(|_| Error::WrongSecret)?;
        Ok(Arc::new(key))
    }

    /// Put a new wrapped key in place of `name` (`passphrase.age` or
    /// `recovery.age`) of a folder: after a change of password or a new
    /// recovery key. `pin` must be what the folder says on disk. The file is
    /// replaced in one step and read back.
    pub fn replace_folder_wrap(&self, folder: &str, pin: &VaultInfo, name: &str, data: &[u8]) -> Result<()> {
        if !WRAPS.contains(&name) || !folder_keys::wrap_well_formed(data) {
            return Err(refused("Invalid key file."));
        }
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        let (held, dir) = self.keyed_folder(&root, folder)?;
        let own = dir.join(KEY_DIR);
        let raw = folder_keys::marker_bytes(&dir).ok_or_else(|| Error::FolderDamaged(dir.clone()))?;
        pin.check_pin(&raw).map_err(|_| Error::VaultIdentityMismatch { path: own.join(MARKER) })?;
        let keys = own.join("keys");
        let own_dir = open_validated_dir(&own)?;
        ensure_child_dir(&own_dir, &keys)?;
        let _keys = open_validated_dir(&keys)?;
        let _ = held;
        let path = keys.join(name);
        if is_reparse_point(&path)? {
            return Err(Error::VaultReparsePoint(path));
        }
        crate::config::atomic_write(&path, data)?;
        if manifest::bounded(&path, MAX_WRAP)? != data {
            return Err(edit_conflict(&path));
        }
        Ok(())
    }

    /// Only presence is public while locked. Do not follow a substituted inbox.
    pub fn folder_waiting(&self, folder: &str) -> Result<bool> {
        let root = self.require_root_capability(false)?;
        let (_held, dir) = self.keyed_folder(&root, folder)?;
        let own = dir.join(KEY_DIR);
        let _own = open_validated_dir(&own)?;
        let inbox = own.join("inbox");
        if !inbox.try_exists().map_err(|e| Error::io(&inbox,e))? { return Ok(false); }
        let _inbox = open_validated_dir(&inbox)?;
        for entry in fs::read_dir(&inbox).map_err(|e| Error::io(&inbox,e))? {
            let entry = entry.map_err(|e| Error::io(&inbox,e))?;
            if entry.path().extension().is_some_and(|ext| ext == "age") && entry.file_type().map_err(|e| Error::io(entry.path(),e))?.is_file() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Take the key of `folder` out of memory. From this moment nothing in
    /// it can be read or written.
    pub fn lock_folder(&self, folder: &str) -> Result<()> {
        let root = self.vault_path().ok_or_else(|| Error::VaultNotFound { path: PathBuf::new() })?;
        validate_bridge_destination_segments(Some(folder))?;
        crate::storage::lock_folder(&root.join(CLIPS_DIR).join(folder));
        Ok(())
    }

    /// Lock every folder of this vault that has its own key.
    pub fn lock_folders(&self) {
        if let Some(root) = self.vault_path() {
            crate::storage::lock_folders(root);
        }
    }

    /// Copy the folder's three key files to `spare`, a directory in the
    /// app's own data. Called after a successful unlock, so the spare is
    /// never older than what last opened the folder here.
    pub fn keep_folder_spare(&self, folder: &str, spare: &Path) -> Result<()> {
        let root = self.require_root_capability(false)?;
        let (_held, dir) = self.keyed_folder(&root, folder)?;
        let own = dir.join(KEY_DIR);
        let marker = folder_keys::marker_bytes(&dir).ok_or_else(|| Error::FolderDamaged(dir.clone()))?;
        VaultInfo::parse(&marker).map_err(|_| Error::FolderDamaged(dir.clone()))?;
        fs::create_dir_all(spare).map_err(|e| Error::io(spare, e))?;
        crate::config::atomic_write(&spare.join(MARKER), &marker)?;
        for name in WRAPS {
            // A wrap that is missing in the folder keeps its older spare.
            if let Ok(data) = manifest::bounded(&own.join("keys").join(name), MAX_WRAP) {
                if folder_keys::wrap_well_formed(&data) {
                    crate::config::atomic_write(&spare.join(name), &data)?;
                }
            }
        }
        Ok(())
    }

    /// Put back key files that are missing or not well formed, from the
    /// spare copy on this computer. Returns the names of the files restored.
    ///
    /// Only a spare whose `folder.json` is the pinned one is used. A file
    /// that is there and well formed is never replaced: a wrap that came by
    /// sync, after a password change on another computer, is newer than the
    /// spare and stays.
    pub fn repair_folder(&self, folder: &str, pin: &VaultInfo, spare: &Path) -> Result<Vec<&'static str>> {
        let spare_marker = spare_file(spare, MARKER, MAX_METADATA)
            .ok_or_else(|| Error::FileNotFound(spare.join(MARKER)))?;
        pin.check_pin(&spare_marker).map_err(|_| Error::VaultIdentityMismatch { path: spare.join(MARKER) })?;
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        let (held, dir) = self.keyed_folder(&root, folder)?;
        let own = dir.join(KEY_DIR);
        let keys = own.join("keys");
        ensure_child_dir(held.last().unwrap(), &own)?;
        let own_dir = open_validated_dir(&own)?;
        ensure_child_dir(&own_dir, &keys)?;
        let _keys = open_validated_dir(&keys)?;
        let mut restored = Vec::new();
        for name in WRAPS {
            let path = keys.join(name);
            if manifest::bounded(&path, MAX_WRAP).is_ok_and(|data| folder_keys::wrap_well_formed(&data)) {
                continue;
            }
            if let Some(data) = spare_file(spare, name, MAX_WRAP).filter(|data| folder_keys::wrap_well_formed(data)) {
                if is_reparse_point(&path)? {
                    return Err(Error::VaultReparsePoint(path));
                }
                crate::config::atomic_write(&path, &data)?;
                restored.push(name);
            }
        }
        // The marker last, as when the folder was made: with it the folder counts as whole.
        let valid = folder_keys::marker_bytes(&dir).is_some_and(|raw| VaultInfo::parse(&raw).is_ok());
        if !valid {
            let path = own.join(MARKER);
            if is_reparse_point(&path)? {
                return Err(Error::VaultReparsePoint(path));
            }
            crate::config::atomic_write(&path, &spare_marker)?;
            restored.push(MARKER);
        }
        Ok(restored)
    }
}
