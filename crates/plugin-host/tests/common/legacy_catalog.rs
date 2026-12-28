#![allow(dead_code)]
//! Thin plugin catalog (RS-8 / F12 FR-001/FR-002).
//!
//! Manages a file-backed catalog source: a manifest index (`index.json`), a
//! package store (`packages/<pluginId>-<version>.pkg`), a trust manifest
//! (`trust.json`), and a revocation list (`revoked.json`). The catalog is
//! deliberately THIN — a manifest index + package storage — because plugins
//! live in their own repositories (phase-breakdown F12).
//!
//! Operations: `list()`, `get(pluginId, version)`, `publish(pkg)` (validate
//! manifest + apiRange + verify signature → append index + store package),
//! `install(pluginId, version)` (stage → verify → snapshot). The client is
//! transport-independent (a local source now; a remote HTTPS source is a
//! documented future step). A corrupt/unreadable source → typed
//! `CatalogUnavailable`.
//!
//! The full implementation (index parsing, package staging, trust-gated
//! install) is built in T010/T012/T014 against contracts/catalog.md.

use std::path::{Path, PathBuf};

use clipperfeed_plugin_host::manifest::validate_manifest_full;
use clipperfeed_plugin_host::store::PluginStore;
use clipperfeed_plugin_host::trust::{package_hash, verify_package_trust, RevocationList, TrustManifest};

/// How a catalog `install` reports a store-layer failure. The store returns a
/// typed `StoreError`; the catalog wraps it as an Io-shaped error so the
/// install entry point has one error type (the store's typed cause is preserved
/// in the message). The install tests assert on the install outcome, not this
/// wrapper.
impl From<clipperfeed_plugin_host::store::StoreError> for CatalogError {
    fn from(e: clipperfeed_plugin_host::store::StoreError) -> Self {
        CatalogError::Io(std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("store: {e}"),
        ))
    }
}

/// Errors from the catalog layer.
#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("catalog unavailable: {0}")]
    CatalogUnavailable(String),
    #[error("unknown publisher: {0}")]
    UnknownPublisher(String),
    #[error("publisher revoked: {0}")]
    Revoked(String),
    #[error("invalid signature: {0}")]
    InvalidSignature(String),
    #[error("package hash mismatch: {0}")]
    PackageHashMismatch(String),
    #[error("incompatible apiRange: {0}")]
    IncompatibleApiRange(String),
    #[error("capability drift: {0}")]
    CapabilityDrift(String),
    #[error("plugin not found: {0}")]
    NotFound(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("trust error: {0}")]
    Trust(#[from] clipperfeed_plugin_host::trust::TrustError),
    #[error("manifest error: {0}")]
    Manifest(#[from] clipperfeed_plugin_host::manifest::ManifestError),
}

/// One published plugin version in the catalog index (data-model §CatalogEntry).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEntry {
    pub plugin_id: String,
    pub publisher: String,
    pub version: String,
    pub api_range: String,
    pub capabilities: Vec<String>,
    /// sha256 hex of the stored package file.
    pub package_hash: String,
    /// Ed25519 signature (base64) over the package hash.
    pub signature: String,
    /// unix millis.
    pub published_at: i64,
    /// `catalog` (published) or `local` (F11 folder install).
    pub source: EntrySource,
}

/// The provenance of a catalog entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntrySource {
    Catalog,
    Local,
}

/// A package to publish (T012): the raw package bytes + the publisher signature
/// over `sha256(package_bytes)`. The manifest is parsed from the package's
/// companion metadata supplied by the caller (the publisher id + the manifest
/// JSON), so the catalog can validate it before appending the index.
#[derive(Debug, Clone)]
pub struct PublishRequest {
    /// The plugin manifest JSON (validated against the v1 contract).
    pub manifest_json: String,
    /// The raw package bytes (.pkg). The packageHash is sha256 of these.
    pub package_bytes: Vec<u8>,
    /// The Ed25519 signature (base64) over sha256(package_bytes), by the
    /// publisher's private key.
    pub signature_b64: String,
}

/// A catalog source rooted at a directory (index.json + packages/ + trust.json + revoked.json).
pub struct Catalog {
    root: PathBuf,
}

