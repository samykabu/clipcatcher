//! Plugin instance persistence + install lifecycle (F11, T015-T017).
//!
//! Owns the `plugin_instances` table (manifest snapshot + managed path + enable
//! state + capability grants) and the install/enable/disable/uninstall/list
//! operations. The plugin tables are created by a self-contained migration so
//! `clipperfeed-plugin-host` stays independent of `clipperfeed-core`'s database
//! (constitution Principle IV); the hub opens the shared SQLite file and hands
//! the connection (or path) to the store.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params, OptionalExtension};

use crate::manifest::{validate_manifest_full, PluginManifest};

/// The tokens of the removals that this running app made with a timer of its
/// own (`PluginRuntime::remove_with_undo`) and that neither that timer nor
/// Undo has ended. In memory on purpose: it is gone with the app, and so are
/// the timers. One set for the whole app, because every vault that opens gets
/// a store of its own on the same registry.
static TIMED: std::sync::Mutex<std::collections::BTreeSet<String>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

fn timed() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<String>> {
    TIMED.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The timer of one removal, for as long as it lives. While this value is
/// there, a vault that opens leaves the removal alone, whatever the clock
/// says. When it goes, the removal is nobody's: the next vault that opens
/// finishes it, unless Undo or the timer ended it first.
///
/// Whoever gets it from `PluginRuntime::remove_with_undo` moves it into the
/// timer and lets it go when the timer ends, on every way out: done, an
/// error, a panic. Dropped at once when no timer is started.
#[must_use = "the removal is only kept for its timer while this value lives"]
#[derive(Debug)]
pub struct RemovalTimer(String);

impl RemovalTimer {
    /// For the removal that is about to be written down with `token`.
    /// `remove_with_undo` does this; a test of a timer may too.
    pub fn start(token: &str) -> Self {
        timer_owns(token, true);
        Self(token.to_owned())
    }
}

impl Drop for RemovalTimer {
    fn drop(&mut self) {
        timer_owns(&self.0, false);
    }
}

/// Say that a timer of this running app will end the removal with `token`,
/// or that it has ended. Said before the removal is written down.
pub(crate) fn timer_owns(token: &str, owns: bool) {
    if owns {
        timed().insert(token.to_owned());
    } else {
        timed().remove(token);
    }
}

/// Runtime state of an installed plugin (data-model.md §State Transitions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginState {
    Enabled,
    Disabled,
    Incompatible,
}

impl PluginState {
    pub fn as_str(&self) -> &'static str {
        match self {
            PluginState::Enabled => "enabled",
            PluginState::Disabled => "disabled",
            PluginState::Incompatible => "incompatible",
        }
    }

    fn parse(s: &str) -> Option<PluginState> {
        match s {
            "enabled" => Some(PluginState::Enabled),
            "disabled" => Some(PluginState::Disabled),
            "incompatible" => Some(PluginState::Incompatible),
            _ => None,
        }
    }
}

/// How a plugin instance was installed (RS-8 / T014): from a local folder
/// (F11, offline, no signature) or from the catalog (signed + verified).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginSource {
    Catalog,
    Local,
    /// Comes with ClipCatcher (see `bundled`).
    Bundled,
}

impl PluginSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            PluginSource::Catalog => "catalog",
            PluginSource::Local => "local",
            PluginSource::Bundled => "bundled",
        }
    }

    fn parse(s: &str) -> Option<PluginSource> {
        match s {
            "catalog" => Some(PluginSource::Catalog),
            "local" => Some(PluginSource::Local),
            "bundled" => Some(PluginSource::Bundled),
            _ => None,
        }
    }
}

/// The trust state of an installed plugin (RS-8 / T015): `verified` when the
/// package signature verified against a trusted publisher, `unverified` for
/// local-folder installs with no signature, `revoked` when the publisher is
/// in the revocation list. Surfaced to the user without blocking local installs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustState {
    Verified,
    Unverified,
    Revoked,
}

impl TrustState {
    pub fn as_str(&self) -> &'static str {
        match self {
            TrustState::Verified => "verified",
            TrustState::Unverified => "unverified",
            TrustState::Revoked => "revoked",
        }
    }

    fn parse(s: &str) -> Option<TrustState> {
        match s {
            "verified" => Some(TrustState::Verified),
            "unverified" => Some(TrustState::Unverified),
            "revoked" => Some(TrustState::Revoked),
            _ => None,
        }
    }
}

/// A persisted plugin instance (data-model.md §PluginInstance).
#[derive(Debug, Clone)]
pub struct PluginInstance {
    pub plugin_id: String,
    pub installed_at: i64,
    pub source_path: String,
    pub managed_path: String,
    pub state: PluginState,
    pub granted_capabilities: Vec<String>,
    pub last_error: Option<String>,
    pub source: PluginSource,
    pub trust_state: TrustState,
}

/// Errors from the plugin instance store.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("manifest error: {0}")]
    Manifest(#[from] crate::manifest::ManifestError),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("duplicate pluginId: {0}")]
    Duplicate(String),
    #[error("plugin not found: {0}")]
    NotFound(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("capability drift: {0}")]
    CapabilityDrift(String),
    #[error("allow what '{0}' asks for before turning it on")]
    ApprovalRequired(String),
    #[error("the bundled plugin was changed on disk: {0}")]
    Changed(String),
}

/// Whether two capability lists are equal as SETS (order- and duplicate-
/// insensitive). Used by the T044 drift guard: approval must match the
/// manifest's requested capabilities exactly as a set.
fn capability_sets_equal(a: &[String], b: &[String]) -> bool {
    use std::collections::HashSet;
    let sa: HashSet<&str> = a.iter().map(|s| s.as_str()).collect();
    let sb: HashSet<&str> = b.iter().map(|s| s.as_str()).collect();
    sa == sb
}

