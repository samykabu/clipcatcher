//! Folders with a key of their own: what a locked folder gives (nothing),
//! what its key files do when they are missing or wrong, and what is refused.
//! Made-up vaults in temporary directories only.

use clipperfeed_core::{
    folder_keys::{self, FolderState},
    storage,
    vault::{clip_tree::ClipsReader, FolderSecret, VaultService, WriteClipInput, WriteClipResult},
    Error,
};
use std::{fs, path::Path, sync::{Arc, OnceLock}};
use vault_crypto::{Opened, Vault, VaultInfo};

const PASSWORD: &str = "seven quiet lamps guard this drawer";

struct Keys {
    key: Arc<Vault>,
    recovery: String,
    recovery_wrap: Vec<u8>,
}

fn keys() -> Keys {
    let key = Arc::new(Vault::generate(uuid::Uuid::new_v4()).unwrap());
    let (recovery, recovery_wrap) = key.wrap_recovery().unwrap();
    Keys { key, recovery: recovery.to_string(), recovery_wrap }
}

/// The password wrap costs seconds to make. Where a test opens with the
/// recovery key, any well-formed wrap stands in the password's place.
fn any_password_wrap() -> &'static [u8] {
    static WRAP: OnceLock<Vec<u8>> = OnceLock::new();
    WRAP.get_or_init(|| Vault::generate(uuid::Uuid::new_v4()).unwrap().wrap_passphrase(PASSWORD).unwrap())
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

fn clip(vault: &VaultService, title: &str, folder: &str) -> clipperfeed_core::Result<WriteClipResult> {
    vault.write_clip(&WriteClipInput {
        title: title.into(),
        url: format!("https://example.com/{title}"),
        body: format!("text of {title}"),
        subdir: Some(folder.into()),
        ..Default::default()
    })
}

fn seal(vault: &VaultService, folder: &str) -> Keys {
    let keys = keys();
    vault.seal_folder(folder, keys.key.clone(), any_password_wrap(), &keys.recovery_wrap).unwrap();
    keys
}

fn open(vault: &VaultService, folder: &str, keys: &Keys) {
    vault.unlock_folder(folder, Some(keys.key.info()), FolderSecret::RecoveryKey(&keys.recovery)).unwrap();
}

fn titles(vault: &VaultService) -> Vec<String> {
    let report = vault.scan().unwrap();
    assert!(report.issues.is_empty(), "{:?}", report.issues);
    let mut titles: Vec<_> = report.items.into_iter().map(|item| item.title).collect();
    titles.sort();
    titles
}

fn root(vault: &VaultService) -> &Path {
    vault.vault_path().unwrap()
}

