//! What the app promises the user and the author holds in the running hub:
//! events carry their payload, a clip can be read with the permission, request
//! headers are sent, and a plugin that never returns is stopped.

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clipperfeed_plugin_host::sandbox::{invoke_handler, HostFunctionSet, Sandbox, SandboxError};
use clipperfeed_plugin_host::{
    validate_manifest_full, Broker, BrokerRequest, BrokerResponse, HostError, ManifestError, PluginBus,
    PluginEventType, PluginRuntime, PluginState, PluginStore, StateStore,
};
use common::TestEnv;

const ID: &str = "dev.test.gaps";

/// `init` keeps the text it got under "init", every event handler under its own
/// name. The command reads the clip its payload names (scope "body") and keeps
/// the answer under "clip"; `on_fetch` sends its payload as request headers and
/// keeps the answer under "net". `on_ask` asks the hub for ever.
const GUEST: &str = r#"(module
  (import "host" "host_set_state" (func $keep (param i32 i32 i32 i32) (result i32)))
  (import "host" "host_get_state" (func $get (param i32 i32 i32 i32) (result i32)))
  (import "host" "host_read_item" (func $read (param i32 i32 i32 i32 i32 i32) (result i32)))
  (import "host" "host_network_request_with_headers"
    (func $fetch (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 2)
  (global $next (mut i32) (i32.const 1024))
  (data (i32.const 0) "init")
  (data (i32.const 8) "saved")
  (data (i32.const 16) "feed")
  (data (i32.const 24) "body")
  (data (i32.const 32) "clip")
  (data (i32.const 40) "net")
  (data (i32.const 48) "GET")
  (data (i32.const 64) "https://example.com/x")
  (func (export "alloc") (param $len i32) (result i32)
    (global.get $next)
    (global.set $next (i32.add (global.get $next) (local.get $len))))
  (func (export "dealloc") (param i32 i32))
  (func (export "init") (param i32 i32) (result i32)
    (call $keep (i32.const 0) (i32.const 4) (local.get 0) (local.get 1)))
  (func (export "on_clip_saved") (param i32 i32) (result i32)
    (call $keep (i32.const 8) (i32.const 5) (local.get 0) (local.get 1)))
  (func (export "on_feed_item_upserted") (param i32 i32) (result i32)
    (call $keep (i32.const 16) (i32.const 4) (local.get 0) (local.get 1)))
  (func (export "on_read") (param i32 i32) (result i32) (local $status i32)
    (local.set $status (call $read (local.get 0) (local.get 1) (i32.const 24) (i32.const 4) (i32.const 512) (i32.const 516)))
    (if (local.get $status) (then (return (local.get $status))))
    (call $keep (i32.const 32) (i32.const 4) (i32.load (i32.const 512)) (i32.load (i32.const 516))))
  (func (export "on_fetch") (param i32 i32) (result i32) (local $status i32)
    (local.set $status (call $fetch (i32.const 64) (i32.const 21) (i32.const 48) (i32.const 3)
      (local.get 0) (local.get 1) (i32.const 0) (i32.const 0) (i32.const 512) (i32.const 516)))
    (if (local.get $status) (then (return (local.get $status))))
    (call $keep (i32.const 40) (i32.const 3) (i32.load (i32.const 512)) (i32.load (i32.const 516))))
  (func (export "on_ask") (param i32 i32) (result i32)
    (loop $again (drop (call $get (i32.const 0) (i32.const 4) (i32.const 512) (i32.const 516))) (br $again))
    (i32.const 0)))"#;

fn install(runtime: &PluginRuntime, root: &Path, wat: &str, caps: &[&str]) {
    let folder = root.join("source");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("manifest.json"), manifest(caps)).unwrap();
    std::fs::write(folder.join("plugin.wasm"), wat::parse_str(wat).unwrap()).unwrap();
    runtime.store().install_from_folder(&folder).unwrap();
    common::allow_all(&runtime.store(), ID);
}

fn manifest(caps: &[&str]) -> String {
    serde_json::json!({
        "pluginId": ID, "publisher": "Test", "version": "1.0.0", "apiRange": ">=1.2.0 <2.0.0",
        "entryPoint": "plugin.wasm", "capabilities": caps,
        "commands": [{ "name": "read" }, { "name": "fetch" }],
    })
    .to_string()
}

type Seen = Arc<Mutex<Vec<BrokerRequest>>>;

