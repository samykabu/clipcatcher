use super::*;

/// The portable UUID is distinct from the OS directory identity used for
/// writer locks, revision checks and legacy receipts.
impl VaultService {
    pub fn portable_id(&self) -> Result<String> {
        self.plain_id(None)
    }

    /// Assign a fresh identity only to a confirmed copy of a plain vault.
    pub fn identify_copy(&self, expected: &str) -> Result<String> {
        self.plain_id(Some(expected))
    }

    fn plain_id(&self, copy: Option<&str>) -> Result<String> {
        let root = self.require_root_capability(false)?;
        let _writer = acquire_edit_writer(root.identity())?;
        let metadata = root.path.join(".clipperfeed");
        ensure_child_dir(&root, &metadata)?;
        let _guard = open_validated_dir(&metadata)?;
        let path = metadata.join("vault.json");
        if is_reparse_point(&path)? {
            return Err(Error::VaultReparsePoint(path));
        }
        if !path.try_exists().map_err(|e| Error::io(&path, e))? {
            let value = serde_json::json!({"version":1,"vaultId":uuid::Uuid::new_v4()});
            crate::config::create_file_staged(&path, value.to_string().as_bytes())
                .map_err(|e| Error::io(&path, e))?;
        }
        let bad = || Error::VaultIdentityMismatch { path: path.clone() };
        let bytes = bounded(&path, vault_crypto::MAX_METADATA)?;
        let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| bad())?;
        if value.get("publicKey").is_some() || value.get("public_key").is_some() {
            return vault_crypto::VaultInfo::parse(&bytes)
                .map(|v| v.id().to_string())
                .map_err(|_| bad());
        }
        if value["version"] != 1 {
            return Err(Error::NotSupported(
                "This vault needs a compatible unlock method.".into(),
            ));
        }
        let id = value["vaultId"].as_str().ok_or_else(bad)?;
        if !uuid::Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == id) {
            return Err(bad());
        }
        if let Some(expected) = copy {
            if id != expected { return Err(bad()); }
            let id = uuid::Uuid::new_v4().to_string();
            let mut updated = value;
            updated["vaultId"] = serde_json::json!(id);
            crate::config::atomic_write(&path,updated.to_string().as_bytes())?;
            return Ok(id);
        }
        Ok(id.to_owned())
    }

    /// Only abandoned browser-create stages are disposable. Edit stages and
    /// backups may be the sole surviving copy and belong to recovery.
    pub fn tidy_bridge_stages(&self) -> Result<()> {
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        fn descend(dir: ValidatedDirectory) -> Result<()> {
            for entry in fs::read_dir(dir.path())
                .map_err(|e| Error::io(dir.path(), e))?
                .flatten()
            {
                let path = entry.path();
                if is_reparse_point(&path)? {
                    continue;
                }
                if path.is_dir() {
                    descend(open_validated_dir(&path)?)?;
                } else if entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.strip_prefix("clipperfeed-new-bridge-clip.tmp.stage-"))
                    .is_some_and(is_uuid_shape)
                {
                    fs::remove_file(&path).map_err(|e| Error::io(&path, e))?;
                }
            }
            Ok(())
        }
        let clips = root.path.join(CLIPS_DIR);
        if is_reparse_point(&clips)? {
            return Err(Error::VaultReparsePoint(clips));
        }
        descend(open_validated_dir(&clips)?)
    }
}

/// Keep the validated directory handles alive through every metadata operation.
pub struct PrivateDirectory {
    _root: ValidatedDirectory,
    _meta: ValidatedDirectory,
    dir: ValidatedDirectory,
    /// The folders from the vault's root down to a folder's own inbox.
    _held: Vec<ValidatedDirectory>,
}

/// The folder with its own key that a destination is or lies in, as its key
/// files say on disk. Read without any key, so it is known while the vault
/// and the folder are locked.
pub struct KeyedFolder {
    /// Relative to `clips/`, with `/` between its parts, spelled as asked for.
    pub folder: String,
    /// The bytes of its `folder.json`. `None` when its key files are damaged.
    pub marker: Option<Vec<u8>>,
}
impl VaultService {
    pub(super) fn require_storage(&self, root: &ValidatedDirectory) -> Result<()> {
        let meta = root.path().join(".clipperfeed");
        let missing = || {
            if crate::storage::vault_encrypted(root.path()) {
                Err(Error::VaultIdentityMismatch { path: meta.clone() })
            } else {
                Ok(())
            }
        };
        if !meta.try_exists().map_err(|e| Error::io(&meta, e))? {
            return missing();
        }
        let _guard = open_validated_dir(&meta)?;
        let file = meta.join("vault.json");
        if !file.try_exists().map_err(|e| Error::io(&file, e))? {
            return missing();
        }
        let raw = bounded(&file, vault_crypto::MAX_METADATA)?;
        let data: serde_json::Value = serde_json::from_slice(&raw)
            .map_err(|_| Error::VaultIdentityMismatch { path: file.clone() })?;
        if crate::storage::vault_encrypted(root.path())
            || data.get("publicKey").is_some()
            || data.get("public_key").is_some()
        {
            crate::storage::check_manifest(root.path(), &raw)?;
        }
        Ok(())
    }

