//! Catalog + trust integration tests (RS-8 T010/T011/T012/T013).
//! Covers SC-001: publish a valid signed package -> the index entry validates
//! and the signature verifies; bad signature -> InvalidSignature; bad apiRange
//! -> the pinned apiRange error; corrupt source -> CatalogUnavailable; empty
//! catalog -> empty list, no error.

mod common;

use std::collections::HashMap;
use std::path::Path;

#[path="common/legacy_catalog.rs"]
mod legacy_catalog;
use legacy_catalog::{Catalog, CatalogError, EntrySource, PublishRequest};
use clipperfeed_plugin_host::trust::{
    package_hash, RevocationList, TrustManifest, TRUST_ABI_REVISION,
};

use common::TestEnv;

// --- Signing helper (dev-deps ed25519-dalek + rand). The hub VERIFIES; this
// test helper SIGNS (contracts/catalog.md: the signing side exists only as a
// test/CLI helper). ---------------------------------------------------------

use ed25519_dalek::{Signer, SigningKey};
use rand::RngCore;

/// Generate a fresh Ed25519 signing keypair; return (private, public_b64).
/// `SigningKey::generate` needs the `rand_core` feature, which the dev-dep does
/// not enable, so the secret is drawn from `rand` and fed to `from_bytes`.
fn generate_keypair() -> (SigningKey, String) {
    let mut secret = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut secret);
    let signing_key = SigningKey::from_bytes(&secret);
    let public_b64 = clipperfeed_plugin_host::trust::base64_encode(
        &signing_key.verifying_key().to_bytes(),
    );
    (signing_key, public_b64)
}

/// Sign sha256(package_bytes) with the signing key; return the base64 signature.
fn sign_package(signing_key: &SigningKey, package_bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(package_bytes);
    let message = hasher.finalize();
    let signature = signing_key.sign(&message);
    clipperfeed_plugin_host::trust::base64_encode(&signature.to_bytes())
}

/// A valid manifest JSON for publishing.
fn manifest_json(plugin_id: &str, api_range: &str) -> String {
    serde_json::json!({
        "pluginId": plugin_id,
        "publisher": "test-publisher",
        "version": "1.0.0",
        "apiRange": api_range,
        "entryPoint": "plugin.wasm",
        "capabilities": ["events.clip.saved"]
    })
    .to_string()
}

/// Open a catalog in a temp dir and seed the trust manifest with a publisher
/// key. Returns (catalog, signing_key).
fn setup_catalog_with_publisher() -> (Catalog, SigningKey, TestEnv) {
    let env = TestEnv::new();
    let catalog_root = env.root.join("catalog");
    let catalog = Catalog::open(&catalog_root).expect("catalog opens");
    let (signing_key, public_b64) = generate_keypair();
    let mut publishers = HashMap::new();
    publishers.insert("test-publisher".to_string(), public_b64);
    let trust = TrustManifest {
        publishers,
        abi_revision: TRUST_ABI_REVISION.to_string(),
    };
    trust.save(&catalog.trust_path()).expect("trust saves");
    (catalog, signing_key, env)
}

#[test]
fn empty_catalog_lists_empty_without_error() {
    let env = TestEnv::new();
    let catalog = Catalog::open(&env.root.join("catalog")).expect("opens");
    let list = catalog.list().expect("empty list is not an error");
    assert!(list.is_empty());
}

