//! Session keys are scoped to one canonical root and its local database.
//!
//! A folder can have a key of its own, in a plain vault as in an encrypted one. Its
//! entry answers for every path below it before the vault is asked, so two
//! questions that were one are kept apart: [`sealed_at`] is about a file,
//! [`vault_encrypted`] about a whole vault.
use crate::{Error, Result};
use rusqlite::{Connection, OpenFlags};
use std::{
    borrow::Cow,
    ffi::OsStr,
    path::{Component, Path, PathBuf},
    sync::{Arc, LazyLock, RwLock},
};
use vault_crypto::{Opened, Vault};
use zeroize::Zeroizing;

struct Session {
    root: PathBuf,
    db: PathBuf,
    key: Option<Arc<Vault>>,
    previous: Option<Arc<Vault>>,
}
static SESSIONS: LazyLock<RwLock<Vec<Session>>> = LazyLock::new(Default::default);

/// A folder with its own key. `key` is `None` while the folder is locked.
/// `id` is `None` for a folder whose key files do not say who it is: it
/// stays closed until it is repaired.
struct Folder {
    root: PathBuf,
    id: Option<uuid::Uuid>,
    key: Option<Arc<Vault>>,
    /// Raised by every lock of this folder. An unlock that began before a
    /// lock must not open the folder after it (see [`folder_ticket`]).
    locks: u64,
    /// While a job protects or unprotects the folder: the key its files had
    /// before, or will have after. A file that the folder's key does not open
    /// is tried with this one, as during a vault's key rotation.
    previous: Option<Arc<Vault>>,
}

/// What [`folders_under`] tells about one folder with its own key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderEntry {
    pub root: PathBuf,
    /// `None`: its key files do not say who it is.
    pub id: Option<uuid::Uuid>,
    pub open: bool,
}
// A forgotten or moved folder must never reuse the ticket of an earlier incarnation.
fn next_ticket() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

static FOLDERS: LazyLock<RwLock<Vec<Folder>>> = LazyLock::new(Default::default);

/// Two parts of a path name one place. Windows opens `private` and `Private`
/// as one folder, and `\\?\C:\` and `C:\` as one drive: a path that missed its
/// folder's entry by its spelling would be written under the wrong key.
fn same_part(a: Component<'_>, b: Component<'_>) -> bool {
    use std::path::Prefix::{Disk, VerbatimDisk, VerbatimUNC, UNC};
    let same_name = |a: &OsStr, b: &OsStr| a == b || a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase();
    match (a, b) {
        (Component::Prefix(a), Component::Prefix(b)) => match (a.kind(), b.kind()) {
            (Disk(a) | VerbatimDisk(a), Disk(b) | VerbatimDisk(b)) => a.eq_ignore_ascii_case(&b),
            (UNC(server, share) | VerbatimUNC(server, share), UNC(other, its) | VerbatimUNC(other, its)) => {
                same_name(server, other) && same_name(share, its)
            }
            _ => same_name(a.as_os_str(), b.as_os_str()),
        },
        (Component::Prefix(_), _) | (_, Component::Prefix(_)) => false,
        _ => a == b || same_name(a.as_os_str(), b.as_os_str()),
    }
}

/// A name Windows may open as another one: a short name (`PRIVAT~1`), a
/// trailing dot or space (`Private.`), or a stream (`Private::$DATA`).
fn odd(path: &Path) -> bool {
    path.components().any(|part| {
        let Component::Normal(name) = part else { return false };
        let name = name.to_string_lossy();
        name.contains(['~', ':']) || name.ends_with(['.', ' '])
    })
}

/// `path` as the disk spells it, when a part of it could be a second name of
/// a folder. The longest part that exists is asked; what does not exist yet
/// keeps its spelling. Every other path comes back as it is, without a look
/// at the disk.
pub(crate) fn settled(path: &Path) -> Cow<'_, Path> {
    if !odd(path) {
        return Cow::Borrowed(path);
    }
    let mut rest = Vec::new();
    let mut head = path;
    loop {
        if let Ok(real) = head.canonicalize() {
            return Cow::Owned(rest.iter().rev().fold(real, |path, name| path.join(name)));
        }
        match (head.parent(), head.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                head = parent;
            }
            _ => return Cow::Borrowed(path),
        }
    }
}