/// One release of a verified plugin as the registry holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Release {
    pub folder: String,
    /// Digest of manifest and program, as verified at install.
    pub program: Option<String>,
    /// Digest of the package it came in. Revocations name this one.
    pub package: Option<String>,
    pub trust: String,
}

/// The plugin instance store.
pub struct PluginStore {
    conn: Connection,
    vault: Option<Connection>,
    managed_root: PathBuf,
}

/// Create the plugin tables if they do not exist (self-contained migration).
fn ensure_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS plugin_instances (
            plugin_id TEXT PRIMARY KEY,
            installed_at INTEGER NOT NULL,
            source_path TEXT NOT NULL,
            managed_path TEXT NOT NULL,
            state TEXT NOT NULL,
            granted_capabilities TEXT NOT NULL,
            last_error TEXT,
            source TEXT NOT NULL DEFAULT 'local',
            trust_state TEXT NOT NULL DEFAULT 'unverified'
        );
        CREATE TEMP TABLE IF NOT EXISTS once_allowed(vault TEXT,plugin TEXT,rights TEXT,PRIMARY KEY(vault,plugin));
        CREATE TABLE IF NOT EXISTS plugin_preferences(vault TEXT,plugin TEXT,key TEXT,value TEXT NOT NULL,PRIMARY KEY(vault,plugin,key));
        CREATE TABLE IF NOT EXISTS verified_program(plugin TEXT PRIMARY KEY,digest TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS installed_hash(plugin TEXT PRIMARY KEY,digest TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS plugin_state (
            plugin_id TEXT NOT NULL,
            key TEXT NOT NULL,
            value BLOB NOT NULL,
            PRIMARY KEY (plugin_id, key)
        );
        CREATE TABLE IF NOT EXISTS plugin_bundled (
            plugin_id TEXT PRIMARY KEY,
            removed INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS plugin_previous (
            plugin_id TEXT PRIMARY KEY,
            managed_path TEXT NOT NULL,
            program TEXT,
            package TEXT,
            trust_state TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS plugin_removing (
            plugin_id TEXT PRIMARY KEY,
            token TEXT NOT NULL,
            expires_at INTEGER NOT NULL
        );",
    )?;
    // Migration for pre-RS-8 databases (T014): the `source`/`trust_state`
    // columns were added after the table existed. CREATE TABLE IF NOT EXISTS
    // does NOT add columns to an existing table, so add them guarded by
    // PRAGMA table_info (idempotent: a no-op when the column already exists).
    for (column, ddl) in [
        ("source", "ALTER TABLE plugin_instances ADD COLUMN source TEXT NOT NULL DEFAULT 'local'"),
        ("trust_state", "ALTER TABLE plugin_instances ADD COLUMN trust_state TEXT NOT NULL DEFAULT 'unverified'"),
    ] {
        let mut stmt = conn.prepare("PRAGMA table_info(plugin_instances)")?;
        let exists = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .filter_map(Result::ok)
            .any(|name| name == column);
        if !exists {
            conn.execute(ddl, [])?;
        }
    }
    Ok(())
}

/// For a transaction that reads before it writes: the write lock is taken
/// first, within the busy timeout. Once it has read, SQLite refuses the lock
/// at once when another connection has written in the meantime.
fn write_transaction(db: &Connection) -> rusqlite::Result<rusqlite::Transaction<'_>> {
    rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)
}

impl PluginStore {
    /// Open (creating if needed) the plugin store at `db_path`, with managed
    /// plugin snapshots under `managed_root`.
    pub fn open(db_path: &Path, managed_root: &Path) -> Result<Self, StoreError> {
        let conn = clipperfeed_core::storage::open(db_path)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        ensure_schema(&conn)?;
        std::fs::create_dir_all(managed_root)?;
        Ok(PluginStore {
            conn,
            vault: None,
            managed_root: managed_root.to_path_buf(),
        })
    }