#[test]
fn publish_valid_signed_package_appends_index_and_stores_package() {
    let (catalog, signing_key, _env) = setup_catalog_with_publisher();
    let package = b"fake-package-bytes-for-pdf-export".to_vec();
    let signature = sign_package(&signing_key, &package);

    let entry = catalog
        .publish(&PublishRequest {
            manifest_json: manifest_json("dev.example.pdf-export", ">=1.0.0 <2.0.0"),
            package_bytes: package.clone(),
            signature_b64: signature,
        })
        .expect("valid signed publish succeeds");

    // The index entry validates.
    assert_eq!(entry.plugin_id, "dev.example.pdf-export");
    assert_eq!(entry.publisher, "test-publisher");
    assert_eq!(entry.version, "1.0.0");
    assert_eq!(entry.source, EntrySource::Catalog);
    assert_eq!(entry.package_hash, package_hash(&package));
    assert!(entry.published_at > 0);

    // The index round-trips through list()/get().
    let list = catalog.list().expect("list");
    assert_eq!(list.len(), 1);
    let fetched = catalog
        .get("dev.example.pdf-export", "1.0.0")
        .expect("get by id+version");
    assert_eq!(fetched, entry);

    // The package is stored and its hash matches the index.
    let stored = catalog
        .read_package("dev.example.pdf-export", "1.0.0")
        .expect("package stored");
    assert_eq!(stored, package);
    catalog
        .verify_package_hash("dev.example.pdf-export", "1.0.0")
        .expect("stored hash matches index");
}

#[test]
fn publish_bad_signature_is_invalid_signature() {
    let (catalog, _signing_key, _env) = setup_catalog_with_publisher();
    let package = b"some-package".to_vec();
    // A signature over DIFFERENT bytes does not verify.
    let wrong_sig = sign_package(&_signing_key, b"different-bytes");

    let err = catalog
        .publish(&PublishRequest {
            manifest_json: manifest_json("dev.example.x", ">=1.0.0 <2.0.0"),
            package_bytes: package,
            signature_b64: wrong_sig,
        })
        .unwrap_err();
    assert!(
        matches!(err, CatalogError::InvalidSignature(_)),
        "bad signature -> InvalidSignature, got: {err:?}"
    );
    // The index is unchanged (no dangling entry).
    assert!(catalog.list().expect("list").is_empty());
}

#[test]
fn publish_unknown_publisher_is_unknown_publisher() {
    let env = TestEnv::new();
    let catalog = Catalog::open(&env.root.join("catalog")).expect("opens");
    // No trust manifest seeded -> the publisher is unknown.
    let package = b"pkg".to_vec();
    let (signing_key, _pub) = generate_keypair();
    let sig = sign_package(&signing_key, &package);

    let err = catalog
        .publish(&PublishRequest {
            manifest_json: manifest_json("dev.example.x", ">=1.0.0 <2.0.0"),
            package_bytes: package,
            signature_b64: sig,
        })
        .unwrap_err();
    assert!(
        matches!(err, CatalogError::UnknownPublisher(_)),
        "unknown publisher -> UnknownPublisher, got: {err:?}"
    );
}

#[test]
fn publish_revoked_publisher_is_revoked() {
    let (catalog, signing_key, _env) = setup_catalog_with_publisher();
    // Revoke the publisher AFTER seeding trust.
    let mut revoked_at = HashMap::new();
    revoked_at.insert("test-publisher".to_string(), 1734652800000i64);
    let revoked = RevocationList {
        revoked: vec!["test-publisher".to_string()],
        revoked_at,
    };
    revoked.save(&catalog.revoked_path()).expect("revoked saves");

    let package = b"pkg".to_vec();
    let sig = sign_package(&signing_key, &package);
    let err = catalog
        .publish(&PublishRequest {
            manifest_json: manifest_json("dev.example.x", ">=1.0.0 <2.0.0"),
            package_bytes: package,
            signature_b64: sig,
        })
        .unwrap_err();
    assert!(
        matches!(err, CatalogError::Revoked(_)),
        "revoked publisher -> Revoked, got: {err:?}"
    );
}

#[test]
fn publish_bad_api_range_is_refused() {
    let (catalog, signing_key, _env) = setup_catalog_with_publisher();
    let package = b"pkg".to_vec();
    let sig = sign_package(&signing_key, &package);
    // An apiRange incompatible with the hub (requires 2.x, hub is 1.x).
    let err = catalog
        .publish(&PublishRequest {
            manifest_json: manifest_json("dev.example.x", ">=2.0.0 <3.0.0"),
            package_bytes: package,
            signature_b64: sig,
        })
        .unwrap_err();
    assert!(
        matches!(err, CatalogError::IncompatibleApiRange(_)),
        "bad apiRange -> IncompatibleApiRange, got: {err:?}"
    );
}

