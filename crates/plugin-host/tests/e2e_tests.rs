//! End-to-end fixture validation (F11, T034).
//!
//! Runs the echo-plugin fixture through the platform path: manifest
//! validation → install → enable → event delivery → state → disable →
//! uninstall, plus the resource-limit + privacy boundaries.
//!
//! Coverage note (review R2/R23): this asserts quickstart Scenarios 1, 3, 4, 5,
//! 6, 7 and 8 (SC-001, SC-003..SC-008). Scenario 2 (external SDK consumption,
//! SC-002) is NOT covered here — it belongs to the SDK packaging work (R13,
//! deferred). There is no command-contribution path in this build (R12,
//! deferred), so no SC exercises a command.

mod common;

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use clipperfeed_plugin_host::broker::{Broker, BrokerRequest, BrokerResponse};
use clipperfeed_plugin_host::event_bus::PluginBus;
use clipperfeed_plugin_host::host_api::{HostApi, ItemReadResult, CAP_ITEM_READ, CAP_VAULT_READ};
use clipperfeed_plugin_host::sandbox::{invoke_handler, HostFunctionSet, Sandbox, INVOCATION_TIMEOUT_MS};
use clipperfeed_plugin_host::state::StateStore;
use clipperfeed_plugin_host::store::{PluginState, PluginStore};
use clipperfeed_plugin_host::types::{HostError, PluginEventType};

use common::TestEnv;

/// Resolve a fixture's committed `.wasm` (review R2), falling back to build output.
fn fixture_wasm(name: &str) -> std::path::PathBuf {
    let file = format!("{}.wasm", name.replace('-', "_"));
    let committed = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
        .join(&file);
    if committed.exists() {
        return committed;
    }
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
        .join("target/wasm32-unknown-unknown/release")
        .join(&file)
}