/// Everything a locked folder must refuse or hide, whatever the vault is.
fn locked_gives_nothing(vault: &VaultService, outside: &[&str]) {
    // The folder gets its key while it is empty: converting what a folder
    // already holds is the job's work, not this test's.
    vault.create_folder("Private/Sub").unwrap();
    clip(vault, "Gamma", "Tech").unwrap();
    let keys = seal(vault, "Private");
    clip(vault, "Alpha", "Private").unwrap();
    clip(vault, "Beta", "Private/Sub").unwrap();
    assert_eq!(folder_keys::folder_state(root(vault), "Private"), FolderState::Open);
    assert_eq!(folder_keys::folder_state(root(vault), "Private/Sub"), FolderState::Open);
    assert_eq!(folder_keys::folder_state(root(vault), "Tech"), FolderState::Normal);

    // A new clip and a new picture in the open folder are sealed with its key and no other.
    let delta = clip(vault, "Delta", "Private").unwrap();
    assert!(delta.path.to_string_lossy().ends_with(".md.age"), "{:?}", delta.path);
    let stored = fs::read(&delta.path).unwrap();
    assert!(matches!(keys.key.open(&stored), Ok(Opened::Verified(_))));
    let picture = vault.save_attachment("Private/Sub", "shot.png", b"png bytes").unwrap();
    assert!(picture.to_string_lossy().ends_with("shot.png.age"));
    assert!(matches!(keys.key.open(&fs::read(&picture).unwrap()), Ok(Opened::Verified(_))));
    let mut all: Vec<&str> = vec!["Alpha", "Beta", "Delta", "Gamma"];
    all.extend(outside);
    all.sort();
    assert_eq!(titles(vault), all);
    let alpha = vault.scan().unwrap().items.into_iter().find(|i| i.title == "Alpha").unwrap();

    vault.lock_folder("Private").unwrap();
    assert_eq!(folder_keys::folder_state(root(vault), "Private"), FolderState::Locked);
    assert_eq!(folder_keys::folder_state(root(vault), "Private/Sub"), FolderState::Locked);
    assert_eq!(folder_keys::folder_state(root(vault), "Private/Sub/Deeper"), FolderState::Locked);
    // The scan: no item of it and no issue.
    let mut seen: Vec<&str> = vec!["Gamma"];
    seen.extend(outside);
    seen.sort();
    assert_eq!(titles(vault), seen);
    assert!(vault.find_by_id(&alpha.id).unwrap().is_none());
    // The folder list: its name, nothing below it.
    let folders = vault.list_folders().unwrap();
    assert!(folders.contains(&"Private".to_string()) && folders.contains(&"Tech".to_string()));
    assert!(!folders.iter().any(|f| f.starts_with("Private/")), "{folders:?}");
    // The extension's tree: named, flagged, not counted.
    let tree = ClipsReader::open(vault).unwrap().folder_tree();
    let private = tree.folders.iter().find(|f| f.path == "Private").unwrap();
    assert!(private.sealed && private.clips == 0);
    assert!(!tree.folders.iter().any(|f| f.path.starts_with("Private/")));
    assert_eq!(tree.clips, seen.len());
    // Nothing is written into it or made below it.
    assert!(matches!(clip(vault, "Late", "Private"), Err(Error::FolderLocked(_))));
    assert!(matches!(clip(vault, "Late", "Private/Sub"), Err(Error::FolderLocked(_))));
    assert!(matches!(clip(vault, "Late", "Private/New"), Err(Error::FolderLocked(_))));
    assert!(!root(vault).join("clips/Private/New").exists());
    assert!(matches!(vault.save_attachment("Private", "x.png", b"png"), Err(Error::FolderLocked(_))));
    assert!(matches!(vault.create_folder("Private/Made"), Err(Error::FolderLocked(_))));
    assert!(!root(vault).join("clips/Private/Made").exists());
    // Nor read, by whoever has the path: sealed or not.
    assert!(storage::decode(&delta.path, &stored).is_err());
    assert!(storage::decode(&alpha.path, &fs::read(&alpha.path).unwrap()).is_err());
    // The rest of the vault works as before.
    clip(vault, "Epsilon", "Tech").unwrap();

    open(vault, "Private", &keys);
    let mut back: Vec<&str> = vec!["Alpha", "Beta", "Delta", "Epsilon", "Gamma"];
    back.extend(outside);
    back.sort();
    assert_eq!(titles(vault), back);
    // While open, the extension still gets no count and no clip of it.
    let tree = ClipsReader::open(vault).unwrap().folder_tree();
    assert!(tree.folders.iter().any(|f| f.path == "Private" && f.sealed && f.clips == 0));
    assert_eq!(tree.clips, 2 + outside.len());
    vault.lock_folders();
    assert_eq!(folder_keys::folder_state(root(vault), "Private"), FolderState::Locked);
}

#[test]
fn a_locked_folder_in_a_plain_vault_gives_nothing() {
    let (_dir, vault) = vault();
    locked_gives_nothing(&vault, &[]);
    // A note that was never sealed lies in the locked folder: it is not shown and not read either.
    let note = root(&vault).join("clips/Private/2026-12-24-other.md");
    fs::write(&note, "---\ntitle: Other\n---\nplain").unwrap();
    assert_eq!(titles(&vault), ["Epsilon", "Gamma"]);
    assert!(storage::decode(&note, b"plain").is_err());
    assert!(matches!(storage::encode(&note, b"plain"), Err(_)));
}

#[test]
fn a_locked_folder_in_an_encrypted_vault_gives_nothing() {
    let (dir, vault) = vault();
    let id = vault.portable_id().unwrap().parse().unwrap();
    let vault_key = Arc::new(Vault::generate(id).unwrap());
    fs::write(root(&vault).join(".clipperfeed/vault.json"), vault_key.info().json()).unwrap();
    storage::bind(root(&vault), &dir.path().join("vault.db"), Some(vault_key.clone()));
    let outside = clip(&vault, "Omega", "Tech").unwrap();
    assert!(matches!(vault_key.open(&fs::read(&outside.path).unwrap()), Ok(Opened::Verified(_))));

    locked_gives_nothing(&vault, &["Omega"]);

    // Nothing in the folder opens with the vault's key, and what is outside still does.
    let mut sealed = 0;
    for dir in ["clips/Private", "clips/Private/Sub"] {
        for entry in fs::read_dir(root(&vault).join(dir)).unwrap().flatten() {
            if entry.file_name().to_string_lossy().ends_with(".age") {
                sealed += 1;
                assert!(vault_key.open(&fs::read(entry.path()).unwrap()).is_err(), "{:?}", entry.path());
            }
        }
    }
    assert_eq!(sealed, 4);
    assert!(matches!(vault_key.open(&fs::read(&outside.path).unwrap()), Ok(Opened::Verified(_))));
}

