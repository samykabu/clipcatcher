//! A single file that another program put into a folder with its own key: taken while nobody can
//! write to it, sealed under a name that is free, and removed only as it was read.
use super::*;

/// Why a file could not be taken, in the words of [`Item::reason`].
pub fn reason(error: &(dyn std::error::Error + Send + Sync + 'static)) -> &'static str {
    match error.downcast_ref::<io::Error>() {
        Some(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) => "in_use",
        Some(e) if e.raw_os_error() == Some(206) => "too_long",
        Some(e) if e.kind() == io::ErrorKind::FileTooLarge => "too_large",
        Some(_) => "unreadable",
        None => "changed_during",
    }
}

/// The content is not on this disk. Reading the file would download it.
pub fn online_only(meta: &fs::Metadata) -> bool {
    super::super::clip_tree::is_online_only(meta)
}

/// A file that no other program can write to or replace while this is held (on Windows).
pub struct Held {
    file: fs::File,
    path: std::path::PathBuf,
    data: Zeroizing<Vec<u8>>,
    _parents: Vec<ValidatedDirectory>,
}
impl Held {
    pub fn data(&self) -> &[u8] {
        &self.data
    }
    /// Delete the file, if it still is what was read.
    pub fn remove(mut self) -> Result<()> {
        use std::io::Seek;
        self.file.rewind()?;
        if read(&mut self.file)? != self.data {
            return Err("changed".into());
        }
        files::remove_open(self.file, &self.path)?;
        Ok(())
    }
}

/// Take the file `name`, a path below `root` with `/`. Refuses one larger than `max`.
pub fn hold(root: &Path, name: &str, max: usize) -> Result<Held> {
    let guards = parents(root, name, false)?;
    let path = root.join(name);
    if super::super::is_reparse_point(&path)? {
        return Err("a link".into());
    }
    let mut file = files::open_to_remove(&path)?;
    if file.metadata()?.len() > max as u64 {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge).into());
    }
    let data = read(&mut file)?;
    Ok(Held { file, path, data, _parents: guards })
}

/// Whether the file could be taken now: no other program has it open to write.
pub fn free(root: &Path, name: &str) -> Result<()> {
    let _guards = parents(root, name, false)?;
    files::open_to_remove(&root.join(name))?;
    Ok(())
}

/// `Trips/Budget.md` is `Trips/Budget 2.md` for 2.
fn numbered(name: &str, n: usize) -> String {
    if n < 2 {
        return name.to_owned();
    }
    let leaf = name.rfind('/').map_or(0, |at| at + 1);
    match name[leaf..].rfind('.').filter(|at| *at > 0) {
        Some(dot) => format!("{} {n}{}", &name[..leaf + dot], &name[leaf + dot..]),
        None => format!("{name} {n}"),
    }
}
const NAMES: usize = 1000;

/// What the sealed file `<name>.age` holds, or `None` when there is none.
fn sealed(root: &Path, name: &str, key: &Vault) -> Result<Option<Option<Zeroizing<Vec<u8>>>>> {
    let path = root.join(format!("{name}.age"));
    if !path.try_exists()? {
        return Ok(None);
    }
    let bytes = read(&mut open_edit_file(&path, EditAccess::Verify)?)?;
    Ok(Some(decode(Some(key), bytes).ok()))
}

/// What became of a note whose sealed name was looked at before it is sealed.
#[derive(Debug, PartialEq, Eq)]
pub enum Settled {
    /// Nothing has its name.
    Free,
    /// The same note is sealed already. The readable copy is gone.
    Same,
    /// Another note has the name. This one is now called so.
    Renamed(String),
}

