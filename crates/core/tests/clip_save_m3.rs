use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use clipperfeed_core::clip_save::{
    list_destinations, undo_clip_at, undo_clip_for_bridge, write_clip_for_bridge, BridgeClipSaveInput,
    BridgeOperationStore, ClipUndo, UNDO_WINDOW,
};
use clipperfeed_core::{AppConfig, Frontmatter, SubscriptionService, VaultService};
use rusqlite::Connection;
use serde_json::{json, Value};

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    config: PathBuf,
    db: PathBuf,
    vault: VaultService,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vault");
        let config = dir.path().join("config.json");
        let db = dir.path().join("clipperfeed.db");
        let mut vault = VaultService::new(Some(&config)).unwrap();
        vault.choose_vault(&root, Some(&config)).unwrap();
        SubscriptionService::open(&db).unwrap();
        Self {
            _dir: dir,
            root,
            config,
            db,
            vault,
        }
    }

    fn store(&self) -> BridgeOperationStore {
        BridgeOperationStore::open(&self.db).unwrap()
    }
}

fn request(request_id: &str) -> BridgeClipSaveInput {
    let mut input: BridgeClipSaveInput = serde_json::from_str(include_str!(
        "../../../packages/contracts/fixtures/bridge-v1/clip-save.valid.json"
    ))
    .unwrap();
    input.request_id = request_id.into();
    input
}

#[test]
fn maps_target_folder_and_omission_under_clips() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let mut nested = request("nested");
    nested.target_folder = Some("Reading List/AI".into());
    let result = write_clip_for_bridge(&fixture.vault, &store, nested).unwrap();
    let path = result.file_path.unwrap();
    assert!(path.starts_with("clips/Reading List/AI/"));
    assert!(fixture.root.join(path).is_file());

    let mut root = request("root");
    root.target_folder = None;
    let result = write_clip_for_bridge(&fixture.vault, &store, root).unwrap();
    let path = fixture.root.join(result.file_path.unwrap());
    assert_eq!(path.parent().unwrap(), fixture.root.join("clips"));
    assert!(path.is_file());

    let mut outside = request("outside");
    outside.target_folder = Some("../escape".into());
    let result = write_clip_for_bridge(&fixture.vault, &store, outside).unwrap();
    assert_eq!(result.error.unwrap().code, "invalid_request");
    assert!(!fixture.root.join("escape").exists());
}

#[test]
fn preserves_timestamp_spelling_and_emits_empty_frontmatter_fields() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let mut input = request("offset");
    input.captured_at = "2026-12-11T00:30:00.000+03:00".into();
    input.category = None;
    input.feed_source = None;
    let result = write_clip_for_bridge(&fixture.vault, &store, input.clone()).unwrap();
    let path = result.file_path.unwrap();
    let captured = chrono::DateTime::parse_from_rfc3339(&input.captured_at).unwrap();
    let day = captured.with_timezone(&chrono::Local).format("%Y-%m-%d");
    assert!(path.starts_with(&format!("clips/AI/{day}-")), "{path}");
    let (fm, body) = Frontmatter::parse_file(&fixture.root.join(path)).unwrap();
    assert_eq!(fm.date, input.captured_at);
    assert_eq!(fm.category.as_deref(), Some(""));
    assert_eq!(fm.feed_source.as_deref(), Some(""));
    assert_eq!(fm.title, input.title);
    assert_eq!(fm.url, input.url);
    assert_eq!(fm.tags, input.tags);
    assert_eq!(body.trim(), input.markdown);
}

#[test]
fn rejects_naive_capture_time_and_replays_the_failure() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let mut input = request("naive");
    input.captured_at = "2026-12-11T14:30:00".into();
    let result = write_clip_for_bridge(&fixture.vault, &store, input).unwrap();
    assert!(!result.ok);
    assert_eq!(result.error.as_ref().unwrap().code, "invalid_request");
    assert_eq!(
        result,
        write_clip_for_bridge(&fixture.vault, &store, request("naive")).unwrap()
    );
    assert!(fixture.vault.scan().unwrap().items.is_empty());
}

#[test]
fn replays_the_durable_result_after_reopening_the_shared_db() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let first = write_clip_for_bridge(&fixture.vault, &store, request("replay")).unwrap();
    let stored = store.get("replay").unwrap().unwrap().result_json.unwrap();
    assert_eq!(stored, serde_json::to_string(&first).unwrap());
    drop(store);

    let db = Connection::open(&fixture.db).unwrap();
    let mode: String = db
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    db.query_row("SELECT COUNT(*) FROM subscriptions", [], |row| {
        row.get::<_, u32>(0)
    })
    .unwrap();
    let store = fixture.store();
    let mut retry = request("replay");
    retry.title = "Changed on retry".into();
    retry.target_folder = Some("Another Folder".into());
    let second = write_clip_for_bridge(&fixture.vault, &store, retry).unwrap();
    assert_eq!(serde_json::to_string(&second).unwrap(), stored);
    assert_eq!(fixture.vault.scan().unwrap().items.len(), 1);
    assert!(!fixture.root.join("clips/Another Folder").exists());
}

