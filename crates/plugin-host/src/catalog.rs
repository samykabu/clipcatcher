use std::path::Path;
/// Extract a published package (a ZIP archive) into `dest`, bounding file count
/// and total bytes (mirrors the store's snapshot bounds). A malformed archive
/// or a path-traversal entry is an error; the caller discards the staging dir.
pub fn extract_package(bytes: &[u8], dest: &Path) -> std::io::Result<()> {
    use std::io::Read;
    use zip::ZipArchive;

    let mut cursor = std::io::Cursor::new(bytes);
    let mut archive = ZipArchive::new(&mut cursor).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("package is not a zip: {e}"),
        )
    })?;
    const MAX_FILES: usize = 4096;
    const MAX_BYTES: usize = 64 * 1024 * 1024;
    let mut file_count = 0usize;
    let mut total = 0usize;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("zip entry {i}: {e}"),
            )
        })?;
        let name = entry.enclosed_name().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("zip entry {i} has an unsafe path"),
            )
        })?;
        file_count += 1;
        if file_count > MAX_FILES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("package exceeds the {MAX_FILES} file limit"),
            ));
        }
        if entry.is_symlink()
            || entry.name().contains([':', '\\'])
            || entry
                .name()
                .split('/')
                .any(|part| part.ends_with([' ', '.']))
        {
            return Err(std::io::Error::other("Invalid archive path"));
        }
        let out_path = dest.join(name);
        if entry.is_dir() {
            std::fs::create_dir_all(&out_path)?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut buf = Vec::new();
        entry
            .take((MAX_BYTES - total + 1) as u64)
            .read_to_end(&mut buf)?;
        total += buf.len();
        if total > MAX_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("package exceeds the {MAX_BYTES} byte limit"),
            ));
        }
        std::io::Write::write_all(&mut std::fs::File::create_new(&out_path)?, &buf)?;
    }
    Ok(())
}

use crate::{declarations::rows, package_hash, PluginManifest, PluginRuntime, PluginStore};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Utc};
use ring::signature::{UnparsedPublicKey, ED25519};
use rusqlite::OptionalExtension;
use serde_json::{json, Value as V};
use std::io::Read;
use std::time::Duration;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Root {
    pub version: u64,
    pub keys: [String; 2],
    pub catalog_key: String,
}
#[derive(Clone)]
pub struct Catalog {
    base: url::Url,
    anchor: Root,
    client: reqwest::blocking::Client,
}
fn signed(keys: &[String], bytes: &[u8], signatures: &[String]) -> bool {
    keys.iter().any(|key| {
        STANDARD.decode(key).is_ok_and(|key| {
            let verifier = UnparsedPublicKey::new(&ED25519, key);
            signatures.iter().any(|s| {
                STANDARD
                    .decode(s)
                    .is_ok_and(|sig| verifier.verify(bytes, &sig).is_ok())
            })
        })
    })
}
fn rotate(current: &Root, bytes: &[u8], sigs: &[String]) -> Result<Root> {
    let next: Root = serde_json::from_slice(bytes)?;
    ensure!(
        next.version == current.version.checked_add(1).context("Root overflow")?
            && next.keys[0] != next.keys[1]
            && signed(&current.keys, bytes, sigs)
            && signed(&next.keys, bytes, sigs),
        "Invalid root change"
    );
    Ok(next)
}
fn fresh(index: &V) -> Result<()> {
    let stamp = |k: &str| -> Result<DateTime<Utc>> {
        Ok(index[k].as_str().context("Missing date")?.parse()?)
    };
    let (issued, expires) = (stamp("issued")?, stamp("expires")?);
    let now = Utc::now();
    ensure!(
        issued <= now && now < expires && expires - issued <= chrono::Duration::days(30),
        "Catalog expired or not yet valid"
    );
    Ok(())
}
fn verify(root: &Root, bytes: &[u8], sig: &[String], old: &V) -> Result<V> {
    ensure!(
        signed(std::slice::from_ref(&root.catalog_key), bytes, sig),
        "Invalid catalog signature"
    );
    let index: V = serde_json::from_slice(bytes)?;
    let serial = index["serial"].as_u64().context("Missing serial")?;
    let previous = old["serial"].as_u64().unwrap_or(0);
    ensure!(
        serial > previous || (serial == previous && index == *old),
        "Old catalog"
    );
    ensure!(
        index["format"] == 1
            && index["plugins"].is_array()
            && index["publishers"].is_object()
            && index["revoked"].is_array(),
        "Invalid index"
    );
    for r in rows(&index["revoked"]) {
        ensure!(
            r["reason"].is_string()
                && (r["pluginId"].is_string()
                    || r["publisher"].is_string()
                    || r["sha256"].is_string()),
            "Invalid revocation"
        )
    }
    for p in rows(&index["plugins"]) {
        ensure!(
            p["pluginId"]
                .as_str()
                .is_some_and(crate::manifest::is_valid_plugin_id)
                && p["publisher"].is_string()
                && p["versions"].is_array(),
            "Invalid entry"
        );
        for v in rows(&p["versions"]) {
            semver::Version::parse(v["version"].as_str().context("Version")?)?;
            hash(&v["package"])?;
        }
    }
    fresh(&index)?;
    Ok(index)
}
fn hash(blob: &V) -> Result<&str> {
    blob["sha256"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("Invalid digest")
}
fn revoked<'a>(index: &'a V, m: &PluginManifest, digest: &str) -> Option<&'a str> {
    revocation(index, &m.plugin_id, &m.publisher, &m.version, digest)
}

