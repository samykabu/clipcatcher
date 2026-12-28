//! External reference plugin validation harness (RS-8 T025-T027, FR-018,
//! SC-006 — the exit gate).
//!
//! Validates the external reference plugin built OUTSIDE the Rust workspace
//! (`external-reference-plugin/`, a standalone crate targeting the published
//! SDK/ABI) end-to-end: sign + publish to a local catalog (T010/T012 trust
//! path) -> staged install -> enable (with approval) -> event delivery ->
//! host call (dispatch the ping command) -> uninstall. Asserts the full
//! lifecycle + trust verification.
//!
//! The harness uses the committed `reference_plugin.wasm` at the top of the
//! external folder (rebuild: `cd external-reference-plugin && cargo build
//! --release --target wasm32-unknown-unknown`).

mod common;

use std::collections::HashMap;
use std::sync::Arc;

use clipperfeed_plugin_host::broker::{Broker, BrokerError};
#[path="common/legacy_catalog.rs"]
mod legacy_catalog;
use legacy_catalog::{Catalog, CatalogError, PublishRequest};
use clipperfeed_plugin_host::event_bus::PluginBus;
use clipperfeed_plugin_host::runtime::PluginRuntime;
use clipperfeed_plugin_host::store::{PluginState, PluginStore, TrustState};
use clipperfeed_plugin_host::types::{ClipSavedPayload, PluginEventType};

use common::TestEnv;

// --- Signing helper (dev-deps ed25519-dalek + rand; hub verifies, does not sign). ---

use ed25519_dalek::{Signer, SigningKey};
use rand::RngCore;

fn generate_keypair() -> (SigningKey, String) {
    let mut secret = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut secret);
    let signing_key = SigningKey::from_bytes(&secret);
    let public_b64 = clipperfeed_plugin_host::trust::base64_encode(
        &signing_key.verifying_key().to_bytes(),
    );
    (signing_key, public_b64)
}

fn sign_package(signing_key: &SigningKey, package_bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(package_bytes);
    let signature = signing_key.sign(&hasher.finalize());
    clipperfeed_plugin_host::trust::base64_encode(&signature.to_bytes())
}

/// The external reference plugin's committed folder (outside the workspace).
fn external_plugin_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("external-reference-plugin")
}

/// Resolve the reference plugin's wasm: the committed file at the top of the
/// external folder, falling back to the build output.
fn reference_wasm() -> std::path::PathBuf {
    let dir = external_plugin_dir();
    let committed = dir.join("reference_plugin.wasm");
    if committed.exists() {
        return committed;
    }
    dir.join("target/wasm32-unknown-unknown/release/reference_plugin.wasm")
}

/// Build a ZIP package containing the external plugin's manifest + wasm.
fn make_package_zip(manifest_json: &str, wasm_bytes: &[u8]) -> Vec<u8> {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        writer.start_file("manifest.json", opts).unwrap();
        writer.write_all(manifest_json.as_bytes()).unwrap();
        writer.start_file("reference_plugin.wasm", opts).unwrap();
        writer.write_all(wasm_bytes).unwrap();
        writer.finish().unwrap();
    }
    buf.into_inner()
}

/// Set up a catalog + runtime + store in a temp env, seed the trust manifest
/// with a publisher key, and return (catalog, runtime, signing_key, env).
fn setup_external() -> (Catalog, PluginRuntime, SigningKey, TestEnv) {
    let env = TestEnv::new();
    let catalog = Catalog::open(&env.root.join("catalog")).expect("catalog opens");
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).expect("store opens");
    let (signing_key, public_b64) = generate_keypair();
    let mut publishers = HashMap::new();
    publishers.insert("reference-author".to_string(), public_b64);
    clipperfeed_plugin_host::trust::TrustManifest {
        publishers,
        abi_revision: clipperfeed_plugin_host::trust::TRUST_ABI_REVISION.to_string(),
    }
    .save(&catalog.trust_path())
    .expect("trust saves");
    let bus = Arc::new(PluginBus::new());
    let broker = Arc::new(Broker::new(|_req| Err(BrokerError::Timeout(0))));
    let runtime = PluginRuntime::new(store, Arc::clone(&bus), broker, env.db_path.clone());
    (catalog, runtime, signing_key, env)
}

