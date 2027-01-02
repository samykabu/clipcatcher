//! Copies of files from outside into a vault, as an import makes them: each under its own name, never
//! over a file that is there, and in an encrypted vault sealed before it touches the disk.
use super::*;
use std::time::SystemTime;

/// A file of this size or larger is copied as it is read, and cannot be sealed.
pub const MAX_SEALED: usize = vault_crypto::MAX_CONTENT;

/// The folders of `name`, a path below `root`, are there afterwards.
pub fn folder(root: &Path, name: &str) -> Result<()> {
    parents(root, &format!("{name}/file"), true)?;
    Ok(())
}

/// Names that Windows keeps for devices, with any ending.
fn device(name: &str) -> bool {
    let bare = name.split('.').next().unwrap_or(name).trim_end().to_ascii_lowercase();
    matches!(bare.as_str(), "con" | "prn" | "aux" | "nul")
        || bare.strip_prefix("com").or_else(|| bare.strip_prefix("lpt")).is_some_and(|n| n.len() == 1 && n != "0" && n.as_bytes()[0].is_ascii_digit())
}
/// Whether `folder`, a path below the clips, has names that every system takes and the app shows.
pub fn valid_folder(folder: &str) -> bool {
    crate::vault::validate_bridge_destination_segments(Some(folder)).is_ok()
        && !folder.contains(['<', '>', '"', '|', '?', '*'])
        && folder.split('/').all(|name| name.chars().count() <= 100 && !device(name))
}
/// Refused when `folder`, a path below the clips, lies in a locked or damaged folder.
pub fn guard(root: &Path, folder: &str) -> crate::Result<()> {
    let clips = root.join("clips");
    crate::folder_keys::guard_destination(&clips, &clips.join(folder))
}

/// Whether the file is there already, as an earlier try of the same import left it.
fn same(path: &Path, key: Option<&Vault>, data: &[u8]) -> Result<bool> {
    let there = read(&mut open_edit_file(path, EditAccess::Verify)?)?;
    Ok(match key {
        Some(key) => decode(Some(key), there).is_ok_and(|there| there.as_slice() == data),
        None => there.as_slice() == data,
    })
}

/// Write `data` as `name`, a path below `root`, or sealed as `<name>.age`. `token` names the file
/// while it is written; what a stopped try left under it is replaced.
pub fn bring(root: &Path, name: &str, data: &[u8], modified: Option<SystemTime>, key: Option<&Vault>, token: Uuid) -> Result<()> {
    let _parents = parents(root, name, true)?;
    let target = root.join(if key.is_some() { format!("{name}.age") } else { name.to_owned() });
    if target.try_exists()? {
        return if same(&target, key, data)? { Ok(()) } else { Err(io::Error::from(io::ErrorKind::AlreadyExists).into()) };
    }
    let sealed = key.map(|key| key.seal(data)).transpose()?;
    publish(root, name, &target, modified, token, |file| file.write_all(sealed.as_deref().unwrap_or(data)))
}

/// The same for a large file of a plain vault, without reading it into memory.
pub fn bring_large(root: &Path, name: &str, from: &mut fs::File, modified: Option<SystemTime>, token: Uuid) -> Result<()> {
    let _parents = parents(root, name, true)?;
    let target = root.join(name);
    if target.try_exists()? {
        return if fs::metadata(&target)?.len() == from.metadata()?.len() { Ok(()) } else { Err(io::Error::from(io::ErrorKind::AlreadyExists).into()) };
    }
    publish(root, name, &target, modified, token, |file| io::copy(from, file).map(|_| ()))
}

fn publish(root: &Path, name: &str, target: &Path, modified: Option<SystemTime>, token: Uuid, write: impl FnOnce(&mut fs::File) -> io::Result<()>) -> Result<()> {
    let stage = root.join(name).with_file_name(format!(".{token}.stage"));
    if stage.try_exists()? {
        files::remove_open(files::open_to_remove(&stage)?, &stage)?;
    }
    let mut file = fs::File::create_new(&stage)?;
    let written = write(&mut file).and_then(|()| match modified {
        Some(at) => file.set_modified(at),
        None => Ok(()),
    });
    drop(file);
    if let Err(error) = written.and_then(|()| files::rename_no_clobber(&stage, target)) {
        let _ = files::open_to_remove(&stage).map(|file| files::remove_open(file, &stage));
        return Err(error.into());
    }
    Ok(())
}

/// Take away a file that [`bring`] made.
pub fn take_back(root: &Path, name: &str, sealed: bool, token: Uuid) -> Result<()> {
    let _parents = match parents(root, name, false) {
        Ok(held) => held,
        Err(_) if !root.join(name).parent().is_some_and(Path::exists) => return Ok(()),
        Err(error) => return Err(error),
    };
    let made = root.join(if sealed { format!("{name}.age") } else { name.to_owned() });
    for path in [made, root.join(name).with_file_name(format!(".{token}.stage"))] {
        if path.try_exists()? {
            files::remove_open(files::open_to_remove(&path)?, &path)?;
        }
    }
    Ok(())
}