pub(crate) fn revocation<'a>(index: &'a V, id: &str, publisher: &str, version: &str, digest: &str) -> Option<&'a str> {
    rows(&index["revoked"])
        .iter()
        .find(|r| {
            let versions = &r["versions"];
            r.get("publisher").is_none_or(|x| x == publisher)
                && r.get("pluginId").is_none_or(|x| x == id)
                && r.get("sha256").is_none_or(|x| x == digest)
                && (versions.is_null()
                    || versions == "*"
                    || versions == version
                    || rows(versions).contains(&json!(version))
                    || versions.as_str().is_some_and(|range| {
                        if semver::Version::parse(range).is_ok() { return false; }
                        semver::VersionReq::parse(range).is_ok_and(|r| {
                            semver::Version::parse(version).is_ok_and(|v| r.matches(&v))
                        })
                    }))
        })
        .and_then(|r| r["reason"].as_str())
}
/// One at a time: a refresh that puts a new index in force and turns off what
/// it revokes, and an installer from its last look at the index until the new
/// release is in place and running. Whichever comes second sees what the first
/// did: the installer a revocation, the refresh the new release. It is taken
/// before a runtime's store, never while holding one, and covers every
/// runtime of the app, since they share the index and the packages.
static IN_FORCE: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn in_force() -> std::sync::MutexGuard<'static, ()> {
    IN_FORCE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