/// Sign + publish the external reference plugin (read from its directory) to
/// the catalog. Returns the package bytes (for later verification).
fn publish_reference(catalog: &Catalog, signing_key: &SigningKey) -> Vec<u8> {
    let dir = external_plugin_dir();
    let manifest_json = std::fs::read_to_string(dir.join("manifest.json"))
        .expect("reference manifest exists");
    let wasm = std::fs::read(reference_wasm()).expect("reference wasm exists");
    let pkg = make_package_zip(&manifest_json, &wasm);
    let sig = sign_package(signing_key, &pkg);
    catalog
        .publish(&PublishRequest {
            manifest_json,
            package_bytes: pkg.clone(),
            signature_b64: sig,
        })
        .expect("publish signed reference plugin");
    pkg
}

#[test]
fn external_reference_plugin_full_lifecycle_with_trust() {
    let (catalog, runtime, signing_key, env) = setup_external();
    let _pkg = publish_reference(&catalog, &signing_key);
    let staging = env.root.join("staging");

    // 1. Staged catalog install (trust-verified): catalog + verified + disabled.
    //    catalog.install takes &PluginStore; borrow the runtime's store guard
    //    for the duration of the install.
    let manifest = {
        let store_guard = runtime.store();
        catalog
            .install("dev.clipperfeed.reference", "1.0.0", &store_guard, &staging)
            .expect("staged install of signed reference plugin")
    };
    assert_eq!(manifest.plugin_id, "dev.clipperfeed.reference");
    let inst = runtime
        .store()
        .get_instance("dev.clipperfeed.reference")
        .unwrap()
        .unwrap();
    assert_eq!(inst.state, PluginState::Disabled);
    assert_eq!(inst.trust_state, TrustState::Verified);

    // 2. Enable with the approved capabilities (the manifest's full set).
    let enabled = runtime
        .enable_with_approval(
            "dev.clipperfeed.reference",
            &[
                "events.clip.saved".to_string(),
                "commands.item.read".to_string(),
                "commands.write.propose".to_string(),
                "network.request".to_string(),
            ],
        )
        .expect("enable with matching approval");
    assert_eq!(enabled.state, PluginState::Enabled);
    assert!(runtime.is_loaded("dev.clipperfeed.reference"));

    // 3. Event delivery: a clip.saved emit reaches the plugin's on_clip_saved.
    let payload = serde_json::to_value(ClipSavedPayload {
        item_id: "item-1".to_string(),
        vault_id: "vault-1".to_string(),
        title: "Reference clip".to_string(),
        url: "https://example.com/ref".to_string(),
        category: None,
        feed_source: None,
        tags: None,
        capture_mode: Some("manual".to_string()),
        saved_at: 1_734_652_800_000,
    })
    .unwrap();
    let queued = runtime.bus().emit(PluginEventType::ClipSaved, payload);
    assert_eq!(queued, 1, "the enabled plugin is subscribed to clip.saved");
    assert!(
        runtime
            .bus()
            .wait_for_deliveries(1, std::time::Duration::from_secs(5)),
        "event delivered to the reference plugin"
    );

    // 4. Host call: dispatch the ping command (on_ping) with a payload.
    let rc = runtime
        .dispatch_command("dev.clipperfeed.reference", "ping", b"{\"ping\":true}")
        .expect("dispatch ping");
    assert_eq!(rc, 0, "the reference plugin's on_ping returns 0");

    // 5. Uninstall: row + state + managed snapshot gone.
    runtime
        .uninstall("dev.clipperfeed.reference")
        .expect("uninstall reference plugin");
    assert!(runtime
        .store()
        .get_instance("dev.clipperfeed.reference")
        .unwrap()
        .is_none());
    assert!(!runtime.is_loaded("dev.clipperfeed.reference"));
}

#[test]
fn external_reference_plugin_untrusted_publish_refused() {
    // A catalog install with a bad signature is refused (analyze A5): publish
    // the package with a signature from a DIFFERENT key than the trusted one.
    let (catalog, _runtime, _trusted_key, _env) = setup_external();
    let (other_key, _other_pub) = generate_keypair();
    let dir = external_plugin_dir();
    let manifest_json = std::fs::read_to_string(dir.join("manifest.json")).unwrap();
    let wasm = std::fs::read(reference_wasm()).unwrap();
    let pkg = make_package_zip(&manifest_json, &wasm);
    let wrong_sig = sign_package(&other_key, &pkg);

    let err = catalog
        .publish(&PublishRequest {
            manifest_json,
            package_bytes: pkg,
            signature_b64: wrong_sig,
        })
        .unwrap_err();
    assert!(
        matches!(err, CatalogError::InvalidSignature(_)),
        "untrusted signature -> InvalidSignature, got: {err:?}"
    );
}
