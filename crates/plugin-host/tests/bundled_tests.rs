//! Plugins that come with the app, the approval lock and the approval text.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clipperfeed_plugin_host::{
    bundle_hash, permissions, validate_manifest, Broker, BrokerError, BundledOutcome, PluginBus,
    PluginRuntime, PluginSource, PluginState, PluginStore, RuntimeError, StoreError,
};
use common::TestEnv;

const ID: &str = "dev.test.bundled";
const GUEST: &str = r#"(module (memory (export "memory") 1)
  (func (export "alloc") (param i32) (result i32) (i32.const 8))
  (func (export "dealloc") (param i32 i32))
  (func (export "init") (param i32 i32) (result i32) (i32.const 0)))"#;

fn bundle(root: &Path, version: &str, caps: &[&str]) -> (PathBuf, String) {
    let folder = root.join(format!("bundle-{version}"));
    std::fs::create_dir_all(&folder).unwrap();
    let manifest = serde_json::json!({
        "pluginId": ID, "publisher": "Test", "version": version,
        "apiRange": ">=1.0.0 <2.0.0", "entryPoint": "plugin.wasm", "capabilities": caps,
    });
    std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
    std::fs::write(folder.join("plugin.wasm"), wat::parse_str(GUEST).unwrap()).unwrap();
    let hash = bundle_hash(&folder).unwrap();
    (folder, hash)
}

fn caps(list: &[&str]) -> Vec<String> {
    list.iter().map(|c| c.to_string()).collect()
}

fn store(env: &TestEnv) -> PluginStore {
    PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap()
}

fn version(store: &PluginStore) -> String {
    let path = store.get_instance(ID).unwrap().unwrap().managed_path;
    let json = std::fs::read_to_string(Path::new(&path).join("manifest.json")).unwrap();
    validate_manifest(&json).unwrap().version
}

#[test]
fn comes_turned_off_and_updates_keep_the_choice() {
    let env = TestEnv::new();
    let store = store(&env);
    let (one, hash) = bundle(&env.root, "1.0.0", &["commands.item.read"]);
    assert_eq!(store.sync_bundled(&one, &hash).unwrap(), BundledOutcome::Installed);
    assert_eq!(store.sync_bundled(&one, &hash).unwrap(), BundledOutcome::Unchanged);
    let instance = store.get_instance(ID).unwrap().unwrap();
    assert_eq!(instance.state, PluginState::Disabled);
    assert_eq!(instance.source, PluginSource::Bundled);
    assert!(instance.granted_capabilities.is_empty());

    store.enable_with_approval(ID, &caps(&["commands.item.read"])).unwrap();
    let (two, hash) = bundle(&env.root, "1.1.0", &["commands.item.read"]);
    assert_eq!(store.sync_bundled(&two, &hash).unwrap(), BundledOutcome::Updated);
    assert_eq!(version(&store), "1.1.0");
    assert_eq!(store.get_instance(ID).unwrap().unwrap().state, PluginState::Enabled);

    // Keep the already approved version running.
    let (three, hash) = bundle(&env.root, "1.2.0", &["commands.item.read", "vault.read"]);
    assert_eq!(store.sync_bundled(&three, &hash).unwrap(), BundledOutcome::UpdatedNeedsApproval);
    assert_eq!(version(&store), "1.1.0");
    assert_eq!(store.get_instance(ID).unwrap().unwrap().state, PluginState::Enabled);

    // Off stays off.
    store.disable(ID).unwrap();
    let (four, hash) = bundle(&env.root, "1.3.0", &["commands.item.read", "vault.read"]);
    assert_eq!(store.sync_bundled(&four, &hash).unwrap(), BundledOutcome::Updated);
    assert_eq!(store.get_instance(ID).unwrap().unwrap().state, PluginState::Disabled);
}

#[test]
fn removed_stays_removed_until_asked_for_again() {
    let env = TestEnv::new();
    let store = store(&env);
    let (one, hash) = bundle(&env.root, "1.0.0", &[]);
    store.sync_bundled(&one, &hash).unwrap();
    store.uninstall(ID).unwrap();
    assert_eq!(store.sync_bundled(&one, &hash).unwrap(), BundledOutcome::RemovedByUser);
    assert!(store.get_instance(ID).unwrap().is_none());
    store.allow_bundled_again(ID).unwrap();
    assert_eq!(store.sync_bundled(&one, &hash).unwrap(), BundledOutcome::Installed);
}