#[test]
fn the_password_the_recovery_key_and_the_pin() {
    let (_dir, vault) = vault();
    clip(&vault, "Alpha", "Private").unwrap();
    let key = Arc::new(Vault::generate(uuid::Uuid::new_v4()).unwrap());
    assert!(folder_keys::check_password(PASSWORD).is_ok());
    assert!(folder_keys::check_password("short").is_err());
    assert!(folder_keys::check_password("one one one one one one one").is_err());
    let password_wrap = key.wrap_passphrase(PASSWORD).unwrap();
    let (recovery, recovery_wrap) = key.wrap_recovery().unwrap();
    vault.seal_folder("Private", key.clone(), &password_wrap, &recovery_wrap).unwrap();
    assert_eq!(vault.keyed_folder_info("Private").unwrap().id(), key.info().id());
    vault.lock_folder("Private").unwrap();

    let wrong = vault.unlock_folder("Private", None, FolderSecret::Password("five other words that fail here"));
    assert!(matches!(wrong, Err(Error::WrongSecret)));
    assert_eq!(folder_keys::folder_state(root(&vault), "Private"), FolderState::Locked);
    let other = Vault::generate(uuid::Uuid::new_v4()).unwrap();
    assert!(matches!(vault.unlock_folder("Private", None, FolderSecret::Key(other)), Err(Error::WrongSecret)));
    assert!(matches!(
        vault.unlock_folder("Private", None, FolderSecret::RecoveryKey("AGE-SECRET-KEY-PQ-1WRONG")),
        Err(Error::WrongSecret)
    ));
    // A pin of another folder refuses even the right secret.
    let stranger = Vault::generate(uuid::Uuid::new_v4()).unwrap();
    assert!(matches!(
        vault.unlock_folder("Private", Some(stranger.info()), FolderSecret::RecoveryKey(&recovery)),
        Err(Error::VaultIdentityMismatch { .. })
    ));
    assert_eq!(folder_keys::folder_state(root(&vault), "Private"), FolderState::Locked);

    // First time on this computer: no pin yet, the password must fit the folder's public key.
    vault.unlock_folder("Private", None, FolderSecret::Password(PASSWORD)).unwrap();
    assert_eq!(folder_keys::folder_state(root(&vault), "Private"), FolderState::Open);
    vault.lock_folder("Private").unwrap();
    vault.unlock_folder("Private", Some(key.info()), FolderSecret::RecoveryKey(&recovery)).unwrap();
    assert_eq!(titles(&vault), ["Alpha"]);
}

#[test]
fn key_files_missing_or_wrong_keep_the_folder_closed() {
    let (dir, vault) = vault();
    clip(&vault, "Gamma", "Tech").unwrap();
    fs::create_dir_all(root(&vault).join("clips/Private")).unwrap();
    let keys = seal(&vault, "Private");
    clip(&vault, "Alpha", "Private").unwrap();
    let spare = dir.path().join("spare");
    vault.keep_folder_spare("Private", &spare).unwrap();
    let own = root(&vault).join("clips/Private/.clipperfeed");
    let pin: VaultInfo = keys.key.info().clone();

    // folder.json gone, the folder was open: closed at once, and it takes no plain clip.
    fs::remove_file(own.join("folder.json")).unwrap();
    assert_eq!(folder_keys::folder_state(root(&vault), "Private"), FolderState::Locked);
    assert_eq!(titles(&vault), ["Gamma"]);
    assert!(matches!(clip(&vault, "Plain", "Private"), Err(Error::FolderLocked(_))));
    assert!(matches!(
        vault.unlock_folder("Private", Some(&pin), FolderSecret::RecoveryKey(&keys.recovery)),
        Err(Error::FolderDamaged(_))
    ));
    // A spare that belongs to another folder is not used.
    let stranger = Vault::generate(uuid::Uuid::new_v4()).unwrap();
    assert!(vault.repair_folder("Private", stranger.info(), &spare).is_err());
    assert!(!own.join("folder.json").exists());
    assert_eq!(vault.repair_folder("Private", &pin, &spare).unwrap(), ["folder.json"]);
    assert_eq!(folder_keys::folder_state(root(&vault), "Private"), FolderState::Locked);
    open(&vault, "Private", &keys);
    assert_eq!(titles(&vault), ["Alpha", "Gamma"]);

    // A wrap that is there and well formed is never replaced, a missing one is put back.
    let newer = Vault::generate(uuid::Uuid::new_v4()).unwrap().wrap_recovery().unwrap().1;
    fs::write(own.join("keys/recovery.age"), &newer).unwrap();
    fs::remove_file(own.join("keys/passphrase.age")).unwrap();
    assert_eq!(vault.repair_folder("Private", &pin, &spare).unwrap(), ["passphrase.age"]);
    assert_eq!(fs::read(own.join("keys/recovery.age")).unwrap(), newer);
    assert_eq!(fs::read(own.join("keys/passphrase.age")).unwrap(), any_password_wrap());
    // One that is not a key file at all is.
    fs::write(own.join("keys/recovery.age"), b"not a key file").unwrap();
    assert_eq!(vault.repair_folder("Private", &pin, &spare).unwrap(), ["recovery.age"]);
    assert_eq!(fs::read(own.join("keys/recovery.age")).unwrap(), keys.recovery_wrap);
    assert!(vault.repair_folder("Private", &pin, &spare).unwrap().is_empty());

    // folder.json swapped for another key while the folder is open: closed, and the pin refuses it.
    fs::write(own.join("folder.json"), stranger.info().json()).unwrap();
    assert_eq!(titles(&vault), ["Gamma"]);
    assert_eq!(folder_keys::folder_state(root(&vault), "Private"), FolderState::Locked);
    assert!(matches!(
        vault.unlock_folder("Private", Some(&pin), FolderSecret::RecoveryKey(&keys.recovery)),
        Err(Error::VaultIdentityMismatch { .. })
    ));
    // Repair leaves a well-formed folder.json alone, right or wrong: the pin decides at unlock.
    assert!(vault.repair_folder("Private", &pin, &spare).unwrap().is_empty());

    // The whole key directory gone: sealed clips still lie in it, so it stays closed.
    fs::remove_dir_all(&own).unwrap();
    assert_eq!(folder_keys::folder_state(root(&vault), "Private"), FolderState::Locked);
    assert!(clip(&vault, "Plain", "Private").is_err());
    assert_eq!(vault.repair_folder("Private", &pin, &spare).unwrap().len(), 3);
    open(&vault, "Private", &keys);
    assert_eq!(titles(&vault), ["Alpha", "Gamma"]);
}