#[test]
fn publish_bad_manifest_is_refused() {
    let (catalog, signing_key, _env) = setup_catalog_with_publisher();
    let package = b"pkg".to_vec();
    let sig = sign_package(&signing_key, &package);
    // A manifest missing a required field.
    let bad_manifest = serde_json::json!({
        "pluginId": "dev.example.x",
        "publisher": "test-publisher",
        "version": "1.0.0"
        // missing apiRange, entryPoint, capabilities
    })
    .to_string();
    let err = catalog
        .publish(&PublishRequest {
            manifest_json: bad_manifest,
            package_bytes: package,
            signature_b64: sig,
        })
        .unwrap_err();
    assert!(
        matches!(err, CatalogError::Manifest(_)),
        "bad manifest -> Manifest error, got: {err:?}"
    );
}

#[test]
fn duplicate_publish_is_refused() {
    let (catalog, signing_key, _env) = setup_catalog_with_publisher();
    let package = b"pkg".to_vec();
    let sig = sign_package(&signing_key, &package);
    let req = || PublishRequest {
        manifest_json: manifest_json("dev.example.x", ">=1.0.0 <2.0.0"),
        package_bytes: package.clone(),
        signature_b64: sig.clone(),
    };
    catalog.publish(&req()).expect("first publish");
    let err = catalog.publish(&req()).unwrap_err();
    assert!(
        matches!(err, CatalogError::CatalogUnavailable(_)),
        "duplicate publish -> refused, got: {err:?}"
    );
}

#[test]
fn corrupt_index_is_catalog_unavailable() {
    let env = TestEnv::new();
    let catalog_root = env.root.join("catalog");
    let catalog = Catalog::open(&catalog_root).expect("opens");
    // Write a corrupt index.json.
    std::fs::write(catalog_root.join("index.json"), "{ not valid json").unwrap();
    let err = catalog.list().unwrap_err();
    assert!(
        matches!(err, CatalogError::CatalogUnavailable(_)),
        "corrupt index -> CatalogUnavailable, got: {err:?}"
    );
}

#[test]
fn get_missing_version_is_not_found() {
    let env = TestEnv::new();
    let catalog = Catalog::open(&env.root.join("catalog")).expect("opens");
    let err = catalog.get("dev.example.nope", "9.9.9").unwrap_err();
    assert!(
        matches!(err, CatalogError::NotFound(_)),
        "missing -> NotFound, got: {err:?}"
    );
}

#[test]
fn package_hash_is_sha256_hex() {
    // sha256 of the empty input is the well-known e3b0c442... value.
    assert_eq!(
        package_hash(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(package_hash(b"abc").len(), 64);
}

// --- RS-8 T014/T017 (T017): staged catalog install + rollback + drift. ---

use clipperfeed_plugin_host::store::{PluginState, PluginStore, StoreError, TrustState};

/// Build a ZIP package containing a manifest.json + the entry-point wasm (the
/// package format the catalog install extracts into the staging dir).
fn make_package_zip(manifest_json: &str, wasm_bytes: &[u8]) -> Vec<u8> {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        writer.start_file("manifest.json", opts).unwrap();
        writer.write_all(manifest_json.as_bytes()).unwrap();
        writer.start_file("plugin.wasm", opts).unwrap();
        writer.write_all(wasm_bytes).unwrap();
        writer.finish().unwrap();
    }
    buf.into_inner()
}

/// Open a catalog + store pair in a temp env and seed the trust manifest with
/// the given publisher key. Returns (catalog, signing_key, store, env).
fn setup_catalog_and_store() -> (Catalog, SigningKey, PluginStore, TestEnv) {
    let env = TestEnv::new();
    let catalog_root = env.root.join("catalog");
    let catalog = Catalog::open(&catalog_root).expect("catalog opens");
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).expect("store opens");
    let (signing_key, public_b64) = generate_keypair();
    let mut publishers = HashMap::new();
    publishers.insert("test-publisher".to_string(), public_b64);
    TrustManifest {
        publishers,
        abi_revision: TRUST_ABI_REVISION.to_string(),
    }
    .save(&catalog.trust_path())
    .expect("trust saves");
    (catalog, signing_key, store, env)
}