impl Catalog {
    /// Open (creating if needed) a catalog source at `root`.
    pub fn open(root: &Path) -> Result<Self, CatalogError> {
        std::fs::create_dir_all(root.join("packages"))?;
        Ok(Catalog {
            root: root.to_path_buf(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn index_path(&self) -> PathBuf {
        self.root.join("index.json")
    }

    /// Path to the trust manifest (`trust.json`).
    pub fn trust_path(&self) -> PathBuf {
        self.root.join("trust.json")
    }

    /// Path to the revocation list (`revoked.json`).
    pub fn revoked_path(&self) -> PathBuf {
        self.root.join("revoked.json")
    }

    fn package_path(&self, plugin_id: &str, version: &str) -> PathBuf {
        self.root.join("packages").join(format!("{plugin_id}-{version}.pkg"))
    }

    /// Load the catalog index. A missing file is an empty index; a
    /// corrupt/unreadable file is `CatalogUnavailable`.
    pub fn list(&self) -> Result<Vec<CatalogEntry>, CatalogError> {
        let path = self.index_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let text = std::fs::read_to_string(&path)?;
        serde_json::from_str(&text).map_err(|e| {
            CatalogError::CatalogUnavailable(format!("index.json is corrupt: {e}"))
        })
    }

    /// Get a single catalog entry by (pluginId, version). `NotFound` when absent.
    pub fn get(&self, plugin_id: &str, version: &str) -> Result<CatalogEntry, CatalogError> {
        self.list()?
            .into_iter()
            .find(|e| e.plugin_id == plugin_id && e.version == version)
            .ok_or_else(|| CatalogError::NotFound(format!("{plugin_id}@{version}")))
    }

    /// Load the trust manifest (`trust.json`).
    pub fn trust(&self) -> Result<TrustManifest, CatalogError> {
        Ok(TrustManifest::load(&self.trust_path())?)
    }

    /// Load the revocation list (`revoked.json`).
    pub fn revoked(&self) -> Result<RevocationList, CatalogError> {
        Ok(RevocationList::load(&self.revoked_path())?)
    }

    /// Publish a package (T012): validate the manifest + apiRange, verify the
    /// publisher trust (unknown / revoked / signature), compute the package
    /// hash, append the index entry, and store the package. A bad manifest /
    /// apiRange / signature / trust is refused with the pinned typed error; the
    /// index and package store are left unchanged on refusal.
    pub fn publish(&self, req: &PublishRequest) -> Result<CatalogEntry, CatalogError> {
        // 1. Validate the manifest against the v1 contract (T005/T006) + the
        //    apiRange against the hub's HOST_API_VERSION. validate_manifest_full
        //    runs check_api_range internally; its IncompatibleApiRange surfaces as
        //    the catalog's typed IncompatibleApiRange (contracts/catalog.md).
        let manifest = validate_manifest_full(&req.manifest_json).map_err(|e| match e {
            clipperfeed_plugin_host::manifest::ManifestError::IncompatibleApiRange { required, provided } => {
                CatalogError::IncompatibleApiRange(format!("required {required}, provided {provided}"))
            }
            other => CatalogError::Manifest(other),
        })?;
        if manifest.api_range.is_empty() {
            return Err(CatalogError::IncompatibleApiRange(
                "manifest apiRange is empty".into(),
            ));
        }

        // 2. Verify publisher trust (unknown / revoked / signature over
        //    sha256(package_bytes)). The trust-layer typed errors surface as the
        //    catalog's own typed errors (contracts/catalog.md error table).
        let trust = self.trust()?;
        let revoked = self.revoked()?;
        verify_package_trust(
            &trust,
            &revoked,
            &manifest.publisher,
            &req.signature_b64,
            &req.package_bytes,
        )
        .map_err(|e| match e {
            clipperfeed_plugin_host::trust::TrustError::UnknownPublisher(p) => CatalogError::UnknownPublisher(p),
            clipperfeed_plugin_host::trust::TrustError::Revoked(p) => CatalogError::Revoked(p),
            clipperfeed_plugin_host::trust::TrustError::InvalidSignature(m) => CatalogError::InvalidSignature(m),
            other => CatalogError::Trust(other),
        })?;

        // 3. Compute the package hash + reject a duplicate (pluginId, version).
        let hash = package_hash(&req.package_bytes);
        let mut index = self.list()?;
        if index
            .iter()
            .any(|e| e.plugin_id == manifest.plugin_id && e.version == manifest.version)
        {
            return Err(CatalogError::CatalogUnavailable(format!(
                "{}@{} is already published",
                manifest.plugin_id, manifest.version
            )));
        }

        // 4. Store the package, then append the index entry (index last, so a
        //    failure storing the package does not leave a dangling index entry).
        let pkg_path = self.package_path(&manifest.plugin_id, &manifest.version);
        std::fs::write(&pkg_path, &req.package_bytes)?;

        let entry = CatalogEntry {
            plugin_id: manifest.plugin_id.clone(),
            publisher: manifest.publisher.clone(),
            version: manifest.version.clone(),
            api_range: manifest.api_range.clone(),
            capabilities: manifest.capabilities.clone(),
            package_hash: hash,
            signature: req.signature_b64.clone(),
            published_at: now_unix_millis(),
            source: EntrySource::Catalog,
        };
        index.push(entry.clone());
        let text = serde_json::to_string_pretty(&index)?;
        std::fs::write(self.index_path(), text)?;

        Ok(entry)
    }

    /// Read the stored package bytes for (pluginId, version). `NotFound` when
    /// absent; the index entry's packageHash can be compared against
    /// `package_hash(&bytes)` to detect a `PackageHashMismatch`.
    pub fn read_package(&self, plugin_id: &str, version: &str) -> Result<Vec<u8>, CatalogError> {
        let path = self.package_path(plugin_id, version);
        if !path.exists() {
            return Err(CatalogError::NotFound(format!(
                "{plugin_id}@{version} package"
            )));
        }
        Ok(std::fs::read(&path)?)
    }

    /// Verify the stored package's hash against the index entry's packageHash.
    /// `PackageHashMismatch` when they differ.
    pub fn verify_package_hash(&self, plugin_id: &str, version: &str) -> Result<(), CatalogError> {
        let entry = self.get(plugin_id, version)?;
        if !safe(plugin_id,version){return Err(CatalogError::NotFound("invalid identity".into()))}
        let bytes = self.read_package(plugin_id, version)?;
        let actual = package_hash(&bytes);
        if actual != entry.package_hash {
            return Err(CatalogError::PackageHashMismatch(format!(
                "{plugin_id}@{version}: index {} but stored {actual}",
                entry.package_hash
            )));
        }
        Ok(())
    }

    /// Install a catalog package (T014 staged install + rollback): stage the
    /// package into a temp area → verify hash + signature + trust → snapshot
    /// into managed storage → flip the instance row. Any failure mid-stage
    /// discards the staged file and preserves the previous version (or no
    /// instance) — no half-installed state (contracts/catalog.md §Staged
    /// install).
    ///
    /// `store` is the plugin instance store; `staging_root` is a temp parent
    /// for the staging area. The staged package must contain a `manifest.json`
    /// + the entry-point wasm at the top of the staged folder (the package
    /// format mirrors a local install folder).
    pub fn install(
        &self,
        plugin_id: &str,
        version: &str,
        store: &PluginStore,
        staging_root: &Path,
    ) -> Result<clipperfeed_plugin_host::manifest::PluginManifest, CatalogError> {
        // 1. Load the index entry + stored package bytes.
        let entry = self.get(plugin_id, version)?;
        if !safe(plugin_id,version){return Err(CatalogError::NotFound("invalid identity".into()))}
        let bytes = self.read_package(plugin_id, version)?;

        // 2. Verify hash (index vs stored) + signature + trust BEFORE staging
        //    anything visible. A bad hash/signature/trust is refused here; the
        //    store and any prior version are untouched.
        let actual = package_hash(&bytes);
        if actual != entry.package_hash {
            return Err(CatalogError::PackageHashMismatch(format!(
                "{plugin_id}@{version}: index {} but stored {actual}",
                entry.package_hash
            )));
        }
        let trust = self.trust()?;
        let revoked = self.revoked()?;
        verify_package_trust(&trust, &revoked, &entry.publisher, &entry.signature, &bytes)
            .map_err(|e| match e {
                clipperfeed_plugin_host::trust::TrustError::UnknownPublisher(p) => {
                    CatalogError::UnknownPublisher(p)
                }
                clipperfeed_plugin_host::trust::TrustError::Revoked(p) => CatalogError::Revoked(p),
                clipperfeed_plugin_host::trust::TrustError::InvalidSignature(m) => {
                    CatalogError::InvalidSignature(m)
                }
                other => CatalogError::Trust(other),
            })?;

        // 3. Stage: write the package bytes into a fresh staging dir, then
        //    extract the manifest + entry point. The package is a ZIP archive
        //    (the publish side writes it); extract it into the staging dir.
        //    A staging failure discards the staging dir and preserves the
        //    previous version.
        let staging_dir = staging_root.join(uuid::Uuid::new_v4().to_string());
        if staging_dir.exists() {
            std::fs::remove_dir_all(&staging_dir)?;
        }
        let stage_result: std::io::Result<()> = (|| {
            std::fs::create_dir_all(&staging_dir)?;
            clipperfeed_plugin_host::catalog::extract_package(&bytes, &staging_dir)?;
            let m=validate_manifest_full(&std::fs::read_to_string(staging_dir.join("manifest.json"))?).map_err(std::io::Error::other)?;
            if m.plugin_id!=entry.plugin_id||m.version!=entry.version||m.publisher!=entry.publisher||m.api_range!=entry.api_range||m.capabilities!=entry.capabilities{return Err(std::io::Error::other("package identity mismatch"))}
            Ok(())
        })();
        if let Err(e) = stage_result {
            let _ = std::fs::remove_dir_all(&staging_dir);
            return Err(CatalogError::Io(e));
        }

        // 4. Snapshot into managed storage via the store (validates the
        //    manifest + apiRange, refuses a duplicate pluginId, copies the
        //    staged folder, inserts the row as catalog/verified). Any failure
        //    discards the staging dir; the prior version (if any) is preserved
        //    because the snapshot copy happens before the row flip and the
        //    store cleans up on insert failure.
        let result = store.install_from_staged(
            &staging_dir,
            clipperfeed_plugin_host::store::TrustState::Verified,
        );
        // Always clean the staging dir, success or failure.
        let _ = std::fs::remove_dir_all(&staging_dir);
        result.map_err(CatalogError::from)
    }
}

/// Current unix time in milliseconds (catalog publishedAt timestamps).
fn now_unix_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
fn safe(id:&str,v:&str)->bool{id.bytes().all(|c|c.is_ascii_alphanumeric()||b".-".contains(&c))&&semver::Version::parse(v).is_ok()}
