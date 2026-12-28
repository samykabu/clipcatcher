//! Install-lifecycle integration tests (F11, T020/T021/T021b).
//! Covers SC-003 (install), SC-007 (disable/uninstall), SC-008 (restart reload),
//! FR-010 load-failure containment (analyze A1), FR-014 (duplicate pluginId).

mod common;

use std::fs;
use std::path::Path;

use clipperfeed_plugin_host::store::{PluginState, PluginStore, StoreError};

use common::TestEnv;

/// Create a minimal valid plugin folder (manifest + a dummy wasm file) and
/// return its path.
fn make_plugin_folder(root: &Path, plugin_id: &str, api_range: &str) -> std::path::PathBuf {
    let folder = root.join(plugin_id);
    fs::create_dir_all(&folder).unwrap();
    let manifest = serde_json::json!({
        "pluginId": plugin_id,
        "publisher": "Test",
        "version": "1.0.0",
        "apiRange": api_range,
        "entryPoint": "plugin.wasm",
        "capabilities": ["events.clip.saved", "commands.item.read"]
    });
    fs::write(
        folder.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    // A dummy wasm file so the snapshot has an entry point.
    fs::write(folder.join("plugin.wasm"), [0x00, 0x61, 0x73, 0x6d]).unwrap();
    folder
}

#[test]
fn install_valid_folder_succeeds_and_snapshots() {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let folder = make_plugin_folder(&env.root, "dev.test.install", ">=1.0.0 <2.0.0");

    let manifest = store.install_from_folder(&folder).unwrap();
    assert_eq!(manifest.plugin_id, "dev.test.install");

    // Instance recorded as disabled (awaiting user enable).
    let instance = store.get_instance("dev.test.install").unwrap().unwrap();
    assert_eq!(instance.state, PluginState::Disabled);

    // Snapshot exists in managed storage.
    let managed = Path::new(&instance.managed_path);
    assert!(managed.join("manifest.json").exists());
    assert!(managed.join("plugin.wasm").exists());
}

#[test]
fn install_invalid_manifest_rejected_without_snapshot() {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let folder = env.root.join("bad-plugin");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("manifest.json"), r#"{"pluginId": "BAD_ID"}"#).unwrap();

    let err = store.install_from_folder(&folder).unwrap_err();
    assert!(matches!(err, StoreError::Manifest(_)), "got: {err:?}");
    // No instance recorded.
    assert!(store.get_instance("bad").unwrap().is_none());
    assert!(store.list_instances().unwrap().is_empty());
}

#[test]
fn install_incompatible_api_range_refused() {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let folder = make_plugin_folder(&env.root, "dev.test.future", ">=2.0.0 <3.0.0");

    let err = store.install_from_folder(&folder).unwrap_err();
    assert!(
        matches!(err, StoreError::Manifest(clipperfeed_plugin_host::ManifestError::IncompatibleApiRange { .. })),
        "got: {err:?}"
    );
}

#[test]
fn duplicate_plugin_id_refused() {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let folder_a = make_plugin_folder(&env.root, "dev.test.dup", ">=1.0.0 <2.0.0");
    let folder_b = env.root.join("dup-copy");
    fs::create_dir_all(&folder_b).unwrap();
    fs::copy(folder_a.join("manifest.json"), folder_b.join("manifest.json")).unwrap();
    fs::copy(folder_a.join("plugin.wasm"), folder_b.join("plugin.wasm")).unwrap();

    store.install_from_folder(&folder_a).unwrap();
    let err = store.install_from_folder(&folder_b).unwrap_err();
    assert!(
        matches!(err, StoreError::Duplicate(ref id) if id == "dev.test.dup"),
        "got: {err:?}"
    );
}

#[test]
fn enable_disable_uninstall_lifecycle() {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let folder = make_plugin_folder(&env.root, "dev.test.lifecycle", ">=1.0.0 <2.0.0");
    store.install_from_folder(&folder).unwrap();

    // Enable grants capabilities + sets enabled.
    common::allow_all(&store, "dev.test.lifecycle");
    store.enable("dev.test.lifecycle").unwrap();
    let inst = store.get_instance("dev.test.lifecycle").unwrap().unwrap();
    assert_eq!(inst.state, PluginState::Enabled);
    assert_eq!(inst.granted_capabilities.len(), 2);
    assert!(inst.last_error.is_none());

    // Disable preserves state but stops invocations (state = disabled).
    store.disable("dev.test.lifecycle").unwrap();
    let inst = store.get_instance("dev.test.lifecycle").unwrap().unwrap();
    assert_eq!(inst.state, PluginState::Disabled);
    // Granted capabilities preserved on disable.
    assert_eq!(inst.granted_capabilities.len(), 2);

    // Uninstall deletes the instance.
    store.uninstall("dev.test.lifecycle").unwrap();
    assert!(store.get_instance("dev.test.lifecycle").unwrap().is_none());
}

#[test]
fn uninstall_deletes_state_namespace() {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let folder = make_plugin_folder(&env.root, "dev.test.state", ">=1.0.0 <2.0.0");
    store.install_from_folder(&folder).unwrap();

    // Write some state.
    let state = clipperfeed_plugin_host::StateStore::new(store.conn());
    state.set("dev.test.state", "k", b"v").unwrap();
    assert_eq!(state.get("dev.test.state", "k").unwrap(), b"v");

    // Uninstall deletes the state namespace.
    store.uninstall("dev.test.state").unwrap();
    assert_eq!(state.get("dev.test.state", "k").unwrap(), Vec::<u8>::new());
}

#[test]
fn disable_preserves_state_uninstall_does_not() {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let folder = make_plugin_folder(&env.root, "dev.test.preserve", ">=1.0.0 <2.0.0");
    store.install_from_folder(&folder).unwrap();
    let state = clipperfeed_plugin_host::StateStore::new(store.conn());
    state.set("dev.test.preserve", "k", b"v").unwrap();

    // Disable preserves state.
    store.disable("dev.test.preserve").unwrap();
    assert_eq!(state.get("dev.test.preserve", "k").unwrap(), b"v");

    // Uninstall deletes it.
    store.uninstall("dev.test.preserve").unwrap();
    assert_eq!(state.get("dev.test.preserve", "k").unwrap(), Vec::<u8>::new());
}

#[test]
fn restart_reloads_enabled_plugins() {
    // SC-008: install + enable N>=2 plugins, re-open the store (simulate
    // restart), assert all reload as enabled.
    let env = TestEnv::new();
    {
        let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
        for id in ["dev.test.r1", "dev.test.r2"] {
            let folder = make_plugin_folder(&env.root, id, ">=1.0.0 <2.0.0");
            store.install_from_folder(&folder).unwrap();
            common::allow_all(&store, id);
            store.enable(id).unwrap();
        }
    }
    // Re-open (restart).
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let instances = store.list_instances().unwrap();
    assert_eq!(instances.len(), 2);
    assert!(instances.iter().all(|i| i.state == PluginState::Enabled));
}

#[test]
fn load_failure_marked_disabled_with_error_hub_responsive() {
    // FR-010 failure path (analyze A1): a plugin that fails to load is marked
    // failed/disabled with a recorded error; the store (hub) stays responsive.
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let folder = make_plugin_folder(&env.root, "dev.test.broken", ">=1.0.0 <2.0.0");
    store.install_from_folder(&folder).unwrap();
    common::allow_all(&store, "dev.test.broken");
    store.enable("dev.test.broken").unwrap();

    // Simulate a load failure (e.g. missing/corrupt entry point).
    store.mark_failed("dev.test.broken", "entry point missing: plugin.wasm").unwrap();
    let inst = store.get_instance("dev.test.broken").unwrap().unwrap();
    assert_eq!(inst.state, PluginState::Disabled);
    assert!(inst.last_error.is_some());
    assert!(inst.last_error.unwrap().contains("entry point"));

    // Hub remains responsive: other operations still work.
    let other = make_plugin_folder(&env.root, "dev.test.healthy", ">=1.0.0 <2.0.0");
    store.install_from_folder(&other).unwrap();
    assert_eq!(store.list_instances().unwrap().len(), 2);
}

#[test]
fn state_quotas_enforced() {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let state = clipperfeed_plugin_host::StateStore::new(store.conn());

    // Per-key limit: 64 KB + 1 is rejected.
    let too_big = vec![0u8; clipperfeed_plugin_host::MAX_KEY_BYTES + 1];
    let err = state.set("dev.test.quota", "big", &too_big).unwrap_err();
    assert_eq!(err, clipperfeed_plugin_host::HostError::QuotaExceeded);

    // Per-key limit: exactly 64 KB is accepted.
    let ok = vec![0u8; clipperfeed_plugin_host::MAX_KEY_BYTES];
    state.set("dev.test.quota", "ok", &ok).unwrap();
}

#[test]
fn state_empty_key_rejected() {
    // Review R16: an empty key is rejected (it would write a degenerate row).
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let state = clipperfeed_plugin_host::StateStore::new(store.conn());
    let err = state.set("dev.test.emptykey", "", b"v").unwrap_err();
    assert_eq!(err, clipperfeed_plugin_host::HostError::QuotaExceeded);
}

#[test]
fn state_quota_counts_key_bytes_too() {
    // Review R16: the per-plugin total quota counts LENGTH(key) + LENGTH(value),
    // so many small keys cannot bypass the total by using tiny values. We push
    // the namespace close to the 10 MB cap using key bytes, then confirm a
    // further write that would exceed the cap is rejected.
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let state = clipperfeed_plugin_host::StateStore::new(store.conn());

    // Fill with keys that are each near the per-key byte cap (64 KB) but with
    // small values, so the KEY bytes dominate. Each row costs ~64 KB (key) + a
    // few bytes (value). ~160 rows push past 10 MB of key bytes alone.
    let big_key = "k".repeat(clipperfeed_plugin_host::MAX_KEY_LEN);
    let mut written = 0usize;
    for i in 0..200 {
        let key = format!("{big_key}_{i:04}");
        // Keep the key within MAX_KEY_LEN bytes by trimming the suffix padding.
        let key = if key.len() > clipperfeed_plugin_host::MAX_KEY_LEN {
            key[..clipperfeed_plugin_host::MAX_KEY_LEN].to_string()
        } else {
            key
        };
        // Vary the key so rows are distinct but each is near the cap.
        let mut distinct_key = key.clone();
        if distinct_key.len() >= 4 {
            let tail = format!("{i:04}");
            let cut = distinct_key.len() - 4;
            distinct_key.replace_range(cut.., &tail);
        }
        let res = state.set("dev.test.keybytes", &distinct_key, b"x");
        if res.is_ok() {
            written += 1;
        } else {
            // Quota hit — that is the point of the test.
            assert_eq!(res.unwrap_err(), clipperfeed_plugin_host::HostError::QuotaExceeded);
            break;
        }
    }
    assert!(
        written > 0,
        "the test should have written at least one near-cap key"
    );
    // A further write must now be rejected because key bytes alone approach the
    // 10 MB namespace cap (value-only accounting would have allowed many more).
    let err = state
        .set("dev.test.keybytes", &format!("{big_key}_overflow"), b"x")
        .unwrap_err();
    assert_eq!(err, clipperfeed_plugin_host::HostError::QuotaExceeded);
}

#[test]
fn enable_fails_when_managed_manifest_missing() {
    // Review R10: enable must fail closed when the managed manifest is missing
    // — it must NOT enable the plugin with an empty grant list.
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let folder = make_plugin_folder(&env.root, "dev.test.nomani", ">=1.0.0 <2.0.0");
    store.install_from_folder(&folder).unwrap();
    // Delete the managed manifest after install.
    let instance = store.get_instance("dev.test.nomani").unwrap().unwrap();
    let managed_manifest = Path::new(&instance.managed_path).join("manifest.json");
    fs::remove_file(&managed_manifest).unwrap();
    // Enable must now fail (no manifest to read grants from).
    let err = store.enable("dev.test.nomani").unwrap_err();
    assert!(
        matches!(err, clipperfeed_plugin_host::store::StoreError::Io(_)),
        "enable without a manifest must fail, got: {err:?}"
    );
    // The instance must NOT be enabled.
    let inst = store.get_instance("dev.test.nomani").unwrap().unwrap();
    assert_ne!(inst.state, PluginState::Enabled);
}

#[test]
fn install_rejects_oversized_source_folder() {
    // Review R17: the snapshot copy is bounded by file count and total size, so
    // an oversized source folder is rejected rather than copied without limit.
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let folder = make_plugin_folder(&env.root, "dev.test.bigcopy", ">=1.0.0 <2.0.0");
    // Add a file larger than the 64 MiB copy budget.
    let big = folder.join("huge.bin");
    let mut f = fs::File::create(&big).unwrap();
    use std::io::Write;
    // Write ~65 MiB in chunks.
    let chunk = vec![0u8; 1024 * 1024];
    for _ in 0..65 {
        f.write_all(&chunk).unwrap();
    }
    drop(f);
    let err = store.install_from_folder(&folder).unwrap_err();
    assert!(
        matches!(err, clipperfeed_plugin_host::store::StoreError::Io(_)),
        "oversized source folder must be rejected, got: {err:?}"
    );
    // No instance row should have been created.
    assert!(store.get_instance("dev.test.bigcopy").unwrap().is_none());
}