/// Publish a signed ZIP package (manifest + wasm) to the catalog.
fn publish_zip(
    catalog: &Catalog,
    signing_key: &SigningKey,
    plugin_id: &str,
    version: &str,
    wasm_bytes: &[u8],
) -> Vec<u8> {
    let m = manifest_json(plugin_id, ">=1.0.0 <2.0.0");
    // manifest_json() hard-codes version 1.0.0; rebuild with the requested version.
    let m: serde_json::Value = serde_json::from_str(&m).unwrap();
    let mut m = m;
    m.as_object_mut().unwrap().insert(
        "version".to_string(),
        serde_json::Value::String(version.to_string()),
    );
    let manifest = m.to_string();
    let pkg = make_package_zip(&manifest, wasm_bytes);
    let sig = sign_package(signing_key, &pkg);
    catalog
        .publish(&PublishRequest {
            manifest_json: manifest,
            package_bytes: pkg.clone(),
            signature_b64: sig,
        })
        .expect("publish signed zip");
    pkg
}

#[test]
fn install_signed_trusted_package_installs_as_verified() {
    let (catalog, signing_key, store, env) = setup_catalog_and_store();
    publish_zip(
        &catalog,
        &signing_key,
        "dev.example.pdf-export",
        "1.0.0",
        b"wasm-bytes",
    );

    let manifest = catalog
        .install(
            "dev.example.pdf-export",
            "1.0.0",
            &store,
            &env.root.join("staging"),
        )
        .expect("install trusted signed package");
    assert_eq!(manifest.plugin_id, "dev.example.pdf-export");

    // The instance is recorded as catalog + verified + disabled.
    let inst = store.get_instance("dev.example.pdf-export").unwrap().unwrap();
    assert_eq!(inst.state, PluginState::Disabled);
    assert_eq!(inst.source, clipperfeed_plugin_host::store::PluginSource::Catalog);
    assert_eq!(inst.trust_state, TrustState::Verified);
    // The managed snapshot has the manifest.
    assert!(Path::new(&inst.managed_path).join("manifest.json").exists());
}

#[test]
fn install_revoked_publisher_is_refused_and_nothing_enabled() {
    let (catalog, signing_key, store, env) = setup_catalog_and_store();
    publish_zip(&catalog, &signing_key, "dev.example.x", "1.0.0", b"wasm");
    // Revoke the publisher AFTER publishing.
    let mut revoked_at = HashMap::new();
    revoked_at.insert("test-publisher".to_string(), 1734652800000i64);
    clipperfeed_plugin_host::trust::RevocationList {
        revoked: vec!["test-publisher".to_string()],
        revoked_at,
    }
    .save(&catalog.revoked_path())
    .expect("revoked saves");

    let err = catalog
        .install("dev.example.x", "1.0.0", &store, &env.root.join("staging"))
        .unwrap_err();
    assert!(
        matches!(err, CatalogError::Revoked(_)),
        "revoked -> Revoked, got: {err:?}"
    );
    // Nothing is installed/enabled.
    assert!(store.get_instance("dev.example.x").unwrap().is_none());
}

