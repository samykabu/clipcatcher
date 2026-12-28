//! Saves that wait in the inbox of a folder with its own key: where the inbox
//! lies, that filing the same request twice makes one clip, that such a save
//! never gets a row in `bridge_operations`, and what the inbox directory
//! refuses. Made-up vaults in temporary directories only.

use clipperfeed_core::{
    clip_save::{
        file_inbox_clip, inbox_clip_id, undo_inbox_clip, write_clip_for_bridge, BridgeClipSaveInput,
        BridgeOperationStore, ClipUndo,
    },
    storage,
    vault::{FolderSecret, VaultService},
};
use std::{fs, path::Path, sync::{Arc, OnceLock}};
use vault_crypto::{Opened, Vault};

const SAVED_AT: &str = "2026-12-25T12:00:00Z";

struct Keys {
    key: Arc<Vault>,
    recovery: String,
}

fn any_password_wrap() -> &'static [u8] {
    static WRAP: OnceLock<Vec<u8>> = OnceLock::new();
    WRAP.get_or_init(|| {
        Vault::generate(uuid::Uuid::new_v4()).unwrap().wrap_passphrase("seven quiet lamps guard this drawer").unwrap()
    })
}

fn vault() -> (tempfile::TempDir, VaultService) {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.json");
    let root = dir.path().join("vault");
    fs::create_dir(&root).unwrap();
    let mut vault = VaultService::new(Some(&config)).unwrap();
    vault.choose_vault(&root, Some(&config)).unwrap();
    (dir, vault)
}

/// Make the vault an encrypted one, open.
fn encrypt(dir: &Path, vault: &VaultService) -> Arc<Vault> {
    let id = vault.portable_id().unwrap().parse().unwrap();
    let key = Arc::new(Vault::generate(id).unwrap());
    fs::write(root(vault).join(".clipperfeed/vault.json"), key.info().json()).unwrap();
    storage::bind(root(vault), &dir.join("vault.db"), Some(key.clone()));
    key
}

fn seal(vault: &VaultService, folder: &str) -> Keys {
    vault.create_folder(folder).unwrap();
    let key = Arc::new(Vault::generate(uuid::Uuid::new_v4()).unwrap());
    let (recovery, wrap) = key.wrap_recovery().unwrap();
    vault.seal_folder(folder, key.clone(), any_password_wrap(), &wrap).unwrap();
    Keys { key, recovery: recovery.to_string() }
}

fn open(vault: &VaultService, folder: &str, keys: &Keys) {
    vault.unlock_folder(folder, Some(keys.key.info()), FolderSecret::RecoveryKey(&keys.recovery)).unwrap();
}

fn root(vault: &VaultService) -> &Path {
    vault.vault_path().unwrap()
}

fn save(request: &str, folder: &str, text: &str) -> BridgeClipSaveInput {
    serde_json::from_value(serde_json::json!({
        "requestId": request, "mode": "page", "title": "A page", "url": "https://example.org/a",
        "capturedAt": SAVED_AT, "markdown": text, "targetFolder": folder,
    }))
    .unwrap()
}