#[test]
fn a_folder_with_clips_under_an_unknown_key_takes_no_plain_clip() {
    // As on a new computer: sealed clips, no key files, nothing remembered.
    let (_dir, vault) = vault();
    let odd = root(&vault).join("clips/Odd");
    fs::create_dir_all(&odd).unwrap();
    fs::write(odd.join("2026-12-24-secret.md.age"), b"age-encryption.org/v1\nsealed elsewhere").unwrap();
    assert!(matches!(clip(&vault, "Plain", "Odd"), Err(Error::FolderDamaged(_))));
    assert!(matches!(vault.save_attachment("Odd", "x.png", b"png"), Err(Error::FolderDamaged(_))));
    assert_eq!(fs::read_dir(&odd).unwrap().count(), 1);
    clip(&vault, "Plain", "Tech").unwrap();

    // Key files without folder.json say the same, with no clip in the folder at all.
    let bare = root(&vault).join("clips/Bare");
    fs::create_dir_all(bare.join(".clipperfeed/keys")).unwrap();
    assert_eq!(folder_keys::folder_state(root(&vault), "Bare"), FolderState::Locked);
    assert!(matches!(clip(&vault, "Plain", "Bare"), Err(Error::FolderLocked(_))));
    // An empty folder that lost everything is a folder like any other again.
    fs::remove_dir_all(bare.join(".clipperfeed")).unwrap();
    assert_eq!(folder_keys::folder_state(root(&vault), "Bare"), FolderState::Normal);
    clip(&vault, "Plain", "Bare").unwrap();
}

#[test]
fn what_is_refused_and_what_a_move_keeps() {
    let (_dir, vault) = vault();
    let alpha = clip(&vault, "Alpha", "Private/Sub").unwrap();
    let gamma = clip(&vault, "Gamma", "Tech").unwrap();
    clip(&vault, "Zeta", "Outer/Inner").unwrap();
    let wrap = any_password_wrap();
    let spare = keys();
    let try_seal = |folder: &str| vault.seal_folder(folder, spare.key.clone(), wrap, &spare.recovery_wrap);

    assert!(try_seal("").is_err());
    assert!(try_seal("Missing").is_err());
    let keys = seal(&vault, "Private");
    // Not twice, not inside one, not around one.
    assert!(try_seal("Private").is_err());
    assert!(try_seal("Private/Sub").is_err());
    seal(&vault, "Outer/Inner");
    assert!(try_seal("Outer").is_err());
    assert!(!root(&vault).join("clips/Outer/.clipperfeed").exists());
    // No leftover of a refused or a finished attempt.
    for folder in ["clips/Private", "clips/Outer", "clips/Outer/Inner"] {
        let names: Vec<_> = fs::read_dir(root(&vault).join(folder)).unwrap().flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(!names.iter().any(|n| n.contains(".new-")), "{names:?}");
    }

    // No crossing while locked, nor leaving without confirmation when open.
    vault.lock_folder("Private").unwrap();
    assert!(vault.move_clip(&gamma.id, "Private").is_err());
    open(&vault, "Private", &keys);
    assert!(vault.move_clip(&alpha.id, "Tech").is_err());
    assert!(gamma.path.exists() && alpha.path.exists());
    vault.move_clip(&alpha.id, "Private").unwrap();
    // A folder does not move into or out of one.
    assert!(vault.relocate_folder("Tech", "Private/Tech").is_err());
    assert!(vault.relocate_folder("Private/Sub", "Sub").is_err());
    // A folder with clips and a key is not emptied into Inbox.
    assert!(vault.finish_filing_folder("Private").is_err());
    assert!(vault.finish_filing_folder("Private/Sub").is_err());

    // The folder itself moves with its key and stays open.
    vault.relocate_folder("Private", "Archive/Secret").unwrap();
    assert_eq!(folder_keys::folder_state(root(&vault), "Archive/Secret"), FolderState::Open);
    assert_eq!(folder_keys::folder_state(root(&vault), "Private"), FolderState::Normal);
    let delta = clip(&vault, "Delta", "Archive/Secret").unwrap();
    assert!(matches!(keys.key.open(&fs::read(&delta.path).unwrap()), Ok(Opened::Verified(_))));
    assert_eq!(folder_keys::folder_id_at(&delta.path), Some(keys.key.info().id()));

    // Renamed by another program: found again, and locked.
    fs::rename(root(&vault).join("clips/Archive/Secret"), root(&vault).join("clips/Archive/Renamed")).unwrap();
    let seen = titles(&vault);
    assert!(!seen.contains(&"Delta".to_string()) && seen.contains(&"Gamma".to_string()), "{seen:?}");
    assert_eq!(folder_keys::folder_state(root(&vault), "Archive/Renamed"), FolderState::Locked);
    assert_eq!(folder_keys::folder_id_at(&delta.path), None);
    open(&vault, "Archive/Renamed", &keys);
    assert!(titles(&vault).contains(&"Delta".to_string()));
}

