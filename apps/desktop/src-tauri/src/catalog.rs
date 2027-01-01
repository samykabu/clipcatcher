//! The app database contains only the catalog and app-level preferences.
//! Session data is opened only after any legacy move has finished.
use crate::services::ClipError;
use clipperfeed_core::VaultService;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};
use tauri::{Emitter, Manager};

type Result<T> = std::result::Result<T, ClipError>;
pub(crate) fn failed(_: impl std::fmt::Display) -> ClipError {
    ClipError::new("storage_failure", "Could not open vault storage.")
}
pub(crate) fn changed() -> ClipError {
    ClipError::new("vault_changed", "The active vault has changed.")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Entry {
    pub(crate) vault_id: String,
    pub(crate) name: String,
    pub(crate) path: PathBuf,
}

pub(crate) struct Catalog {
    pub(crate) base: PathBuf,
    pub(crate) db: Mutex<Connection>,
    pub(crate) privacy: crate::privacy::Privacy,
    pub(crate) active: Mutex<Option<String>>,
    pub(crate) generation: i64,
    pub(crate) switching: std::sync::atomic::AtomicBool,
}

impl Catalog {
    pub(crate) fn protected_destination(&self, dest: &Path) -> Result<bool> {
        if clipperfeed_core::storage::sealed_at(dest) {
            return Ok(true);
        }
        for entry in self.list()? {
            if !self.protected(&entry) {
                continue;
            }
            let root = match entry.path.canonicalize() {
                Ok(path) => path,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(failed(error)),
            };
            if dest.starts_with(root) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn open(base: &Path) -> Result<Self> {
        let db = Connection::open(base.join("app.db")).map_err(failed)?;
        crate::migration::folder_job::schema(&db)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS vaults(id TEXT PRIMARY KEY, name TEXT NOT NULL, path TEXT UNIQUE NOT NULL);
        CREATE TABLE IF NOT EXISTS hello(id TEXT PRIMARY KEY,blob BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS device(id TEXT PRIMARY KEY,blob BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS pins(id TEXT PRIMARY KEY, manifest BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS inbox_meta(vault TEXT,request TEXT,kind TEXT,saved TEXT,PRIMARY KEY(vault,request));
        CREATE TABLE IF NOT EXISTS inbox(vault TEXT, request TEXT, name TEXT, digest TEXT, state TEXT, PRIMARY KEY(vault,request));
        CREATE TABLE IF NOT EXISTS session(singleton INTEGER PRIMARY KEY CHECK(singleton=1), active TEXT, generation INTEGER NOT NULL, migration TEXT);
        CREATE TABLE IF NOT EXISTS arrivals(vault TEXT NOT NULL,folder TEXT NOT NULL,at INTEGER NOT NULL,kind TEXT NOT NULL,count INTEGER NOT NULL,locked INTEGER NOT NULL,name TEXT);
        INSERT OR IGNORE INTO session VALUES(1,NULL,0,NULL);
        CREATE TABLE IF NOT EXISTS app_settings(key TEXT PRIMARY KEY,value TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS folders(vault TEXT NOT NULL, id TEXT NOT NULL, path TEXT NOT NULL, state TEXT NOT NULL, job TEXT, PRIMARY KEY(vault,id));
        UPDATE session SET generation=generation+1;").map_err(failed)?;
        for column in ["folder", "place", "clip_digest"] {
            if !db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('inbox') WHERE name=?)", [column], |r| r.get::<_,bool>(0)).map_err(failed)? {
                db.execute_batch(&format!("ALTER TABLE inbox ADD COLUMN {column} TEXT")).map_err(failed)?;
            }
        }
        let (mut active, generation, migration): (Option<String>, i64, Option<String>) = db
            .query_row("SELECT active,generation,migration FROM session", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(failed)?;
        let config = base.join("config.json");
        if migration.is_none() && active.is_none() {
            let vault = VaultService::new(Some(&config)).map_err(failed)?;
            if let Some(path) = vault.vault_path() {
                let id = vault.portable_id().map_err(failed)?;

                let tx = db.unchecked_transaction().map_err(failed)?;
                tx.execute(
                    "INSERT INTO vaults VALUES(?1,?2,?3)",
                    params![id, basename(path), path.to_string_lossy()],
                )
                .map_err(failed)?;
                tx.execute("UPDATE session SET active=?1,migration=?1", [&id])
                    .map_err(failed)?;
                tx.commit().map_err(failed)?;
                active = Some(id);
            }
        }
        if let Some(id) = migration
            .or_else(|| active.clone())
            .filter(|id| !id.is_empty())
        {
            move_legacy(base, &directory(base, &id)?)?;
            db.execute("UPDATE session SET migration='' ", [])
                .map_err(failed)?;
        }
        let catalog = Self {
            base: base.into(),
            db: Mutex::new(db),
            active: Mutex::new(active),
            generation,
            privacy: Default::default(),
            switching: Default::default(),
        };
        // Before anything walks or writes a vault: the protected folders this computer remembers
        // are closed from the start, also one whose key files vanished while the app was not running.
        crate::sealed_folders::announce(&catalog)?;
        if let Some(id) = &catalog.active() {
            let config = catalog.dir()?.join("config.json");
            let vault = VaultService::new(Some(&config)).map_err(failed)?;
            if vault.portable_id().as_ref().ok() == Some(id) {
                crate::migration::recover(&catalog,&catalog.entry(id)?)?;
                if catalog.pin(id)?.is_some() {
                    catalog.privacy.locked.store(true, Ordering::Release);
                    clipperfeed_core::storage::bind(vault.vault_path().ok_or_else(changed)?,&catalog.dir()?.join("vault.db"),None);
                } else if vault_crypto::VaultInfo::parse(&vault.private_directory("keys").map_err(failed)?.manifest().map_err(failed)?).is_ok() {
                    return Err(changed())
                }
                let _ = vault.tidy_bridge_stages();
            } else {
                // Keep the picker usable when a removable drive disappears.
                catalog.close_selection()?;
                *catalog.active.lock().unwrap() = None;
            }
        }
        let pending = {
            let db = catalog.db.lock().map_err(failed)?;
            let mut stmt = db.prepare("SELECT DISTINCT vault FROM inbox WHERE state IN ('pending','removing') OR state LIKE 'writing:%'").map_err(failed)?;
            let rows = stmt.query_map([], |r| r.get::<_,String>(0)).map_err(failed)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(failed)?
        };
        for id in pending {
            // An offline drive must not block startup. Retry on the next inbox scan.
            if let Ok(e) = catalog.entry(&id) {
                let _ = crate::inbox::recover(&catalog, &e);
            }
        }
        Ok(catalog)
    }
    pub(crate) fn active(&self) -> Option<String> {
        self.active.lock().unwrap().clone()
    }
    pub(crate) fn app_db(&self) -> PathBuf {
        self.base.join("app.db")
    }
    pub(crate) fn dir(&self) -> Result<PathBuf> {
        match &self.active() {
            Some(id) => directory(&self.base, id),
            None => Ok(self.base.clone()),
        }
    }
    /// The vaults as the browser extension is told. `state`: also how far each one is encrypted
    /// (`encryption`, and `encryptedPercent` while it is partly so), as the window is told. Only
    /// for a request that asked for it: an extension that does not know these two refuses a list
    /// that carries them. `encrypted` and `locked` mean what they always meant.
    pub(crate) fn bridge_list(&self, state: bool) -> Result<Vec<Value>> {
        Ok({let mut entries=self.list()?; let active=self.active(); entries.sort_by_key(|e|active.as_ref()!=Some(&e.vault_id)); entries}.iter().take(64).map(|e|{
            let mut vault=json!({"vaultId":e.vault_id,"name":bridge_name(&e.name),"open":self.active().as_ref()==Some(&e.vault_id),"encrypted":self.protected(e),"locked":self.entry_locked(e),"available":e.path.is_dir(),"waiting":self.waiting(e)});
            if state {
                match crate::migration::partial(self,e) {
                    Some(percent)=>{vault["encryption"]=json!("partial");vault["encryptedPercent"]=json!(percent.min(100));}
                    None=>vault["encryption"]=json!(if self.protected(e){"full"}else{"none"}),
                }
            }
            vault
        }).collect())
    }

    pub(crate) fn list(&self) -> Result<Vec<Entry>> {
        let db = self.db.lock().map_err(failed)?;
        let mut stmt = db
            .prepare("SELECT id,name,path FROM vaults ORDER BY name COLLATE NOCASE,id")
            .map_err(failed)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Entry {
                    vault_id: r.get(0)?,
                    name: r.get(1)?,
                    path: r.get::<_, String>(2)?.into(),
                })
            })
            .map_err(failed)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(failed)
    }
    pub(crate) fn register(&self, path: &Path, name: Option<&str>) -> Result<Entry> {
        if !path.is_absolute() {
            return Err(ClipError::new(
                "invalid_input",
                "Choose an absolute folder.",
            ));
        }
        self.register_choice(path, name, None)
    }
    fn register_choice(
        &self,
        path: &Path,
        name: Option<&str>,
        duplicate: Option<&str>,
    ) -> Result<Entry> {
        let name = name.map(checked_name).transpose()?;
        let scratch = self
            .base
            .join(format!("choose-{}.json", uuid::Uuid::new_v4()));
        let mut vault = VaultService::new(Some(&scratch)).map_err(failed)?;
        let choice = vault.choose_vault(path, Some(&scratch));
        let _ = fs::remove_file(&scratch);
        choice.map_err(failed)?;
        let mut id = vault.portable_id().map_err(failed)?;
        let path = vault.vault_path().ok_or_else(changed)?.to_owned();
        let existing = self
            .list()?
            .into_iter()
            .find(|e| e.vault_id == id || e.path == path);
        if let Some(old) = existing {
            if old.path == path && old.vault_id == id {
                return Ok(old);
            }
            if old.vault_id != id || old.path.canonicalize().ok().as_ref() == Some(&path) {
                return Err(changed());
            }
            match duplicate {
                Some("copied") => id = vault.identify_copy(&id).map_err(failed)?,
                Some("moved") if self.active().as_ref() != Some(&id) => {
                    let dir = directory(&self.base, &id)?;
                    vault
                        .choose_vault(&path, Some(&dir.join("config.json")))
                        .map_err(failed)?;
                    self.db
                        .lock()
                        .map_err(failed)?
                        .execute(
                            "UPDATE vaults SET path=?1 WHERE id=?2",
                            params![path.to_string_lossy(), id],
                        )
                        .map_err(failed)?;
                    return Ok(Entry { path, ..old });
                }
                _ => {
                    return Err(ClipError::new(
                        "already_exists",
                        "Specify whether this vault moved or was copied.",
                    ))
                }
            }
        }
        let name = name.unwrap_or_else(|| basename(&path));
        let dir = directory(&self.base, &id)?;
        vault
            .choose_vault(&path, Some(&dir.join("config.json")))
            .map_err(failed)?;
        self.db
            .lock()
            .map_err(failed)?
            .execute(
                "INSERT INTO vaults VALUES(?1,?2,?3)",
                params![id, name, path.to_string_lossy()],
            )
            .map_err(failed)?;
        Ok(Entry {
            vault_id: id,
            name,
            path,
        })
    }
}
const NAME_LIMIT: usize = 120;

fn checked_name(raw: &str) -> Result<String> {
    let name = raw.trim();
    if name.is_empty() || name.chars().count() > NAME_LIMIT {
        return Err(ClipError::new("invalid_input", "Choose a vault name of 1 to 120 characters."));
    }
    Ok(name.to_owned())
}

pub(crate) fn bridge_name(raw: &str) -> String {
    let name = raw.trim();
    if name.is_empty() { return "Vault".into(); }
    name.chars().take(NAME_LIMIT).collect()
}

fn basename(path: &Path) -> String {
    bridge_name(&path.file_name().unwrap_or_default().to_string_lossy())
}
pub(crate) fn directory(base: &Path, id: &str) -> Result<PathBuf> {
    if !uuid::Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id) {
        return Err(changed());
    }
    let dir = base.join("vaults").join(id);
    fs::create_dir_all(&dir).map_err(failed)?;
    Ok(dir)
}

/// Same-volume rename keeps the exact file. The migration destination is
/// committed before the first rename. A restart skips each completed step.
fn move_legacy(base: &Path, dir: &Path) -> Result<()> {
    let old = base.join("clipperfeed.db");
    if old.try_exists().map_err(failed)? {
        let db = Connection::open(&old).map_err(failed)?;
        let busy: i64 = db
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
            .map_err(failed)?;
        let check: String = db
            .query_row("PRAGMA quick_check", [], |r| r.get(0))
            .map_err(failed)?;
        if busy != 0 || check != "ok" {
            return Err(failed("database busy"));
        }
        db.close().map_err(|(_, err)| failed(err))?;
    }
    for name in [
        "clipperfeed.db",
        "config.json",
        "read-later.json",
        "favorites.json",
        "deleted-clips",
        "pictures",
        "pdf.json",
        "clipperfeed-vault-recovery.json",
    ] {
        let src = base.join(name);
        let dst = dir.join(if name == "clipperfeed.db" {
            "vault.db"
        } else {
            name
        });
        if src.try_exists().map_err(failed)? {
            if dst.try_exists().map_err(failed)? {
                return Err(failed("conflicting files"));
            }
            fs::rename(src, dst).map_err(failed)?;
        }
    }
    Ok(())
}

use serde_json::{json, Value};
use std::sync::atomic::Ordering;

impl Catalog {
    pub(crate) fn check(&self, args: &Value) -> Result<()> {
        let scope = args
            .get("request")
            .or_else(|| args.get("session"))
            .unwrap_or(args);
        if self.locked() {return Err(self.refusal())}
        if self.switching.load(Ordering::Acquire)
            || self.active().is_none()
            || scope["vaultId"].as_str() != self.active().as_deref()
            || scope
                .get("generation")
                .is_some_and(|g| g.as_i64() != Some(self.epoch()))
        {
            return Err(changed());
        }
        if !self
            .list()?
            .iter()
            .any(|e| Some(&e.vault_id) == self.active().as_ref() && e.path.is_dir())
        {
            return Err(ClipError::new(
                "vault_unavailable",
                "The vault folder is unavailable.",
            ));
        }
        Ok(())
    }

    fn close_selection(&self) -> Result<()> {
        self.db
            .lock()
            .map_err(failed)?
            .execute("UPDATE session SET active=NULL", [])
            .map_err(failed)?;
        Ok(())
    }
    pub(crate) fn select(&self, id: &str) -> Result<()> {
        let entry = self
            .list()?
            .into_iter()
            .find(|e| e.vault_id == id)
            .ok_or_else(changed)?;
        let dir = directory(&self.base, id)?;
        let vault = VaultService::new(Some(&dir.join("config.json"))).map_err(failed)?;
        if vault.vault_path() != Some(entry.path.as_path())
            || vault.portable_id().map_err(failed)? != id
        {
            return Err(changed());
        }
        self.db
            .lock()
            .map_err(failed)?
            .execute(
                // Only startup's legacy config discovery can nominate a migration.
                "UPDATE session SET active=?1,migration=coalesce(migration,'')",
                [id],
            )
            .map_err(failed)?;
        Ok(())
    }
}

/// Commands a test wants refused, as if the write had failed.
#[cfg(debug_assertions)]
fn probe_fails(command: &str) -> bool {
    std::env::var_os("CF_PROBE_ROOT")
        .and_then(|root| std::fs::read_to_string(std::path::PathBuf::from(root).join("probe-fail.txt")).ok())
        .is_some_and(|text| text.lines().any(|line| line.trim() == command))
}
/// Commands a test wants answered late, as a write into a slow folder: `name milliseconds` a line.
#[cfg(debug_assertions)]
fn probe_slow(command: &str) -> Option<std::time::Duration> {
    let text = std::env::var_os("CF_PROBE_ROOT")
        .and_then(|root| std::fs::read_to_string(std::path::PathBuf::from(root).join("probe-slow.txt")).ok())?;
    text.lines().find_map(|line| {
        let (name, wait) = line.trim().split_once(' ')?;
        (name == command).then(|| wait.trim().parse().ok().map(std::time::Duration::from_millis))?
    })
}
/// Under the probe nothing leaves the app: a chooser answers with the next line of a file the test wrote
/// (no line means cancelled), and what would open another program is only written down.
#[cfg(debug_assertions)]
pub(crate) fn probe_outside(command: &str) -> Option<serde_json::Value> {
    let root = std::path::PathBuf::from(std::env::var_os("CF_PROBE_ROOT")?);
    match command {
        "app_pick_folder" | "app_pick_file" => {
            let file = root.join("probe-picks.txt");
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            let mut lines = text.lines();
            let first = lines.next().filter(|line| !line.is_empty()).map(str::to_owned);
            let _ = std::fs::write(&file, lines.collect::<Vec<_>>().join("\n"));
            Some(serde_json::json!({ "path": first }))
        }
        "app_open_address" | "app_reveal_data_folder" | "vault_reveal" | "folder_reveal"
        | "clip_show_in_folder" | "trash_reveal" | "pdf_show" | "agent_client_setup" => {
            use std::io::Write;
            if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(root.join("probe-opened.txt")) {
                let _ = writeln!(file, "{command}");
            }
            Some(serde_json::Value::Null)
        }
        _ => None,
    }
}

pub(crate) fn gate(
    next: impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static,
) -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    let next = std::sync::Arc::new(next);
    move |invoke| {
        // For tests of a write that is slow: the commands named in `probe-slow.txt` are answered
        // after the wait written beside them, on a thread of their own. Only in a debug build that
        // was started as a probe.
        #[cfg(debug_assertions)]
        if crate::probing() {
            if let Some(wait) = probe_slow(invoke.message.command()) {
                let next = next.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(wait);
                    pass(&*next, invoke);
                });
                return true;
            }
        }
        pass(&*next, invoke)
    }
}
fn pass(next: &impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool, invoke: tauri::ipc::Invoke<tauri::Wry>) -> bool {
    {
        let command = invoke.message.command();
        #[cfg(debug_assertions)]
        // Folder choices go through the same session checks as a native selection.
        if crate::probing() && command != "app_pick_folder" {
            // For tests of a write that fails: the commands named in `probe-fail.txt` are refused.
            // Only in a debug build that was started as a probe; a release build has no such door.
            if probe_fails(command) {
                invoke.resolver.reject(ClipError::new("storage_failure", "The change could not be saved. Try again."));
                return true;
            }
            if let Some(answer) = probe_outside(command) {
                invoke.resolver.resolve(answer);
                return true;
            }
        }
        // `flush_done` is the window's answer to the app itself: it names no vault and is also sent
        // at the start, when the vault may be locked.
        if !matches!(command, "flush_done" | "flush_state" | "app_quit" | "vault_unlock" | "vault_lock" | "passphrase_check" | "encryption_status"
            | "recovery_key_confirm" | "vaults_list" | "session_get" | "vault_scan" | "vault_add"
            | "vault_create" | "vault_open" | "vault_remove" | "vault_rename"
            | "vault_remove_undo" | "app_settings_get" | "app_settings_set" | "app_info"
            | "app_pick_folder" | "app_pick_file" | "app_open_address" | "vault_reveal"
            | "update_state" | "update_check" | "update_download" | "update_cancel" | "update_later"
            | "update_install" | "whats_new" | "whats_new_seen"
            | "obsidian_vaults" | "obsidian_scan" | "obsidian_import_state" | "obsidian_import_start" | "obsidian_import_pause" | "obsidian_import_resume"
            | "obsidian_import_stop" | "obsidian_import_retry" | "obsidian_import_dismiss" | "obsidian_import_report")
            && invoke.message.webview().try_state::<Catalog>().is_some_and(|c| c.locked()) {
            // Locked, or about to be (a lock that is owed): the second says so, not "locked".
            let refusal = invoke.message.webview().try_state::<Catalog>().map(|c| c.refusal()).unwrap_or_else(crate::privacy::locked);
            invoke.resolver.reject(refusal);
            return true;
        }
        if !matches!(
            command,
            "flush_done" | "flush_state" | "app_quit" | "vault_unlock" | "vault_lock" | "passphrase_check" | "encryption_status" | "recovery_key_confirm"
                | "job_pause" | "job_resume"
                | "vaults_list"
                | "session_get"
                | "vault_scan"
                | "vault_add"
                | "vault_reveal"
                | "vault_create"
                | "vault_open"
                | "vault_remove"
                | "vault_rename"
                | "app_settings_get"
                | "app_settings_set"
                | "update_state" | "update_check" | "update_download" | "update_cancel" | "update_later"
                | "update_install" | "whats_new" | "whats_new_seen"
                | "obsidian_vaults" | "obsidian_scan" | "obsidian_import_state" | "obsidian_import_start" | "obsidian_import_pause" | "obsidian_import_resume"
                | "obsidian_import_stop" | "obsidian_import_retry" | "obsidian_import_dismiss" | "obsidian_import_report"
                | "app_info"
                | "app_open_address"
                | "app_reveal_data_folder"
                | "app_pick_folder"
                | "app_pick_file"
                | "browser_connections"
                | "browser_connect"
                | "browser_disconnect"
                | "vault_remove_undo"
                | "job_cancel"
                | "plugin_add_folder"
                | "plugin_set_enabled"
                | "plugin_delete"
                | "plugin_delete_undo"
                | "plugin_update_check"
                | "contribution_pin"
                | "plugin_run_cancel"
                | "plugin_file_save"
                | "catalog_status"
                | "catalog_refresh"
                | "catalog_page"
                | "catalog_entry"
                | "catalog_install"
                | "agents_get"
                | "agents_set"
                | "agent_key_add"
                | "agent_key_change"
                | "agent_key_remove"
                | "agent_key_remove_undo"
                | "agent_client_setup"
        ) {
            let view = invoke.message.webview();
            let allowed = match (view.try_state::<Catalog>(), invoke.message.payload()) {
                (Some(catalog), tauri::ipc::InvokeBody::Json(args)) => {
                    if matches!(
                        command,
                        "jobs_list"
                            | "plugin_get"
                            | "plugins_list"
                            | "plugin_update"
                            | "plugin_settings_set"
                    ) && args["request"].get("vaultId").is_none()
                    {
                        true
                    } else if let Err(error) = catalog.check(args) {
                        invoke.resolver.reject(
                            error.detail(json!({"kind":"vault","openVaultId":catalog.active()})),
                        );
                        return true;
                    } else {
                        true
                    }
                }
                _ => false,
            };
            if !allowed {
                invoke.resolver.reject(changed());
                return true;
            }
        }
        next(invoke)
    }
}