fn setup(caps: &[&str]) -> (PluginRuntime, Seen, TestEnv) {
    let env = TestEnv::new();
    let seen = Seen::default();
    let requests = Arc::clone(&seen);
    let broker = Broker::new(move |request| {
        requests.lock().unwrap().push(request.clone());
        let headers = vec![("etag".into(), "1".into()), ("link".into(), "a".into()), ("link".into(), "b".into())];
        Ok(BrokerResponse { status: 200, headers, body: "hi".into() })
    });
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let runtime = PluginRuntime::new(store, Arc::new(PluginBus::new()), Arc::new(broker), env.db_path.clone());
    install(&runtime, &env.root, GUEST, caps);
    runtime.enable(ID).unwrap();
    (runtime, seen, env)
}

fn kept(runtime: &PluginRuntime, key: &str) -> String {
    let store = runtime.store();
    let bytes = StateStore::new(store.conn()).get(ID, key).unwrap();
    String::from_utf8(bytes).unwrap()
}

#[test]
fn every_event_reaches_its_own_handler_with_its_payload() {
    let (runtime, _, _env) = setup(&["events.clip.saved", "events.feed.item.upserted"]);
    assert_eq!(kept(&runtime, "init"), "1.3.0");
    let saved = serde_json::json!({ "itemId": "c1", "title": "عنوان" });
    let feed = serde_json::json!({ "entryId": "e1" });
    runtime.bus().emit(PluginEventType::ClipSaved, saved.clone());
    runtime.bus().emit(PluginEventType::FeedItemUpserted, feed.clone());
    assert!(runtime.bus().wait_for_deliveries(2, Duration::from_secs(30)));
    assert!(runtime.bus().take_delivery_log().iter().all(|d| !d.dropped && d.attempts == 1));
    assert_eq!(kept(&runtime, "saved"), saved.to_string());
    assert_eq!(kept(&runtime, "feed"), feed.to_string());
}

#[test]
fn a_clip_is_read_through_the_hub_and_only_with_the_permission() {
    let reader = || -> clipperfeed_plugin_host::ClipReader {
        Arc::new(|id: &str, body: bool| match id {
            "c1" => Ok(format!("{{\"body\":{body}}}")),
            _ => Err(HostError::NotFound),
        })
    };
    let (runtime, _, _env) = setup(&["commands.item.read", "vault.read"]);
    assert_eq!(runtime.dispatch_command(ID, "read", b"c1").unwrap(), 3, "no vault yet");
    runtime.set_clip_reader(reader());
    assert_eq!(runtime.dispatch_command(ID, "read", b"c1").unwrap(), 0);
    assert_eq!(kept(&runtime, "clip"), "{\"body\":true}");
    assert_eq!(runtime.dispatch_command(ID, "read", b"c2").unwrap(), 2);

    let (runtime, _, _env) = setup(&["commands.item.read"]);
    runtime.set_clip_reader(reader());
    assert_eq!(runtime.dispatch_command(ID, "read", b"c1").unwrap(), 1, "the text needs vault.read");
}

#[test]
fn request_headers_are_sent_and_the_hub_keeps_its_own() {
    let (runtime, seen, _env) = setup(&["network.request"]);
    assert_eq!(runtime.dispatch_command(ID, "fetch", br#"{"Accept":"text/plain"}"#).unwrap(), 0);
    assert_eq!(seen.lock().unwrap()[0].headers, [("Accept".to_string(), "text/plain".to_string())]);
    let answer: serde_json::Value = serde_json::from_str(&kept(&runtime, "net")).unwrap();
    assert_eq!(answer["headers"], serde_json::json!({ "etag": "1", "link": "a, b" }));

    for bad in [r#"{"Host":"other.example"}"#, r#"{"X":"a\r\nHost: b"}"#, r#"{"Content-Length":"1"}"#, "[1]", "no"] {
        assert_eq!(runtime.dispatch_command(ID, "fetch", bad.as_bytes()).unwrap(), 10, "{bad}");
    }
    assert_eq!(seen.lock().unwrap().len(), 1, "a refused request is never sent");
}

#[test]
fn a_permission_no_plugin_gets_is_refused_at_install() {
    for cap in ["vault.write", "ui.contribution"] {
        let error = validate_manifest_full(&manifest(&[cap])).unwrap_err();
        assert!(matches!(&error, ManifestError::CapabilityRefused { .. }), "{error}");

        let env = TestEnv::new();
        let folder = env.root.join("source");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("manifest.json"), manifest(&[cap])).unwrap();
        std::fs::write(folder.join("plugin.wasm"), wat::parse_str(GUEST).unwrap()).unwrap();
        let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
        let error = store.install_from_folder(&folder).unwrap_err().to_string();
        assert!(error.contains(cap), "{error}");
        assert!(store.list_instances().unwrap().is_empty());
    }
}

#[test]
fn a_plugin_without_the_exports_every_plugin_needs_is_not_turned_on() {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let broker = Arc::new(Broker::new(|_| unreachable!()));
    let runtime = PluginRuntime::new(store, Arc::new(PluginBus::new()), broker, env.db_path.clone());
    let wat = r#"(module (memory (export "memory") 1)
      (func (export "alloc") (param i32) (result i32) (i32.const 8))
      (func (export "init") (param i32 i32) (result i32) (i32.const 0)))"#;
    install(&runtime, &env.root, wat, &[]);
    let error = runtime.enable(ID).unwrap_err().to_string();
    assert!(error.contains("dealloc"), "{error}");
    let instance = runtime.store().get_instance(ID).unwrap().unwrap();
    assert_eq!(instance.state, PluginState::Disabled);
    assert!(instance.last_error.unwrap().contains("dealloc"));
}