#[test]
fn lost_keys_with_only_nested_clips_never_allow_plain_saves() {
    let (_dir, v) = vault();
    v.create_folder("Private/Sub/Deep").unwrap();
    seal(&v, "Private");
    clip(&v, "Nested", "Private/Sub/Deep").unwrap();
    let private = root(&v).join("clips/Private");
    fs::remove_dir_all(private.join(".clipperfeed")).unwrap();
    assert_eq!(folder_keys::folder_state(root(&v), "Private"), FolderState::Locked);
    assert!(clip(&v, "Late", "Private/New").is_err());
    storage::forget_folder(&private);
    for name in ["Private", "Private/Sub", "Private/Sub/Deep/More"] {
        assert!(matches!(v.save_attachment(name, "x.png", b"x"), Err(Error::FolderDamaged(_))));
    }
    v.save_attachment("Other", "x.png", b"x").unwrap();
}

#[cfg(windows)]
#[test]
fn windows_names_share_one_folder_key() {
    for (short, long) in [
        (r"C:\vault\Private", r"\\?\C:\Vault\PRIVATE"),
        (r"\\host\share\Private", r"\\?\UNC\HOST\Share\private"),
    ] {
        let (short, long) = (Path::new(short), Path::new(long));
        assert!(storage::within(short, long) && storage::within(long, short));
        assert!(!storage::within(&short.with_file_name("Private2"), long));
    }
    let (_dir, v) = vault();
    v.create_folder("Private Files").unwrap();
    let keys = seal(&v, "Private Files");
    let private = root(&v).join("clips/Private Files");
    let canonical = private.canonicalize().unwrap();
    assert_eq!(folder_keys::folder_id_at(&canonical), Some(keys.key.info().id()));
    let file = v.save_attachment("PRIVATE FILES", "x.png", b"x").unwrap();
    assert!(matches!(keys.key.open(&fs::read(file).unwrap()), Ok(Opened::Verified(_))));
    v.lock_folder("Private Files").unwrap();
    for alias in ["Private Files.", "Private Files ", "private files", "PRIVAT~1"] {
        let result = v.save_attachment(alias, "late.png", b"x");
        // Volumes with short names disabled can create an unrelated literal PRIVAT~1.
        if let Ok(path) = result {
            assert_eq!(alias, "PRIVAT~1");
            assert_ne!(path.parent().unwrap().canonicalize().unwrap(), canonical);
        }
        assert!(!private.join("late.png").exists());
    }
}

#[test]
fn retired_keys_restore_only_the_pinned_folder_and_it_returns_locked() {
    let (dir, v) = vault();
    let retired = dir.path().join("retired");
    v.create_folder("Private").unwrap();
    let keys = seal(&v, "Private");
    let pin = keys.key.info();
    let saved = clip(&v, "Retire", "Private").unwrap();
    assert!(v.retire_folder("Private", &retired).is_err());
    let deleted = v.remove_clip(&saved.id, None, |_| Ok(())).unwrap();
    assert_eq!(deleted.folder, Some(pin.id()));
    let inbox = root(&v).join("clips/Private/.clipperfeed/inbox");
    fs::create_dir_all(&inbox).unwrap();
    fs::write(inbox.join("waiting.age"), b"x").unwrap();
    assert!(v.retire_folder("Private", &retired).is_err());
    fs::remove_file(inbox.join("waiting.age")).unwrap();
    v.lock_folder("Private").unwrap();
    assert!(v.retire_folder("Private", &retired).is_err());
    open(&v, "Private", &keys);
    assert_eq!(v.retire_folder("Private", &retired).unwrap(), pin.id());
    assert!(matches!(v.restore_clip(&deleted), Err(Error::FolderGone(_))));
    assert!(!root(&v).join("clips/Private").exists());
    assert!(v.revive_folder("Private", Vault::generate(uuid::Uuid::new_v4()).unwrap().info(), &retired).is_err());
    v.revive_folder("Private", pin, &retired).unwrap();
    assert!(matches!(v.restore_clip(&deleted), Err(Error::FolderLocked(_))));
    open(&v, "Private", &keys);
    assert_eq!(v.restore_clip(&deleted).unwrap().id, saved.id);
    assert!(fs::read(saved.path).unwrap() == deleted.bytes);
}