pub(crate) fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ClipError::new("invalid_input", "Check the supplied details."))
}
pub(crate) fn summary(e: &Entry, c: &Catalog) -> Value {
    let percent=crate::migration::partial(c,e);
    json!({"id":e.vault_id,"name":e.name,"path":services::shown_path(&e.path),"open":c.active().as_ref()==Some(&e.vault_id),"encryption":if percent.is_some(){"partial"}else if c.protected(e){"full"}else{"none"},"encryptedPercent":percent,"locked":c.entry_locked(e),"hello":crate::migration::hello_enabled(c,&e.vault_id),"deviceUnlock":crate::device::enabled(c,&e.vault_id),"missing":!e.path.is_dir(),"readOnly":clipperfeed_core::vault::folder_read_only(&e.path),"lastOpenedAt":null,"fileCount":null,"waiting":c.waiting(e)})
}
#[tauri::command]
pub(crate) fn vaults_list(catalog: tauri::State<'_, Catalog>) -> Result<Vec<Value>> {
    summaries(&catalog)
}
pub(crate) fn summaries(catalog: &Catalog) -> Result<Vec<Value>> {
    Ok(catalog
        .list()?
        .iter()
        .map(|e| summary(e, &catalog))
        .collect())
}
#[tauri::command]
pub(crate) fn session_get(catalog: tauri::State<'_, Catalog>) -> Result<Value> {
    session(&catalog)
}
pub(crate) fn session(catalog: &Catalog) -> Result<Value> {
    let vault = catalog
        .list()?
        .iter()
        .find(|e| Some(&e.vault_id) == catalog.active().as_ref())
        .map(|e| summary(e, &catalog));
    let (state, problem) = catalog.stand(vault.is_some());
    Ok(json!({"state":state,"vault":vault,"generation":catalog.epoch(),"next":null,"problem":problem}))
}
pub(crate) fn manage(app: &tauri::AppHandle, c: &Catalog, cmd: &str, r: Value) -> Result<Value> {
    if matches!(cmd, "app_settings_get" | "app_settings_set") {
        let settings = app_settings(c, cmd, &r, crate::library::startup_get(app.clone()), |on| {
            crate::library::startup_set(app.clone(), on)
        })?;
        if let Some(on) = r["change"]["contentProtection"].as_bool() {
            if let Some(window) = app.get_webview_window("main") {
                window.set_content_protected(on).map_err(failed)?;
            }
        }
        return Ok(settings);
    }
    if cmd == "vault_open" {
        let id = field(&r, "vaultId")?;
        if !c.list()?.iter().any(|e| e.vault_id == id) {
            return Err(ClipError::new("not_found", "Vault not listed."));
        }
        if app.try_state::<crate::obsidian_import::Import>().is_some_and(|import| import.holds(id)) {
            return Err(ClipError::new("vault_busy", "This vault is still being imported. It can be opened when the import has finished."));
        }
        let policy = r["whenBusy"].as_str().unwrap_or("ask");
        if !matches!(policy, "ask" | "stop" | "wait") {
            return Err(changed());
        }
        let mut blockers = Vec::new();
        use crate::library::documents::hub::output;
        while output::checking() {
            match policy {
                "ask" => {
                    blockers.push("feeds");
                    break;
                }
                "stop" => {
                    output::stop_feeds();
                    break;
                }
                _ => std::thread::sleep(std::time::Duration::from_millis(100)),
            }
        }
        if !c.locked() && policy == "ask"
            && app
                .state::<AppStateHandle>()
                .clone_state()
                .is_ok_and(|state|state.vault.try_lock().is_err())
        {
            blockers.push("saving");
        }
        if let Some(pdf) = crate::session::Current::<crate::pdf::PdfJobs>::get(app) {
            while pdf.status().is_some_and(|j| j.running()) {
                match policy {
                    "ask" => {
                        blockers.push("pdf");
                        break;
                    }
                    "wait" => std::thread::sleep(std::time::Duration::from_millis(100)),
                    _ => break,
                }
            }
        }
        if !blockers.is_empty() {
            return Err(
                ClipError::new("vault_busy", "Finish the current work first.")
                    .detail(json!({"kind":"busy","blockers":blockers})),
            );
        }
        switch_to(app, c, id, r["unsaved"] == "close")?;
        session(c)
    } else {
        if cmd == "vault_remove" && app.try_state::<crate::obsidian_import::Import>().zip(r["vaultId"].as_str()).is_some_and(|(import, id)| import.holds(id)) {
            return Err(ClipError::new("vault_busy", "This vault is still being imported. Stop the import first."));
        }
        vault_record(c, cmd, r)
    }
}