    /// Migrate once, when the vault can be opened with its own key. Commit the
    /// shared rows first so an interrupted copy can safely be repeated.
    pub fn open_scoped(app: &Path, vault: &Path, root: &Path) -> Result<Self, StoreError> {
        let mut store = Self::open(app, root)?;
        if app == vault { return Ok(store); }
        let db = clipperfeed_core::storage::open(vault)?;
        ensure_schema(&db)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS plugin_switches(
            plugin_id TEXT PRIMARY KEY, state TEXT, granted_capabilities TEXT, last_error TEXT);
            CREATE TABLE IF NOT EXISTS plugin_seen(plugin_id TEXT PRIMARY KEY, installed_at INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS plugin_migration(done INTEGER PRIMARY KEY)")?;
        if !db.query_row("SELECT EXISTS(SELECT 1 FROM plugin_migration)", [], |r| r.get::<_, bool>(0))? {
            let tx = store.conn.unchecked_transaction()?;
            let local = db.unchecked_transaction()?;
            local.execute("INSERT OR IGNORE INTO plugin_switches SELECT plugin_id,state,granted_capabilities,last_error FROM plugin_instances", [])?;
            for (query, insert) in [
                ("SELECT plugin_id,installed_at,source_path,managed_path,source,trust_state FROM plugin_instances",
                 "INSERT OR IGNORE INTO plugin_instances(plugin_id,installed_at,source_path,managed_path,source,trust_state,state,granted_capabilities) VALUES(?,?,?,?,?,?,'disabled','[]')"),
                ("SELECT plugin, digest FROM installed_hash","INSERT OR IGNORE INTO installed_hash VALUES(?,?)"),
                ("SELECT plugin_id, removed FROM plugin_bundled","INSERT OR IGNORE INTO plugin_bundled VALUES(?,?)"),
                ("SELECT vault,plugin,key,value FROM plugin_preferences WHERE vault=''", "INSERT OR IGNORE INTO plugin_preferences VALUES(?,?,?,?)"),
            ] {
                let mut stmt = local.prepare(query)?;
                let count = stmt.column_count();
                let mut rows = stmt.query([])?;
                while let Some(row) = rows.next()? {
                    let values = (0..count).map(|i| row.get::<_, rusqlite::types::Value>(i)).collect::<rusqlite::Result<Vec<_>>>()?;
                    tx.execute(insert, rusqlite::params_from_iter(values))?;
                }
            }
            if local.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='signed_catalog')", [], |r| r.get::<_, bool>(0))? {
                tx.execute_batch("CREATE TABLE IF NOT EXISTS signed_catalog(id INTEGER PRIMARY KEY, data TEXT NOT NULL)")?;
                let data: Option<String> = local.query_row("SELECT data FROM signed_catalog WHERE id=1", [], |r| r.get(0)).optional()?;
                if let Some(data) = data {
                    tx.execute("INSERT INTO signed_catalog VALUES(1,?) ON CONFLICT(id) DO UPDATE SET data=excluded.data
                       WHERE json_extract(excluded.data,'$.index.serial') > json_extract(data,'$.index.serial')", [data])?;
                }
            }
            tx.commit()?;
            local.execute("INSERT INTO plugin_migration VALUES(1)", [])?;
            local.commit()?;
        }
        // Once: what this vault holds is taken to be of the installs that are
        // there now. From then on `scoped` tells an install from a later one.
        // A permission given before the plugin was installed is of an earlier
        // install even now, so that plugin is left for `scoped` to clear.
        if !db.query_row("SELECT EXISTS(SELECT 1 FROM plugin_migration WHERE done=2)", [], |r| r.get::<_, bool>(0))? {
            let local = write_transaction(&db)?;
            let mut installs = store.conn.prepare("SELECT plugin_id, installed_at FROM plugin_instances")?;
            let mut rows = installs.query([])?;
            while let Some(row) = rows.next()? {
                let (id, installed_at): (String, i64) = (row.get(0)?, row.get(1)?);
                let allowed_at: Option<i64> = local.query_row(
                    "SELECT MIN(json_extract(value,'$.at')) FROM plugin_preferences WHERE plugin=? AND key='approval'",
                    [&id], |r| r.get(0))?;
                if allowed_at.is_some_and(|at| at.saturating_add(1).saturating_mul(1000) < installed_at) {
                    continue;
                }
                local.execute("INSERT OR IGNORE INTO plugin_seen VALUES(?,?)", params![id, installed_at])?;
            }
            local.execute("INSERT INTO plugin_migration VALUES(2)", [])?;
            local.commit()?;
        }
        store.sweep(&db)?;
        store.vault = Some(db);
        Ok(store)
    }