fn check_tree(dir: &Path, folders: &[(&str, &Vault)], vault_key: &Vault, encrypted: bool) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() == ".clipperfeed" { continue; }
        let path = entry.path();
        if path.is_dir() {
            check_tree(&path, folders, vault_key, encrypted);
            continue;
        }
        let bytes = fs::read(&path).unwrap();
        let mut protected = false;
        for &(name, key) in folders {
            let inside = path.components().any(|c| c.as_os_str() == name);
            protected |= inside;
            if inside {
                assert!(matches!(key.open(&bytes), Ok(Opened::Verified(_))), "{path:?}");
            } else {
                assert!(key.open(&bytes).is_err(), "{path:?}");
            }
        }
        if encrypted && !protected {
            assert!(matches!(vault_key.open(&bytes), Ok(Opened::Verified(_))), "{path:?}");
        } else {
            assert!(vault_key.open(&bytes).is_err(), "{path:?}");
        }
        assert_eq!(path.extension().unwrap() == "age", encrypted || protected, "{path:?}");
    }
}

#[test]
fn writers_use_the_destination_key_and_protected_bridge_saves_require_the_inbox() {
    use clipperfeed_core::clip_save::{
        file_inbox_clip, inbox_clip_id, write_clip_for_bridge, BridgeClipSaveInput, BridgeOperationStore,
    };
    for encrypted in [false, true] {
        let (dir, v) = vault();
        let db = dir.path().join("vault.db");
        let key = Arc::new(Vault::generate(v.portable_id().unwrap().parse().unwrap()).unwrap());
        if encrypted {
            fs::write(root(&v).join(".clipperfeed/vault.json"), key.info().json()).unwrap();
            storage::bind(root(&v), &db, Some(key.clone()));
        }
        v.create_folder("Private/Sub").unwrap();
        v.create_folder("Second").unwrap();
        let private = seal(&v, "Private");
        let second = seal(&v, "Second");
        let check = || check_tree(&root(&v).join("clips"), &[("Private", &private.key), ("Second", &second.key)], &key, encrypted);
        let store = BridgeOperationStore::open(&db).unwrap();
        for folder in ["Normal", "Private/Sub"] {
            let mut request: BridgeClipSaveInput = serde_json::from_str(include_str!(
                "../../../packages/contracts/fixtures/bridge-v1/clip-save.valid.json"
            )).unwrap();
            request.request_id = uuid::Uuid::new_v4().to_string();
            request.target_folder = Some(folder.into());
            let direct = write_clip_for_bridge(&v, &store, request.clone()).unwrap();
            let outcome = if folder == "Normal" {
                direct
            } else {
                assert!(!direct.ok);
                assert_eq!(direct.error.unwrap().code, "internal");
                assert!(store.get(&request.request_id).unwrap().is_none());
                let id = inbox_clip_id(&request.request_id);
                let filed = file_inbox_clip(&v, request);
                assert_eq!(filed.outcome.item_id, Some(id));
                assert!(filed.sha256.is_some());
                assert!(store.get(&filed.outcome.request_id).unwrap().is_none());
                filed.outcome
            };
            assert!(outcome.ok);
            let path = Path::new(outcome.file_path.as_ref().unwrap());
            assert_eq!(path.parent().unwrap(), Path::new("clips").join(folder));
            assert!(root(&v).join(path).is_file());
            check();
            let saved = clip(&v, "Picture", folder).unwrap();
            check();
            let name = format!("{}.png", uuid::Uuid::new_v4());
            let picture = v.save_attachment(folder, &name, b"picture").unwrap();
            check();
            let body = format!("![image]({name})");
            let edited = v.edit_clip(&saved.id, &saved.relative_path, &saved.revision, &body, &Default::default()).unwrap();
            check();
            v.rename_saved_clip(&saved.id, folder, "Renamed", &edited.revision).unwrap();
            check();
            let deleted = v.remove_clip(&saved.id, None, |removed| {
                fs::write(dir.path().join("trash"), &removed.bytes)
            }).unwrap();
            assert_eq!(deleted.folder.is_some(), folder != "Normal");
            assert_eq!(private.key.open(&deleted.bytes).is_ok(), folder != "Normal");
            assert_eq!(key.open(&deleted.bytes).is_ok(), encrypted && folder == "Normal");
            check();
            v.restore_clip(&deleted).unwrap();
            check();
            if folder == "Normal" {
                v.move_clip(&saved.id, "Private/Sub").unwrap();
                check();
            }
            v.move_clip(&saved.id, "Second").unwrap();
            assert!(!picture.exists());
            check();
            assert!(matches!(v.move_clip(&saved.id, "Normal"), Err(Error::FolderLeave(_))));
            v.lock_folder("Second").unwrap();
            assert!(v.move_clip_out_if(&saved.id, "Normal", |_| true).is_err());
            open(&v, "Second", &second);
            let moved = v.move_clip_out_if(&saved.id, "Normal", |_| true).unwrap();
            check();
            let path = root(&v).join(moved.relative_path);
            let bytes = storage::decode(&path, &fs::read(&path).unwrap()).unwrap();
            assert!(String::from_utf8(bytes).unwrap().contains(&body));
            let copy = path.with_file_name(if encrypted { format!("{name}.age") } else { name });
            assert!(storage::decode(&copy, &fs::read(&copy).unwrap()).unwrap() == b"picture");
        }
    }
}