    pub fn private_directory(&self, name: &str) -> Result<PrivateDirectory> {
        if !matches!(name, "keys" | "inbox") {
            return Err(Error::VaultPathOutside(name.into()));
        }
        let root = self.require_root_capability(true)?;
        let path = root.path().join(".clipperfeed");
        ensure_child_dir(&root, &path)?;
        let meta = open_validated_dir(&path)?;
        let path = path.join(name);
        ensure_child_dir(&meta, &path)?;
        Ok(PrivateDirectory {
            _root: root,
            _meta: meta,
            dir: open_validated_dir(&path)?,
            _held: Vec::new(),
        })
    }

    /// The folder with its own key that `folder`, a destination below
    /// `clips/`, is or lies in. `None` for a destination no such folder holds.
    /// Nothing is created and no key is needed.
    pub fn keyed_folder_of(&self, folder: Option<&str>) -> Result<Option<KeyedFolder>> {
        use crate::folder_keys::{self, Mark};
        let Some(folder) = folder.filter(|folder| !folder.is_empty()) else {
            return Ok(None);
        };
        let root = self.vault_path().ok_or_else(|| Error::VaultNotFound { path: PathBuf::new() })?;
        let mut dir = root.join(CLIPS_DIR);
        let mut parts: Vec<&str> = Vec::new();
        for part in folder.split('/') {
            if matches!(part, "" | "." | "..") || part.contains(['\\', ':', '\0']) {
                return Err(Error::VaultPathOutside(folder.into()));
            }
            dir.push(part);
            parts.push(part);
            let marker = match folder_keys::mark(&dir) {
                // A remembered folder can lose its marker while offline. Never journal its saves as ordinary clips.
                Mark::None if crate::storage::folder_root(&dir).is_some() => None,
                Mark::None => continue,
                Mark::Keyed(_) => folder_keys::marker_bytes(&dir),
                Mark::Damaged => None,
            };
            return Ok(Some(KeyedFolder { folder: parts.join("/"), marker }));
        }
        Ok(None)
    }

    /// The inbox of the folder with its own key at `folder`, a path below
    /// `clips/`: `<folder>/.clipperfeed/inbox`. The folder and its key files
    /// must be there; only the inbox directory itself is made. Every folder on
    /// the way is held open and none may be a link.
    pub fn folder_inbox(&self, folder: &str) -> Result<PrivateDirectory> {
        use crate::folder_keys::{self, Mark, KEY_DIR};
        if folder.is_empty() {
            return Err(Error::VaultPathOutside(folder.into()));
        }
        validate_bridge_destination_segments(Some(folder))?;
        let root = self.require_root_capability(true)?;
        let held = files::open_parents(&root, &format!("{CLIPS_DIR}/{folder}"))?;
        let dir = held.last().map(|d| d.path().to_path_buf()).ok_or_else(|| Error::VaultPathOutside(folder.into()))?;
        if !matches!(folder_keys::mark(&dir), Mark::Keyed(_)) {
            return Err(Error::FolderDamaged(dir));
        }
        let own = dir.join(KEY_DIR);
        if is_reparse_point(&own)? {
            return Err(Error::VaultReparsePoint(own));
        }
        let meta = open_validated_dir(&own)?;
        let path = own.join("inbox");
        ensure_child_dir(&meta, &path)?;
        Ok(PrivateDirectory {
            _root: root,
            _meta: meta,
            dir: open_validated_dir(&path)?,
            _held: held,
        })
    }
    pub fn initialize_encryption(
        &self,
        vault: &vault_crypto::Vault,
        phrase: &str,
    ) -> Result<zeroize::Zeroizing<String>> {
        let dir = self.private_directory("keys")?;
        let _writer = acquire_edit_writer(dir._root.identity())?;
        let bad = || Error::VaultIdentityMismatch {
            path: dir._root.path.clone(),
        };
        let manifest = dir._meta.path.join("vault.json");
        let old: serde_json::Value = serde_json::from_slice(&dir.manifest()?).map_err(|_| bad())?;
        if old != serde_json::json!({"version":1,"vaultId":vault.info().id()}) {
            return Err(bad());
        }
        let pass = vault.wrap_passphrase(phrase).map_err(|_| bad())?;
        let (key, wrap) = vault.wrap_recovery().map_err(|_| bad())?;
        dir.create("passphrase.age", &pass)?;
        dir.create("recovery.age", &wrap)?;
        crate::config::atomic_write(&manifest, &vault.info().json())?;
        Ok(key)
    }
    pub fn save_attachment(&self, folder: &str, name: &str, bytes: &[u8]) -> Result<PathBuf> {
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        self.require_storage(&root)?;
        let dir = self.resolve_subdir_capability(&root, Some(folder))?;
        if name.is_empty()
            || name.starts_with('.')
            || name.contains(['/', '\\', ':'])
            || name.ends_with([' ', '.'])
            || is_markdown(Path::new(name))
        {
            return Err(Error::VaultPathOutside(name.into()));
        }
        let path = dir.path.join(if crate::storage::sealed_at(&dir.path) {
            format!("{name}.age")
        } else {
            name.to_owned()
        });
        let data = crate::storage::encode(&path, bytes)?;
        crate::config::create_file_staged(&path, &data).map_err(|e| Error::io(&path, e))?;
        Ok(path)
    }
}
fn inbox_name(name: &str) -> bool {
    name.strip_suffix(".age").is_some_and(is_uuid_shape)
}

