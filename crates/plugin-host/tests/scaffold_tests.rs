//! The scaffold of the SDK in the real hub: it builds to wasm, installs from the
//! `dist` folder it makes, turns on, and gets an event with its payload.
//!
//! Needs Node 22.18 or newer and `rustup target add wasm32-unknown-unknown`.

mod common;

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use clipperfeed_plugin_host::{Broker, PluginBus, PluginEventType, PluginRuntime, PluginStore, StateStore};
use common::TestEnv;

const ID: &str = "dev.example.my-plugin";

fn run(command: &mut Command) {
    let out = command.output().unwrap_or_else(|e| panic!("{command:?}: {e}"));
    assert!(
        out.status.success(),
        "{command:?}\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_scaffolded_plugin_builds_installs_and_gets_an_event_with_its_payload() {
    let env = TestEnv::new();
    let init = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/plugin-sdk/src/init.ts");
    run(Command::new("node").arg("--experimental-strip-types").arg(init).arg(ID).current_dir(&env.root));
    let plugin = env.root.join(ID);
    // What `npm run build` in the scaffold does.
    run(Command::new("node").arg("build.mjs").current_dir(&plugin).env_remove("CARGO_TARGET_DIR"));

    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let broker = Arc::new(Broker::new(|_| unreachable!("the scaffold has no network")));
    let runtime = PluginRuntime::new(store, Arc::new(PluginBus::new()), broker, env.db_path.clone());
    runtime.store().install_from_folder(&plugin.join("dist")).unwrap();
    runtime.enable_with_approval(ID, &["events.clip.saved".into()]).unwrap();

    let payload = serde_json::json!({ "itemId": "c1", "title": "مقال" });
    assert_eq!(runtime.bus().emit(PluginEventType::ClipSaved, payload.clone()), 1);
    assert!(runtime.bus().wait_for_deliveries(1, Duration::from_secs(30)));
    let log = runtime.bus().take_delivery_log();
    assert!(!log[0].dropped && log[0].attempts == 1, "{log:?}");
    let store = runtime.store();
    let kept = StateStore::new(store.conn()).get(ID, "last-clip").unwrap();
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&kept).unwrap(), payload);
}