#[test]
fn move_picture_failure_keeps_source_and_rolls_back_only_new_copies() {
    let (_dir, v) = vault();
    v.create_folder("Private").unwrap();
    let _keys = seal(&v, "Private");
    let [busy, new, shared] = std::array::from_fn(|_| format!("{}.png", uuid::Uuid::new_v4()));
    let saved = v.write_clip(&WriteClipInput {
        title: "Pictures".into(), subdir: Some("Normal".into()),
        // Links are copied right to left. The last read fails after a shared and a new copy.
        body: format!("![]({busy}) ![]({new}) ![]({new}) ![]({shared})"), ..Default::default()
    }).unwrap();
    let original = fs::read(&saved.path).unwrap();
    let source = v.save_attachment("Normal", &new, b"new").unwrap();
    v.save_attachment("Normal", &shared, b"shared").unwrap();
    let existing = v.save_attachment("Private", &shared, b"shared").unwrap();
    let before = fs::read(&existing).unwrap();
    #[cfg(windows)]
    let held = fs::OpenOptions::new().write(true).open(v.save_attachment("Normal", &busy, b"busy").unwrap()).unwrap();
    assert!(v.move_clip(&saved.id, "Private").is_err());
    assert_eq!(fs::read(&saved.path).unwrap(), original);
    assert_eq!(fs::read(&source).unwrap(), b"new");
    assert_eq!(fs::read(&existing).unwrap(), before);
    assert!(!existing.with_file_name(format!("{new}.age")).exists());
    #[cfg(windows)]
    drop(held);
    #[cfg(not(windows))]
    v.save_attachment("Normal", &busy, b"busy").unwrap();
    v.move_clip(&saved.id, "Private").unwrap();
    assert!(!source.exists());
    assert_eq!(fs::read(&existing).unwrap(), before);
}

#[test]
fn shared_picture_survives_and_a_taken_name_is_never_replaced() {
    let (_dir, v) = vault();
    v.create_folder("Private").unwrap();
    let keys = seal(&v, "Private");
    let name = format!("{}.png", uuid::Uuid::new_v4());
    let source = v.save_attachment("Normal", &name, b"shared").unwrap();
    let taken = v.save_attachment("Private", &name, b"other").unwrap();
    let write = |title: &str| v.write_clip(&WriteClipInput {
        title: title.into(), subdir: Some("Normal".into()),
        body: format!("![]({name})"), ..Default::default()
    }).unwrap();
    let saved = write("First");
    write("Second");
    let moved = v.move_clip(&saved.id, "Private").unwrap();
    assert!(fs::read(source).unwrap() == b"shared");
    assert!(storage::decode(&taken, &fs::read(&taken).unwrap()).unwrap() == b"other");
    let path = root(&v).join(moved.relative_path);
    let bytes = storage::decode(&path, &fs::read(&path).unwrap()).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains(&name));
    let link = text.split_once("![](").unwrap().1.split_once(')').unwrap().0;
    let copy = path.with_file_name(format!("{link}.age"));
    assert!(matches!(keys.key.open(&fs::read(copy).unwrap()), Ok(Opened::Verified(bytes)) if bytes.as_slice() == b"shared"));
}