pub(crate) fn vault_record(c: &Catalog, cmd: &str, r: Value) -> Result<Value> {
    if matches!(cmd, "vault_create" | "vault_add" | "vault_scan") {
        let path = Path::new(field(&r, "path")?);
        if path.join(".clipperfeed/folder.json").exists() || crate::sealed_folders::holds(path) {
            return Err(ClipError::new("invalid_input", "This is a protected folder of another vault."));
        }
        if cmd == "vault_scan" {
            if !path.is_dir() {
                return Err(ClipError::new(
                    "vault_unavailable",
                    "Choose an existing folder.",
                ));
            }
            let meta = path.join(".clipperfeed/vault.json");
            let manifest: Value = fs::read(&meta)
                .ok()
                .and_then(|v| serde_json::from_slice(&v).ok())
                .unwrap_or_default();
            let known = c
                .list()?
                .into_iter()
                .find(|e| {
                    manifest["vaultId"] == e.vault_id
                        || path.canonicalize().ok().as_ref() == Some(&e.path)
                })
                .map(|e| e.vault_id);
            return Ok(
                json!({"path":path,"knownAs":known,"isVault":meta.is_file(),"markdownFiles":count_notes(path),"encryption":if meta.metadata().is_ok_and(|m|m.len()<=4096)&&fs::read(&meta).is_ok_and(|b|vault_crypto::VaultInfo::parse(&b).is_ok()){"full"}else{"none"},"writable":path.is_dir()&&!clipperfeed_core::vault::folder_read_only(path),"synced":path.to_string_lossy().to_lowercase().contains("onedrive")}),
            );
        }
        if (r["hello"] == true && r["passphrase"].as_str().is_none()) || (cmd!="vault_create" && r.get("passphrase").is_some()) {
            return Err(ClipError::new("unsupported", "Encryption is unavailable."));
        }
        if cmd == "vault_create"
            && path.exists()
            && fs::read_dir(path).map_err(failed)?.next().is_some()
        {
            return Err(ClipError::new("already_exists", "Choose an empty folder."));
        }
        if cmd == "vault_add" && !path.is_dir() {
            return Err(ClipError::new("not_found", "Choose an existing folder."));
        }
        if let Some(phrase)=r.get("passphrase"){crate::privacy::strong(phrase.as_str().unwrap_or(""))?;}
        let _serial = c.privacy.wait_turn();
        let entry=c.register_choice(path, Some(field(&r,"name")?), r["duplicate"].as_str())?;
        let recovery=c.initialize_with_hello(&entry,r["passphrase"].as_str(),r["hello"]==true)?;
        let v=summary(&entry,c);
        return Ok(if cmd == "vault_create" {
            json!({"vault":v,"recoveryKey":recovery.as_deref().map(String::as_str),"helloProblem":crate::privacy::hello_problem(&entry.vault_id)})
        } else {
            v
        });
    }
    if cmd == "vault_remove_undo" {
        let entry: Entry = serde_json::from_value(crate::undo::take("", cmd, field(&r, "token")?)?)
            .map_err(failed)?;
        return Ok(summary(&c.register(&entry.path, Some(&bridge_name(&entry.name)))?, c));
    }
    let id = field(&r, "vaultId")?;
    let mut entry = c
        .list()?
        .into_iter()
        .find(|e| e.vault_id == id)
        .ok_or_else(|| ClipError::new("not_found", "Vault not listed."))?;
    match cmd {
        "vault_rename" => {
            entry.name = checked_name(field(&r, "name")?)?;
            c.db.lock()
                .map_err(failed)?
                .execute(
                    "UPDATE vaults SET name=?1 WHERE id=?2",
                    params![entry.name, id],
                )
                .map_err(failed)?;
            Ok(summary(&entry, c))
        }
        "vault_remove" => {
            if r["deleteAppData"] == true {
                return Err(ClipError::new(
                    "unsupported",
                    "Removing local data is unavailable.",
                ));
            }
            if c.active().as_deref() == Some(id) {
                return Err(ClipError::new("vault_busy", "Switch away first."));
            }
            // The copy for "never on this computer" goes with the vault and does not come back
            // when the removal is undone.
            crate::device::remove(c, id)?;
            c.db.lock()
                .map_err(failed)?
                .execute("DELETE FROM vaults WHERE id=?1", [id])
                .map_err(failed)?;
            Ok(json!({"undo":crate::undo::keep("","vault_remove_undo",json!(entry))?}))
        }
        "vault_reveal" => {
            open::that(entry.path).map_err(failed)?;
            Ok(Value::Null)
        }
        _ => Err(changed()),
    }
}
macro_rules! management{($($cmd:ident),*)=>{$(
#[tauri::command]
pub(crate) async fn $cmd(app:tauri::AppHandle,request:Value)->Result<Value>{
 let cmd=stringify!($cmd);
 tauri::async_runtime::spawn_blocking(move||{
 let c=app.state::<Catalog>();
 let value=manage(&app,&c,cmd,request)?;
 match cmd {
 "app_settings_set"=>{
 if let Ok(state)=app.state::<AppStateHandle>().clone_state(){
 let mut prefs=state.library.store.preferences().map_err(failed)?;
 prefs.pictures=value["pictures"]==true;
 state.library.store.save_preferences(&prefs).map_err(failed)?;
 }
 let _=app.emit("app-settings-changed",json!({}));},
 "vault_create"|"vault_add"|"vault_remove"|"vault_rename"|"vault_remove_undo"=>{let _=app.emit("vaults-changed",json!({"vaults":vaults_list(c)?}));},
 _=>{}
 }
 Ok(value)
 }).await.map_err(failed)?
}
)*}}
management!(
    vault_scan,
    vault_add,
    vault_create,
    vault_rename,
    vault_remove,
    vault_remove_undo,
    vault_reveal,
    vault_open,
    app_settings_get,
    app_settings_set
);