/// `path` names an existing directory by another name than its own.
pub(crate) fn second_name(path: &Path) -> bool {
    odd(Path::new(path.file_name().unwrap_or_default()))
        && path.canonicalize().is_ok_and(|real| {
            real.file_name().map(|name| name.to_string_lossy().to_lowercase())
                != path.file_name().map(|name| name.to_string_lossy().to_lowercase())
        })
}

/// [`within`] for two paths that are already [`settled`].
fn inside(path: &Path, root: &Path) -> bool {
    let mut parts = path.components();
    root.components().all(|expected| parts.next().is_some_and(|part| same_part(part, expected)))
}

/// `path` is `root` or lies below it. Whole path parts are compared, however
/// they are spelled: case, the long form of a drive or share, a short name.
pub fn within(path: &Path, root: &Path) -> bool {
    inside(&settled(path), &settled(root))
}

fn same_place(a: &Path, b: &Path) -> bool {
    inside(a, b) && inside(b, a)
}

/// The entry of the folder `path` lies in: the deepest one, should two ever nest.
fn folder_of<'a>(all: &'a [Folder], path: &Path) -> Option<&'a Folder> {
    if all.is_empty() {
        return None;
    }
    let path = settled(path);
    all.iter()
        .filter(|f| inside(&path, &f.root))
        .max_by_key(|f| f.root.components().count())
}

/// Give the folder at `root` a key of its own, or with `None` take the key
/// away and keep the folder closed. An entry for the same folder is replaced.
pub fn bind_folder(root: &Path, id: Option<uuid::Uuid>, key: Option<Arc<Vault>>) {
    let root = settled(root).into_owned();
    let mut all = FOLDERS.write().unwrap();
    let previous = all.iter()
        .find(|f| id.is_some() && f.id == id && same_place(&root, &f.root))
        .and_then(|f| f.previous.clone());
    all.retain(|f| !same_place(&root, &f.root));
    all.push(Folder { root, id, key, previous, locks: next_ticket() });
}

/// The folder at `root` is known as `id` and closed, unless it is already
/// known under that id: then it keeps its state. For the app's start, which
/// tells the folders it remembers before anything walks or writes the vault.
pub fn known_folder(root: &Path, id: Option<uuid::Uuid>) {
    meet_folder(root, id);
}

/// A number to hand back to [`bind_folder_if`]: the folder at `root` opens
/// only if nothing locked it in between. `None`: no folder is known there.
pub fn folder_ticket(root: &Path) -> Option<u64> {
    FOLDERS
        .read()
        .unwrap()
        .iter()
        .find(|f| within(root, &f.root) && within(&f.root, root))
        .map(|f| f.locks)
}

/// Open the folder at `root` with `key`, unless it was locked, moved or
/// forgotten since `ticket` was taken, or says another id now. A lock that
/// arrives while a slow unlock runs wins: the folder stays closed.
pub fn bind_folder_if(root: &Path, id: uuid::Uuid, key: Arc<Vault>, ticket: u64) -> bool {
    let mut all = FOLDERS.write().unwrap();
    match all.iter_mut().find(|f| within(root, &f.root) && within(&f.root, root)) {
        Some(folder) if folder.locks == ticket && folder.id == Some(id) && key.info().id() == id => {
            folder.key = Some(key);
            true
        }
        _ => false,
    }
}

/// Every folder with its own key that is known below `vault_root`.
pub fn folders_under(vault_root: &Path) -> Vec<FolderEntry> {
    FOLDERS
        .read()
        .unwrap()
        .iter()
        .filter(|f| within(&f.root, vault_root))
        .map(|f| FolderEntry { root: f.root.clone(), id: f.id, open: f.key.is_some() })
        .collect()
}

/// While a job converts the files of the folder at `root`: the other key
/// some of them are still, or already, sealed with. `None` when the job has
/// ended, and in a plain vault, where those files are not sealed at all.
pub fn folder_previous(root: &Path, previous: Option<Arc<Vault>>) {
    let root = settled(root);
    for folder in FOLDERS.write().unwrap().iter_mut() {
        if same_place(&root, &folder.root) {
            folder.previous = previous.clone();
        }
    }
}