    /// What a vault kept for plugins that are gone from the registry: they
    /// were removed while another vault, or none, was open, or by the timer
    /// that ends the wait for Undo. A plugin that still waits for Undo is in
    /// the registry and keeps everything.
    fn sweep(&self, db: &Connection) -> Result<(), StoreError> {
        let kept: Vec<String> = {
            let mut ids = db.prepare(
                "SELECT plugin_id FROM plugin_seen UNION SELECT plugin_id FROM plugin_switches
                 UNION SELECT plugin FROM plugin_preferences WHERE plugin<>''
                 UNION SELECT CASE WHEN instr(plugin_id,'/')>0 THEN substr(plugin_id,1,instr(plugin_id,'/')-1) ELSE plugin_id END FROM plugin_state")?;
            let ids = ids.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            ids
        };
        for id in kept {
            if self.installed(&id)?.is_none() {
                let tx = db.unchecked_transaction()?;
                forget_in_vault(&tx, &id)?;
                tx.commit()?;
            }
        }
        Ok(())
    }

    /// The open vault lets go of plugins that left the registry since it was
    /// opened. Done when the vault opens, and whenever its plugins are listed.
    pub fn forget_removed(&self) -> Result<(), StoreError> {
        match &self.vault {
            Some(db) => self.sweep(db),
            None => Ok(()),
        }
    }

    pub(crate) fn preferences_db(&self, vault: &str) -> &Connection {
        if vault.is_empty() { &self.conn } else { self.vault.as_ref().unwrap_or(&self.conn) }
    }

    fn update_switch(&self, id: &str, change: &str, params: impl rusqlite::Params) -> Result<usize, StoreError> {
        let (db, table) = if let Some(db) = &self.vault {
            if self.get_instance(id)?.is_none() { return Err(StoreError::NotFound(id.into())); }
            db.execute("INSERT OR IGNORE INTO plugin_switches VALUES(?,'disabled','[]',NULL)", [id])?;
            (db, "plugin_switches")
        } else {
            (&self.conn, "plugin_instances")
        };
        Ok(db.execute(&format!("UPDATE {table} SET {change}"), params)?)
    }

    /// Every reading of a plugin for the open vault comes through here, so
    /// here the vault lets go of what it kept for an earlier install of the
    /// same id: the plugin was removed while another vault, or none, was open.
    /// Its switch, its permission, its options and its state end with it, also
    /// when the very same files are installed again.
    fn scoped(&self, mut instance: PluginInstance) -> Result<PluginInstance, StoreError> {
        if let Some(db) = &self.vault {
            let seen: Option<i64> = db.query_row("SELECT installed_at FROM plugin_seen WHERE plugin_id=?",
                [&instance.plugin_id], |r| r.get(0)).optional()?;
            if seen != Some(instance.installed_at) {
                let tx = db.unchecked_transaction()?;
                forget_in_vault(&tx, &instance.plugin_id)?;
                tx.execute("INSERT INTO plugin_seen VALUES(?,?)", params![instance.plugin_id, instance.installed_at])?;
                tx.commit()?;
            }
            let (state, grants, error): (String, String, Option<String>) = db.query_row(
                "SELECT state,granted_capabilities,last_error FROM plugin_switches WHERE plugin_id=?",
                [&instance.plugin_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?
                .unwrap_or_else(|| ("disabled".into(), "[]".into(), None));
            instance.state = PluginState::parse(&state).unwrap_or(PluginState::Disabled);
            instance.granted_capabilities = serde_json::from_str(&grants)?;
            instance.last_error = error;
        }
        Ok(instance)
    }

    /// Install a plugin from a local folder: validate the manifest, refuse a
    /// duplicate pluginId, snapshot the folder into managed storage, and record
    /// the instance as `disabled` (awaiting user enable). Covers FR-004/FR-014,
    /// SC-003.
    pub fn install_from_folder(&self, source_folder: &Path) -> Result<PluginManifest, StoreError> {
        let manifest_path = source_folder.join("manifest.json");
        let json = std::fs::read_to_string(&manifest_path).map_err(|e| {
            StoreError::Io(std::io::Error::new(
                e.kind(),
                format!("cannot read manifest.json: {e}"),
            ))
        })?;
        // Validate manifest + apiRange (FR-002/FR-003).
        let manifest = validate_manifest_full(&json)?;

        // Refuse duplicate pluginId (FR-014).
        if self.installed(&manifest.plugin_id)?.is_some() {
            return Err(StoreError::Duplicate(manifest.plugin_id));
        }

        // Snapshot the folder into managed storage (app-data/plugins/<pluginId>/).
        let mut managed_dir = self.managed_root.join(&manifest.plugin_id);
        if managed_dir.exists() {
            managed_dir = self.managed_root.join(format!("{}~{}", manifest.plugin_id, uuid::Uuid::new_v4()));
        }
        std::fs::create_dir(&managed_dir)?;
        copy_dir_recursive(source_folder, &managed_dir)?;

        self.insert_instance(
            &manifest,
            source_folder,
            &managed_dir,
            PluginSource::Local,
            TrustState::Unverified,
        )?;
        Ok(manifest)
    }

    /// Install a plugin from a staged, verified catalog package (T014): the
    /// caller has already verified the package hash + signature + trust and
    /// staged the package bytes into a temp directory (the install staging
    /// area). This snapshots the staged folder into managed storage and
    /// records the instance as `disabled` with `source = catalog` and
    /// `trust_state = verified`. A duplicate pluginId is refused; an
    /// insert failure cleans up the snapshot (no half-installed state).
    pub fn install_from_staged(
        &self,
        staged_folder: &Path,
        trust_state: TrustState,
    ) -> Result<PluginManifest, StoreError> {
        let manifest_path = staged_folder.join("manifest.json");
        let json = std::fs::read_to_string(&manifest_path).map_err(|e| {
            StoreError::Io(std::io::Error::new(
                e.kind(),
                format!("cannot read staged manifest.json: {e}"),
            ))
        })?;
        let manifest = validate_manifest_full(&json)?;
        if self.installed(&manifest.plugin_id)?.is_some() {
            return Err(StoreError::Duplicate(manifest.plugin_id));
        }
        let mut managed_dir = self.managed_root.join(&manifest.plugin_id);
        if managed_dir.exists() {
            managed_dir = self.managed_root.join(format!("{}~{}", manifest.plugin_id, uuid::Uuid::new_v4()));
        }
        std::fs::create_dir(&managed_dir)?;
        copy_dir_recursive(staged_folder, &managed_dir)?;
        self.insert_instance(
            &manifest,
            staged_folder,
            &managed_dir,
            PluginSource::Catalog,
            trust_state,
        )?;
        Ok(manifest)
    }

    /// Insert an instance row for a manifest whose snapshot has already been
    /// copied to `managed_dir`. Cleans up the snapshot on insert failure.
    pub(crate) fn insert_instance(
        &self,
        manifest: &PluginManifest,
        source_folder: &Path,
        managed_dir: &Path,
        source: PluginSource,
        trust_state: TrustState,
    ) -> Result<(), StoreError> {
        let now = now_millis();
        let grants: Vec<String> = Vec::new(); // no capabilities granted until enable
        let insert_result = self.conn.execute(
            "INSERT INTO plugin_instances
                (plugin_id, installed_at, source_path, managed_path, state, granted_capabilities, last_error, source, trust_state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8)",
            params![
                manifest.plugin_id,
                now,
                source_folder.to_string_lossy(),
                managed_dir.to_string_lossy(),
                PluginState::Disabled.as_str(),
                serde_json::to_string(&grants)?,
                source.as_str(),
                trust_state.as_str(),
            ],
        );
        if let Err(e) = insert_result {
            let _ = std::fs::remove_dir_all(managed_dir);
            return Err(StoreError::Db(e));
        }
        Ok(())
    }

    /// Where a plugin of the registry stands: its files, both digests and
    /// whether it is trusted. They only ever change together.
    pub(crate) fn release(&self, id: &str) -> Result<Option<Release>, StoreError> {
        Ok(self.conn.query_row(
            "SELECT managed_path, (SELECT digest FROM verified_program WHERE plugin=plugin_id),
                    (SELECT digest FROM installed_hash WHERE plugin=plugin_id), trust_state
             FROM plugin_instances WHERE plugin_id=?", [id],
            |r| Ok(Release { folder: r.get(0)?, program: r.get(1)?, package: r.get(2)?, trust: r.get(3)? })).optional()?)
    }

    fn point(tx: &Connection, id: &str, to: &Release) -> rusqlite::Result<()> {
        // A revocation was of the release that is replaced here.
        tx.execute("UPDATE plugin_instances SET managed_path=?, trust_state=?,
                    last_error=CASE WHEN last_error='revoked' AND ?2<>'revoked' THEN NULL ELSE last_error END WHERE plugin_id=?",
            params![to.folder, to.trust, id])?;
        for (table, digest) in [("verified_program", &to.program), ("installed_hash", &to.package)] {
            match digest {
                Some(digest) => tx.execute(&format!("INSERT OR REPLACE INTO {table} VALUES(?,?)"), [id, digest.as_str()])?,
                None => tx.execute(&format!("DELETE FROM {table} WHERE plugin=?"), [id])?,
            };
        }
        Ok(())
    }

    /// Put another release in place, in one step and before it runs: a
    /// revocation by digest is always checked against the files in place.
    pub(crate) fn point_to(&self, id: &str, to: &Release) -> Result<(), StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        Self::point(&tx, id, to)?;
        tx.commit()?;
        Ok(())
    }

    /// Keep `release` as the last one that started, for the case that the one
    /// now in place can't. An earlier kept one stays: it is the one that is
    /// known to start. False when that was so.
    pub(crate) fn keep_previous(&self, id: &str, release: &Release) -> Result<bool, StoreError> {
        Ok(self.conn.execute("INSERT OR IGNORE INTO plugin_previous VALUES(?,?,?,?,?)",
            params![id, release.folder, release.program, release.package, release.trust])? == 1)
    }

    /// The release in `started` has started: the kept one is not needed any
    /// more. Gives its folder, to delete. Nothing when another release is in
    /// place by now.
    pub(crate) fn settle_previous(&self, id: &str, started: &str) -> Result<Option<String>, StoreError> {
        let tx = write_transaction(&self.conn)?;
        let folder: Option<String> = tx.query_row(
            "SELECT p.managed_path FROM plugin_previous p JOIN plugin_instances i USING(plugin_id)
             WHERE plugin_id=? AND i.managed_path=?", [id, started], |r| r.get(0)).optional()?;
        if folder.is_some() {
            tx.execute("DELETE FROM plugin_previous WHERE plugin_id=?", [id])?;
        }
        tx.commit()?;
        Ok(folder.filter(|folder| folder != started))
    }

    /// The release in `failed` could not start: put the kept one back in its
    /// place. False when none is kept, or another release is in place by now.
    pub(crate) fn restore_previous(&self, id: &str, failed: &str) -> Result<bool, StoreError> {
        let tx = write_transaction(&self.conn)?;
        let kept = tx.query_row("SELECT managed_path, program, package, trust_state FROM plugin_previous WHERE plugin_id=?", [id],
            |r| Ok(Release { folder: r.get(0)?, program: r.get(1)?, package: r.get(2)?, trust: r.get(3)? })).optional()?;
        let Some(kept) = kept else { return Ok(false) };
        if !tx.query_row("SELECT EXISTS(SELECT 1 FROM plugin_instances WHERE plugin_id=? AND managed_path=?)", [id, failed], |r| r.get::<_, bool>(0))? {
            return Ok(false);
        }
        Self::point(&tx, id, &kept)?;
        tx.execute("DELETE FROM plugin_previous WHERE plugin_id=?", [id])?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn verified(&self, id: &str, hash: &str) -> Result<(), StoreError> {
        self.conn.execute("INSERT OR REPLACE INTO verified_program VALUES(?,?)", [id,hash])?;
        Ok(())
    }

    /// The folder of a plugin that is in the registry, also while it waits
    /// to be removed.
    fn installed(&self, plugin_id: &str) -> Result<Option<String>, StoreError> {
        Ok(self.conn.query_row("SELECT managed_path FROM plugin_instances WHERE plugin_id=?", [plugin_id], |r| r.get(0)).optional()?)
    }

    /// Take a plugin out of use now and have it uninstalled at `expires_at`
    /// (unix seconds). Until then `keep_after_all` with the token undoes it.
    /// The wait is kept in the app's own database: it ends the same way
    /// whichever vault is open by then, or none, or after a restart.
    pub fn remove_later(&self, plugin_id: &str, token: &str, expires_at: i64) -> Result<(), StoreError> {
        if token.is_empty() || self.get_instance(plugin_id)?.is_none() {
            return Err(StoreError::NotFound(plugin_id.to_string()));
        }
        self.conn.execute("INSERT INTO plugin_removing VALUES(?,?,?)", params![plugin_id, token, expires_at])?;
        Ok(())
    }

    /// Set when a removal that still waits ends.
    pub(crate) fn removal_ends(&self, plugin_id: &str, token: &str, expires_at: i64) -> Result<(), StoreError> {
        let set = self.conn.execute("UPDATE plugin_removing SET expires_at=? WHERE plugin_id=? AND token=?", params![expires_at, plugin_id, token])?;
        if set == 0 {
            return Err(StoreError::NotFound(plugin_id.to_string()));
        }
        Ok(())
    }

    /// The removals that no timer of this running app will end: those an
    /// earlier run of the app left (it ended before their time was over), and
    /// those made without a timer. Nobody holds their token any more, so they
    /// end now. A removal of this run (`timer_owns`) is left alone whatever
    /// the clock says: a clock that was set forward makes its end look past
    /// while its Undo is still on screen. Gives the plugins to uninstall, as
    /// `due_removals` does: also those a timer ended but could not uninstall.
    pub fn left_over_removals(&self) -> Result<Vec<String>, StoreError> {
        // Held to the end: a removal that is being made is in this set before it is in the table.
        let timed = timed();
        let waiting = {
            let mut stmt = self.conn.prepare("SELECT token FROM plugin_removing WHERE token<>''")?;
            let tokens = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
            tokens
        };
        for token in waiting.iter().filter(|token| !timed.contains(*token)) {
            self.conn.execute("UPDATE plugin_removing SET token='' WHERE token=?", [token])?;
        }
        self.ended_removals()
    }

    /// Undo `remove_later`. The plugin's id, when it was still waiting.
    pub fn keep_after_all(&self, token: &str) -> Result<Option<String>, StoreError> {
        let id: Option<String> = self.conn
            .query_row("SELECT plugin_id FROM plugin_removing WHERE token=? AND token<>''", [token], |r| r.get(0)).optional()?;
        let Some(id) = id else { return Ok(None) };
        // Whoever changes the row first wins: this, or the removal that is due.
        let kept = self.conn.execute("DELETE FROM plugin_removing WHERE plugin_id=? AND token=?", [id.as_str(), token])?;
        timer_owns(token, false);
        Ok((kept == 1).then_some(id))
    }

    /// The plugins whose wait is over. They lose their token, so Undo can't
    /// find them any more, and stay on this list until they are uninstalled.
    pub fn due_removals(&self, now: i64) -> Result<Vec<String>, StoreError> {
        self.conn.execute("UPDATE plugin_removing SET token='' WHERE expires_at<=?", [now])?;
        self.ended_removals()
    }

    /// End the wait of one removal: the one that `token` was given for, and
    /// no other. This is for the timer of that removal, which knows by its own
    /// sleep that the time for Undo is over. It must not go by the clock: a
    /// clock that was set back makes a removal that started later look due.
    /// A removal that was undone, also when the plugin was removed again
    /// since, has another token or none and is left alone. Gives the plugins
    /// to uninstall, as `due_removals` does.
    pub fn end_removal(&self, plugin_id: &str, token: &str) -> Result<Vec<String>, StoreError> {
        self.conn.execute("UPDATE plugin_removing SET token='' WHERE plugin_id=? AND token=? AND token<>''", [plugin_id, token])?;
        timer_owns(token, false);
        self.ended_removals()
    }

    /// The removals that Undo can't reach any more, by whichever way they ended.
    fn ended_removals(&self) -> Result<Vec<String>, StoreError> {
        let mut stmt = self.conn.prepare("SELECT plugin_id FROM plugin_removing WHERE token='' ORDER BY plugin_id")?;
        let ids = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(ids)
    }

    /// Get an installed instance by pluginId, if present. A plugin that waits
    /// to be removed is not: it can't be listed, turned on, allowed or run.
    pub fn get_instance(&self, plugin_id: &str) -> Result<Option<PluginInstance>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT plugin_id, installed_at, source_path, managed_path, state, granted_capabilities, last_error, source, trust_state
             FROM plugin_instances WHERE plugin_id = ?1 AND plugin_id NOT IN (SELECT plugin_id FROM plugin_removing)",
        )?;
        let mut rows = stmt.query(params![plugin_id])?;
        match rows.next()? {
            Some(row) => {
                let grants_json: String = row.get(5)?;
                let granted_capabilities: Vec<String> = serde_json::from_str(&grants_json)?;
                Ok(Some(self.scoped(PluginInstance {
                    plugin_id: row.get(0)?,
                    installed_at: row.get(1)?,
                    source_path: row.get(2)?,
                    managed_path: row.get(3)?,
                    state: PluginState::parse(&row.get::<_, String>(4)?).unwrap_or(PluginState::Disabled),
                    granted_capabilities,
                    last_error: row.get(6)?,
                    source: PluginSource::parse(&row.get::<_, String>(7)?).unwrap_or(PluginSource::Local),
                    trust_state: TrustState::parse(&row.get::<_, String>(8)?).unwrap_or(TrustState::Unverified),
                })?))
            }
            None => Ok(None),
        }
    }

    /// List all installed instances.
    pub fn list_instances(&self) -> Result<Vec<PluginInstance>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT plugin_id, installed_at, source_path, managed_path, state, granted_capabilities, last_error, source, trust_state
             FROM plugin_instances WHERE plugin_id NOT IN (SELECT plugin_id FROM plugin_removing) ORDER BY plugin_id",
        )?;
        let rows = stmt.query_map([], |row| {
            let grants_json: String = row.get(5)?;
            let granted_capabilities: Vec<String> =
                serde_json::from_str(&grants_json).unwrap_or_default();
            Ok(PluginInstance {
                plugin_id: row.get(0)?,
                installed_at: row.get(1)?,
                source_path: row.get(2)?,
                managed_path: row.get(3)?,
                state: PluginState::parse(&row.get::<_, String>(4)?).unwrap_or(PluginState::Disabled),
                granted_capabilities,
                last_error: row.get(6)?,
                source: PluginSource::parse(&row.get::<_, String>(7)?).unwrap_or(PluginSource::Local),
                trust_state: TrustState::parse(&row.get::<_, String>(8)?).unwrap_or(TrustState::Unverified),
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(self.scoped(row?)?);
        }
        Ok(out)
    }

    /// Turn a plugin back on. It must already hold every capability its
    /// manifest asks for, from an earlier `enable_with_approval`; nothing is
    /// ever granted here. (The WASM load + `init` call happens in the sandbox
    /// layer.) Covers FR-005.
    ///
    /// Review R10: enable fails closed when the managed manifest is missing or
    /// invalid — a plugin with no manifest must NOT be enabled with an empty
    /// grant list.
    pub fn enable(&self, plugin_id: &str) -> Result<(), StoreError> {
        let wanted = self.manifest_capabilities(plugin_id)?;
        let granted = self
            .get_instance(plugin_id)?
            .map(|i| i.granted_capabilities)
            .unwrap_or_default();
        if !wanted.iter().all(|cap| granted.contains(cap)) {
            return Err(StoreError::ApprovalRequired(plugin_id.to_string()));
        }
        self.update_switch(plugin_id, "state = ?1, last_error = NULL WHERE plugin_id = ?2",
            params![PluginState::Enabled.as_str(), plugin_id],
        )?;
        Ok(())
    }

    /// Enable a plugin only when the APPROVED capability list equals the
    /// manifest's capabilities (set equality, RS-8 T044/FR-005). A mismatch is
    /// a typed `CapabilityDrift` — enable refuses rather than silently granting
    /// more (or fewer) than approved, unless the approval is re-taken. On match,
    /// grants are recorded exactly as `enable` does.
    pub fn enable_with_approval(
        &self,
        plugin_id: &str,
        approved: &[String],
    ) -> Result<(), StoreError> {
        let grants = self.manifest_capabilities(plugin_id)?;
        if !capability_sets_equal(&grants, approved) {
            return Err(StoreError::CapabilityDrift(format!(
                "approved capabilities {approved:?} do not match manifest capabilities {grants:?}"
            )));
        }
        self.update_switch(plugin_id, "state = ?1, granted_capabilities = ?2, last_error = NULL WHERE plugin_id = ?3",
            params![
                PluginState::Enabled.as_str(),
                serde_json::to_string(&grants)?,
                plugin_id,
            ],
        )?;
        Ok(())
    }

    /// The capabilities the managed manifest requests for `plugin_id` (fails
    /// closed on a missing/invalid manifest, review R10).
    fn manifest_capabilities(&self, plugin_id: &str) -> Result<Vec<String>, StoreError> {
        let instance = self
            .get_instance(plugin_id)?
            .ok_or_else(|| StoreError::NotFound(plugin_id.to_string()))?;
        let manifest_path = Path::new(&instance.managed_path).join("manifest.json");
        let json = std::fs::read_to_string(&manifest_path).map_err(|e| {
            StoreError::Io(std::io::Error::new(
                e.kind(),
                format!("cannot read managed manifest.json for '{plugin_id}': {e}"),
            ))
        })?;
        let manifest=validate_manifest_full(&json)?;
        crate::catalog::check(self,&manifest).map_err(|_|StoreError::Changed(plugin_id.into()))?;
        Ok(manifest.approval())
    }

    /// Disable a plugin: stop future invocations, preserve state. Covers FR-005.
    pub fn disable(&self, plugin_id: &str) -> Result<(), StoreError> {
        let updated = self.update_switch(plugin_id, "state = ?1 WHERE plugin_id = ?2",
            params![PluginState::Disabled.as_str(), plugin_id],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound(plugin_id.to_string()));
        }
        Ok(())
    }

    /// Uninstall a plugin: revoke access and delete its state namespace.
    /// Covers FR-005 / data-model.md §Storage Notes.
    ///
    /// Review R17: the two deletes run in one transaction so a partial failure
    /// cannot leave the instance row without its state namespace (or vice
    /// versa).
    pub fn uninstall(&self, plugin_id: &str) -> Result<(), StoreError> {
        // Read the managed path BEFORE deleting the row (for snapshot cleanup).
        let managed_path = self.installed(plugin_id)?;
        let kept: Option<String> = self.conn
            .query_row("SELECT managed_path FROM plugin_previous WHERE plugin_id=?", [plugin_id], |r| r.get(0)).optional()?;
        if managed_path.is_none() {
            // Gone already: nothing waits for it either.
            self.conn.execute("DELETE FROM plugin_removing WHERE plugin_id=?", [plugin_id])?;
        }

        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM plugin_state WHERE plugin_id = ?1",
            params![plugin_id],
        )?;
        tx.execute("DELETE FROM once_allowed WHERE plugin=?",[plugin_id])?;
        tx.execute("DELETE FROM plugin_preferences WHERE plugin=?",[plugin_id])?;
        tx.execute("DELETE FROM verified_program WHERE plugin=?",[plugin_id])?;
        tx.execute("DELETE FROM installed_hash WHERE plugin=?",[plugin_id])?;
        tx.execute("DELETE FROM plugin_state WHERE substr(plugin_id,1,length(?1)+1) = ?1 || '/'",[plugin_id])?;
        tx.execute("DELETE FROM plugin_removing WHERE plugin_id=?",[plugin_id])?;
        tx.execute("DELETE FROM plugin_previous WHERE plugin_id=?",[plugin_id])?;
        let updated = tx.execute(
            "DELETE FROM plugin_instances WHERE plugin_id = ?1",
            params![plugin_id],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound(plugin_id.to_string()));
        }
        // A bundled plugin the user removed must not come back at next start.
        tx.execute(
            "UPDATE plugin_bundled SET removed = 1 WHERE plugin_id = ?1",
            params![plugin_id],
        )?;
        tx.commit()?;
        // The open vault lets go at once; every other vault when it next
        // reads the plugin list (`scoped`).
        if let Some(db) = &self.vault {
            forget_in_vault(db, plugin_id)?;
        }

        // Remove the managed snapshot directories (best effort).
        for managed in managed_path.into_iter().chain(kept) {
            let _ = std::fs::remove_dir_all(managed);
        }
        Ok(())
    }