fn inbox_stage(name: &str) -> Option<&str> {
    let (target, token) = name.strip_prefix("clipperfeed-")?.split_once(".stage-")?;
    (inbox_name(target) && is_uuid_shape(token)).then_some(target)
}

impl PrivateDirectory {
    pub fn begin_save(&self, stage: &str) -> Result<fs::File> {
        if inbox_stage(stage).is_none() {
            return Err(Error::VaultPathOutside(stage.into()));
        }
        let path = self.path(stage)?;
        fs::File::create_new(&path).map_err(|e| Error::io(&path, e))
    }

    pub fn publish_save(&self, stage: &str) -> Result<()> {
        let name = inbox_stage(stage).ok_or_else(|| Error::VaultPathOutside(stage.into()))?;
        let path = self.path(stage)?;
        files::rename_no_clobber(&path, &self.path(name)?).map_err(|e| Error::io(&path, e))
    }

    fn path(&self, name: &str) -> Result<PathBuf> {
        if !matches!(name, "passphrase.age" | "recovery.age")
            && !inbox_name(name) && inbox_stage(name).is_none()
        {
            return Err(Error::VaultPathOutside(name.into()));
        }
        let path = self.dir.path.join(name);
        if is_reparse_point(&path)? {
            return Err(Error::VaultReparsePoint(path));
        }
        Ok(path)
    }
    pub fn switch_manifest(&self, expected:&[u8], next:&[u8])->Result<()> {
        let _writer=acquire_edit_writer(self._root.identity())?;
        let path=self._meta.path.join("vault.json");
        let disk=self.manifest()?;
        if disk==next{return Ok(())}
        if disk!=expected{return Err(edit_conflict(&path))}
        crate::config::atomic_write(&path,next)
    }
    pub fn remove_wrap(&self,name:&str)->Result<()>{
        if !matches!(name,"passphrase.age"|"recovery.age"){return Err(Error::VaultPathOutside(name.into()))}
        let path=self.path(name)?;
        if path.try_exists().map_err(|e|Error::io(&path,e))?{fs::remove_file(&path).map_err(|e|Error::io(&path,e))?}
        Ok(())
    }
    pub fn manifest(&self) -> Result<Vec<u8>> {
        bounded(
            &self._meta.path.join("vault.json"),
            vault_crypto::MAX_METADATA,
        )
    }
    pub fn names(&self) -> Result<Vec<String>> {
        Ok(read_dir_guarded(&self.dir)
            .map_err(|e| Error::io(self.dir.path(), e))?
            .into_iter()
            .filter_map(|e| {
                let s = e.file_name().into_string().ok()?;
                (inbox_name(&s) || inbox_stage(&s).is_some()).then_some(s)
            })
            .collect())
    }
    pub fn read(&self, name: &str, max: usize) -> Result<Vec<u8>> {
        bounded(&self.path(name)?, max)
    }
    pub fn create(&self, name: &str, data: &[u8]) -> Result<()> {
        let path = self.path(name)?;
        crate::config::create_file_staged(&path, data).map_err(|e| Error::io(&path, e))
    }
    pub fn recover_wrap(&self, db: &rusqlite::Connection) -> migrate::Result<()> {
        use rusqlite::OptionalExtension;
        db.execute_batch("CREATE TABLE IF NOT EXISTS pending_wrap(id INTEGER PRIMARY KEY CHECK(id=1),token TEXT,data BLOB)")?;
        let pending: Option<(String, Vec<u8>)> = db.query_row(
            "SELECT token,data FROM pending_wrap", [], |r| Ok((r.get(0)?,r.get(1)?))
        ).optional()?;
        if let Some((token, data)) = pending {
            let token = uuid::Uuid::parse_str(&token)?;
            let stage = self.dir.path.join(format!(".{token}.wrap"));
            if stage.try_exists()? {
                migrate::retire_prefix(&stage, &data)?;
            }
            db.execute("DELETE FROM pending_wrap", [])?;
        }
        Ok(())
    }