/// Where the folder with the id `id` lies below `vault_root`, as last seen.
pub fn folder_root_of(vault_root: &Path, id: uuid::Uuid) -> Option<PathBuf> {
    FOLDERS.read().unwrap().iter().find(|f| f.id == Some(id) && within(&f.root, vault_root)).map(|f| f.root.clone())
}

/// A walk found the folder at `root` on disk, saying it is `id` (`None`: its
/// key files are damaged). The list follows the disk, and a key stays in
/// memory only with the folder at the place it was given for:
/// - the same folder at the same place keeps its state;
/// - a folder that says another id than before, or none, is locked;
/// - a folder not seen before is locked.
pub(crate) fn meet_folder(root: &Path, id: Option<uuid::Uuid>) {
    let root = settled(root).into_owned();
    let mut all = FOLDERS.write().unwrap();
    if let Some(known) = all.iter_mut().find(|f| same_place(&root, &f.root)) {
        if known.id != id {
            known.id = id;
            known.key = None;
            known.previous = None;
            known.locks = next_ticket();
        }
        return;
    }
    all.push(Folder { root, id, key: None, previous: None, locks: next_ticket() });
}

/// The app itself moved or renamed the directory `from` to `to`: every folder
/// with a key at or below it is known at its new place, open if it was open.
/// A folder moved by another program is found by the next walk and is locked.
pub(crate) fn move_folders(from: &Path, to: &Path) {
    let (from, to) = (settled(from), settled(to));
    for folder in FOLDERS.write().unwrap().iter_mut() {
        if inside(&folder.root, &from) {
            let rest: PathBuf = folder.root.components().skip(from.components().count()).collect();
            folder.root = to.join(rest);
            folder.locks = next_ticket();
        }
    }
}

/// Take the key of the folder at `root` out of memory. The folder stays known.
pub fn lock_folder(root: &Path) {
    let root = settled(root);
    for folder in FOLDERS.write().unwrap().iter_mut() {
        if same_place(&root, &folder.root) {
            folder.key = None;
            folder.locks = next_ticket();
        }
    }
}

/// Lock every folder below `vault_root` that has its own key.
pub fn lock_folders(vault_root: &Path) {
    let vault_root = settled(vault_root);
    for folder in FOLDERS.write().unwrap().iter_mut() {
        if inside(&folder.root, &vault_root) {
            folder.key = None;
            folder.locks = next_ticket();
            folder.previous = None;
        }
    }
}

/// Forget the folders below `vault_root` that are no longer on the disk.
pub(crate) fn prune_folders(vault_root: &Path) {
    let vault_root = settled(vault_root);
    FOLDERS.write().unwrap().retain(|f| {
        !inside(&f.root, &vault_root) || std::fs::symlink_metadata(&f.root).is_ok_and(|m| m.is_dir())
    });
}

/// The folder with its own key that `path` lies in.
pub fn folder_root(path: &Path) -> Option<PathBuf> {
    folder_of(&FOLDERS.read().unwrap(), path).map(|f| f.root.clone())
}

/// Its id, when its key files state one.
pub(crate) fn folder_id(path: &Path) -> Option<uuid::Uuid> {
    folder_of(&FOLDERS.read().unwrap(), path).and_then(|f| f.id)
}

/// `Some(open)` when `path` lies in a folder with its own key.
pub(crate) fn folder_open(path: &Path) -> Option<bool> {
    folder_of(&FOLDERS.read().unwrap(), path).map(|f| f.key.is_some())
}

/// The key of the open folder `path` lies in. Its inbox is read with it: a
/// save that waited there was sealed with the public key alone, so it opens
/// as [`Opened::Unknown`], which [`decode`] refuses.
pub fn folder_key(path: &Path) -> Option<Arc<Vault>> {
    folder_of(&FOLDERS.read().unwrap(), path).and_then(|f| f.key.clone())
}

/// `a` and `b` are sealed with the same key, or neither with a folder's: a
/// file may move between them as it is. Both lie in one vault.
pub fn same_key(a: &Path, b: &Path) -> bool {
    let all = FOLDERS.read().unwrap();
    match (folder_of(&all, a), folder_of(&all, b)) {
        (None, None) => true,
        (Some(x), Some(y)) => same_place(&x.root, &y.root),
        _ => false,
    }
}