#[test]
fn a_changed_bundle_is_refused_and_a_users_own_copy_is_left_alone() {
    let env = TestEnv::new();
    let store = store(&env);
    let (one, hash) = bundle(&env.root, "1.0.0", &[]);
    // Line endings changed by git are fine.
    let manifest = std::fs::read_to_string(one.join("manifest.json")).unwrap();
    std::fs::write(one.join("manifest.json"), format!("{manifest}\r\n")).unwrap();
    let crlf = bundle_hash(&one).unwrap();
    std::fs::write(one.join("manifest.json"), format!("{manifest}\n")).unwrap();
    assert_eq!(crlf, bundle_hash(&one).unwrap());
    assert!(matches!(store.sync_bundled(&one, &hash), Err(StoreError::Changed(_))));

    store.install_from_folder(&one).unwrap();
    assert_eq!(store.sync_bundled(&one, &crlf).unwrap(), BundledOutcome::InstalledFromElsewhere);
}

#[test]
fn files_changed_after_approval_do_not_load() {
    let env = TestEnv::new();
    let (one, hash) = bundle(&env.root, "1.0.0", &["commands.item.read"]);
    let runtime = PluginRuntime::new(
        store(&env),
        Arc::new(PluginBus::new()),
        Arc::new(Broker::new(|_| Err(BrokerError::Timeout(0)))),
        env.db_path.clone(),
    );
    runtime.store().sync_bundled(&one, &hash).unwrap();
    assert!(matches!(
        runtime.enable(ID),
        Err(RuntimeError::Store(StoreError::ApprovalRequired(_)))
    ));
    runtime.enable_with_approval(ID, &caps(&["commands.item.read"])).unwrap();
    runtime.disable(ID).unwrap();
    runtime.enable(ID).unwrap(); // approved before, nothing changed
    let managed = runtime.store().get_instance(ID).unwrap().unwrap().managed_path;

    // Someone edits the installed manifest to ask for more, then restarts.
    let path = Path::new(&managed).join("manifest.json");
    let json = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, json.replace("[\"commands.item.read\"]", "[\"commands.item.read\",\"vault.read\"]")).unwrap();
    let again = PluginRuntime::new(
        store(&env),
        Arc::new(PluginBus::new()),
        Arc::new(Broker::new(|_| Err(BrokerError::Timeout(0)))),
        env.db_path.clone(),
    );
    assert_eq!(again.reload_enabled().unwrap(), 0);
    assert!(!again.is_loaded(ID));
}

fn manifest(caps: &[&str], actions: serde_json::Value) -> String {
    serde_json::json!({
        "pluginId": ID, "publisher": "Test", "version": "1.0.0", "apiRange": ">=1.1.0 <2.0.0",
        "entryPoint": "plugin.wasm", "capabilities": caps,
        "commands": [{ "name": "save-pdf" }], "folderActions": actions,
    })
    .to_string()
}

#[test]
fn permissions_read_like_the_approval_screen() {
    let json = manifest(
        &["jobs.document.write", "jobs.clips.read", "ui.folder.action"],
        serde_json::json!([{ "command": "save-pdf", "label": "Save as PDF", "output": "pdf" }]),
    );
    let text = permissions::describe(&validate_manifest(&json).unwrap());
    assert_eq!(
        text.can,
        [
            "Read the clips in a folder when you ask it to",
            "Add “Save as PDF” to folders",
            "Give ClipCatcher a finished document to save",
        ]
    );
    assert_eq!(
        text.cannot,
        ["Change or delete clips", "Read other folders", "Go online", "Run by itself"]
    );

    let json = manifest(
        &["vault.read", "network.request", "events.clip.saved"],
        serde_json::json!([]),
    );
    let text = permissions::describe(&validate_manifest(&json).unwrap());
    assert_eq!(text.cannot, ["Change or delete clips"], "no plugin gets that");
}

#[test]
fn folder_actions_are_checked() {
    let good = serde_json::json!({ "command": "save-pdf", "label": "Save as PDF", "output": "pdf" });
    let with = |change: &dyn Fn(&mut serde_json::Value)| {
        let mut action = good.clone();
        change(&mut action);
        manifest(&["ui.folder.action"], serde_json::json!([action]))
    };
    assert!(validate_manifest(&with(&|_| {})).is_ok());
    for bad in [
        with(&|a| a["command"] = "missing".into()),
        with(&|a| a["label"] = "".into()),
        with(&|a| a["label"] = "a\nb".into()),
        with(&|a| a["label"] = "x".repeat(41).into()),
        with(&|a| a["output"] = "exe".into()),
        with(&|a| a["extra"] = 1.into()),
        manifest(&["ui.folder.action"], serde_json::json!([good, good])),
        manifest(&["ui.folder.action"], serde_json::json!({})),
        manifest(&[], serde_json::json!([good])),
    ] {
        assert!(validate_manifest(&bad).is_err(), "{bad}");
    }
}