/// A note may not replace the sealed one of the same name: both are kept, the new one under the
/// next free name.
pub fn settle(root: &Path, name: &str, key: &Vault) -> Result<Settled> {
    let dir = open_validated_dir(root)?;
    let _writer = WriterLock::acquire(dir.identity())?;
    let Some(there) = sealed(root, name, key)? else {
        return Ok(Settled::Free);
    };
    let held = hold(root, name, vault_crypto::MAX_CONTENT)?;
    if there.is_some_and(|there| there.as_slice() == held.data()) {
        held.remove()?;
        return Ok(Settled::Same);
    }
    drop(held);
    for n in 2..NAMES {
        let next = numbered(name, n);
        if root.join(format!("{next}.age")).try_exists()? {
            continue;
        }
        match files::rename_no_clobber(&root.join(name), &root.join(&next)) {
            Ok(()) => return Ok(Settled::Renamed(next)),
            Err(_) if root.join(&next).try_exists()? => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err("no free name".into())
}

/// Seal `data` as `<name>.age`, or under the next free name when that is another file. Answers the
/// name it has now, without `.age`. Said twice, it is done once: `token` names the staged file, and
/// a file that holds the same counts as this one.
pub fn place(root: &Path, name: &str, data: &[u8], key: &Vault, token: Uuid) -> Result<String> {
    let dir = open_validated_dir(root)?;
    let _writer = WriterLock::acquire(dir.identity())?;
    let _parents = parents(root, name, true)?;
    let stage = root.join(name).with_file_name(format!(".{token}.stage"));
    if stage.try_exists()? {
        files::remove_open(files::open_to_remove(&stage)?, &stage)?;
    }
    for n in 1..NAMES {
        let at = numbered(name, n);
        match sealed(root, &at, key)? {
            Some(Some(there)) if there.as_slice() == data => return Ok(at),
            Some(_) => continue,
            None => {}
        }
        // A readable file of that name: the one this came from, or another.
        let plain = root.join(&at).try_exists()?.then(|| hold(root, &at, vault_crypto::MAX_CONTENT)).transpose()?;
        if plain.as_ref().is_some_and(|plain| plain.data() != data) {
            continue;
        }
        let target = root.join(format!("{at}.age"));
        let mut file = fs::File::create_new(&stage)?;
        file.write_all(&key.seal(data)?)?;
        file.sync_all()?;
        drop(file);
        if let Err(error) = files::rename_no_clobber(&stage, &target) {
            files::remove_open(files::open_to_remove(&stage)?, &stage)?;
            if target.try_exists()? {
                continue;
            }
            return Err(error.into());
        }
        if sealed(root, &at, key)?.flatten().is_none_or(|there| there.as_slice() != data) {
            return Err("changed".into());
        }
        if let Some(plain) = plain {
            plain.remove()?;
        }
        return Ok(at);
    }
    Err("no free name".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> (tempfile::TempDir, std::path::PathBuf, Vault) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("clips/P")).unwrap();
        (tmp, root, Vault::generate(Uuid::new_v4()).unwrap())
    }
    fn text(root: &Path, name: &str, key: &Vault) -> String {
        String::from_utf8(sealed(root, name, key).unwrap().unwrap().unwrap().to_vec()).unwrap()
    }

    #[test]
    fn a_second_name_keeps_the_ending() {
        for (name, second) in [("a/b.md", "a/b 2.md"), ("b", "b 2"), ("a.b/c", "a.b/c 2"), (".md", ".md 2"), ("a.b.md", "a.b 2.md")] {
            assert_eq!(numbered(name, 2), second);
        }
    }

    #[test]
    fn a_taken_name_keeps_both_and_the_same_note_is_kept_once() {
        let (_tmp, root, key) = folder();
        let at = "clips/P/n.md";
        fs::write(root.join(at), "one").unwrap();
        assert_eq!(settle(&root, at, &key).unwrap(), Settled::Free);
        assert_eq!(place(&root, at, b"one", &key, Uuid::new_v4()).unwrap(), at);
        assert!(!root.join(at).exists());
        fs::write(root.join(at), "one").unwrap();
        assert_eq!(settle(&root, at, &key).unwrap(), Settled::Same);
        assert!(!root.join(at).exists());
        fs::write(root.join(at), "two").unwrap();
        fs::write(root.join("clips/P/n 2.md"), "readable").unwrap();
        assert_eq!(settle(&root, at, &key).unwrap(), Settled::Renamed("clips/P/n 3.md".into()));
        assert_eq!(fs::read(root.join("clips/P/n 3.md")).unwrap(), b"two");
        assert_eq!(text(&root, at, &key), "one");
    }

    #[test]
    fn placing_twice_is_done_once_and_never_replaces() {
        let (_tmp, root, key) = folder();
        let (at, token) = ("clips/P/New/n.md", Uuid::new_v4());
        for _ in 0..2 {
            assert_eq!(place(&root, at, b"one", &key, token).unwrap(), at);
        }
        fs::write(root.join("clips/P/New").join(format!(".{token}.stage")), "half").unwrap();
        for _ in 0..2 {
            assert_eq!(place(&root, at, b"two", &key, token).unwrap(), "clips/P/New/n 2.md");
        }
        assert_eq!(text(&root, at, &key), "one");
        // A readable note of the name that is another one stays as it is.
        fs::write(root.join("clips/P/New/n 3.md"), "other").unwrap();
        assert_eq!(place(&root, at, b"three", &key, token).unwrap(), "clips/P/New/n 4.md");
        assert_eq!(fs::read(root.join("clips/P/New/n 3.md")).unwrap(), b"other");
        let names = fs::read_dir(root.join("clips/P/New")).unwrap().count();
        assert_eq!(names, 4);
        for bad in ["clips/../n.md", ".clipperfeed/n.md", "clips//n.md", "clips/a:b.md"] {
            assert!(place(&root, bad, b"x", &key, token).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_what_was_read_is_removed() {
        let (_tmp, root, _key) = folder();
        let at = root.join("clips/P/n.md");
        fs::write(&at, "one").unwrap();
        assert_eq!(reason(&*hold(&root, "clips/P/n.md", 2).err().unwrap()), "too_large");
        let held = hold(&root, "clips/P/n.md", 9).unwrap();
        // Windows refuses this write while the file is held; elsewhere the comparison does.
        if fs::write(&at, "two").is_ok() {
            assert!(held.remove().is_err());
            assert_eq!(fs::read(&at).unwrap(), b"two");
        } else {
            held.remove().unwrap();
            assert!(!at.exists());
        }
    }
}
