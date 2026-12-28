//! Shared-vault behaviour across Chrome and Edge (RS-9 / F21, T019).
//!
//! Chrome and Edge share one vault directory, one native host, and one
//! bridge operation ledger (the same DB the hub opens). A clip save
//! replayed from either browser under the same request id is resumed from
//! the durable ledger, not stored twice — the dedup is keyed on the request
//! id (the bridge- identity derived from it), independent of which browser
//! carried the request. These tests pin that invariant at the hub boundary:
//! a second `write_clip_for_bridge` with the same request id returns the
//! recorded outcome and writes no second file.

use std::fs;
use std::path::PathBuf;

use clipperfeed_core::clip_save::{
    write_clip_for_bridge, BridgeClipSaveInput, BridgeOperationStore,
};
use clipperfeed_core::{SubscriptionService, VaultService};
use serde_json::{json, Value};

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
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
        Self { _dir: dir, root, db, vault }
    }

    fn store(&self) -> BridgeOperationStore {
        BridgeOperationStore::open(&self.db).unwrap()
    }

    fn clip_files(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            if let Ok(entries) = fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                    } else if path.extension().is_some_and(|e| e == "md") {
                        found.push(path);
                    }
                }
            }
        }
        found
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
fn replaying_the_same_request_from_the_other_browser_resumes() {
    let fixture = Fixture::new();
    let store = fixture.store();

    // Saved from Chrome under request id R.
    let first = write_clip_for_bridge(&fixture.vault, &store, request("shared-req-1")).unwrap();
    assert!(first.ok, "first save succeeds: {first:?}");
    let first_path = first.file_path.clone().expect("first save wrote a file");
    let first_item = first.item_id.clone().expect("first save returned an item id");

    // The identical request replayed (Edge, after a browser switch) returns
    // the recorded outcome — same file, same item id — and writes nothing.
    let second = write_clip_for_bridge(&fixture.vault, &store, request("shared-req-1")).unwrap();
    assert!(second.ok);
    assert_eq!(second.file_path.as_deref(), Some(first_path.as_str()), "replay returns the original file path");
    assert_eq!(second.item_id.as_deref(), Some(first_item.as_str()), "replay returns the original item id");

    let files = fixture.clip_files();
    assert_eq!(files.len(), 1, "exactly one clip file in the shared vault");
}

#[test]
fn distinct_requests_from_either_browser_write_distinct_clips() {
    let fixture = Fixture::new();
    let store = fixture.store();

    let a = write_clip_for_bridge(&fixture.vault, &store, request("edge-req-1")).unwrap();
    let mut b_input = request("chrome-req-1");
    b_input.title = "A different article".into();
    let b = write_clip_for_bridge(&fixture.vault, &store, b_input).unwrap();

    assert!(a.ok && b.ok);
    assert_ne!(a.item_id, b.item_id, "distinct request ids give distinct items");
    assert_ne!(a.file_path, b.file_path);
    assert_eq!(fixture.clip_files().len(), 2);
}

#[test]
fn a_replayed_save_is_still_ok_when_the_ledger_row_is_completed() {
    // The ledger completes the operation; a later replay must not fail with
    // duplicate_request or rewrite the file.
    let fixture = Fixture::new();
    let store = fixture.store();

    let first = write_clip_for_bridge(&fixture.vault, &store, request("shared-req-2")).unwrap();
    assert!(first.ok);
    for _ in 0..3 {
        let replay = write_clip_for_bridge(&fixture.vault, &store, request("shared-req-2")).unwrap();
        assert!(replay.ok);
        assert_eq!(replay.file_path, first.file_path);
    }
    assert_eq!(fixture.clip_files().len(), 1);

    // The outcome serialises as a valid clip.result envelope.
    let value: Value = serde_json::to_value(&first).unwrap();
    assert_eq!(value["type"], "clip.result");
    assert_eq!(value["ok"], true);
    let _ = json!({});
}