#[test]
fn resumes_an_admitted_request_with_an_interrupted_staging_write() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let mut original = request("pending");
    original.target_folder = None;
    let vault_id = AppConfig::load_from(&fixture.config)
        .unwrap()
        .vault_root_identity
        .unwrap();
    let mut admitted = serde_json::to_value(&original).unwrap();
    admitted["vaultId"] = json!(vault_id);
    let receipt = store
        .admit("pending", "clip.save", &admitted.to_string())
        .unwrap();
    assert!(receipt.result_json.is_none());
    fs::write(
        fixture.root.join(
            "clips/clipperfeed-new-bridge-clip.tmp.stage-00000000-0000-4000-8000-000000000000",
        ),
        "partial bytes",
    )
    .unwrap();
    drop(store);

    let vault = VaultService::new(Some(&fixture.config)).unwrap();
    let store = fixture.store();
    let result = write_clip_for_bridge(&vault, &store, request("pending")).unwrap();
    assert!(result.ok, "{result:?}");
    let report = vault.scan().unwrap();
    assert_eq!(report.items.len(), 1);
    assert_eq!(result.file_path.unwrap(), report.items[0].relative_path);
    assert_eq!(
        report.items[0].path.parent().unwrap(),
        fixture.root.join("clips").canonicalize().unwrap()
    );
}

#[test]
fn reconciles_publication_before_the_result_commit_without_rewriting() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let db = Connection::open(&fixture.db).unwrap();
    db.execute_batch(
        "CREATE TRIGGER interrupt_receipt BEFORE UPDATE OF result_json ON bridge_operations
         BEGIN SELECT RAISE(ABORT, 'simulated interruption'); END;",
    )
    .unwrap();
    assert!(write_clip_for_bridge(&fixture.vault, &store, request("published")).is_err());
    assert!(store
        .get("published")
        .unwrap()
        .unwrap()
        .result_json
        .is_none());
    drop(store);
    db.execute_batch("DROP TRIGGER interrupt_receipt;").unwrap();
    drop(db);

    let published = fixture.vault.scan().unwrap().items.pop().unwrap();
    let mut edited = fs::read_to_string(&published.path).unwrap();
    edited.push_str("External edit after publication\n");
    fs::write(&published.path, &edited).unwrap();
    let store = fixture.store();
    let result = write_clip_for_bridge(&fixture.vault, &store, request("published")).unwrap();
    assert_eq!(result.item_id.as_deref(), Some(published.id.as_str()));
    assert_eq!(
        result.file_path.as_deref(),
        Some(published.relative_path.as_str())
    );
    assert_eq!(fs::read_to_string(&published.path).unwrap(), edited);
    assert_eq!(fixture.vault.scan().unwrap().items.len(), 1);
}

#[test]
fn emits_clip_saved_once_with_logical_identity() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let observed = Arc::clone(&events);
    store.set_clip_saved_handler(move |event| {
        observed
            .lock()
            .unwrap()
            .push(serde_json::to_value(event).unwrap())
    });
    let input = request("event");
    let result = write_clip_for_bridge(&fixture.vault, &store, input.clone()).unwrap();
    write_clip_for_bridge(&fixture.vault, &store, input).unwrap();

    let events = events.lock().unwrap();
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event["type"], "clip.saved");
    assert_eq!(event["payload"]["itemId"], json!(result.item_id));
    assert_ne!(event["payload"]["itemId"], json!(result.file_path));
    assert!(event["payload"].get("filePath").is_none());
    assert_eq!(event["payload"]["captureMode"], "article");
    let config = AppConfig::load_from(&fixture.config).unwrap();
    assert_eq!(
        event["payload"]["vaultId"],
        json!(config.vault_root_identity)
    );
}

#[test]
fn lists_root_then_nested_destinations_breadth_first() {
    let fixture = Fixture::new();
    assert_eq!(list_destinations(&fixture.vault).unwrap(), [""]);
    for folder in ["Zulu", "AI/Nested", "Reading List", ".hidden", "clips"] {
        fs::create_dir_all(fixture.root.join("clips").join(folder)).unwrap();
    }
    fs::write(fixture.root.join("clips/ordinary-file"), "not a folder").unwrap();
    assert_eq!(
        list_destinations(&fixture.vault).unwrap(),
        ["", "AI", "Reading List", "Zulu", "AI/Nested"]
    );
}