/// The clip files directly in `dir`.
fn clips_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_type().unwrap().is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// What the plan only read from the code and this proves: filing a request
/// again, as after a crash between the write and the removal of the inbox
/// file, makes no second clip and changes nothing.
fn filing_twice_makes_one_clip(encrypted: bool) {
    let (dir, vault) = vault();
    let vault_key = encrypted.then(|| encrypt(dir.path(), &vault));
    let keys = seal(&vault, "Private");
    let folder = root(&vault).join("clips/Private");

    let first = file_inbox_clip(&vault, save("request-1", "Private", "The text."));
    assert!(first.outcome.ok, "{:?}", first.outcome);
    let path = first.outcome.file_path.clone().unwrap();
    assert!(path.starts_with("clips/Private/") && path.ends_with(".md.age"), "{path}");
    assert_eq!(first.outcome.item_id.as_deref(), Some(inbox_clip_id("request-1").as_str()));
    let bytes = fs::read(root(&vault).join(&path)).unwrap();
    // Sealed with the folder's key and with no other.
    assert!(matches!(keys.key.open(&bytes), Ok(Opened::Verified(_))));
    if let Some(vault_key) = &vault_key {
        assert!(vault_key.open(&bytes).is_err());
    }
    assert_eq!(clips_in(&folder).len(), 1);

    for _ in 0..3 {
        let again = file_inbox_clip(&vault, save("request-1", "Private", "The text."));
        assert_eq!(again.outcome, first.outcome);
        assert_eq!(again.sha256, first.sha256);
    }
    assert_eq!(clips_in(&folder).len(), 1);
    assert_eq!(fs::read(root(&vault).join(&path)).unwrap(), bytes, "the file was written again");
    assert_eq!(vault.scan().unwrap().items.iter().filter(|item| item.relative_path.starts_with("clips/Private/")).count(), 1);

    // The same request id with another text is not the same save: it fails and the clip stays.
    let other = file_inbox_clip(&vault, save("request-1", "Private", "Another text."));
    assert!(!other.outcome.ok);
    assert_eq!(fs::read(root(&vault).join(&path)).unwrap(), bytes);

    // Another request is another clip.
    let second = file_inbox_clip(&vault, save("request-2", "Private", "The text."));
    assert!(second.outcome.ok);
    assert_ne!(second.outcome.item_id, first.outcome.item_id);
    assert_eq!(clips_in(&folder).len(), 2);

    // Undo: by request id, only while the bytes are what was written, only for an hour.
    let now = chrono::DateTime::parse_from_rfc3339(SAVED_AT).unwrap().with_timezone(&chrono::Utc);
    let late = now + chrono::TimeDelta::hours(2);
    let remove = |path: &Path| fs::remove_file(path);
    let sha = first.sha256.clone().unwrap();
    assert_eq!(undo_inbox_clip(&vault, "request-1", &sha, SAVED_AT, late, remove).unwrap(), ClipUndo::Expired);
    assert_eq!(undo_inbox_clip(&vault, "request-1", &"0".repeat(64), SAVED_AT, now, remove).unwrap(), ClipUndo::Changed);
    assert_eq!(clips_in(&folder).len(), 2);
    assert_eq!(undo_inbox_clip(&vault, "request-1", &sha, SAVED_AT, now, remove).unwrap(), ClipUndo::Removed);
    assert_eq!(undo_inbox_clip(&vault, "request-1", &sha, SAVED_AT, now, remove).unwrap(), ClipUndo::Missing);
    assert_eq!(clips_in(&folder).len(), 1);

    // Locked: nothing is filed and nothing is taken back.
    vault.lock_folder("Private").unwrap();
    let locked = file_inbox_clip(&vault, save("request-3", "Private", "The text."));
    assert!(!locked.outcome.ok);
    assert!(locked.sha256.is_none());
    let sha = second.sha256.clone().unwrap();
    assert_eq!(undo_inbox_clip(&vault, "request-2", &sha, SAVED_AT, now, remove).unwrap(), ClipUndo::Missing);
    assert_eq!(clips_in(&folder).len(), 1);
    open(&vault, "Private", &keys);
    assert!(file_inbox_clip(&vault, save("request-3", "Private/Sub", "The text.")).outcome.ok);
    assert_eq!(clips_in(&folder.join("Sub")).len(), 1);
}

#[test]
fn filing_a_request_twice_makes_one_clip_in_a_plain_vault() {
    filing_twice_makes_one_clip(false);
}

#[test]
fn filing_a_request_twice_makes_one_clip_in_an_encrypted_vault() {
    filing_twice_makes_one_clip(true);
}