    pub fn replace_wrap(&self, db: &rusqlite::Connection, name: &str, data: &[u8]) -> migrate::Result<()> {
        use std::io::Write;
        if !matches!(name, "passphrase.age" | "recovery.age") || data.len() > vault_crypto::MAX_WRAP {
            return Err("invalid key wrap".into());
        }
        self.recover_wrap(db)?;
        let path = self.path(name)?;
        let token = uuid::Uuid::new_v4();
        let stage = self.dir.path.join(format!(".{token}.wrap"));
        db.execute("INSERT INTO pending_wrap VALUES(1,?,?)", rusqlite::params![token.to_string(), data])?;
        let mut file = fs::File::create_new(&stage)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        if bounded(&stage, vault_crypto::MAX_WRAP)? != data {
            return Err("changed stage".into());
        }
        fs::rename(stage, path)?;
        db.execute("DELETE FROM pending_wrap", [])?;
        Ok(())
    }

    // Old atomic writes had no ownership record. Preserve their exact bytes in the keyed database.
    pub fn archive_wrap_stages(&self, local: &rusqlite::Connection) -> migrate::Result<()> {
        use std::io::Read;
        for entry in read_dir_guarded(&self.dir)? {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !["clipperfeed-passphrase.age.tmp-", "clipperfeed-recovery.age.tmp-"]
                .iter().any(|prefix| name.strip_prefix(prefix).is_some_and(is_uuid_shape)) {
                continue;
            }
            let path = entry.path();
            if !entry.file_type()?.is_file() || is_reparse_point(&path)? { continue; }
            let mut file = files::open_to_remove(&path)?;
            let mut data = Vec::new();
            std::io::Read::take(&mut file, vault_crypto::MAX_WRAP as u64 + 1).read_to_end(&mut data)?;
            if data.len() > vault_crypto::MAX_WRAP || data.windows(b"-> clipperfeed-auth".len()).any(|w| w == b"-> clipperfeed-auth") {
                continue;
            }
            local.execute_batch("CREATE TABLE IF NOT EXISTS settings_conflicts(name TEXT, data BLOB, PRIMARY KEY(name,data))")?;
            local.execute("INSERT OR IGNORE INTO settings_conflicts VALUES(?,?)", rusqlite::params![name, data])?;
            files::remove_open(file, &path)?;
        }
        Ok(())
    }

    pub fn discard_unreadable(&self, name: &str, max: usize) -> Result<()> {
        if !inbox_name(name) && inbox_stage(name).is_none() {
            return Err(Error::VaultPathOutside(name.into()));
        }
        let path = self.path(name)?;
        let mut file = files::open_to_remove(&path).map_err(|e| Error::io(&path,e))?;
        use std::io::Read;
        if (&mut file).take(max as u64+1).read_to_end(&mut Vec::new()).is_ok_and(|len| len <= max) {
            return Err(edit_conflict(&path));
        }
        files::remove_open(file,&path).map_err(|e| Error::io(&path,e))
    }
    pub fn discard(&self, name: &str, hash: &str) -> Result<()> {
        if !inbox_name(name) && inbox_stage(name).is_none() {
            return Err(Error::VaultPathOutside(name.into()));
        }
        let path = self.path(name)?;
        let mut file = files::open_to_remove(&path).map_err(|e| Error::io(&path, e))?;
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        std::io::copy(&mut file, &mut digest).map_err(|e| Error::io(&path, e))?;
        if format!("{:x}", digest.finalize()) != hash {
            return Err(edit_conflict(&path));
        }
        files::remove_open(file, &path).map_err(|e| Error::io(&path, e))
    }
}
pub(super) fn bounded(path: &Path, max: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    if is_reparse_point(path)? {
        return Err(Error::VaultReparsePoint(path.into()));
    }
    let mut data = vec![];
    open_edit_file(path, EditAccess::Read)
        .and_then(|f| f.take(max as u64 + 1).read_to_end(&mut data))
        .map_err(|e| Error::io(path, e))?;
    if data.len() > max {
        return Err(Error::NotSupported("File too large".into()));
    }
    Ok(data)
}