/// An unlock takes long (the password is stretched, Windows Hello asks). A
/// lock that arrives while it runs wins: the folder must not be open afterwards.
#[test]
fn a_lock_during_a_slow_unlock_leaves_the_folder_closed() {
    let (_dir, vault) = vault();
    fs::create_dir_all(root(&vault).join("clips/Private")).unwrap();
    let keys = seal(&vault, "Private");
    clip(&vault, "Alpha", "Private").unwrap();
    let pin = keys.key.info().clone();
    let recovery = || FolderSecret::RecoveryKey(&keys.recovery);
    let state = || folder_keys::folder_state(root(&vault), "Private");

    // Each lock comes between the start of the unlock and its key.
    let locks: [(&str, &dyn Fn()); 3] = [
        ("the folder is locked", &|| vault.lock_folder("Private").unwrap()),
        ("the vault locks its folders", &|| vault.lock_folders()),
        ("the window closes", &|| storage::lock_folders(root(&vault))),
    ];
    for (what, lock) in locks {
        vault.lock_folder("Private").unwrap();
        let ticket = vault.folder_ticket("Private").unwrap();
        let key = vault.folder_key("Private", Some(&pin), recovery()).unwrap();
        lock();
        assert!(matches!(vault.admit_folder(ticket, key), Err(Error::FolderLocked(_))), "{what}");
        assert_eq!(state(), FolderState::Locked, "{what}");
        assert!(titles(&vault).is_empty(), "{what}");
    }

    // The same with a real second thread: the unlock is held between its two
    // steps until the lock has happened.
    vault.lock_folder("Private").unwrap();
    let (started, go) = (std::sync::mpsc::channel(), std::sync::mpsc::channel::<()>());
    std::thread::scope(|scope| {
        let vault = &vault;
        let pin = &pin;
        let unlock = scope.spawn(move || {
            let ticket = vault.folder_ticket("Private").unwrap();
            let key = vault.folder_key("Private", Some(pin), recovery()).unwrap();
            started.0.send(()).unwrap();
            go.1.recv().unwrap();
            vault.admit_folder(ticket, key)
        });
        started.1.recv().unwrap();
        vault.lock_folder("Private").unwrap();
        go.0.send(()).unwrap();
        assert!(matches!(unlock.join().unwrap(), Err(Error::FolderLocked(_))));
    });
    assert_eq!(state(), FolderState::Locked);

    // A key of another folder is never admitted, and nothing in between opens it.
    let ticket = vault.folder_ticket("Private").unwrap();
    let stranger = Arc::new(Vault::generate(uuid::Uuid::new_v4()).unwrap());
    assert!(vault.admit_folder(ticket, stranger).is_err());
    assert_eq!(state(), FolderState::Locked);
    vault.unlock_folder("Private", Some(&pin), recovery()).unwrap();
    assert_eq!(state(), FolderState::Open);
    assert_eq!(titles(&vault), ["Alpha"]);
    // The key alone, without opening: the folder stays as it is.
    vault.lock_folder("Private").unwrap();
    vault.folder_key("Private", Some(&pin), recovery()).unwrap();
    assert_eq!(state(), FolderState::Locked);
}

#[test]
fn a_new_wrap_replaces_the_old_one_and_the_old_secret_stops_working() {
    let (_dir, vault) = vault();
    fs::create_dir_all(root(&vault).join("clips/Private")).unwrap();
    let keys = seal(&vault, "Private");
    let pin = keys.key.info().clone();
    let (recovery, wrap) = keys.key.wrap_recovery().unwrap();

    // Only the two wraps, only something that looks like one, only for the pinned folder.
    assert!(vault.replace_folder_wrap("Private", &pin, "folder.json", &wrap).is_err());
    assert!(vault.replace_folder_wrap("Private", &pin, "recovery.age", b"not a key file").is_err());
    let stranger = Vault::generate(uuid::Uuid::new_v4()).unwrap();
    assert!(vault.replace_folder_wrap("Private", stranger.info(), "recovery.age", &wrap).is_err());
    assert!(vault.folder_key("Private", Some(&pin), FolderSecret::RecoveryKey(&keys.recovery)).is_ok());

    vault.replace_folder_wrap("Private", &pin, "recovery.age", &wrap).unwrap();
    assert!(matches!(
        vault.folder_key("Private", Some(&pin), FolderSecret::RecoveryKey(&keys.recovery)),
        Err(Error::WrongSecret)
    ));
    vault.lock_folder("Private").unwrap();
    vault.unlock_folder("Private", Some(&pin), FolderSecret::RecoveryKey(&recovery)).unwrap();
    assert_eq!(folder_keys::folder_state(root(&vault), "Private"), FolderState::Open);
}

/// What the app does at its start: it tells the folders it remembers before
/// anything walks the vault. A folder whose key directory vanished while the
/// app was closed then stays closed, also when its sealed clips lie only in
/// folders below it.
#[test]
fn a_remembered_folder_whose_marker_vanished_stays_closed_after_a_restart() {
    let (_dir, vault) = vault();
    clip(&vault, "Gamma", "Tech").unwrap();
    fs::create_dir_all(root(&vault).join("clips/Private/Sub")).unwrap();
    let keys = seal(&vault, "Private");
    clip(&vault, "Deep", "Private/Sub").unwrap();
    let dir = root(&vault).join("clips/Private");

    // "Restart": nothing in memory, the key directory gone.
    storage::forget_folder(&dir);
    fs::remove_dir_all(dir.join(".clipperfeed")).unwrap();
    storage::known_folder(&dir, Some(keys.key.info().id()));

    assert_eq!(folder_keys::folder_state(root(&vault), "Private"), FolderState::Locked);
    assert_eq!(folder_keys::folder_state(root(&vault), "Private/Sub"), FolderState::Locked);
    assert_eq!(titles(&vault), ["Gamma"]);
    assert!(matches!(clip(&vault, "Plain", "Private"), Err(Error::FolderLocked(_))));
    assert!(matches!(clip(&vault, "Plain", "Private/Sub"), Err(Error::FolderLocked(_))));
    assert_eq!(vault.list_folders().unwrap(), ["Private", "Tech"]);
    // Its entry says that it cannot tell who it is.
    let known = storage::folders_under(root(&vault));
    assert_eq!(known.len(), 1);
    assert!(known[0].id.is_none() && !known[0].open);
}