/// The folder at `root` has no key of its own any more: the vault's rules apply to it again.
pub fn forget_folder(root: &Path) {
    let root = settled(root);
    FOLDERS.write().unwrap().retain(|f| !same_place(&root, &f.root));
}

pub fn bind(root: &Path, db: &Path, key: Option<Arc<Vault>>) {
    let mut all = SESSIONS.write().unwrap();
    all.retain(|s| s.root != root && s.db != db);
    all.push(Session {
        root: root.into(),
        db: db.into(),
        key,
        previous: None,
    });
}
pub fn rotating(root: &Path, previous: Option<Arc<Vault>>) {
    if let Some(session) = SESSIONS
        .write()
        .unwrap()
        .iter_mut()
        .find(|s| s.root == root)
    {
        session.previous = previous;
    }
}
// A trash copy and its in-memory undo can outlive the previous key.
pub(crate) fn retain_for_undo(root: &Path, bytes: Vec<u8>) -> Result<Vec<u8>> {
    let all = SESSIONS.read().unwrap();
    if let Some(session) = all.iter().find(|s| s.root == root && s.previous.is_some()) {
        let current = session.key.as_ref().ok_or_else(denied)?;
        if let Some(Opened::Verified(plain)) = session.previous.as_ref().and_then(|old| old.open(&bytes).ok()) {
            return current.seal(&plain).map_err(|_| denied());
        }
        if !matches!(current.open(&bytes), Ok(Opened::Verified(_))) {
            return Err(denied());
        }
    }
    Ok(bytes)
}
/// The vault as a whole is encrypted: `path` is its database, its root or
/// anything below the root. A folder with its own key in a plain vault does
/// not make this true. Ask it for what belongs to the vault: its database and
/// index, its key files, where its exports and cached pictures may go.
pub fn vault_encrypted(path: &Path) -> bool {
    SESSIONS
        .read()
        .unwrap()
        .iter()
        .any(|s| path.starts_with(&s.root) || s.db == path)
}
/// A file at `path`, or in the folder `path`, is stored sealed: it lies in a
/// folder with its own key or in an encrypted vault. Ask it for one file: its
/// `.age` ending, its size limit, whether its bytes must be decoded.
pub fn sealed_at(path: &Path) -> bool {
    folder_of(&FOLDERS.read().unwrap(), path).is_some()
        || SESSIONS
            .read()
            .unwrap()
            .iter()
            .any(|s| path.starts_with(&s.root))
}
/// The key that a new file at `path` is sealed with now: its folder's, the vault's, or none in a plain
/// vault. Refused while that key is locked away.
pub fn key_at(path: &Path) -> Result<Option<Arc<Vault>>> {
    key(path)
}
fn key(path: &Path) -> Result<Option<Arc<Vault>>> {
    if let Some(folder) = folder_of(&FOLDERS.read().unwrap(), path) {
        return folder.key.clone().map(Some).ok_or_else(denied);
    }
    let all = SESSIONS.read().unwrap();
    if let Some(s) = all.iter().find(|s| path.starts_with(&s.root)) {
        return s.key.clone().map(Some).ok_or_else(denied);
    }
    Ok(None)
}
pub(crate) fn check_manifest(root: &Path, bytes: &[u8]) -> Result<()> {
    key(root)?
        .ok_or_else(denied)?
        .info()
        .check_pin(bytes)
        .map_err(|_| denied())
}
fn denied() -> Error {
    Error::NotSupported("Vault locked or file not authenticated.".into())
}
pub fn decode(path: &Path, data: &[u8]) -> Result<Vec<u8>> {
    // A locked folder gives nothing, not even a file that was never sealed.
    if folder_open(path) == Some(false) {
        return Err(denied());
    }
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("age"))
    {
        return Ok(data.to_vec());
    }
    match key(path)?
        .ok_or_else(denied)?
        .open(data)
        .or_else(|err| {
            // A folder with its own key answers alone, as in `key`.
            if let Some(folder) = folder_of(&FOLDERS.read().unwrap(), path) {
                return folder.key.as_ref().and(folder.previous.as_ref()).ok_or(err)?.open(data);
            }
            let all = SESSIONS.read().unwrap();
            let previous = all
                .iter()
                .find(|s| path.starts_with(&s.root))
                .and_then(|s| s.previous.as_ref())
                .ok_or(err)?;
            previous.open(data)
        })
        .map_err(|_| denied())?
    {
        Opened::Verified(v) => Ok(v.to_vec()),
        Opened::Unknown(_) => Err(denied()),
    }
}
pub fn encode(path: &Path, data: &[u8]) -> Result<Vec<u8>> {
    let age = path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("age"));
    match (key(path)?, age) {
        (Some(k), true) => k.seal(data).map_err(|_| denied()),
        (None, false) => Ok(data.to_vec()),
        _ => Err(denied()),
    }
}
pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    open_flags(path, OpenFlags::default())
}
pub fn open_flags(path: &Path, flags: OpenFlags) -> rusqlite::Result<Connection> {
    let sessions = SESSIONS.read().unwrap();
    let key = sessions
        .iter()
        .find(|s| s.db == path)
        .map(|s| s.key.as_ref().ok_or(rusqlite::Error::InvalidQuery))
        .transpose()?;
    let db = Connection::open_with_flags(path, flags)?;
    if let Some(v) = key {
        use std::fmt::Write;
        let mut sql = Zeroizing::new(String::with_capacity(96));
        sql.push_str("PRAGMA key = \"x'");
        for byte in v.database_key().iter() {
            write!(sql, "{byte:02x}").unwrap();
        }
        sql.push_str("'\"");
        db.execute_batch(&sql)?;
        db.query_row("PRAGMA cipher_version", [], |r| r.get::<_, String>(0))?;
        db.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))?;
    }
    db.execute_batch("PRAGMA temp_store=MEMORY")?;
    Ok(db)
}