/// `anyway`: switch also when the window says that something could not be written. Without it the
/// old vault stays open (blocker "unsaved") and the person decides.
pub(crate) fn switch_to(app: &tauri::AppHandle, catalog: &Catalog, id: &str, anyway: bool) -> Result<()> {
    let _serial=catalog.privacy.wait_turn();
    // The vault that is left is still open: the window writes its drafts into it, as the last thing
    // before it closes. After the wait for the turn, not before it: the window takes no input from
    // the moment it is asked, and that must not last longer than the closing itself.
    // `_closing` lives until the switch is over; its end tells the window to take input again.
    let _closing = if catalog.active().is_some() && !catalog.locked() {
        let closing = crate::flush::closing(app, "switch", anyway);
        if closing.held(anyway) {
            return Err(ClipError::new("vault_busy", "Some changes could not be saved.")
                .detail(json!({"kind":"busy","blockers":["unsaved"]})));
        }
        Some(closing)
    } else {
        None
    };
    if catalog.switching.swap(true, Ordering::AcqRel) {
        return Err(changed());
    }
    let _switching = crate::privacy::Switching(&catalog.switching);
    // As in a lock (`privacy::lock_session`): no wait from here on is without an end, because the
    // turn of the session and `switching` are held. With nothing ended yet: does the vault that is
    // left come to rest? If not, the switch is refused and that vault stays open as it was.
    use crate::privacy::REST;
    let left = app.state::<crate::AppStateHandle>().clone_state().ok();
    let rest = crate::privacy::rests(catalog, left.as_ref(), std::time::Instant::now() + REST);
    drop(left);
    if !(rest && crate::close_session(app, catalog, std::time::Instant::now() + REST)) {
        catalog.switching.store(false, Ordering::Release);
        match catalog.active().and_then(|left| catalog.entry(&left).ok()) {
            // Its work is ended but its keys are still in memory: it is locked as soon as it can be
            // (`privacy::owe`), and the switch can be asked for again then.
            Some(e) if rest => crate::privacy::owe(app, catalog, &e, catalog.session_epoch()),
            _ => {
                // Nothing was ended. Workers that saw `switching` are started again (see the lock),
                // and a window that asked meanwhile is told what holds.
                if !catalog.locked() {crate::inbox::resume(app.clone());}
                let _=app.emit("session-changed",session(catalog)?);
            }
        }
        return Err(ClipError::new("vault_busy", "Finish the current work first.")
            .detail(json!({"kind":"busy","blockers":["saving"]})));
    }
    let result = (|| {
        catalog.bump()?;
        catalog.select(id)?;
        let e=catalog.entry(id)?;
        *catalog.active.lock().map_err(failed)?=Some(id.to_owned());
        let dir=catalog.dir()?;
        let db=dir.join("vault.db");
        if catalog.protected(&e) {
            catalog.checked(&e)?;
            clipperfeed_core::storage::bind(&e.path,&db,None);
            catalog.privacy.listener.start(app.state::<crate::BridgeFallback>().0.clone());
        } else {
            if vault_crypto::VaultInfo::parse(&catalog.service(&e)?.private_directory("keys").map_err(failed)?.manifest().map_err(failed)?).is_ok(){
                return Err(changed());
            }
            crate::activate(app,&catalog.base,&dir,db,dir.join("config.json")).map_err(failed)?;
            catalog.privacy.locked.store(false,Ordering::Release);
        }
        Ok(())
    })();
    if result.is_err(){
        let _=catalog.close_selection();
        *catalog.active.lock().unwrap()=None;
        catalog.privacy.locked.store(false,Ordering::Release);
    }
    catalog.switching.store(false, Ordering::Release);
    match result {
        Ok(())=>{
            // "Never on this computer": the vault that was chosen is opened by the hub itself. The
            // turn of the session is held here. Only "open" is told then, never "locked" before it.
            crate::privacy::open_by_itself(app, catalog);
            let _=app.emit("session-changed",session(catalog)?);
            if !catalog.locked(){crate::inbox::resume(app.clone());}
            Ok(())
        }
        Err(error)=>{
            let _=app.emit("session-changed",json!({"state":"unavailable","vault":null,"next":null,"generation":catalog.epoch(),"problem":error}));
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_selection_does_not_move_the_empty_startup_database() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let catalog = Catalog::open(base).unwrap();
        let entry = catalog.register(&base.join("new"), None).unwrap();
        Connection::open(base.join("clipperfeed.db")).unwrap();
        Connection::open(directory(base, &entry.vault_id).unwrap().join("vault.db")).unwrap();
        catalog.select(&entry.vault_id).unwrap();
        drop(catalog);
        assert_eq!(Catalog::open(base).unwrap().active(), Some(entry.vault_id));
        assert!(base.join("clipperfeed.db").exists());
    }

    #[test]
    fn legacy_move_resumes_and_isolates_vaults() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let config = base.join("config.json");
        let mut vault = VaultService::new(Some(&config)).unwrap();
        vault
            .choose_vault(&base.join("one"), Some(&config))
            .unwrap();
        let id = vault.portable_id().unwrap();
        let old = base.join("clipperfeed.db");
        let db = Connection::open(&old).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode=WAL; CREATE TABLE proof(id INTEGER); INSERT INTO proof VALUES(7)",
        )
        .unwrap();
        drop(db);
        fs::write(base.join("favorites.json"), "{}").unwrap();
        let dir = directory(base, &id).unwrap();
        fs::write(dir.join("favorites.json"), "conflict").unwrap();
        assert!(Catalog::open(base).is_err());
        assert!(!old.exists());
        fs::remove_file(dir.join("favorites.json")).unwrap();
        let catalog = Catalog::open(base).unwrap();
        assert_eq!(catalog.active().as_ref(), Some(&id));
        assert_eq!(
            fs::read_to_string(dir.join("favorites.json")).unwrap(),
            "{}"
        );
        assert_eq!(
            Connection::open(dir.join("vault.db"))
                .unwrap()
                .query_row("SELECT id FROM proof", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            7
        );
        assert!(catalog
            .check(&json!({"vaultId":id,"generation":catalog.epoch()}))
            .is_ok());
        assert!(catalog
            .check(&json!({"vaultId":id,"generation":catalog.epoch()-1}))
            .is_err());
        assert!(catalog
            .check(&json!({"vaultId":"other","generation":catalog.epoch()}))
            .is_err());
        assert!(catalog.check(&json!({})).is_err());
        let second = catalog.register(&base.join("two"), Some("ملاحظات")).unwrap();
        assert_ne!(second.vault_id, id);
        assert_eq!(catalog.list().unwrap().len(), 2);
        assert!(!directory(base, &second.vault_id)
            .unwrap()
            .join("vault.db")
            .exists());
        catalog.select(&second.vault_id).unwrap();
        let generation = catalog.generation;
        drop(catalog);
        let next = Catalog::open(base).unwrap();
        assert!(next.generation > generation);
        assert_eq!(next.active().as_ref(), Some(&second.vault_id));
        assert!(next
            .check(&json!({"vaultId":id,"generation":next.generation}))
            .is_err());
        assert_ne!(next.dir().unwrap(), dir);
        assert!(dir.join("vault.db").exists());
        drop(next);
        fs::rename(base.join("two"), base.join("disconnected")).unwrap();
        let closed = Catalog::open(base).unwrap();
        assert!(closed.active().is_none());
        assert_eq!(closed.list().unwrap().len(), 2);
    }
}