/// Undo with a plain delete, so tests never touch the user's recycle bin.
fn undo(fixture: &Fixture, store: &BridgeOperationStore, op_id: &str) -> ClipUndo {
    undo_clip_for_bridge(&fixture.vault, store, op_id, |path| {
        fs::remove_file(path)
    })
    .unwrap()
}

/// Undo that fails the test if it gets as far as removing anything.
fn undo_keeps(fixture: &Fixture, store: &BridgeOperationStore, op_id: &str) -> ClipUndo {
    undo_clip_for_bridge(&fixture.vault, store, op_id, |path| {
        panic!("removed {}", path.display())
    })
    .unwrap()
}

fn saved(fixture: &Fixture, store: &BridgeOperationStore, op_id: &str) -> PathBuf {
    let result = write_clip_for_bridge(&fixture.vault, store, request(op_id)).unwrap();
    fixture.root.join(result.file_path.unwrap())
}

#[test]
fn undo_retries_a_transient_sharing_violation_at_delete() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let path = saved(&fixture, &store, "held");
    let mut attempts = 0;
    let result = undo_clip_for_bridge(&fixture.vault, &store, "held", |path| {
        attempts += 1;
        if attempts == 1 {
            return Err(std::io::Error::from_raw_os_error(32));
        }
        fs::remove_file(path)
    }).unwrap();
    assert_eq!(result, ClipUndo::Removed);
    assert!(!path.exists());
}

#[test]
fn undo_does_not_retry_on_a_replacement() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let path = saved(&fixture, &store, "replaced");
    let result = undo_clip_for_bridge(&fixture.vault, &store, "replaced", |path| {
        fs::rename(path, path.with_extension("old"))?;
        fs::write(path, b"replacement")?;
        Err(std::io::Error::from_raw_os_error(32))
    }).unwrap();
    assert_eq!(result, ClipUndo::Changed);
    assert_eq!(fs::read(path).unwrap(), b"replacement");
}

#[test]
fn undo_removes_only_the_clip_of_that_operation() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let kept = saved(&fixture, &store, "kept");
    let undone = saved(&fixture, &store, "undone");
    assert_ne!(kept, undone);
    assert_eq!(undo(&fixture, &store, "undone"), ClipUndo::Removed);
    assert!(kept.is_file());
    assert!(!undone.exists());
    assert_eq!(undo_keeps(&fixture, &store, "undone"), ClipUndo::Missing);
}

#[test]
fn undo_keeps_a_file_that_changed_by_even_one_byte() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let longer = saved(&fixture, &store, "longer");
    fs::write(&longer, fs::read_to_string(&longer).unwrap() + "\nMy note").unwrap();
    assert_eq!(undo_keeps(&fixture, &store, "longer"), ClipUndo::Changed);

    let same_length = saved(&fixture, &store, "same-length");
    let mut bytes = fs::read(&same_length).unwrap();
    let last = bytes.len() - 2;
    bytes[last] = if bytes[last] == b'x' { b'y' } else { b'x' };
    fs::write(&same_length, &bytes).unwrap();
    assert_eq!(undo_keeps(&fixture, &store, "same-length"), ClipUndo::Changed);
    assert_eq!(fs::read(&same_length).unwrap(), bytes);
}

#[test]
fn undo_refuses_operations_that_are_not_a_successful_save() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let mut failed = request("failed");
    failed.target_folder = Some("../escape".into());
    write_clip_for_bridge(&fixture.vault, &store, failed).unwrap();
    store.admit("pending", "clip.save", "{}").unwrap();
    store.admit("feed", "feed.subscribe", "{}").unwrap();
    store.complete("feed", "feed.subscribe", "{}").unwrap();
    for op_id in ["failed", "pending", "feed", "never-seen", "../../x", ""] {
        assert_eq!(undo_keeps(&fixture, &store, op_id), ClipUndo::Unknown, "{op_id}");
    }
}

#[test]
fn undo_expires_and_refuses_another_vault() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let path = saved(&fixture, &store, "old");
    for now in [
        chrono::Utc::now() + UNDO_WINDOW + chrono::TimeDelta::minutes(1),
        chrono::Utc::now() - chrono::TimeDelta::minutes(1),
    ] {
        let state = undo_clip_at(&fixture.vault, &store, "old", now, |_| panic!()).unwrap();
        assert_eq!(state, ClipUndo::Expired);
    }
    let other = Fixture::new();
    assert_eq!(undo_keeps(&other, &store, "old"), ClipUndo::Unknown);
    assert!(path.is_file());
}