    /// Mark a plugin failed/disabled with a recorded error (used by the
    /// load-failure path, FR-010 / analyze A1).
    pub fn mark_failed(&self, plugin_id: &str, error: &str) -> Result<(), StoreError> {
        self.update_switch(plugin_id, "state = ?1, last_error = ?2 WHERE plugin_id = ?3",
            params![PluginState::Disabled.as_str(), error, plugin_id],
        )?;
        Ok(())
    }

    /// Access the underlying connection (for the state store + sandbox wiring).
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn managed_root(&self) -> &Path {
        &self.managed_root
    }
}

/// What one vault keeps for a plugin: whether it is on, what it may do, its
/// options and its state.
fn forget_in_vault(db: &Connection, plugin_id: &str) -> rusqlite::Result<()> {
    db.execute("DELETE FROM plugin_switches WHERE plugin_id=?", [plugin_id])?;
    db.execute("DELETE FROM plugin_preferences WHERE plugin=?", [plugin_id])?;
    db.execute("DELETE FROM plugin_state WHERE plugin_id=?1 OR substr(plugin_id,1,length(?1)+1) = ?1 || '/'", [plugin_id])?;
    db.execute("DELETE FROM plugin_seen WHERE plugin_id=?", [plugin_id])?;
    Ok(())
}