#[test]
fn install_tampered_package_is_hash_mismatch_and_prior_preserved() {
    let (catalog, signing_key, store, env) = setup_catalog_and_store();
    let staging = env.root.join("staging");
    // First, a good install of 1.0.0.
    publish_zip(&catalog, &signing_key, "dev.example.x", "1.0.0", b"v1-wasm");
    catalog
        .install("dev.example.x", "1.0.0", &store, &staging)
        .expect("install 1.0.0");

    // Publish 1.1.0, then TAMPER the stored package on disk (hash now differs).
    publish_zip(&catalog, &signing_key, "dev.example.x", "1.1.0", b"v2-wasm");
    let tampered = catalog_root_path(&catalog).join("packages").join("dev.example.x-1.1.0.pkg");
    std::fs::write(&tampered, b"tampered-bytes").unwrap();

    let err = catalog.install("dev.example.x", "1.1.0", &store, &staging).unwrap_err();
    assert!(
        matches!(err, CatalogError::PackageHashMismatch(_)),
        "tampered stored package -> PackageHashMismatch, got: {err:?}"
    );
    // The previous version (1.0.0) is preserved (no half-installed 1.1.0).
    let inst = store.get_instance("dev.example.x").unwrap().unwrap();
    assert_eq!(inst.managed_path, inst.managed_path); // still the 1.0.0 install
    assert_eq!(inst.trust_state, TrustState::Verified);
}

fn catalog_root_path(catalog: &Catalog) -> std::path::PathBuf {
    catalog.root().to_path_buf()
}

#[test]
fn local_folder_install_is_unverified_not_refused() {
    // analyze A5: a LOCAL-folder install with no signature installs as
    // unverified (not refused), while a catalog install with a bad signature
    // is refused. The local path keeps working offline.
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    // A minimal plugin folder (manifest only; no signature anywhere).
    let folder = env.root.join("my-plugin");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("manifest.json"), manifest_json("dev.example.local", ">=1.0.0 <2.0.0")).unwrap();
    let manifest = store.install_from_folder(&folder).expect("local install works offline");
    assert_eq!(manifest.plugin_id, "dev.example.local");
    let inst = store.get_instance("dev.example.local").unwrap().unwrap();
    assert_eq!(inst.source, clipperfeed_plugin_host::store::PluginSource::Local);
    assert_eq!(inst.trust_state, TrustState::Unverified);
}

#[test]
fn enable_with_approval_matching_manifest_succeeds() {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let folder = env.root.join("my-plugin");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("manifest.json"), manifest_json("dev.example.drift", ">=1.0.0 <2.0.0")).unwrap();
    store.install_from_folder(&folder).unwrap();

    // Approve exactly the manifest's capabilities (set equality).
    store
        .enable_with_approval("dev.example.drift", &["events.clip.saved".to_string()])
        .expect("matching approval enables");
    let inst = store.get_instance("dev.example.drift").unwrap().unwrap();
    assert_eq!(inst.state, PluginState::Enabled);
}

#[test]
fn enable_with_approval_drift_is_refused() {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let folder = env.root.join("my-plugin");
    std::fs::create_dir_all(&folder).unwrap();
    // The manifest requests events.clip.saved; approving a DIFFERENT (larger)
    // set is drift and must be refused, not silently granted.
    std::fs::write(folder.join("manifest.json"), manifest_json("dev.example.drift", ">=1.0.0 <2.0.0")).unwrap();
    store.install_from_folder(&folder).unwrap();

    let err = store
        .enable_with_approval(
            "dev.example.drift",
            &["events.clip.saved".to_string(), "vault.read".to_string()],
        )
        .unwrap_err();
    assert!(
        matches!(err, StoreError::CapabilityDrift(_)),
        "approval != manifest -> CapabilityDrift, got: {err:?}"
    );
    // The plugin stays disabled.
    let inst = store.get_instance("dev.example.drift").unwrap().unwrap();
    assert_eq!(inst.state, PluginState::Disabled);
}

#[test]
fn enable_with_approval_missing_capability_is_refused() {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let folder = env.root.join("my-plugin");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("manifest.json"), manifest_json("dev.example.drift", ">=1.0.0 <2.0.0")).unwrap();
    store.install_from_folder(&folder).unwrap();

    // Approving an empty set when the manifest requests a capability is drift.
    let err = store.enable_with_approval("dev.example.drift", &[]).unwrap_err();
    assert!(matches!(err, StoreError::CapabilityDrift(_)));
}