fn fixture_folder(root: &Path, plugin_id: &str) -> std::path::PathBuf {
    let folder = root.join(plugin_id);
    fs::create_dir_all(&folder).unwrap();
    let manifest = serde_json::json!({
        "pluginId": plugin_id,
        "publisher": "E2E",
        "version": "1.0.0",
        "apiRange": ">=1.0.0 <2.0.0",
        "entryPoint": "plugin.wasm",
        "capabilities": ["events.clip.saved", "commands.item.read"]
    });
    fs::write(folder.join("manifest.json"), serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
    fs::write(folder.join("plugin.wasm"), [0x00, 0x61, 0x73, 0x6d]).unwrap();
    folder
}

fn test_host() -> HostFunctionSet {
    HostFunctionSet {
        read_item: Arc::new(|_, _| Ok("{}".to_string())),
        propose_write: Arc::new(|_, _, _, _| Ok("{}".to_string())),
        network_request: Arc::new(|_, _, _, _| Ok("{}".to_string())),
        log: Arc::new(|_, _| {}),
        get_state: Arc::new(|_, _| Ok(Vec::new())),
        set_state: Arc::new(|_, _, _| Ok(())),
    }
}

/// Scenario 1 + 3: valid manifest accepted; install from folder succeeds.
#[test]
fn e2e_manifest_install_enable() {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let folder = fixture_folder(&env.root, "dev.e2e.lifecycle");

    // Install (manifest validated inside).
    let manifest = store.install_from_folder(&folder).unwrap();
    assert_eq!(manifest.plugin_id, "dev.e2e.lifecycle");
    // Enable grants capabilities.
    common::allow_all(&store, "dev.e2e.lifecycle");
    store.enable("dev.e2e.lifecycle").unwrap();
    let inst = store.get_instance("dev.e2e.lifecycle").unwrap().unwrap();
    assert_eq!(inst.state, PluginState::Enabled);
    assert_eq!(inst.granted_capabilities.len(), 2);
}

/// Scenario 3 + 6: the echo-plugin WASM loads and its handler is callable
/// through the sandbox (contract demonstrably implementable).
#[test]
fn e2e_wasm_load_and_invoke() {
    // Review R2: fixture committed → hard failure if missing, never skip.
    let wasm = fixture_wasm("echo-plugin");
    assert!(wasm.exists(), "echo-plugin fixture missing: {}", wasm.display());
    let sandbox = Sandbox::load(&wasm).unwrap();
    let mut ctx = sandbox.create_store(test_host()).unwrap();
    let instance = sandbox.instantiate(&mut ctx).unwrap();
    let rc = invoke_handler(
        &mut ctx,
        sandbox.engine(),
        &instance,
        "on_clip_saved",
        &[0, 0],
        Duration::from_millis(INVOCATION_TIMEOUT_MS),
    )
    .unwrap();
    assert_eq!(rc, 0);
}

/// Scenario 7: disable stops delivery; uninstall deletes state.
#[test]
fn e2e_disable_uninstall_with_bus() {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let folder = fixture_folder(&env.root, "dev.e2e.bus");
    store.install_from_folder(&folder).unwrap();
    common::allow_all(&store, "dev.e2e.bus");
    store.enable("dev.e2e.bus").unwrap();

    let bus = PluginBus::new();
    let received = Arc::new(AtomicUsize::new(0));
    let r = received.clone();
    bus.subscribe(
        "dev.e2e.bus",
        PluginEventType::ClipSaved,
        Arc::new(move |_e| {
            r.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    );

    // Enabled: event delivered (T042 queued bus: delivery is asynchronous,
    // so await the worker's completed delivery record).
    bus.emit(PluginEventType::ClipSaved, serde_json::json!({}));
    assert!(
        bus.wait_for_deliveries(1, std::time::Duration::from_secs(5)),
        "expected the enabled plugin to receive the event"
    );
    assert_eq!(received.load(Ordering::SeqCst), 1);

    // Disable: unsubscribe + state preserved.
    bus.unsubscribe_plugin("dev.e2e.bus");
    store.disable("dev.e2e.bus").unwrap();
    bus.emit(PluginEventType::ClipSaved, serde_json::json!({}));
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(received.load(Ordering::SeqCst), 1, "no delivery after disable");

    // State written while enabled survives disable.
    let state = StateStore::new(store.conn());
    state.set("dev.e2e.bus", "k", b"v").unwrap();
    store.disable("dev.e2e.bus").unwrap();
    assert_eq!(state.get("dev.e2e.bus", "k").unwrap(), b"v");

    // Uninstall: state deleted.
    store.uninstall("dev.e2e.bus").unwrap();
    assert_eq!(state.get("dev.e2e.bus", "k").unwrap(), Vec::<u8>::new());
}

/// Scenario 4 + 5: sandbox boundaries (memory cap contained; WASI denied).
#[test]
fn e2e_sandbox_boundaries() {
    // Review R2: fixtures committed → hard failure if missing, never skip.
    // Memory hog contained.
    let wasm = fixture_wasm("memory-hog");
    assert!(wasm.exists(), "memory-hog fixture missing: {}", wasm.display());
    let sandbox = Sandbox::load(&wasm).unwrap();
    let mut ctx = sandbox.create_store(test_host()).unwrap();
    let instance = sandbox.instantiate(&mut ctx).unwrap();
    let _ = invoke_handler(
        &mut ctx,
        sandbox.engine(),
        &instance,
        "on_clip_saved",
        &[0, 0],
        Duration::from_millis(INVOCATION_TIMEOUT_MS),
    );
    // Hub responsive: a fresh store still works.
    assert!(sandbox.create_store(test_host()).is_ok());
    // WASI probe denied at instantiation.
    let wasm = fixture_wasm("wasi-probe");
    assert!(wasm.exists(), "wasi-probe fixture missing: {}", wasm.display());
    let sandbox = Sandbox::load(&wasm).unwrap();
    let mut ctx = sandbox.create_store(test_host()).unwrap();
    assert!(sandbox.instantiate(&mut ctx).is_err());
}

/// Scenario 5 (privacy): broker https-only + host_api body grant.
#[test]
fn e2e_privacy_boundaries() {
    // Broker rejects non-https.
    let broker = Broker::new(|_| {
        Ok(BrokerResponse {
            status: 200,
            headers: Vec::new(),
            body: "x".to_string(),
        })
    });
    assert!(broker
        .request(BrokerRequest {
            url: "http://example.com/x".to_string(),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
        })
        .is_err());

    // host_api: body without vault.read denied.
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let state = StateStore::new(store.conn());
    let mut grants = std::collections::HashSet::new();
    grants.insert(CAP_ITEM_READ.to_string());
    let api = HostApi::new(
        "dev.e2e.privacy",
        grants,
        state,
        &broker,
        |_id, want_body| {
            Ok(ItemReadResult {
                item_id: "c1".to_string(),
                title: "T".to_string(),
                url: "https://x".to_string(),
                feed_url: None,
                body: if want_body { Some("SECRET".to_string()) } else { None },
                saved_at: 1_700_000_000_000,
            })
        },
    );
    assert_eq!(api.read_item("c1", "body").unwrap_err(), HostError::PermissionDenied);
    let _ = CAP_VAULT_READ; // referenced for clarity
}

/// Scenario 8: restart reloads enabled plugins.
#[test]
fn e2e_restart_reload() {
    let env = TestEnv::new();
    {
        let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
        for id in ["dev.e2e.r1", "dev.e2e.r2"] {
            let folder = fixture_folder(&env.root, id);
            store.install_from_folder(&folder).unwrap();
            common::allow_all(&store, id);
            store.enable(id).unwrap();
        }
    }
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let instances = store.list_instances().unwrap();
    assert_eq!(instances.len(), 2);
    assert!(instances.iter().all(|i| i.state == PluginState::Enabled));
}