/// Take away a file that [`bring`] made among files of the person, plain or sealed: only when it still
/// has the date it was given. One that was changed since stays. False: it stayed.
pub fn take_back_unchanged(root: &Path, name: &str, modified: Option<SystemTime>, token: Uuid) -> Result<bool> {
    let _parents = match parents(root, name, false) {
        Ok(held) => held,
        Err(_) if !root.join(name).parent().is_some_and(Path::exists) => return Ok(true),
        Err(error) => return Err(error),
    };
    // The same time as far as the disk of the copy keeps it: NTFS to 100 ns, exFAT and FAT to 10 ms or 2 s.
    let same_time = |copy: SystemTime, given: SystemTime| {
        let apart = copy.duration_since(given).unwrap_or_else(|e| e.duration());
        let coarse = copy.duration_since(SystemTime::UNIX_EPOCH).is_ok_and(|at| at.subsec_nanos() % 10_000_000 == 0);
        apart.as_nanos() < 1_000 || coarse && apart.as_millis() <= 2_000
    };
    let mut gone = true;
    for path in [root.join(name), root.join(format!("{name}.age"))] {
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if meta.is_file() && meta.modified().ok().zip(modified).is_some_and(|(copy, given)| same_time(copy, given)) {
            files::remove_open(files::open_to_remove(&path)?, &path)?;
        } else {
            gone = false;
        }
    }
    let stage = root.join(name).with_file_name(format!(".{token}.stage"));
    if stage.try_exists()? {
        files::remove_open(files::open_to_remove(&stage)?, &stage)?;
    }
    Ok(gone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_has_a_name_that_every_system_takes() {
        for good in ["Second brain", "Research/عقلي الثاني", "A/B & C", "Console", "com10"] {
            assert!(valid_folder(good), "{good}");
        }
        for bad in ["", "A//B", "../A", "A/..", ".A", "A.", "A ", "A/b?", "a:b", "a\\b", "CON", "A/nul.x", "lpt1", "clips", "a\u{7}"] {
            assert!(!valid_folder(bad), "{bad}");
        }
    }

    #[test]
    fn only_an_unchanged_copy_is_taken_back() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let key = Vault::generate(Uuid::new_v4()).unwrap();
        let at = Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000));
        let token = Uuid::new_v4();
        for (name, key) in [("clips/A/n.md", None), ("clips/A/s.md", Some(&key))] {
            bring(&root, name, b"one", at, key, token).unwrap();
            assert!(take_back_unchanged(&root, name, at, token).unwrap());
            assert_eq!(fs::read_dir(root.join("clips/A")).unwrap().count(), 0);
        }
        bring(&root, "clips/A/n.md", b"one", at, None, token).unwrap();
        fs::write(root.join("clips/A/n.md"), "mine").unwrap();
        assert!(!take_back_unchanged(&root, "clips/A/n.md", at, token).unwrap());
        assert_eq!(fs::read(root.join("clips/A/n.md")).unwrap(), b"mine");
        assert!(take_back_unchanged(&root, "clips/None/x.md", at, token).unwrap());
    }

    #[test]
    fn a_file_is_brought_once_and_never_over_another() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let key = Vault::generate(Uuid::new_v4()).unwrap();
        let at = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        for (name, key) in [("clips/A/n.md", None), ("clips/A/s.md", Some(&key))] {
            let token = Uuid::new_v4();
            fs::create_dir_all(root.join("clips/A")).unwrap();
            fs::write(root.join(format!("clips/A/.{token}.stage")), "half").unwrap();
            for _ in 0..2 {
                bring(&root, name, b"one", Some(at), key, token).unwrap();
            }
            assert!(bring(&root, name, b"two", None, key, token).is_err());
            let path = root.join(if key.is_some() { format!("{name}.age") } else { name.into() });
            assert!(same(&path, key, b"one").unwrap());
            assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), at);
            assert_eq!(fs::read(&path).unwrap() == b"one", key.is_none());
            assert_eq!(fs::read_dir(root.join("clips/A")).unwrap().count(), 1);
            take_back(&root, name, key.is_some(), token).unwrap();
            assert!(!path.exists());
        }
        let token = Uuid::new_v4();
        fs::write(root.join("big"), "large").unwrap();
        for _ in 0..2 {
            bring_large(&root, "clips/B/big.zip", &mut fs::File::open(root.join("big")).unwrap(), Some(at), token).unwrap();
        }
        assert_eq!(fs::read(root.join("clips/B/big.zip")).unwrap(), b"large");
        take_back(&root, "clips/None/x.md", false, token).unwrap();
        assert!(bring(&root, "clips/../x.md", b"x", None, None, token).is_err());
        folder(&root, "clips/Empty/Deep").unwrap();
        assert!(root.join("clips/Empty/Deep").is_dir());
    }
}