use crate::{services, AppStateHandle};

pub(crate) fn count_notes(dir: &Path) -> usize {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| {
            let Ok(t) = e.file_type() else { return 0 };
            if t.is_dir() {
                // A locked folder is not counted, whatever lies in it.
                if clipperfeed_core::folder_keys::enter(&e.path()) == clipperfeed_core::folder_keys::FolderState::Locked {
                    return 0;
                }
                count_notes(&e.path())
            } else {
                usize::from(
                    t.is_file()
                        && e.path().extension().is_some_and(|x| {
                            x.eq_ignore_ascii_case("md")
                                || x.eq_ignore_ascii_case("markdown")
                        }),
                )
            }
        })
        .sum()
}
pub(crate) fn app_settings(
    c: &Catalog,
    cmd: &str,
    r: &Value,
    startup: bool,
    set_startup: impl FnOnce(bool) -> Result<bool>,
) -> Result<Value> {
    let db = c.db.lock().map_err(failed)?;
    let raw: Option<String> = db
        .query_row(
            "SELECT value FROM app_settings WHERE key='window'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(failed)?;
    let mut v = json!({"theme":"system","pictures":true,"openAtStartup":startup,"propertiesDefault":"left","editorStartsIn":"visual","slashMenu":true,"contentProtection":false,"catalogDailyCheck":true,"setupDone":false,"updateCheck":true,"arrivalNotices":true});
    // Settings that came after 0.2.2 live in rows of their own. A build that does not know a key
    // of the 'window' row refuses to start, so someone who goes back to an older version must
    // never meet one there.
    if let Some(on) = kept_in(&db, UPDATE_CHECK)? {
        v["updateCheck"] = json!(on != "off");
    }
    if let Some(on) = kept_in(&db, ARRIVAL_NOTICES)? {
        v["arrivalNotices"] = json!(on != "off");
    }
    for changes in [
        raw.map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(failed)?
            .unwrap_or(Value::Null),
        r["change"].clone(),
    ] {
        if let Some(fields) = changes.as_object() {
            for (k, val) in fields {
                let allowed = match k.as_str() {
                    "theme" => matches!(val.as_str(), Some("system" | "light" | "dark")),
                    "propertiesDefault" => {
                        matches!(val.as_str(), Some("open" | "closed" | "left"))
                    }
                    "editorStartsIn" => matches!(val.as_str(), Some("visual" | "source")),
                    _ => v[k].is_boolean() && val.is_boolean(),
                };
                if !allowed {
                    return Err(ClipError::new("invalid_input", "Unknown setting."));
                }
                v[k] = val.clone();
            }
        }
    }
    if cmd == "app_settings_set" {
        if let Some(on) = r["change"]["openAtStartup"].as_bool() {
            set_startup(on)?;
        }
        let mut window = v.clone();
        if let Some(fields) = window.as_object_mut() {
            fields.remove("updateCheck");
            fields.remove("arrivalNotices");
        }
        db.execute(
            "INSERT OR REPLACE INTO app_settings VALUES('window',?1)",
            [window.to_string()],
        )
        .map_err(failed)?;
        keep_in(&db, UPDATE_CHECK, Some(if v["updateCheck"] == true { "on" } else { "off" }))?;
        keep_in(&db, ARRIVAL_NOTICES, Some(if v["arrivalNotices"] == true { "on" } else { "off" }))?;
    }
    Ok(v)
}
/// The row of "Check for updates automatically": "on" or "off".
const UPDATE_CHECK: &str = "update_check";
/// The row of "Show a notification when notes are encrypted": "on" or "off".
pub(crate) const ARRIVAL_NOTICES: &str = "arrival_notices";
fn kept_in(db: &Connection, key: &str) -> Result<Option<String>> {
    db.query_row("SELECT value FROM app_settings WHERE key=?1", [key], |row| row.get(0))
        .optional()
        .map_err(failed)
}
impl Catalog {
    /// Whether the person wants to hear of notes that were encrypted. Problems are always said.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn arrival_notices(&self) -> bool {
        self.db.lock().ok().and_then(|db| kept_in(&db, ARRIVAL_NOTICES).ok()).flatten().is_none_or(|on| on != "off")
    }
}
fn keep_in(db: &Connection, key: &str, value: Option<&str>) -> Result<()> {
    match value {
        Some(value) => db.execute("INSERT OR REPLACE INTO app_settings VALUES(?1,?2)", [key, value]),
        None => db.execute("DELETE FROM app_settings WHERE key=?1", [key]),
    }
    .map(|_| ())
    .map_err(failed)
}
impl Catalog {
    /// A value the app keeps for itself beside the settings (the version last used, an update
    /// that was started), in a row of its own in `app.db`.
    pub(crate) fn kept(&self, key: &str) -> Result<Option<String>> {
        kept_in(&*self.db.lock().map_err(failed)?, key)
    }
    /// Writes such a value, or removes it.
    pub(crate) fn keep(&self, key: &str, value: Option<&str>) -> Result<()> {
        keep_in(&*self.db.lock().map_err(failed)?, key, value)
    }
}