/// Fuel hardly runs while the hub answers, so only the clock can stop this one.
#[test]
fn a_plugin_that_asks_the_hub_for_ever_is_stopped_by_the_clock() {
    let env = TestEnv::new();
    let path = env.root.join("plugin.wasm");
    std::fs::write(&path, wat::parse_str(GUEST).unwrap()).unwrap();
    let sandbox = Sandbox::load(&path).unwrap();
    let mut ctx = sandbox
        .create_store(HostFunctionSet {
            read_item: Arc::new(|_, _| Ok(String::new())),
            propose_write: Arc::new(|_, _, _, _| Ok(String::new())),
            network_request: Arc::new(|_, _, _, _| Ok(String::new())),
            log: Arc::new(|_, _| {}),
            get_state: Arc::new(|_, _| {
                std::thread::sleep(Duration::from_millis(20));
                Ok(Vec::new())
            }),
            set_state: Arc::new(|_, _, _| Ok(())),
        })
        .unwrap();
    let instance = sandbox.instantiate(&mut ctx).unwrap();
    let start = Instant::now();
    let limit = Duration::from_millis(200);
    let result = invoke_handler(&mut ctx, sandbox.engine(), &instance, "on_ask", &[0, 0], limit);
    assert!(matches!(result, Err(SandboxError::Timeout(200))), "{result:?}");
    assert!(start.elapsed() >= limit * 6, "the hub's time was charged to the plugin");
    assert!(start.elapsed() < Duration::from_secs(30), "{:?}", start.elapsed());
}

/// `init` says it started, then asks the hub for ever.
const STARTS_FOR_EVER: &str = r#"(module
  (import "host" "host_set_state" (func $keep (param i32 i32 i32 i32) (result i32)))
  (import "host" "host_get_state" (func $get (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "init")
  (func (export "alloc") (param i32) (result i32) (i32.const 1024))
  (func (export "dealloc") (param i32 i32))
  (func (export "init") (param i32 i32) (result i32)
    (drop (call $keep (i32.const 0) (i32.const 4) (local.get 0) (local.get 1)))
    (loop $again (drop (call $get (i32.const 0) (i32.const 4) (i32.const 512) (i32.const 516))) (br $again))
    (i32.const 0)))"#;

/// Review 2, finding 5: locking the vault stops a plugin that is still starting.
#[test]
fn review_lock_stops_a_plugin_that_is_still_starting() {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let broker = Broker::new(|_| panic!("no network"));
    let runtime =
        Arc::new(PluginRuntime::new(store, Arc::new(PluginBus::new()), Arc::new(broker), env.db_path.clone()));
    install(&runtime, &env.root, STARTS_FOR_EVER, &[]);
    let starting = Arc::clone(&runtime);
    let worker = std::thread::spawn(move || starting.enable(ID).map(|_| ()));
    let patience = Instant::now() + Duration::from_secs(20);
    while kept(&runtime, "init").is_empty() {
        assert!(Instant::now() < patience, "init never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    let locked = Instant::now();
    runtime.cancel_session();
    assert!(worker.join().unwrap().is_err());
    assert!(locked.elapsed() < Duration::from_secs(2), "init ran on for {:?} after the lock", locked.elapsed());
    assert!(!runtime.is_loaded(ID));
    // The lock is no failure of the plugin: it is still on for the next unlock.
    let instance = runtime.store().get_instance(ID).unwrap().unwrap();
    assert_eq!((instance.state, instance.last_error), (PluginState::Enabled, None));
}