pub fn cached(store: &PluginStore) -> Result<V> {
    let db = store.conn();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS signed_catalog(id INTEGER PRIMARY KEY, data TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS installed_hash(plugin TEXT PRIMARY KEY, digest TEXT NOT NULL)",
    )?;
    let data: Option<String> = db
        .query_row("SELECT data FROM signed_catalog WHERE id=1", [], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(match data {
        Some(text) => serde_json::from_str(&text)?,
        None => V::Null,
    })
}
/// Counts the indexes put in force in this process. A loaded plugin looks at
/// the index again when this has moved (`runtime::Gate`).
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(crate) fn generation() -> u64 {
    GENERATION.load(std::sync::atomic::Ordering::SeqCst)
}
/// Whether the index in force revokes the release of `m` that is in place.
/// For any connection to the app's database, so no runtime is needed.
pub(crate) fn revoked_in(db: &rusqlite::Connection, m: &PluginManifest) -> Result<bool> {
    // No index was ever loaded into this database: nothing is revoked.
    if !db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='signed_catalog')", [], |r| r.get::<_, bool>(0))? {
        return Ok(false);
    }
    let data: Option<String> = db
        .query_row("SELECT data FROM signed_catalog WHERE id=1", [], |r| r.get(0))
        .optional()?;
    let Some(data) = data else { return Ok(false) };
    let cache: V = serde_json::from_str(&data)?;
    let digest: String = db
        .query_row("SELECT digest FROM installed_hash WHERE plugin=?", [&m.plugin_id], |r| r.get(0))
        .optional()?
        .unwrap_or_default();
    Ok(revoked(&cache["index"], m, &digest).is_some())
}
/// Turn off what the index in force revokes, in this runtime. Under `in_force`.
fn drop_revoked(rt: &PluginRuntime) -> Result<()> {
    // Read first: the store is not held while each plugin is looked at.
    let instances = rt.store().list_instances()?;
    for i in instances {
        if let Ok(m) = rt.manifest(&i.plugin_id) {
            let blocked = check(&rt.store(), &m).is_err();
            if blocked {
                rt.revoke(&m.plugin_id);
            }
        }
    }
    Ok(())
}
/// The same for a runtime that did not fetch the index itself: the vault was
/// switched while another runtime's refresh was on its way.
pub fn reconcile(rt: &PluginRuntime) -> Result<()> {
    let _one = in_force();
    drop_revoked(rt)
}
pub(crate) fn check(store: &PluginStore, m: &PluginManifest) -> Result<()> {
    let cache = cached(store)?;
    let digest: String = store
        .conn()
        .query_row(
            "SELECT digest FROM installed_hash WHERE plugin=?",
            [&m.plugin_id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or_default();
    ensure!(
        revoked(&cache["index"], m, &digest).is_none(),
        "Plugin revoked"
    );
    Ok(())
}
impl Catalog {
    pub fn new(base: &str, anchor: Root) -> Result<Self> {
        let base = url::Url::parse(base)?;
        ensure!(
            base.scheme() == "https"
                || (cfg!(test) && base.scheme() == "http" && base.host_str() == Some("127.0.0.1")),
            "Catalog needs HTTPS"
        );
        ensure!(
            base.path().ends_with('/') && base.username().is_empty() && base.password().is_none(),
            "Invalid catalog base"
        );
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()?;
        Ok(Self {
            base,
            anchor,
            client,
        })
    }
    fn get(&self, path: &str, limit: u64) -> Result<Vec<u8>> {
        let url = self.base.join(path)?;
        ensure!(url.origin() == self.base.origin(), "Invalid host");
        let response = self.client.get(url).send()?;
        ensure!(
            response.status() == reqwest::StatusCode::OK,
            "Catalog unavailable"
        );
        let mut data = vec![];
        response.take(limit + 1).read_to_end(&mut data)?;
        ensure!(data.len() as u64 <= limit, "Download too large");
        Ok(data)
    }
    fn document(&self, name: &str) -> Result<(Vec<u8>, Vec<String>)> {
        let bytes = self.get(&format!("{name}.json"), 4 << 20)?;
        let signatures = self.get(&format!("{name}.sig"), 4096)?;
        Ok((bytes, serde_json::from_slice(&signatures)?))
    }
    pub fn refresh(&self, rt: &PluginRuntime) -> Result<V> {
        let old = cached(&rt.store())?;
        let mut root = if old.is_null() {
            self.anchor.clone()
        } else {
            serde_json::from_value(old["root"].clone())?
        };
        let (bytes, sigs) = self.document("root")?;
        let latest: Root = serde_json::from_slice(&bytes)?;
        ensure!(
            latest.version >= root.version && latest.version - root.version <= 64,
            "Invalid root version"
        );
        while latest.version - root.version > 1 {
            let (b, s) = self.document(&format!("root.{}", root.version + 1))?;
            root = rotate(&root, &b, &s)?
        }
        if latest.version > root.version {
            root = rotate(&root, &bytes, &sigs)?
        } else {
            ensure!(
                signed(&root.keys, &bytes, &sigs)
                    && serde_json::to_value(&root)? == serde_json::to_value(latest)?,
                "Invalid root"
            )
        }
        let (bytes, sigs) = self.document("catalog")?;
        let index = verify(&root, &bytes, &sigs, &old["index"])?;
        let cache = json!({"root":root,"index":index,"checked":Utc::now().to_rfc3339()});
        let _one = in_force();
        {
            let store = rt.store();
            ensure!(cached(&store)? == old, "Catalog changed");
            store.conn().execute(
                "INSERT OR REPLACE INTO signed_catalog VALUES(1,?)",
                [cache.to_string()],
            )?;
            // After the commit, so whoever sees the new count finds the new index.
            GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        drop_revoked(rt)?;
        Ok(cache)
    }
    fn blob(&self, meta: &V, folder: &str, ext: &str, limit: u64) -> Result<Vec<u8>> {
        let digest = hash(meta)?;
        let size = meta["size"].as_u64().context("Missing size")?;
        ensure!(size <= limit, "Too large");
        let bytes = self.get(&format!("{folder}/{digest}.{ext}"), size)?;
        ensure!(
            bytes.len() as u64 == size && package_hash(&bytes) == digest,
            "Download mismatch"
        );
        Ok(bytes)
    }
    // Only fetch content named by the last verified index. Cache by digest so
    // an offline lookup cannot show another version's write-up or artwork.
    pub fn details(&self, rt: &PluginRuntime, id: &str) -> Result<V> {
        let cache = cached(&rt.store())?;
        let entry = rows(&cache["index"]["plugins"])
            .iter()
            .find(|p| p["pluginId"] == id)
            .context("Unknown plugin")?;
        let data = self.asset(rt, &entry["details"], "plugins", "json", 512 * 1024)?;
        let details: V = serde_json::from_slice(&data)?;
        let mut pictures = Vec::new();
        for meta in rows(&details["pictures"]).iter().take(6) {
            let bytes = self.asset(rt, meta, "pictures", "webp", 2 << 20)?;
            ensure!(
                bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
                "Invalid image"
            );
            pictures.push(format!("data:image/webp;base64,{}", STANDARD.encode(bytes)));
        }
        Ok(json!({"details":details,"pictures":pictures}))
    }
    fn asset(
        &self,
        rt: &PluginRuntime,
        meta: &V,
        folder: &str,
        ext: &str,
        limit: u64,
    ) -> Result<Vec<u8>> {
        let digest = hash(meta)?;
        {
            let store = rt.store();
            store.conn().execute_batch("CREATE TABLE IF NOT EXISTS catalog_assets(digest TEXT PRIMARY KEY,bytes BLOB NOT NULL)")?;
            let hit: Option<Vec<u8>> = store
                .conn()
                .query_row(
                    "SELECT bytes FROM catalog_assets WHERE digest=? AND length(bytes)<=?",
                    rusqlite::params![digest, limit as i64],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(bytes) = hit {
                if package_hash(&bytes) == digest && meta["size"] == bytes.len() {
                    return Ok(bytes);
                }
            }
        }
        let bytes = self.blob(meta, folder, ext, limit)?;
        rt.store().conn().execute(
            "INSERT OR REPLACE INTO catalog_assets VALUES(?,?)",
            rusqlite::params![digest, &bytes],
        )?;
        Ok(bytes)
    }
    pub fn install(&self, rt: &PluginRuntime, id: &str, version: &str) -> Result<PluginManifest> {
        self.install_reviewed(rt, id, version, None)
    }
    pub fn install_reviewed(
        &self,
        rt: &PluginRuntime,
        id: &str,
        version: &str,
        review: Option<(&str, &[String])>,
    ) -> Result<PluginManifest> {
        let cache = cached(&rt.store())?;
        let index = &cache["index"];
        fresh(index)?;
        let p = rows(&index["plugins"])
            .iter()
            .find(|p| p["pluginId"] == id)
            .context("Unknown plugin")?;
        let v = rows(&p["versions"])
            .iter()
            .find(|v| v["version"] == version)
            .context("Unknown version")?;
        let meta = &v["package"];
        let bytes = self.blob(meta, "packages", "cfplugin", 32 << 20)?;
        let publisher = p["publisher"].as_str().context("Publisher")?;
        let sig = meta["publisherSignature"]
            .as_str()
            .context("Missing signature")?;
        ensure!(
            rows(&index["publishers"][publisher]["keys"])
                .iter()
                .filter_map(V::as_str)
                .any(|k| crate::verify_signature(k, sig, &bytes).is_ok()),
            "Invalid publisher signature"
        );
        let stage = tempfile::tempdir_in(rt.store().managed_root())?;
        extract_package(&bytes, stage.path())?;
        let m = crate::validate_manifest_full(&std::fs::read_to_string(
            stage.path().join("manifest.json"),
        )?)?;
        ensure!(
            m.plugin_id == id
                && m.version == version
                && m.publisher == publisher
                && v["apiRange"] == m.api_range
                && v["permissions"] == permissions(&m),
            "Package differs from index"
        );
        let digest = hash(meta)?;
        // From here to the end no refresh can change the index or miss this release.
        let _one = in_force();
        ensure!(revoked(index, &m, digest).is_none(), "Revoked package");
        ensure!(cache == cached(&rt.store())?, "Catalog changed");
        fresh(index)?;
        if let Some((vault, approved)) = review {
            ensure!(
                !vault.is_empty() && approved == m.approval(),
                "Review permissions again"
            );
        }
        rt.install_verified(stage.path(), &m, digest, review.map(|r| r.0))?;
        Ok(m)
    }
}
pub fn permissions(m: &PluginManifest) -> V {
    json!({"capabilities":m.capabilities,"hosts":rows(&m.raw["network"]["hosts"]),"approval":m.approval()})
}

#[cfg(any(test, feature="catalog-test-server"))]
#[doc(hidden)]
pub mod tests {
    use super::*;
    use ring::{
        rand::SystemRandom,
        signature::{Ed25519KeyPair, KeyPair},
    };
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };
    #[cfg(test)]
    use std::sync::Arc;
    fn key() -> Ed25519KeyPair {
        let der = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        Ed25519KeyPair::from_pkcs8(der.as_ref()).unwrap()
    }
    fn public(k: &Ed25519KeyPair) -> String {
        STANDARD.encode(k.public_key().as_ref())
    }
    fn sign(k: &Ed25519KeyPair, b: &[u8]) -> String {
        STANDARD.encode(k.sign(b).as_ref())
    }
    #[test]
    fn signed_loopback_catalog() {
        let (a, b, c) = (key(), key(), key());
        let root = Root {
            version: 1,
            keys: [public(&a), public(&b)],
            catalog_key: public(&c),
        };
        let next = Root {
            version: 2,
            keys: [public(&c), public(&key())],
            catalog_key: public(&b),
        };
        let doc = serde_json::to_vec(&next).unwrap();
        assert!(rotate(&root, &doc, &[sign(&a, &doc)]).is_err());
        assert!(rotate(&root, &doc, &[sign(&a, &doc), sign(&c, &doc)]).is_ok());
        let root_bytes = serde_json::to_vec(&root).unwrap();
        let now = Utc::now();
        let mut index = json!({"format":1,"serial":2,"issued":now.to_rfc3339(),"expires":(now+chrono::Duration::days(1)).to_rfc3339(),"publishers":{},"plugins":[],"revoked":[]});
        let bytes = serde_json::to_vec(&index).unwrap();
        let sig = sign(&c, &bytes);
        assert!(verify(&root, &bytes, &[sign(&a, &bytes)], &V::Null).is_err());
        assert!(verify(&root, &bytes, &[sig.clone()], &json!({"serial":3})).is_err());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let root_sig = serde_json::to_vec(&[sign(&a, &root_bytes)]).unwrap();
            for (file, data) in [
                ("root.json", root_bytes),
                ("root.sig", root_sig),
                ("catalog.json", bytes),
                ("catalog.sig", serde_json::to_vec(&[sig]).unwrap()),
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&socket).read_line(&mut line).unwrap();
                assert!(line.starts_with(&format!("GET /{file} ")));
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    data.len()
                )
                .unwrap();
                socket.write_all(&data).unwrap();
            }
        });
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("db");
        let runtime = PluginRuntime::new(
            PluginStore::open(&db, &tmp.path().join("managed")).unwrap(),
            Arc::new(crate::PluginBus::new()),
            Arc::new(crate::Broker::new(|_| panic!())),
            db,
        );
        let catalog = Catalog::new(&base, root).unwrap();
        assert_eq!(catalog.refresh(&runtime).unwrap()["index"], index);
        server.join().unwrap();
        assert!(catalog.refresh(&runtime).is_err());
        assert_eq!(cached(&runtime.store()).unwrap()["index"], index);
        index["expires"] = json!(now.to_rfc3339());
        assert!(fresh(&index).is_err());
    }

    fn package(m: &V, wasm: &[u8]) -> Vec<u8> {
        use std::io::Cursor;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in [
            ("manifest.json", m.to_string().into_bytes()),
            ("diagrams.wasm", wasm.to_vec()),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }
    // Test-only loopback publisher. Keep the production HTTPS constructor unchanged.
    #[cfg(feature="catalog-test-server")]
    pub fn serve() -> Catalog {
        use sha2::{Digest, Sha256};
        let k = key();
        let root = Root {version:1, keys:[public(&k),public(&key())], catalog_key:public(&k)};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/",listener.local_addr().unwrap());
        let mut client=Catalog::new("https://example.invalid/",root.clone()).unwrap();
        client.base=url::Url::parse(&base).unwrap();
        let raw:V=serde_json::from_str(include_str!("../../../plugins/diagrams/dist/manifest.json")).unwrap();
        let wasm=include_bytes!("../../../plugins/diagrams/dist/diagrams.wasm");
        let mut packages=std::collections::HashMap::new();
        let mut versions=vec![];
        let now=Utc::now();
        for version in ["1.2.1","1.2.2"] {
            let mut raw=raw.clone();
            raw["version"]=version.into();
            let m=crate::validate_manifest_full(&raw.to_string()).unwrap();
            let bytes=package(&raw,wasm);
            let digest=package_hash(&bytes);
            versions.push(json!({"version":version,"published":now.to_rfc3339(),"apiRange":m.api_range,"permissions":permissions(&m),"package":{"sha256":digest,"size":bytes.len(),"publisherSignature":sign(&k,&Sha256::digest(&bytes))}}));
            packages.insert(format!("/packages/{digest}.cfplugin"),bytes);
        }
        let index=json!({"format":1,"serial":1,"issued":now.to_rfc3339(),"expires":(now+chrono::Duration::days(1)).to_rfc3339(),"publishers":{"example-dev":{"keys":[public(&k)]}},"plugins":[{"pluginId":raw["pluginId"],"name":"Diagrams","summary":"Diagram tools","category":"editing","publisher":"example-dev","versions":versions}],"revoked":[]});
        for (name,bytes) in [("root",serde_json::to_vec(&root).unwrap()),("catalog",serde_json::to_vec(&index).unwrap())] {
            packages.insert(format!("/{name}.sig"), json!([sign(&k,&bytes)]).to_string().into_bytes());
            packages.insert(format!("/{name}.json"),bytes);
        }
        std::thread::spawn(move||{
            for stream in listener.incoming().take(18) {
                let mut socket=stream.unwrap();
                let mut line=String::new();
                BufReader::new(&socket).read_line(&mut line).unwrap();
                let bytes=&packages[line.split_whitespace().nth(1).unwrap()];
                write!(socket,"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",bytes.len()).unwrap();
                socket.write_all(bytes).unwrap();
            }
        });
        client
    }

    #[test]
    fn verified_install_update_rollback_and_revocation() {
        use sha2::{Digest, Sha256};
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("db");
        let rt = PluginRuntime::new(
            PluginStore::open(&db, &tmp.path().join("managed")).unwrap(),
            Arc::new(crate::PluginBus::new()),
            Arc::new(crate::Broker::new(|_| panic!())),
            db,
        );
        let k = key();
        let root = Root {
            version: 1,
            keys: [public(&k), public(&key())],
            catalog_key: public(&k),
        };
        let mut raw: V =
            serde_json::from_str(include_str!("../../../plugins/diagrams/dist/manifest.json"))
                .unwrap();
        let wasm = include_bytes!("../../../plugins/diagrams/dist/diagrams.wasm");
        let id = "dev.example.diagrams";
        for n in 1..=7 {
            raw["version"] = json!(format!("1.0.{n}"));
            if n == 5 {
                raw["capabilities"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!("editor.document.read"));
            }
            if n == 6 {
                raw["capabilities"].as_array_mut().unwrap().pop();
            }
            let m = crate::validate_manifest_full(&raw.to_string()).unwrap();
            let bytes = package(&raw, if n == 3 { b"bad" } else { wasm });
            let digest = package_hash(&bytes);
            let sig = sign(&k, &Sha256::digest(&bytes));
            let mut entry = json!({"version":m.version,"apiRange":m.api_range,"permissions":permissions(&m),"package":{"sha256":digest,"size":bytes.len(),"publisherSignature":sig}});
            if n == 2 {
                entry["permissions"]["capabilities"] = json!([])
            }
            let now = Utc::now();
            let mut index = json!({"format":1,"serial":n,"issued":now.to_rfc3339(),"expires":(now+chrono::Duration::days(1)).to_rfc3339(),"publishers":{"example-dev":{"keys":[public(&k)]}},"plugins":[{"pluginId":id,"publisher":"example-dev","versions":[entry]}],"revoked":[]});
            if n == 7 {
                index["revoked"] = json!([{"pluginId":id,"versions":"*","reason":"Removed"}])
            }
            let root_bytes = serde_json::to_vec(&root).unwrap();
            let index_bytes = serde_json::to_vec(&index).unwrap();
            let mut files = vec![
                root_bytes.clone(),
                json!([sign(&k, &root_bytes)]).to_string().into_bytes(),
                index_bytes.clone(),
                json!([sign(&k, &index_bytes)]).to_string().into_bytes(),
            ];
            if n != 7 {
                files.push(if n == 6 { bytes[..30].to_vec() } else { bytes })
            }
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}/", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                for data in files {
                    let (mut socket, _) = listener.accept().unwrap();
                    let mut line = String::new();
                    BufReader::new(&socket).read_line(&mut line).unwrap();
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                        data.len()
                    )
                    .unwrap();
                    socket.write_all(&data).unwrap();
                }
            });
            let client = Catalog::new(&base, root.clone()).unwrap();
            client.refresh(&rt).unwrap();
            if n == 7 {
                assert!(!rt.is_loaded(id));
                assert!(rt.enable(id).is_err());
            } else {
                let result = client.install(&rt, id, &m.version);
                if n == 1 || n == 4 {
                    result.unwrap();
                } else {
                    assert!(result.is_err())
                }
                if n == 1 {
                    assert!(!rt.is_loaded(id));
                    rt.approve("one", id, &m.version, &m.approval()).unwrap();
                }
                assert_eq!(
                    rt.manifest(id).unwrap().version,
                    if n < 4 { "1.0.1" } else { "1.0.4" }
                );
                assert!(rt.is_loaded(id));
                let rt_manifest_for_test = rt.manifest(id).unwrap();
                assert!(rt.store().allowed("one", &rt_manifest_for_test).unwrap());
            }
            server.join().unwrap();
        }
    }

    /// Starts at once and keeps nothing.
    #[cfg(test)]
    const QUICK: &str = r#"(module (memory (export "memory") 1)
      (func (export "alloc") (param i32) (result i32) (i32.const 1024))
      (func (export "dealloc") (param i32 i32))
      (func (export "init") (param i32 i32) (result i32) (i32.const 0)))"#;
    /// `init` keeps "init" in its state, then asks the hub two thousand times.
    #[cfg(test)]
    const SLOW: &str = r#"(module
      (import "host" "host_set_state" (func $keep (param i32 i32 i32 i32) (result i32)))
      (import "host" "host_get_state" (func $get (param i32 i32 i32 i32) (result i32)))
      (memory (export "memory") 1)
      (data (i32.const 0) "init")
      (func (export "alloc") (param i32) (result i32) (i32.const 1024))
      (func (export "dealloc") (param i32 i32))
      (func (export "init") (param i32 i32) (result i32) (local $n i32)
        (drop (call $keep (i32.const 0) (i32.const 4) (i32.const 0) (i32.const 4)))
        (loop $again
          (drop (call $get (i32.const 0) (i32.const 4) (i32.const 512) (i32.const 516)))
          (local.set $n (i32.add (local.get $n) (i32.const 1)))
          (br_if $again (i32.lt_u (local.get $n) (i32.const 2000))))
        (i32.const 0)))"#;
    #[cfg(test)]
    const DIAGRAMS: &str = "dev.example.diagrams";

    /// A publisher whose catalog can change while a test runs.
    #[cfg(test)]
    struct Shop {
        key: Ed25519KeyPair,
        root: Root,
        base: String,
        files: Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>>,
        serial: u64,
        versions: Vec<V>,
    }
    #[cfg(test)]
    impl Shop {
        fn new() -> Self {
            let (key, spare) = (key(), key());
            let root = Root { version: 1, keys: [public(&key), public(&spare)], catalog_key: public(&key) };
            let files = Arc::new(std::sync::Mutex::new(std::collections::HashMap::<String, Vec<u8>>::new()));
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}/", listener.local_addr().unwrap());
            let served = Arc::clone(&files);
            std::thread::spawn(move || {
                for socket in listener.incoming() {
                    let Ok(mut socket) = socket else { break };
                    let mut line = String::new();
                    if BufReader::new(&socket).read_line(&mut line).is_err() {
                        continue;
                    }
                    let path = line.split_whitespace().nth(1).unwrap_or_default();
                    let bytes = served.lock().unwrap().get(path).cloned();
                    let _ = match bytes {
                        Some(bytes) => write!(socket, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", bytes.len())
                            .and_then(|_| socket.write_all(&bytes)),
                        None => write!(socket, "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"),
                    };
                }
            });
            Self { key, root, base, files, serial: 0, versions: vec![] }
        }
        fn client(&self) -> Catalog {
            Catalog::new(&self.base, self.root.clone()).unwrap()
        }
        /// Offer a release of Diagrams with this program. Gives its digest.
        fn release(&mut self, version: &str, wat: &str) -> String {
            self.release_with(version, wat, &[])
        }
        /// As `release`, asking for these permissions as well.
        fn release_with(&mut self, version: &str, wat: &str, more: &[&str]) -> String {
            use sha2::{Digest, Sha256};
            let mut raw: V = serde_json::from_str(include_str!("../../../plugins/diagrams/dist/manifest.json")).unwrap();
            raw["version"] = version.into();
            raw["capabilities"].as_array_mut().unwrap().extend(more.iter().map(|cap| json!(cap)));
            let m = crate::validate_manifest_full(&raw.to_string()).unwrap();
            let bytes = package(&raw, &wat::parse_str(wat).unwrap());
            let digest = package_hash(&bytes);
            self.versions.push(json!({"version":version,"apiRange":m.api_range,"permissions":permissions(&m),
                "package":{"sha256":digest,"size":bytes.len(),"publisherSignature":sign(&self.key,&Sha256::digest(&bytes))}}));
            self.files.lock().unwrap().insert(format!("/packages/{digest}.cfplugin"), bytes);
            digest
        }
        /// Sign and publish the next index.
        fn publish(&mut self, revoked: V) {
            self.serial += 1;
            let now = Utc::now();
            let index = json!({"format":1,"serial":self.serial,"issued":now.to_rfc3339(),"expires":(now+chrono::Duration::days(1)).to_rfc3339(),
                "publishers":{"example-dev":{"keys":[public(&self.key)]}},
                "plugins":[{"pluginId":DIAGRAMS,"publisher":"example-dev","versions":self.versions}],"revoked":revoked});
            let mut files = self.files.lock().unwrap();
            for (name, bytes) in [("root", serde_json::to_vec(&self.root).unwrap()), ("catalog", serde_json::to_vec(&index).unwrap())] {
                files.insert(format!("/{name}.sig"), json!([sign(&self.key, &bytes)]).to_string().into_bytes());
                files.insert(format!("/{name}.json"), bytes);
            }
        }
    }
    #[cfg(test)]
    fn host(dir: &Path) -> Arc<PluginRuntime> {
        let db = dir.join("db");
        Arc::new(PluginRuntime::new(
            PluginStore::open(&db, &dir.join("managed")).unwrap(),
            Arc::new(crate::PluginBus::new()),
            Arc::new(crate::Broker::new(|_| panic!())),
            db,
        ))
    }
    /// What the guest's `init` kept: empty until it has run.
    #[cfg(test)]
    fn started(rt: &PluginRuntime) -> bool {
        // With a vault bound, a plugin's state is kept apart for each vault.
        [DIAGRAMS.to_owned(), format!("{DIAGRAMS}/one")].iter()
            .any(|place| !crate::StateStore::new(rt.store().conn()).get(place, "init").unwrap().is_empty())
    }

    /// Review 2, finding 2: a release revoked by its digest while its update is
    /// under way must not be the one that runs afterwards.
    #[test]
    fn review_revoked_while_updating_is_not_activated() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = host(tmp.path());
        let mut shop = Shop::new();
        shop.release("1.0.1", QUICK);
        shop.publish(json!([]));
        let client = shop.client();
        client.refresh(&rt).unwrap();
        let m = client.install(&rt, DIAGRAMS, "1.0.1").unwrap();
        rt.approve("one", DIAGRAMS, &m.version, &m.approval()).unwrap();
        assert!(rt.is_loaded(DIAGRAMS));

        let two = shop.release("1.0.2", SLOW);
        shop.publish(json!([]));
        client.refresh(&rt).unwrap();
        let (installer, updating) = (client.clone(), Arc::clone(&rt));
        let update = std::thread::spawn(move || installer.install(&updating, DIAGRAMS, "1.0.2").map(|_| ()));
        let patience = std::time::Instant::now() + Duration::from_secs(30);
        while !started(&rt) {
            assert!(std::time::Instant::now() < patience, "the update never started");
            std::thread::sleep(Duration::from_millis(5));
        }
        // The installer has made its last check of the index. Now the release is revoked.
        shop.publish(json!([{"sha256":two,"reason":"Removed"}]));
        client.refresh(&rt).unwrap();
        let _ = update.join().unwrap();
        assert!(!rt.is_loaded(DIAGRAMS), "a revoked release is running");
        assert!(rt.enable(DIAGRAMS).is_err(), "a revoked release can be turned on");
    }

    /// Review 2, finding 4: a plugin that is off updates without being allowed
    /// here, runs nothing, and still needs the permission to be turned on.
    #[test]
    fn review_a_plugin_that_is_off_updates_without_starting() {
        // No vault bound, a vault that never allowed the plugin, and the
        // app's own runtime while every vault is locked.
        for vault in [None, Some(Some("one")), Some(None)] {
            let tmp = tempfile::tempdir().unwrap();
            let rt = host(tmp.path());
            if let Some(vault) = vault {
                rt.bind_vault(Arc::new(move || vault.map(str::to_owned)));
            }
            let mut shop = Shop::new();
            shop.release("1.0.1", QUICK);
            shop.release("1.0.2", SLOW);
            shop.publish(json!([]));
            let client = shop.client();
            client.refresh(&rt).unwrap();
            client.install(&rt, DIAGRAMS, "1.0.1").unwrap();
            let m = client.install(&rt, DIAGRAMS, "1.0.2").unwrap();
            assert_eq!(rt.manifest(DIAGRAMS).unwrap().version, "1.0.2");
            assert!(!rt.is_loaded(DIAGRAMS) && !started(&rt), "the update ran the plugin");
            assert!(!rt.store().allowed("one", &m).unwrap());
            assert!(rt.enable(DIAGRAMS).is_err(), "turned on without permission");
            if vault == Some(None) {
                assert!(rt.approve("one", DIAGRAMS, &m.version, &m.approval()).is_err(), "allowed while locked");
                continue;
            }
            rt.approve("one", DIAGRAMS, &m.version, &m.approval()).unwrap();
            assert!(rt.is_loaded(DIAGRAMS) && started(&rt));
        }
    }

    /// Compiles, but `init` says no.
    #[cfg(test)]
    const BROKEN: &str = r#"(module (memory (export "memory") 1)
      (func (export "alloc") (param i32) (result i32) (i32.const 1024))
      (func (export "dealloc") (param i32 i32))
      (func (export "init") (param i32 i32) (result i32) (i32.const 1)))"#;
    /// Keeps "seen" in its state for every saved clip and every command.
    #[cfg(test)]
    const LISTENS: &str = r#"(module
      (import "host" "host_set_state" (func $keep (param i32 i32 i32 i32) (result i32)))
      (memory (export "memory") 1)
      (data (i32.const 0) "seen")
      (func (export "alloc") (param i32) (result i32) (i32.const 1024))
      (func (export "dealloc") (param i32 i32))
      (func (export "init") (param i32 i32) (result i32) (i32.const 0))
      (func (export "on_clip_saved") (param i32 i32) (result i32)
        (call $keep (i32.const 0) (i32.const 4) (i32.const 0) (i32.const 4)))
      (func (export "on_make_diagram") (param i32 i32) (result i32)
        (call $keep (i32.const 0) (i32.const 4) (i32.const 0) (i32.const 4))))"#;
    #[cfg(test)]
    fn seen(rt: &PluginRuntime) -> bool {
        !crate::StateStore::new(rt.store().conn()).get(DIAGRAMS, "seen").unwrap().is_empty()
    }

    /// Review 3, finding 1: a revocation that one runtime puts in force also
    /// ends the plugin in another runtime that loaded it under the old index.
    #[test]
    fn review_a_revocation_reaches_every_runtime() {
        let tmp = tempfile::tempdir().unwrap();
        let old = host(tmp.path());
        let mut shop = Shop::new();
        let one = shop.release_with("1.0.1", LISTENS, &["events.clip.saved"]);
        shop.publish(json!([]));
        let client = shop.client();
        client.refresh(&old).unwrap();
        let m = client.install(&old, DIAGRAMS, "1.0.1").unwrap();
        old.approve("one", DIAGRAMS, &m.version, &m.approval()).unwrap();
        // The vault is switched while the old runtime's refresh is on its way.
        let new = host(tmp.path());
        assert_eq!(new.reload_enabled().unwrap(), 1);
        shop.publish(json!([{"sha256":one,"reason":"Removed"}]));
        client.refresh(&old).unwrap();
        assert!(!old.is_loaded(DIAGRAMS));

        new.bus().emit(crate::PluginEventType::ClipSaved, json!({"itemId":"c1"}));
        assert!(new.bus().wait_for_deliveries(1, Duration::from_secs(30)));
        assert!(!seen(&new), "a revoked plugin got an event");
        assert!(new.dispatch_command(DIAGRAMS, "make-diagram", b"{}").is_err(), "a revoked plugin ran a command");
        assert!(!seen(&new) && !new.is_loaded(DIAGRAMS));
    }

    /// Review 3, finding 4: an update of a plugin that is off is on trial until
    /// it has started once. If it can't, the last release that could is back.
    #[test]
    fn review_an_update_that_cannot_start_gives_way_to_the_last_that_did() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = host(tmp.path());
        let folders = || std::fs::read_dir(tmp.path().join("managed")).unwrap().count();
        let mut shop = Shop::new();
        shop.release("1.0.1", QUICK);
        shop.publish(json!([]));
        let client = shop.client();
        client.refresh(&rt).unwrap();
        let m = client.install(&rt, DIAGRAMS, "1.0.1").unwrap();
        rt.approve("one", DIAGRAMS, &m.version, &m.approval()).unwrap();
        rt.disable(DIAGRAMS).unwrap();

        shop.release("1.0.2", BROKEN);
        shop.publish(json!([]));
        client.refresh(&rt).unwrap();
        client.install(&rt, DIAGRAMS, "1.0.2").unwrap();
        assert_eq!(rt.manifest(DIAGRAMS).unwrap().version, "1.0.2");
        rt.enable(DIAGRAMS).unwrap();
        assert!(rt.is_loaded(DIAGRAMS));
        assert_eq!(rt.manifest(DIAGRAMS).unwrap().version, "1.0.1");
        assert!(rt.store().allowed("one", &m).unwrap());
        assert_eq!(folders(), 1, "the release that failed is still on disk");

        // A release that starts takes its place for good.
        rt.disable(DIAGRAMS).unwrap();
        shop.release("1.0.3", QUICK);
        shop.publish(json!([]));
        client.refresh(&rt).unwrap();
        client.install(&rt, DIAGRAMS, "1.0.3").unwrap();
        assert_eq!(folders(), 2, "the last working release is kept until the new one has started");
        rt.enable(DIAGRAMS).unwrap();
        assert!(rt.is_loaded(DIAGRAMS));
        assert_eq!(rt.manifest(DIAGRAMS).unwrap().version, "1.0.3");
        assert_eq!(folders(), 1);
    }

    /// Review 3, finding 5: the release that follows a revoked one is verified.
    #[test]
    fn review_the_release_after_a_revoked_one_is_not_revoked() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = host(tmp.path());
        let mut shop = Shop::new();
        let one = shop.release("1.0.1", QUICK);
        shop.publish(json!([]));
        let client = shop.client();
        client.refresh(&rt).unwrap();
        let m = client.install(&rt, DIAGRAMS, "1.0.1").unwrap();
        rt.approve("one", DIAGRAMS, &m.version, &m.approval()).unwrap();
        shop.release("1.0.2", QUICK);
        shop.publish(json!([{"sha256":one,"reason":"Removed"}]));
        client.refresh(&rt).unwrap();
        let trust = || rt.store().get_instance(DIAGRAMS).unwrap().unwrap().trust_state;
        assert_eq!(trust(), crate::TrustState::Revoked);
        assert_eq!(rt.detail(None, DIAGRAMS).unwrap()["state"], "revoked");

        client.install(&rt, DIAGRAMS, "1.0.2").unwrap();
        assert_eq!(trust(), crate::TrustState::Verified);
        assert_ne!(rt.detail(None, DIAGRAMS).unwrap()["state"], "revoked");
        rt.enable(DIAGRAMS).unwrap();
        assert!(rt.is_loaded(DIAGRAMS));
        assert_eq!(rt.manifest(DIAGRAMS).unwrap().version, "1.0.2");
    }
}