#[test]
fn undo_ignores_a_forged_path_in_the_receipt() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let path = saved(&fixture, &store, "forged");
    let text = fs::read(&path).unwrap();
    let outside = fixture.root.join("outside.md");
    fs::write(&outside, &text).unwrap();
    let db = Connection::open(&fixture.db).unwrap();
    for forged in ["outside.md", "clips/../outside.md", "../x.md", "C:/x.md", "clips/x.txt", "clips"] {
        db.execute(
            "UPDATE bridge_operations SET result_json = json_set(result_json, '$.filePath', ?1)",
            [forged],
        )
        .unwrap();
        let result = undo_clip_for_bridge(
            &fixture.vault, &store, "forged", |path| panic!("{}", path.display()),
        );
        assert!(result.is_err(), "{forged}");
    }
    assert!(outside.is_file() && path.is_file());
}

#[cfg(windows)]
#[test]
fn undo_never_reaches_through_a_link() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let path = saved(&fixture, &store, "linked");
    // cmd reads a forward slash as an option, so rebuild the path with backslashes.
    let folder: PathBuf = path.parent().unwrap().components().collect();
    let elsewhere = fixture.root.parent().unwrap().join("elsewhere");
    fs::rename(&folder, &elsewhere).unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&folder)
        .arg(&elsewhere)
        .output()
        .unwrap();
    assert!(made.status.success());
    let result = undo_clip_for_bridge(
        &fixture.vault, &store, "linked", |path| panic!("{}", path.display()),
    );
    assert!(result.is_err());
    assert!(elsewhere.join(path.file_name().unwrap()).is_file());
}

/// Puts one small file in the real recycle bin, so it runs only on request.
#[cfg(windows)]
#[test]
#[ignore]
fn recycle_bin_takes_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ClipCatcher recycle test قراءة.md");
    fs::write(&path, "test").unwrap();
    clipperfeed_core::clip_save::move_to_recycle_bin(&path).unwrap();
    assert!(!path.exists());
    assert!(clipperfeed_core::clip_save::move_to_recycle_bin(&path).is_err());
}

#[test]
fn completed_receipt_marker_scan() {
    let fixture = Fixture::new();
    let mut input = request("marker");
    input.markdown = "CF-private-marker-98372".into();
    let store = fixture.store();
    assert!(write_clip_for_bridge(&fixture.vault, &store, input).unwrap().ok);
    let status = std::process::Command::new("python")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/leak_scan.py"))
        .arg("CF-private-marker-98372").arg(&fixture.db).arg(fixture.db.with_extension("db-wal")).status().unwrap();
    assert!(status.success());
}

#[test]
fn portable_identity_and_selective_stage_cleanup() {
    let fixture = Fixture::new();
    let id = fixture.vault.portable_id().unwrap();
    let reopened = VaultService::new(Some(&fixture.config)).unwrap();
    assert_eq!(reopened.portable_id().unwrap(), id);
    let stage = fixture.root.join(format!("clips/clipperfeed-new-bridge-clip.tmp.stage-{id}"));
    let edit = fixture.root.join(format!("clips/clipperfeed-note.md.stage-{id}"));
    fs::write(&stage, "abandoned").unwrap();
    fs::write(&edit, "recover").unwrap();
    reopened.tidy_bridge_stages().unwrap();
    assert!(!stage.exists());
    assert!(edit.exists());
    fs::write(fixture.root.join(".clipperfeed/vault.json"), "{}").unwrap();
    assert!(reopened.portable_id().is_err());
}

#[test]
fn upgrade_compacts_legacy_receipts_and_preserves_undo() {
    let fixture = Fixture::new();
    let input = request("legacy");
    let store = fixture.store();
    assert!(write_clip_for_bridge(&fixture.vault, &store, input.clone()).unwrap().ok);
    let mut raw = serde_json::to_value(input).unwrap();
    raw["vaultId"] = json!(fixture.vault.read_vault_id().unwrap());
    let db = Connection::open(&fixture.db).unwrap();
    db.execute("UPDATE bridge_operations SET request_json=?1", [raw.to_string()]).unwrap();
    db.execute("INSERT INTO bridge_operations VALUES ('rss','rss.clip.save',?1,'{}','')",
        [json!({"vault_scope":"a","request":{},"clip":{"markdown":"marker"}}).to_string()]).unwrap();
    drop(db);
    drop(store);
    let reopened = fixture.store();
    for id in ["legacy","rss"] {
        let proof = reopened.get(id).unwrap().unwrap().request_json;
        assert!(!proof.contains("markdown"));
        assert!(proof.contains("sha256"));
    }
    assert_eq!(undo_clip_for_bridge(&fixture.vault,&reopened,"legacy",|path|fs::remove_file(path)).unwrap(),ClipUndo::Removed);
}