/// Max files copied from a source folder (review R17: bound the snapshot so a
/// plugin project's `target/`/`.git` cannot balloon the copy).
const MAX_COPY_FILES: usize = 4096;
/// Max total bytes copied from a source folder (review R17): 64 MiB.
const MAX_COPY_BYTES: usize = 64 * 1024 * 1024;

/// Copy a directory recursively, bounded by file count and total size (review
/// R17). Returns an error if either bound is exceeded, so an oversized source
/// folder is rejected rather than copied without limit.
pub(crate) fn copy_dir_recursive(from: &Path, to: &Path) -> Result<(), StoreError> {
    copy_dir_recursive_inner(from, to, &mut 0, &mut 0, 0)
}

fn copy_dir_recursive_inner(
    from: &Path,
    to: &Path,
    file_count: &mut usize,
    total_bytes: &mut usize,
    depth: usize,
) -> Result<(), StoreError> {
    // Guard against runaway recursion (a source that contains the managed root
    // would otherwise recurse into itself).
    if depth > 32 {
        return Err(StoreError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "source folder nested too deeply to snapshot",
        )));
    }
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        let dest = to.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive_inner(&path, &dest, file_count, total_bytes, depth + 1)?;
        } else if file_type.is_file() {
            *file_count += 1;
            if *file_count > MAX_COPY_FILES {
                return Err(StoreError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("source folder exceeds the {MAX_COPY_FILES} file limit",),
                )));
            }
            let size = std::fs::metadata(&path)?.len() as usize;
            *total_bytes += size;
            if *total_bytes > MAX_COPY_BYTES {
                return Err(StoreError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("source folder exceeds the {MAX_COPY_BYTES} byte limit",),
                )));
            }
            std::fs::copy(&path, &dest)?;
        }
    }
    Ok(())
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
#[test]
fn vault_migration_is_idempotent_and_keeps_the_newest_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app.db");
    let root = dir.path().join("plugins");
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/echo-plugin");
    for serial in [4, 2, 7] {
        let vault = dir.path().join(format!("{serial}.db"));
        let old = PluginStore::open(&vault, &root).unwrap();
        let m = old.install_from_folder(&folder).unwrap();
        old.enable_with_approval(&m.plugin_id, &m.approval()).unwrap();
        old.grant("one", &m).unwrap();
        old.save("", "", "clipToolbar", &serde_json::json!({"pin":true})).unwrap();
        old.save("one", &m.plugin_id, "options", &serde_json::json!({"private":true})).unwrap();
        crate::catalog::cached(&old).unwrap();
        old.conn().execute("INSERT INTO signed_catalog VALUES(1,?)",
            [serde_json::json!({"index":{"serial":serial}}).to_string()]).unwrap();
        drop(old);
        let store = PluginStore::open_scoped(&app, &vault, &root).unwrap();
        assert_eq!(store.list_instances().unwrap().len(), 1);
        assert_eq!(store.get_instance(&m.plugin_id).unwrap().unwrap().state, PluginState::Enabled);
        assert!(store.allowed("one", &m).unwrap());
        assert_eq!(store.preferences("one", &m.plugin_id, "options").unwrap()["private"], true);
        assert_eq!(store.preferences("", "", "clipToolbar").unwrap()["pin"], true);
        assert_eq!(crate::catalog::cached(&store).unwrap()["index"]["serial"], serial.max(4));
        store.disable(&m.plugin_id).unwrap();
        drop(store);
        let again = PluginStore::open_scoped(&app, &vault, &root).unwrap();
        assert_eq!(again.get_instance(&m.plugin_id).unwrap().unwrap().state, PluginState::Disabled);
        let app_only = PluginStore::open(&app, &root).unwrap();
        assert_eq!(app_only.preferences("one", &m.plugin_id, "options").unwrap(), serde_json::json!({}));
    }
}