pub(crate) fn attach_local(db: &Connection, path: &Path) -> rusqlite::Result<()> {
    let sessions = SESSIONS.read().unwrap();
    if let Some(s) = sessions.iter().find(|s| s.db == path) {
        let v = s.key.as_ref().ok_or(rusqlite::Error::InvalidQuery)?;
        let mut raw = Zeroizing::new(String::with_capacity(68));
        use std::fmt::Write;
        raw.push_str("x'");
        for b in v.database_key().iter() {
            write!(raw, "{b:02x}").unwrap();
        }
        raw.push('\'');
        db.execute(
            "ATTACH DATABASE ?1 AS local KEY ?2",
            [path.to_string_lossy().as_ref(), raw.as_str()],
        )?;
    } else {
        db.execute(
            "ATTACH DATABASE ?1 AS local",
            [path.to_string_lossy().as_ref()],
        )?;
    }
    Ok(())
}

// Static OpenSSL checks whether the current window station is interactive.
#[cfg(windows)]
#[link(name = "crypt32")]
#[link(name = "user32")]
extern "system" {}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> Arc<Vault> {
        Arc::new(Vault::generate(uuid::Uuid::new_v4()).unwrap())
    }
    // The lists are shared by every test of the crate: each test has a root of its own.
    fn root(name: &str) -> PathBuf {
        // Hosted Windows can return an 8.3 alias for the runner profile.
        std::env::temp_dir().canonicalize().unwrap().join(format!("storage-{name}-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn a_folder_with_its_own_key_in_a_plain_vault() {
        let vault = root("plain");
        let folder = vault.join("clips").join("Private");
        let key = fresh();
        bind_folder(&folder, None, Some(key.clone()));

        let inside = folder.join("Sub").join("note.md.age");
        assert!(sealed_at(&inside) && sealed_at(&folder));
        assert!(!vault_encrypted(&inside) && !vault_encrypted(&vault));
        let sealed = encode(&inside, b"secret").unwrap();
        assert!(matches!(key.open(&sealed), Ok(Opened::Verified(_))));
        assert_eq!(decode(&inside, &sealed).unwrap(), b"secret");
        // A sealed folder takes no plain file.
        assert!(encode(&folder.join("note.md"), b"plain").is_err());

        // The rest of the plain vault is as before.
        let outside = vault.join("clips").join("Tech").join("note.md");
        assert!(!sealed_at(&outside));
        assert_eq!(encode(&outside, b"plain").unwrap(), b"plain");
        assert_eq!(decode(&outside, b"plain").unwrap(), b"plain");
        // A name that only begins like the folder's is another folder.
        assert!(!sealed_at(&vault.join("clips").join("Private2").join("note.md")));
        assert!(!sealed_at(&vault.join("clips").join("Priv")));
        forget_folder(&folder);
    }

    #[test]
    fn a_locked_folder_gives_and_takes_nothing() {
        let vault = root("locked");
        let folder = vault.join("clips").join("Private");
        let key = fresh();
        bind_folder(&folder, None, Some(key));
        let path = folder.join("note.md.age");
        let sealed = encode(&path, b"secret").unwrap();

        bind_folder(&folder, None, None);
        assert!(sealed_at(&path));
        assert!(decode(&path, &sealed).is_err());
        assert!(encode(&path, b"new").is_err());
        // Neither a plain file that lies in it.
        assert!(decode(&folder.join("other.md"), b"plain").is_err());
        assert!(encode(&folder.join("other.md"), b"plain").is_err());

        forget_folder(&folder);
        assert!(!sealed_at(&path));
        assert_eq!(decode(&folder.join("other.md"), b"plain").unwrap(), b"plain");
    }

    #[test]
    fn the_folder_answers_before_the_vault_and_by_any_spelling() {
        let vault = root("encrypted");
        let db = vault.with_extension("db");
        let folder = vault.join("clips").join("Private");
        let (vault_key, folder_key) = (fresh(), fresh());
        bind(&vault, &db, Some(vault_key.clone()));
        bind_folder(&folder, None, Some(folder_key.clone()));

        let outside = encode(&vault.join("clips").join("a.md.age"), b"vault").unwrap();
        assert!(matches!(vault_key.open(&outside), Ok(Opened::Verified(_))));
        let spelled = vault.join("clips").join("PRIVATE").join("a.md.age");
        let inside = encode(&spelled, b"folder").unwrap();
        assert!(matches!(folder_key.open(&inside), Ok(Opened::Verified(_))));
        assert!(!matches!(vault_key.open(&inside), Ok(Opened::Verified(_))));
        // The vault's key does not read into the folder, nor the folder's out of it.
        assert!(decode(&spelled, &outside).is_err());
        assert!(decode(&vault.join("clips").join("a.md.age"), &inside).is_err());

        assert!(vault_encrypted(&db) && vault_encrypted(&vault) && vault_encrypted(&spelled));
        assert!(!sealed_at(&db));
        // Locking the folder leaves the vault open, and the other way round.
        bind_folder(&folder, None, None);
        assert!(decode(&spelled, &inside).is_err());
        assert_eq!(decode(&vault.join("clips").join("a.md.age"), &outside).unwrap(), b"vault");
        bind_folder(&folder, None, Some(folder_key));
        bind(&vault, &db, None);
        assert_eq!(decode(&spelled, &inside).unwrap(), b"folder");
        assert!(decode(&vault.join("clips").join("a.md.age"), &outside).is_err());

        forget_folder(&folder);
        SESSIONS.write().unwrap().retain(|s| s.root != vault);
    }

    #[test]
    fn a_lock_that_arrives_during_an_unlock_wins() {
        let vault = root("race");
        let folder = vault.join("clips").join("Private");
        let id = uuid::Uuid::new_v4();
        let key = Arc::new(Vault::generate(id).unwrap());
        assert_eq!(folder_ticket(&folder), None);
        known_folder(&folder, Some(id));
        assert_eq!(folders_under(&vault), [FolderEntry { root: folder.clone(), id: Some(id), open: false }]);

        // Nothing in between: the folder opens.
        let ticket = folder_ticket(&folder).unwrap();
        assert!(bind_folder_if(&folder, id, key.clone(), ticket));
        assert_eq!(folder_open(&folder), Some(true));
        // Known again under the same id: it keeps its state.
        known_folder(&folder, Some(id));
        assert_eq!(folder_open(&folder), Some(true));

        // A lock of the folder, of the whole vault, or a folder that says
        // another id, each between the ticket and the key: it stays closed.
        let locks: [&dyn Fn(); 4] = [
            &|| lock_folder(&folder),
            &|| lock_folders(&vault),
            &|| bind_folder(&folder, Some(id), None),
            &|| meet_folder(&folder, None),
        ];
        for lock in locks {
            known_folder(&folder, Some(id));
            lock_folder(&folder);
            let ticket = folder_ticket(&folder).unwrap();
            lock();
            assert!(!bind_folder_if(&folder, id, key.clone(), ticket));
            assert_eq!(folder_open(&folder), Some(false));
        }
        // Another id than the folder's, a folder that moved, one that is forgotten.
        known_folder(&folder, Some(id));
        let ticket = folder_ticket(&folder).unwrap();
        assert!(!bind_folder_if(&folder, uuid::Uuid::new_v4(), key.clone(), ticket));
        move_folders(&folder, &vault.join("clips").join("Other"));
        assert!(!bind_folder_if(&folder, id, key.clone(), ticket));
        forget_folder(&vault.join("clips").join("Other"));
        known_folder(&folder, Some(id));
        assert!(!bind_folder_if(&folder, id, key, ticket));
        forget_folder(&folder);
        assert!(folders_under(&vault).is_empty());
    }

    #[test]
    fn while_a_job_runs_the_other_key_still_reads() {
        let vault = root("job");
        let db = vault.with_extension("db");
        let folder = vault.join("clips").join("Private");
        let (vault_key, folder_key) = (fresh(), fresh());
        let id = Some(folder_key.info().id());
        bind(&vault, &db, Some(vault_key.clone()));
        let path = folder.join("a.md.age");
        let old = encode(&path, b"not yet converted").unwrap();
        bind_folder(&folder, id, Some(folder_key.clone()));
        assert!(decode(&path, &old).is_err());

        folder_previous(&folder, Some(vault_key.clone()));
        assert_eq!(decode(&path, &old).unwrap(), b"not yet converted");
        // What is written meanwhile takes the folder's key.
        let new = encode(&path, b"new").unwrap();
        assert!(matches!(folder_key.open(&new), Ok(Opened::Verified(_))));
        assert!(super::folder_key(&path).unwrap().info() == folder_key.info());
        assert_eq!(folder_root_of(&vault, id.unwrap()).as_deref(), Some(folder.as_path()));
        // Locked, nothing is read by either key. Unlocked again, the job's other key is still there.
        lock_folder(&folder);
        assert!(decode(&path, &old).is_err() && super::folder_key(&path).is_none());
        bind_folder(&folder, id, Some(folder_key.clone()));
        assert_eq!(decode(&path, &old).unwrap(), b"not yet converted");
        // The job ended.
        folder_previous(&folder, None);
        assert!(decode(&path, &old).is_err());
        assert_eq!(decode(&path, &new).unwrap(), b"new");
        // A vault lock drops the fallback even if the same folder opens again.
        folder_previous(&folder, Some(vault_key.clone()));
        lock_folders(&vault);
        assert!(bind_folder_if(&folder, id.unwrap(), folder_key.clone(), folder_ticket(&folder).unwrap()));
        assert!(decode(&path, &old).is_err());
        // A folder that says another id is not the one the job was for.
        folder_previous(&folder, Some(vault_key));
        bind_folder(&folder, Some(uuid::Uuid::new_v4()), Some(folder_key));
        assert!(decode(&path, &old).is_err());

        forget_folder(&folder);
        SESSIONS.write().unwrap().retain(|s| s.root != vault);
    }

    #[test]
    fn the_deepest_folder_answers() {
        let outer = root("nest").join("clips").join("A");
        let inner = outer.join("B");
        let (a, b) = (fresh(), fresh());
        bind_folder(&outer, None, Some(a.clone()));
        bind_folder(&inner, None, Some(b.clone()));
        let sealed = encode(&inner.join("n.md.age"), b"x").unwrap();
        assert!(matches!(b.open(&sealed), Ok(Opened::Verified(_))));
        assert!(!matches!(a.open(&sealed), Ok(Opened::Verified(_))));
        // The same folder bound again replaces its entry.
        bind_folder(&outer.join("b"), None, None);
        assert!(encode(&inner.join("n.md.age"), b"x").is_err());
        forget_folder(&inner);
        assert!(matches!(a.open(&encode(&inner.join("n.md.age"), b"x").unwrap()), Ok(Opened::Verified(_))));
        forget_folder(&outer);
    }
}