#[test]
fn update_setting_has_its_own_row_so_an_older_build_still_starts() {
    let dir = tempfile::tempdir().unwrap();
    let c = Catalog::open(dir.path()).unwrap();
    let get = |c: &Catalog| app_settings(c, "app_settings_get", &json!({}), false, Ok).unwrap();
    assert_eq!(get(&c)["updateCheck"], true);
    let set = app_settings(&c, "app_settings_set", &json!({"change":{"updateCheck":false,"theme":"dark"}}), false, Ok).unwrap();
    assert_eq!(set["updateCheck"], false);
    assert_eq!(get(&c)["updateCheck"], false);
    assert_eq!(get(&c)["theme"], "dark");
    // What 0.2.2 reads at every start: no key it does not know.
    let window: String = c.db.lock().unwrap().query_row("SELECT value FROM app_settings WHERE key='window'", [], |r| r.get(0)).unwrap();
    let window: Value = serde_json::from_str(&window).unwrap();
    assert!(window.get("updateCheck").is_none());
    assert_eq!(window.as_object().unwrap().len(), 9);
    assert_eq!(c.kept(UPDATE_CHECK).unwrap().as_deref(), Some("off"));
    // Another setting leaves the choice alone, and only a boolean is taken.
    app_settings(&c, "app_settings_set", &json!({"change":{"slashMenu":false}}), false, Ok).unwrap();
    assert_eq!(get(&c)["updateCheck"], false);
    assert!(app_settings(&c, "app_settings_set", &json!({"change":{"updateCheck":"no"}}), false, Ok).is_err());
    c.keep("x", Some("1")).unwrap();
    assert_eq!(c.kept("x").unwrap().as_deref(), Some("1"));
    c.keep("x", None).unwrap();
    assert_eq!(c.kept("x").unwrap(), None);
}