#[test]
fn a_save_into_a_folder_with_its_own_key_never_gets_a_ledger_row() {
    let (dir, vault) = vault();
    let db = dir.path().join("clipperfeed.db");
    let store = BridgeOperationStore::open(&db).unwrap();
    let keys = seal(&vault, "Private");
    let rows = || {
        rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("SELECT count(*) FROM bridge_operations", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    // Open or locked, the folder itself or a folder inside it, however it is spelled.
    for (round, folder) in ["Private", "Private/Sub", "private", "PRIVATE/New"].into_iter().enumerate() {
        if round % 2 == 1 {
            vault.lock_folder("Private").unwrap();
        } else {
            open(&vault, "Private", &keys);
        }
        let request = format!("ledger-{round}");
        let outcome = write_clip_for_bridge(&vault, &store, save(&request, folder, "MARKER-TEXT")).unwrap();
        assert!(!outcome.ok, "{folder}");
        assert!(store.get(&request).unwrap().is_none(), "{folder}");
    }
    assert_eq!(rows(), 0);
    // Damaged key files: the folder is still not an ordinary one.
    fs::write(root(&vault).join("clips/Private/.clipperfeed/folder.json"), b"{}").unwrap();
    assert!(!write_clip_for_bridge(&vault, &store, save("ledger-damaged", "Private", "MARKER-TEXT")).unwrap().ok);
    assert!(store.get("ledger-damaged").unwrap().is_none());
    assert_eq!(rows(), 0);
    // The session remembers the folder even if sync removes the entire key directory.
    let private = root(&vault).join("clips/Private");
    fs::rename(private.join(".clipperfeed"), private.join("offline")).unwrap();
    assert!(!write_clip_for_bridge(&vault, &store, save("ledger-missing", "Private/Sub", "MARKER-TEXT")).unwrap().ok);
    assert!(store.get("ledger-missing").unwrap().is_none());
    assert_eq!(rows(), 0);
    // An ordinary folder beside it works as ever.
    assert!(write_clip_for_bridge(&vault, &store, save("ledger-plain", "Tech", "Body.")).unwrap().ok);
    assert_eq!(rows(), 1);
    drop(store);
    let raw = fs::read(&db).unwrap();
    assert!(!raw.windows(11).any(|window| window == b"MARKER-TEXT"));
}

#[test]
fn the_folder_a_destination_lies_in_is_read_from_the_disk() {
    let (_dir, vault) = vault();
    vault.create_folder("Tech/Deep").unwrap();
    let keys = seal(&vault, "Work/Private");
    let marker = fs::read(root(&vault).join("clips/Work/Private/.clipperfeed/folder.json")).unwrap();
    for locked in [false, true] {
        if locked {
            vault.lock_folder("Work/Private").unwrap();
        }
        for inside in ["Work/Private", "Work/Private/Sub", "Work/Private/Not/There/Yet", "work/private/x"] {
            let found = vault.keyed_folder_of(Some(inside)).unwrap().unwrap();
            assert!(found.folder.eq_ignore_ascii_case("Work/Private"), "{inside}");
            assert_eq!(found.marker.as_deref(), Some(marker.as_slice()));
        }
        for outside in [None, Some(""), Some("Work"), Some("Tech"), Some("Tech/Deep"), Some("Work/Other"), Some("New")] {
            assert!(vault.keyed_folder_of(outside).unwrap().is_none(), "{outside:?}");
        }
    }
    for bad in ["..", "Work/../Work/Private", "Work//Private", "C:/x", "Work\\Private"] {
        assert!(vault.keyed_folder_of(Some(bad)).is_err(), "{bad}");
    }
    // Key files without a valid folder.json: a folder with its own key that says nothing.
    fs::write(root(&vault).join("clips/Work/Private/.clipperfeed/folder.json"), b"{}").unwrap();
    let damaged = vault.keyed_folder_of(Some("Work/Private/Sub")).unwrap().unwrap();
    assert!(damaged.marker.is_none());
    assert!(vault.folder_inbox("Work/Private").is_err());
    let _ = keys;
}

/// The inbox directory is shared with other programs and with sync. What lies
/// in it is not trusted: only names of the expected shape are seen, a file
/// larger than the limit is not read, a link is not followed, and none of
/// that keeps the files beside it from being read.
#[test]
fn the_inbox_of_a_folder_trusts_none_of_its_files() {
    let (dir, vault) = vault();
    let keys = seal(&vault, "Private");
    assert!(vault.folder_inbox("Tech").is_err(), "a folder without a key has no inbox");
    assert!(vault.folder_inbox("").is_err());
    assert!(vault.folder_inbox("Private/Sub").is_err(), "only the folder that holds the key files");
    let inbox = vault.folder_inbox("Private").unwrap();
    let at = root(&vault).join("clips/Private/.clipperfeed/inbox");
    assert!(at.is_dir());
    assert!(inbox.names().unwrap().is_empty());

    let good = format!("{}.age", uuid::Uuid::new_v4());
    let sealed = keys.key.info().seal_inbox(b"{\"kind\":\"clip.save\"}").unwrap();
    inbox.create(&good, &sealed).unwrap();
    // Made without the secret: it opens, as of unknown origin.
    assert!(matches!(keys.key.open(&inbox.read(&good, 1 << 20).unwrap()), Ok(Opened::Unknown(_))));
    assert!(matches!(storage::folder_key(&at).unwrap().open(&sealed), Ok(Opened::Unknown(_))));

    // Names that are not an inbox file are not seen at all.
    for stray in ["notes.txt", "desktop.ini", "x.age", "..age", "a-b.md.age"] {
        fs::write(at.join(stray), b"stray").unwrap();
        assert!(inbox.read(stray, 1 << 20).is_err(), "{stray}");
    }
    fs::create_dir(at.join(format!("{}.age", uuid::Uuid::new_v4()))).unwrap();
    // Too large: named, not read.
    let large = format!("{}.age", uuid::Uuid::new_v4());
    fs::write(at.join(&large), vec![0u8; (1 << 20) + 1]).unwrap();
    assert!(inbox.read(&large, 1 << 20).is_err());
    // A link to a file outside the vault: refused, and the target is untouched.
    let secret = dir.path().join("outside.txt");
    fs::write(&secret, b"outside").unwrap();
    let link = format!("{}.age", uuid::Uuid::new_v4());
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file(&secret, at.join(&link)).is_ok();
    #[cfg(not(windows))]
    let linked = std::os::unix::fs::symlink(&secret, at.join(&link)).is_ok();
    if linked {
        assert!(inbox.read(&link, 1 << 20).is_err());
        assert!(inbox.discard(&link, &"0".repeat(64)).is_err());
        assert!(inbox.discard_unreadable(&link, 1 << 20).is_err());
        assert_eq!(fs::read(&secret).unwrap(), b"outside");
    }
    // The good file is still read, and removed only with its own hash.
    assert_eq!(inbox.read(&good, 1 << 20).unwrap(), sealed);
    assert!(inbox.discard(&good, &"0".repeat(64)).is_err());
    assert!(at.join(&good).exists());
    let seen = inbox.names().unwrap();
    assert!(seen.contains(&good) && seen.contains(&large));
    assert!(!seen.iter().any(|name| ["notes.txt", "desktop.ini", "x.age", "..age", "a-b.md.age"].contains(&name.as_str())));

    // The inbox itself replaced by a link: nothing is opened through it.
    drop(inbox);
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let moved = at.with_file_name("inbox-real");
    fs::rename(&at, &moved).unwrap();
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_dir(&elsewhere, &at).is_ok();
    #[cfg(not(windows))]
    let linked = std::os::unix::fs::symlink(&elsewhere, &at).is_ok();
    if linked {
        assert!(vault.folder_inbox("Private").is_err());
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    // A locked folder still has its inbox: saves arrive while it is locked.
    if linked {
        fs::remove_dir(&at).unwrap();
    }
    fs::rename(&moved, &at).unwrap();
    vault.lock_folder("Private").unwrap();
    assert!(storage::folder_key(&at).is_none());
    assert!(vault.folder_inbox("Private").unwrap().names().unwrap().contains(&good));
}