#[test]
fn bridge_regression_vault_names() {
    let dir = tempfile::tempdir().unwrap();
    let c = Catalog::open(dir.path()).unwrap();
    let name = "م".repeat(121);
    let e = c.register(&dir.path().join(&name), None).unwrap();
    assert_eq!(e.name.chars().count(), 120);
    c.db.lock().unwrap().execute("UPDATE vaults SET name=?1", [&name]).unwrap();
    assert_eq!(c.bridge_list(false).unwrap()[0]["name"], "م".repeat(120));
    assert!(c.register(&dir.path().join("other"), Some(&name)).is_err());
    assert!(vault_record(&c, "vault_rename", json!({"vaultId":e.vault_id,"name":name})).is_err());
}

/// What the extension's vault picker is told about each vault: the seven fields every extension
/// knows, and for one that asked, how far the vault is encrypted.
#[test]
fn the_bridge_list_says_how_far_a_vault_is_encrypted_only_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let c = Catalog::open(dir.path()).unwrap();
    let plain = c.register(&dir.path().join("plain"), None).unwrap();
    let sealed = c.register(&dir.path().join("sealed"), None).unwrap();
    c.initialize_with_hello(&sealed, Some("orange green blue violet magenta"), false).unwrap();
    let half = c.register(&dir.path().join("half"), None).unwrap();
    // A conversion that is one file in four through.
    let db = crate::migration::db_for(&c, &half).unwrap();
    db.execute("UPDATE migration SET stage='files',job=?", [json!({"kind":"encrypt","total":4}).to_string()]).unwrap();
    db.execute("INSERT INTO work(path,token,keep,outcome) VALUES('a.md','t',0,'converted')", []).unwrap();
    let find = |list: &[Value], e: &Entry| list.iter().find(|v| v["vaultId"] == e.vault_id).unwrap().clone();
    let old = c.bridge_list(false).unwrap();
    for vault in &old {
        let mut keys: Vec<_> = vault.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, ["available", "encrypted", "locked", "name", "open", "vaultId", "waiting"]);
    }
    let told = c.bridge_list(true).unwrap();
    for (vault, old) in told.iter().zip(&old) {
        for key in ["vaultId", "name", "open", "encrypted", "locked", "available", "waiting"] {
            assert_eq!(vault[key], old[key], "{key}");
        }
    }
    let (p, s, h) = (find(&told, &plain), find(&told, &sealed), find(&told, &half));
    assert_eq!((&p["encryption"], p.get("encryptedPercent"), &p["encrypted"], &p["locked"]), (&json!("none"), None, &json!(false), &json!(false)));
    assert_eq!((&s["encryption"], s.get("encryptedPercent"), &s["encrypted"], &s["locked"]), (&json!("full"), None, &json!(true), &json!(true)));
    assert_eq!((&h["encryption"], &h["encryptedPercent"]), (&json!("partial"), &json!(25)));
}
