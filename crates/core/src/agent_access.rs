//! Access for AI agents: whether the local server is on, its port, and the
//! keys agents use. A key is shown once, when it is made. Only its SHA-256
//! hash is stored, which is enough for a random 256-bit secret.
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::agent_scope::{self, ChosenFolder, FolderIdentity, FolderMode, KeyScope, MemoryChoice};
use crate::{Error, Result};

pub const DEFAULT_PORT: u16 = 43117;
pub const MIN_PORT: u16 = 1024;
pub const MAX_KEYS: usize = 50;
pub const KEY_PREFIX: &str = "clipperfeed_";
const KEY_BYTES: usize = 32;
const MAX_NAME_CHARS: usize = 60;
/// "Last used" is shown to the minute, so it is not written on every request.
const LAST_USED_STEP: i64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessLevel {
    Read,
    Change,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentSettings {
    pub enabled: bool,
    pub port: u16,
}

/// What Settings shows about one key. Never the key or its hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentKey {
    pub id: String,
    pub name: String,
    pub access: AccessLevel,
    /// The last characters, to tell keys apart.
    pub hint: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

/// What a request may do. Holds no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub key_id: String,
    pub access: AccessLevel,
}

pub struct AgentAccessStore {
    conn: Mutex<Connection>,
    scoped: bool,
    /// The id of the vault a scoped store was opened for.
    vault: Option<String>,
}

/// What is stored about the folders of one key in one vault. No folder
/// names: those live in the vault's own database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredScope {
    pub mode: FolderMode,
    pub memory: MemoryChoice,
    /// How many folders are chosen, whether they still exist or not.
    pub chosen: usize,
}

/// The scope of a key in the open vault as it holds right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveScope {
    /// Only the chosen folders that are still the folders the owner chose.
    pub scope: KeyScope,
    /// Chosen folders that were deleted, replaced, or renamed or moved outside the app.
    pub gone: usize,
}

impl LiveScope {
    fn nothing() -> Self {
        Self { scope: KeyScope::nothing(), gone: 0 }
    }
}

/// One row of the folder registry in the vault's own database.
struct Registered {
    id: String,
    path: String,
    /// `None` when the stored identity is damaged.
    identity: Option<FolderIdentity>,
    /// The id a protected folder carries with it. With one, the id decides and not the path.
    protected_id: Option<String>,
}

fn hash(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

fn invalid(message: &str) -> Error {
    Error::NotSupported(message.into())
}

impl AccessLevel {
    fn stored(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Change => "change",
        }
    }

    /// Anything unknown gets the smaller right.
    fn from_stored(value: &str) -> Self {
        if value == "change" { Self::Change } else { Self::Read }
    }
}

impl AgentAccessStore {
    pub fn open(db_path: &Path) -> Result<Self> {
        let mut conn = Self::connect(db_path)?;
        create_scope_tables(&mut conn)?;
        Ok(Self { conn: Mutex::new(conn), scoped:false, vault:None })
    }

    /// The tables every agent database had before scopes.
    fn connect(db_path: &Path) -> Result<Connection> {
        let conn = crate::storage::open(db_path)?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS agent_policy(id TEXT PRIMARY KEY,acts TEXT NOT NULL,vaults TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS agent_settings (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                enabled INTEGER NOT NULL,
                port INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS agent_keys (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                access TEXT NOT NULL,
                hash BLOB NOT NULL UNIQUE,
                hint TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                last_used_at INTEGER
             );",
        )?;
        conn.execute_batch("CREATE TEMP VIEW allowed_keys AS SELECT *,rowid AS ordinal FROM main.agent_keys")?;
        Ok(conn)
    }

    /// Server settings and key hashes live in app.db. Only an explicit grant
    /// in this vault makes a key visible or usable here.
    pub fn open_scoped(app: &Path, vault: &Path) -> Result<Self> {
        let mut store=Self::open(app)?;
        drop(Self::connect(vault)?);
        let vault_id=vault.parent().and_then(Path::file_name).and_then(|x|x.to_str()).map(str::to_owned);
        {
            let conn=store.conn()?;
            crate::storage::attach_local(&conn,vault)?;
            // Folder names are kept here and nowhere else: this file is encrypted when the vault is.
            conn.execute_batch("CREATE TABLE IF NOT EXISTS local.agent_grants(key_id TEXT PRIMARY KEY);
                CREATE TABLE IF NOT EXISTS local.agent_folders(id TEXT PRIMARY KEY,path TEXT NOT NULL,
                    volume INTEGER NOT NULL,file_id BLOB NOT NULL,created INTEGER NOT NULL,protected_id TEXT);
                DROP VIEW temp.allowed_keys;
                CREATE TEMP TABLE scope(id TEXT);
                CREATE TEMP VIEW allowed_keys AS SELECT k.*,k.rowid AS ordinal FROM main.agent_keys k
                LEFT JOIN local.agent_grants g ON g.key_id=k.id
                LEFT JOIN main.agent_policy p ON p.id=k.id
                WHERE (p.id IS NULL AND g.key_id IS NOT NULL)
                   OR EXISTS(SELECT 1 FROM json_each(p.vaults) JOIN scope ON scope.id=json_each.value);")?;
            add_protected_id(&conn)?;
            if let Some(id)=&vault_id{
                conn.execute("INSERT INTO scope VALUES(?1)",[id])?;
            }
            // Commit the app copy first. A crash before cleanup can replay it.
            conn.execute_batch("INSERT OR IGNORE INTO main.agent_settings SELECT * FROM local.agent_settings;
                INSERT OR IGNORE INTO main.agent_keys SELECT * FROM local.agent_keys;")?;
            let tx=conn.unchecked_transaction()?;
            // Each file is written before it is read here, so its write lock is waited for: the vault
            // first, then the app, as the plugin store takes them. The check below rolls both back.
            // A key from before scopes reached every folder. It keeps that, said in so many words,
            // together with the policy row it is given here.
            tx.execute_batch("INSERT OR IGNORE INTO local.agent_grants SELECT id FROM local.agent_keys;
                INSERT OR IGNORE INTO main.agent_scope(key_id,vault_id,mode,memory)
                SELECT k.id, scope.id, 'all', 1
                FROM main.agent_keys k JOIN local.agent_grants g ON g.key_id=k.id CROSS JOIN scope
                WHERE NOT EXISTS(SELECT 1 FROM main.agent_policy p WHERE p.id=k.id);
                INSERT OR IGNORE INTO main.agent_policy
                SELECT k.id, CASE k.access
                    WHEN 'change' THEN json_array('read_clips','search','save_clips','manage_feeds')
                    ELSE json_array('read_clips','search') END, json_array(scope.id)
                FROM main.agent_keys k JOIN local.agent_grants g ON g.key_id=k.id CROSS JOIN scope;")?;
            let unmatched:i64=tx.query_row("SELECT count(*) FROM (SELECT * FROM local.agent_keys EXCEPT SELECT * FROM main.agent_keys)",[],|r|r.get(0))?;
            if unmatched!=0{return Err(invalid("Agent key migration conflict."));}
            tx.execute_batch("DELETE FROM local.agent_keys; DELETE FROM local.agent_settings;")?;
            if let Some(id)=&vault_id{ prune_registry(&tx,id)?; }
            tx.commit()?;
        }
        store.scoped=true;
        store.vault=vault_id;
        Ok(store)
    }

    fn conn(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| invalid("agent access storage is unavailable"))
    }

    /// Off, on the usual port, until the user says otherwise.
    pub fn settings(&self) -> Result<AgentSettings> {
        let saved = self.conn()?.query_row(
            "SELECT enabled, port FROM agent_settings WHERE id = 1", [],
            |row| Ok((row.get::<_, i64>(0)? == 1, row.get::<_, i64>(1)?)),
        ).optional()?;
        Ok(match saved {
            Some((enabled, port)) => AgentSettings {
                enabled,
                port: u16::try_from(port).ok().filter(|port| *port >= MIN_PORT).unwrap_or(DEFAULT_PORT),
            },
            None => AgentSettings { enabled: false, port: DEFAULT_PORT },
        })
    }

    pub fn save_settings(&self, settings: AgentSettings) -> Result<()> {
        if settings.port < MIN_PORT {
            return Err(invalid("Choose a port from 1024 to 65535."));
        }
        self.conn()?.execute(
            "INSERT INTO agent_settings (id, enabled, port) VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET enabled = ?1, port = ?2",
            params![settings.enabled as i64, settings.port],
        )?;
        Ok(())
    }

    pub fn policy(&self,id:&str)->Result<Option<(String,String)>> {
        Ok(self.conn()?.query_row("SELECT acts,vaults FROM agent_policy WHERE id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?))).optional()?)
    }

    pub fn set_policy(&self,id:&str,level:AccessLevel,acts:&str,vaults:&str)->Result<()> {
        let conn=self.conn()?;
        let tx=conn.unchecked_transaction()?;
        if tx.execute("UPDATE agent_keys SET access=?1 WHERE id=?2",params![level.stored(),id])?==0 {
            return Err(invalid("Unknown key."));
        }
        tx.execute("INSERT OR REPLACE INTO agent_policy VALUES(?1,?2,?3)",params![id,acts,vaults])?;
        // A vault that is dropped from the key takes the key's folders there with it.
        // No vaults at all is a key being removed: it reaches nothing, and its
        // folders wait for the undo. They go with the key.
        let removed=serde_json::from_str::<Vec<serde_json::Value>>(vaults).is_ok_and(|list|list.is_empty());
        for table in ["agent_scope","agent_scope_folders"].into_iter().filter(|_|!removed) {
            tx.execute(&format!("DELETE FROM main.{table} WHERE key_id=?1 AND vault_id NOT IN
                (SELECT value FROM json_each(CASE WHEN json_valid(?2) THEN ?2 ELSE '[]' END))"),params![id,vaults])?;
        }
        self.prune_own_registry(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn keys(&self) -> Result<Vec<AgentKey>> {
        let conn = self.conn()?;
        let mut query = conn.prepare(
            "SELECT id, name, access, hint, created_at, last_used_at FROM allowed_keys ORDER BY created_at, ordinal")?;
        let keys = query.query_map([], |row| Ok(AgentKey {
            id: row.get(0)?,
            name: row.get(1)?,
            access: AccessLevel::from_stored(&row.get::<_, String>(2)?),
            hint: row.get(3)?,
            created_at: row.get(4)?,
            last_used_at: row.get(5)?,
        }))?.collect::<rusqlite::Result<_>>()?;
        Ok(keys)
    }

    /// Make a key. The second value is the key itself and cannot be read again.
    pub fn create_key(&self, name: &str, access: AccessLevel) -> Result<(AgentKey, String)> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control) {
            return Err(invalid("Give the key a name of up to 60 characters."));
        }
        let mut random = [0u8; KEY_BYTES];
        getrandom::fill(&mut random).map_err(|_| invalid("Windows could not provide a random key. Try again."))?;
        let secret = random.iter().fold(KEY_PREFIX.to_owned(), |text, byte| text + &format!("{byte:02x}"));
        let key = AgentKey {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.to_owned(),
            access,
            hint: secret[secret.len() - 4..].to_owned(),
            created_at: crate::subscriptions::now_unix(),
            last_used_at: None,
        };
        let conn = self.conn()?;
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM agent_keys", [], |row| row.get(0))?;
        if count >= MAX_KEYS as i64 {
            return Err(invalid("There are already 50 keys. Remove one you no longer use."));
        }
        conn.execute(
            "INSERT INTO agent_keys (id, name, access, hash, hint, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![key.id, key.name, access.stored(), hash(&secret).as_slice(), key.hint, key.created_at],
        )?;
        if self.scoped {
            if let Err(error)=conn.execute("INSERT INTO local.agent_grants VALUES(?1)",[&key.id]){
                conn.execute("DELETE FROM main.agent_keys WHERE id=?1",[&key.id])?;
                return Err(error.into());
            }
        }
        Ok((key, secret))
    }

    /// True when there was such a key.
    pub fn revoke_key(&self, id: &str) -> Result<bool> {
        let conn = self.conn()?;
        let tx = conn.unchecked_transaction()?;
        let found = tx.execute("DELETE FROM main.agent_keys WHERE id = ?1 AND id IN (SELECT id FROM allowed_keys)", [id])? > 0;
        if found {
            tx.execute("DELETE FROM main.agent_scope WHERE key_id = ?1", [id])?;
            tx.execute("DELETE FROM main.agent_scope_folders WHERE key_id = ?1", [id])?;
            self.prune_own_registry(&tx)?;
        }
        tx.commit()?;
        Ok(found)
    }

    /// Check a presented key against every stored hash in constant time.
    pub fn verify(&self, presented: &str) -> Result<Option<Grant>> {
        if presented.len() != KEY_PREFIX.len() + KEY_BYTES * 2 || !presented.starts_with(KEY_PREFIX) {
            return Ok(None);
        }
        let presented = hash(presented);
        let conn = self.conn()?;
        let mut found = None;
        {
            let mut query = conn.prepare("SELECT id, access, hash, last_used_at FROM allowed_keys")?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let stored: Vec<u8> = row.get(2)?;
                if bool::from(stored.as_slice().ct_eq(presented.as_slice())) {
                    let access = AccessLevel::from_stored(&row.get::<_, String>(1)?);
                    found = Some((Grant { key_id: row.get(0)?, access }, row.get::<_, Option<i64>>(3)?));
                }
            }
        }
        let Some((grant, last_used)) = found else { return Ok(None) };
        let now = crate::subscriptions::now_unix();
        if last_used.is_none_or(|at| now - at >= LAST_USED_STEP || at > now) {
            conn.execute("UPDATE agent_keys SET last_used_at = ?2 WHERE id = ?1", params![grant.key_id, now])?;
        }
        Ok(Some(grant))
    }

    /// Whether a request that was let in may still act: its key exists with
    /// the same right and the feature is still on.
    pub fn still_allowed(&self, grant: &Grant) -> Result<bool> {
        if !self.settings()?.enabled {
            return Ok(false);
        }
        let access: Option<String> = self.conn()?
            .query_row("SELECT access FROM allowed_keys WHERE id = ?1", [&grant.key_id], |row| row.get(0)).optional()?;
        Ok(access.is_some_and(|access| AccessLevel::from_stored(&access) == grant.access))
    }
}

/// The scope tables of app.db. They hold ids only: app.db is never
/// encrypted, so no folder name or path may be written to it.
///
/// The first time they are made, every key keeps what it had: each vault a
/// key was allowed in gets an explicit "all folders, with Memory" row. From
/// then on a key with a policy and no scope row for a vault reaches nothing.
fn create_scope_tables(conn: &mut Connection) -> Result<()> {
    const EXISTS: &str = "SELECT EXISTS(SELECT 1 FROM main.sqlite_master WHERE type='table' AND name='agent_scope')";
    if conn.query_row(EXISTS, [], |row| row.get::<_, bool>(0))? {
        return Ok(());
    }
    // Another window may be making them at this moment: wait for it, then look again.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !tx.query_row(EXISTS, [], |row| row.get::<_, bool>(0))? {
        tx.execute_batch(
            "CREATE TABLE agent_scope(
                key_id TEXT NOT NULL,
                vault_id TEXT NOT NULL,
                mode TEXT NOT NULL,
                memory INTEGER NOT NULL,
                PRIMARY KEY(key_id, vault_id)
             );
             CREATE TABLE IF NOT EXISTS agent_scope_folders(
                key_id TEXT NOT NULL,
                vault_id TEXT NOT NULL,
                folder_id TEXT NOT NULL,
                as_protected INTEGER NOT NULL,
                PRIMARY KEY(key_id, vault_id, folder_id)
             );
             INSERT OR IGNORE INTO agent_scope(key_id, vault_id, mode, memory)
             SELECT p.id, j.value, 'all', 1
             FROM agent_policy p, json_each(CASE WHEN json_valid(p.vaults) THEN p.vaults ELSE '[]' END) j
             WHERE j.type = 'text';",
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Forget registered folders of this vault that no key has chosen any more.
fn prune_registry(conn: &Connection, vault: &str) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM local.agent_folders WHERE id NOT IN
            (SELECT folder_id FROM main.agent_scope_folders WHERE vault_id = ?1)",
        [vault],
    )
}

/// A registry from before protected folders gets the column for their id.
fn add_protected_id(conn: &Connection) -> rusqlite::Result<()> {
    const KNOWN: &str = "SELECT EXISTS(SELECT 1 FROM pragma_table_info('agent_folders','local') WHERE name='protected_id')";
    if conn.query_row(KNOWN, [], |row| row.get::<_, bool>(0))? {
        return Ok(());
    }
    match conn.execute_batch("ALTER TABLE local.agent_folders ADD COLUMN protected_id TEXT") {
        // Another window may have added it in the meantime.
        Err(error) if !conn.query_row(KNOWN, [], |row| row.get::<_, bool>(0))? => Err(error),
        _ => Ok(()),
    }
}

/// The folder in the list of protected folders with this path, as the file system compares names.
fn protected_at<'a>(protected: &'a [(String, String)], path: &str) -> Option<&'a str> {
    let keys = agent_scope::segment_keys(path)?;
    protected.iter().find(|(listed, _)| agent_scope::segment_keys(listed).as_ref() == Some(&keys)).map(|(_, id)| id.as_str())
}

/// Where the protected folder with this id is now. Nowhere when the id is
/// listed twice (a copied folder carries a copied id) or its path is unusable.
fn protected_now<'a>(protected: &'a [(String, String)], id: &str) -> Option<&'a str> {
    let mut listed = protected.iter().filter(|(_, listed)| listed == id);
    let (path, _) = listed.next()?;
    let usable = agent_scope::canonical_segments(path).is_some_and(|segments| !segments.is_empty()) && !agent_scope::is_memory(path);
    (listed.next().is_none() && usable).then_some(path.as_str())
}

fn registry(conn: &Connection) -> rusqlite::Result<Vec<Registered>> {
    let mut query = conn.prepare("SELECT id, path, volume, file_id, created, protected_id FROM local.agent_folders")?;
    let rows = query.query_map([], |row| {
        // A row that cannot be read is not worth an error: it is simply no folder.
        let (Ok(id), Ok(path)) = (row.get::<_, String>(0), row.get::<_, String>(1)) else { return Ok(None) };
        // An id that is there and cannot be read must not turn the row into one that goes by its path.
        let Ok(protected_id) = row.get::<_, Option<String>>(5) else { return Ok(None) };
        Ok(Some(Registered { id, path, identity: stored_identity(row, 2), protected_id }))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.into_iter().flatten().collect())
}

/// The identity in three columns from `first` on, or `None` when it is damaged.
fn stored_identity(row: &rusqlite::Row<'_>, first: usize) -> Option<FolderIdentity> {
    let volume: i64 = row.get(first).ok()?;
    let file_id: Vec<u8> = row.get(first + 1).ok()?;
    let created: i64 = row.get(first + 2).ok()?;
    Some(FolderIdentity { volume: volume as u64, file_id: file_id.try_into().ok()?, created })
}

/// The directory of a folder under `clips_dir`, when every step on the way
/// is a real directory and not a link.
fn plain_directory(clips_dir: &Path, folder: &str) -> Option<PathBuf> {
    let segments = agent_scope::canonical_segments(folder).filter(|segments| !segments.is_empty())?;
    let mut dir = clips_dir.to_path_buf();
    for segment in segments {
        dir.push(segment);
        let kind = std::fs::symlink_metadata(&dir).ok()?.file_type();
        if !kind.is_dir() || kind.is_symlink() {
            return None;
        }
    }
    Some(dir)
}

/// Whether the folder the owner chose is still at `folder`: a directory is
/// there, and it is the same one (volume, file id and creation time).
fn still_there(clips_dir: &Path, folder: &str, identity: FolderIdentity) -> bool {
    !agent_scope::is_memory(folder)
        && plain_directory(clips_dir, folder)
            .is_some_and(|dir| agent_scope::folder_identity(&dir).is_ok_and(|now| now == identity))
}

/// A folder as it is on disk right now, for the registry: its spelling on
/// disk and its identity.
fn on_disk(clips_dir: &Path, folder: &str) -> Result<(String, FolderIdentity)> {
    const REFUSED: &str = "This folder cannot be chosen: it does not exist, is a link, or its name is not usable.";
    let wanted = agent_scope::canonical_segments(folder).map_or(0, |segments| segments.len());
    if wanted == 0 || agent_scope::is_memory(folder) {
        return Err(invalid(REFUSED));
    }
    let resolved = agent_scope::resolve(clips_dir, folder).map_err(|error| Error::io(clips_dir, error))?;
    let Some((path, _)) = resolved.filter(|(_, existing)| *existing == wanted) else {
        return Err(invalid(REFUSED));
    };
    let dir = plain_directory(clips_dir, &path).ok_or_else(|| invalid(REFUSED))?;
    let identity = agent_scope::folder_identity(&dir).map_err(|error| Error::io(&dir, error))?;
    Ok((path, identity))
}

impl AgentAccessStore {
    /// The id of the vault this store was opened for. `None` for an unscoped store.
    pub fn vault_id(&self) -> Option<&str> {
        self.vault.as_deref()
    }

    fn open_vault(&self) -> Result<&str> {
        self.vault.as_deref().ok_or_else(|| invalid("No vault is open for this."))
    }

    fn prune_own_registry(&self, conn: &Connection) -> Result<()> {
        if let Some(vault) = self.vault.as_deref().filter(|_| self.scoped) {
            prune_registry(conn, vault)?;
        }
        Ok(())
    }

    /// Mode and memory choice of a key in a vault, or `None` when the key
    /// reaches nothing there. A stored row decides, and a damaged one is
    /// nothing. Without a row only a key from before policies (it has no
    /// policy row) is "all folders, with Memory".
    fn stored(conn: &Connection, key_id: &str, vault: Option<&str>) -> Result<Option<(FolderMode, MemoryChoice, bool)>> {
        if let Some(vault) = vault {
            let row = conn.query_row(
                "SELECT mode, memory FROM main.agent_scope WHERE key_id = ?1 AND vault_id = ?2", [key_id, vault],
                |row| Ok((row.get::<_, String>(0).ok(), row.get::<_, i64>(1).ok())),
            ).optional()?;
            if let Some((mode, memory)) = row {
                let mode = mode.as_deref().and_then(FolderMode::from_stored);
                let memory = memory.and_then(MemoryChoice::from_stored);
                return Ok(mode.zip(memory).map(|(mode, memory)| (mode, memory, true)));
            }
        }
        let legacy: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM main.agent_keys WHERE id = ?1)
                AND NOT EXISTS(SELECT 1 FROM main.agent_policy WHERE id = ?1)", [key_id], |row| row.get(0))?;
        Ok(legacy.then_some((FolderMode::All, MemoryChoice::Yes, false)))
    }

    fn known_key(conn: &Connection, key_id: &str) -> Result<()> {
        let known: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM main.agent_keys WHERE id = ?1)", [key_id], |row| row.get(0))?;
        if known { Ok(()) } else { Err(invalid("Unknown key.")) }
    }

    fn save_scope(conn: &Connection, key_id: &str, vault: &str, mode: FolderMode, memory: MemoryChoice) -> Result<()> {
        conn.execute(
            "INSERT INTO main.agent_scope(key_id, vault_id, mode, memory) VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(key_id, vault_id) DO UPDATE SET mode = ?3, memory = ?4",
            params![key_id, vault, mode.stored(), memory.stored()],
        )?;
        Ok(())
    }

    /// Set what a key reaches in the open vault. `folders` replaces the
    /// chosen folders of the key: each path is under `clips_dir`, and the
    /// folder that is there now is the one that is chosen.
    ///
    /// `protected` lists the protected folders known right now, as (current
    /// path under clips, id). A chosen folder that is in it is remembered by
    /// that id, which it keeps when it is renamed or moved, also outside the app.
    ///
    /// An error, with nothing changed, when the key is unknown, the store is
    /// not scoped, or a folder does not exist, is a link, is Memory or inside
    /// it, is spelled in a way that is not canonical, or cannot be read.
    pub fn set_scope(&self, key_id: &str, mode: FolderMode, memory: MemoryChoice, clips_dir: &Path, folders: &[ChosenFolder], protected: &[(String, String)]) -> Result<()> {
        let vault = self.open_vault()?;
        let mut wanted: Vec<(String, FolderIdentity, bool)> = Vec::with_capacity(folders.len());
        for folder in folders {
            let (path, identity) = on_disk(clips_dir, &folder.path)?;
            // The same folder twice counts once, as protected only when both say so.
            match wanted.iter_mut().find(|(_, known, _)| *known == identity) {
                Some(same) => same.2 &= folder.as_protected,
                None => wanted.push((path, identity, folder.as_protected)),
            }
        }
        let conn = self.conn()?;
        let tx = conn.unchecked_transaction()?;
        Self::known_key(&tx, key_id)?;
        Self::save_scope(&tx, key_id, vault, mode, memory)?;
        tx.execute("DELETE FROM main.agent_scope_folders WHERE key_id = ?1 AND vault_id = ?2", [key_id, vault])?;
        let registered = registry(&tx)?;
        for (path, identity, as_protected) in wanted {
            let keys = agent_scope::segment_keys(&path);
            let protected_id = protected_at(protected, &path);
            let mut id = None;
            if let Some(protected_id) = protected_id {
                // A protected folder is the one with its id, wherever it was registered before.
                if let Some(row) = registered.iter().find(|row| row.protected_id.as_deref() == Some(protected_id)) {
                    tx.execute(
                        "UPDATE local.agent_folders SET path = ?2, volume = ?3, file_id = ?4, created = ?5 WHERE id = ?1",
                        params![row.id, path, identity.volume as i64, identity.file_id.as_slice(), identity.created],
                    )?;
                    id = Some(row.id.clone());
                }
            } else {
                let by_path = registered.iter()
                    .filter(|row| row.protected_id.is_none() && agent_scope::segment_keys(&row.path) == keys);
                for row in by_path {
                    if id.is_none() && row.identity == Some(identity) {
                        tx.execute("UPDATE local.agent_folders SET path = ?2 WHERE id = ?1", [&row.id, &path])?;
                        id = Some(row.id.clone());
                    } else {
                        // Another folder used to be at this path. Whoever chose that one did not choose this one.
                        tx.execute("DELETE FROM local.agent_folders WHERE id = ?1", [&row.id])?;
                    }
                }
            }
            let id = match id {
                Some(id) => id,
                None => {
                    let id = uuid::Uuid::new_v4().to_string();
                    tx.execute(
                        "INSERT INTO local.agent_folders(id, path, volume, file_id, created, protected_id) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
                        params![id, path, identity.volume as i64, identity.file_id.as_slice(), identity.created, protected_id],
                    )?;
                    id
                }
            };
            tx.execute(
                "INSERT INTO main.agent_scope_folders(key_id, vault_id, folder_id, as_protected) VALUES(?1, ?2, ?3, ?4)",
                params![key_id, vault, id, as_protected as i64],
            )?;
        }
        prune_registry(&tx, vault)?;
        tx.commit()?;
        Ok(())
    }

    /// Set mode and memory choice of a key in any vault, open or not. The
    /// chosen folders stay as they are, or are all dropped with `clear_folders`.
    /// An error when the key is unknown.
    pub fn set_scope_mode(&self, key_id: &str, vault_id: &str, mode: FolderMode, memory: MemoryChoice, clear_folders: bool) -> Result<()> {
        let conn = self.conn()?;
        let tx = conn.unchecked_transaction()?;
        Self::known_key(&tx, key_id)?;
        Self::save_scope(&tx, key_id, vault_id, mode, memory)?;
        if clear_folders {
            tx.execute("DELETE FROM main.agent_scope_folders WHERE key_id = ?1 AND vault_id = ?2", [key_id, vault_id])?;
            self.prune_own_registry(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// What a key reaches in the open vault right now. A chosen folder counts
    /// only while the folder at its path is the one that was chosen: after a
    /// delete, a replacement, or a rename or move the app was not told of, it
    /// is gone. Never an error: whatever cannot be read reaches nothing.
    ///
    /// `protected` lists the protected folders known right now, as (current
    /// path under clips, id). A folder that was chosen as one of them counts
    /// exactly while its id is listed, under the path it has there.
    pub fn live_scope(&self, key_id: &str, clips_dir: &Path, protected: &[(String, String)]) -> LiveScope {
        self.read_live_scope(key_id, clips_dir, protected).unwrap_or_else(|_| LiveScope::nothing())
    }

    fn read_live_scope(&self, key_id: &str, clips_dir: &Path, protected: &[(String, String)]) -> Result<LiveScope> {
        let conn = self.conn()?;
        let Some((mode, memory, explicit)) = Self::stored(&conn, key_id, self.vault.as_deref())? else {
            return Ok(LiveScope::nothing());
        };
        let mut live = LiveScope { scope: KeyScope { mode, memory, folders: Vec::new() }, gone: 0 };
        let Some(vault) = self.vault.as_deref().filter(|_| explicit && self.scoped) else { return Ok(live) };
        let mut query = conn.prepare(
            "SELECT s.as_protected, f.path, f.volume, f.file_id, f.created, f.protected_id, f.id
             FROM main.agent_scope_folders s LEFT JOIN local.agent_folders f ON f.id = s.folder_id
             WHERE s.key_id = ?1 AND s.vault_id = ?2 ORDER BY f.path, s.folder_id")?;
        let rows = query.query_map([key_id, vault], |row| {
            let as_protected = match row.get::<_, i64>(0) {
                Ok(0) => Some(false),
                Ok(1) => Some(true),
                _ => None,
            };
            Ok((as_protected, row.get::<_, String>(1).ok(), stored_identity(row, 2),
                row.get::<_, Option<String>>(5), row.get::<_, String>(6).ok()))
        })?;
        let mut moved = Vec::new();
        for row in rows {
            match row? {
                // Chosen as a protected folder: its id decides, wherever the folder is now.
                (Some(as_protected), Some(path), _, Ok(Some(protected_id)), Some(id)) => match protected_now(protected, &protected_id) {
                    Some(now) => {
                        if now != path {
                            moved.push((id, now.to_owned()));
                        }
                        live.scope.folders.push(ChosenFolder { path: now.to_owned(), as_protected });
                    }
                    None => live.gone += 1,
                },
                (Some(as_protected), Some(path), Some(identity), Ok(None), _) if still_there(clips_dir, &path, identity) => {
                    live.scope.folders.push(ChosenFolder { path, as_protected });
                }
                _ => live.gone += 1,
            }
        }
        live.scope.folders.sort_by(|a, b| a.path.cmp(&b.path));
        // Remember where the protected folders are now. Nothing depends on it, so a failure is let go.
        for (id, path) in moved {
            let _ = conn.execute("UPDATE local.agent_folders SET path = ?2 WHERE id = ?1", [&id, &path]);
        }
        Ok(live)
    }

    /// What is stored for a key in any vault, without folder names: for
    /// Settings on vaults that are not open. `None` when the key reaches
    /// nothing there (no row, or a damaged one).
    pub fn stored_scope(&self, key_id: &str, vault_id: &str) -> Result<Option<StoredScope>> {
        let conn = self.conn()?;
        let Some((mode, memory, _)) = Self::stored(&conn, key_id, Some(vault_id))? else { return Ok(None) };
        let chosen: i64 = conn.query_row(
            "SELECT count(*) FROM main.agent_scope_folders WHERE key_id = ?1 AND vault_id = ?2", [key_id, vault_id], |row| row.get(0))?;
        Ok(Some(StoredScope { mode, memory, chosen: chosen as usize }))
    }

    /// The app renamed or moved a folder of the open vault. Chosen folders at
    /// `from` or inside it are now at `to`, and stay chosen. Call it after
    /// the folder was moved on disk. Returns how many registered folders moved.
    /// An error when a path is not canonical or the store is not scoped.
    pub fn folders_relocated(&self, from: &str, to: &str) -> Result<usize> {
        self.open_vault()?;
        let from = agent_scope::segment_keys(from).filter(|keys| !keys.is_empty());
        let to = agent_scope::canonical_segments(to).filter(|segments| !segments.is_empty());
        let (Some(from), Some(to)) = (from, to) else { return Err(invalid("Not a folder path.")) };
        let conn = self.conn()?;
        let tx = conn.unchecked_transaction()?;
        let mut moved = 0;
        for row in registry(&tx)? {
            let Some(segments) = agent_scope::canonical_segments(&row.path) else { continue };
            let Some(keys) = agent_scope::segment_keys(&row.path) else { continue };
            if keys.len() < from.len() || keys[..from.len()] != from[..] {
                continue;
            }
            let path = to.iter().chain(&segments[from.len()..]).copied().collect::<Vec<_>>().join("/");
            moved += tx.execute("UPDATE local.agent_folders SET path = ?2 WHERE id = ?1", [&row.id, &path])?;
        }
        tx.commit()?;
        Ok(moved)
    }

    /// The app deleted a folder of the open vault. It and the folders inside
    /// it leave the registry and every key's chosen folders for this vault.
    /// Returns how many registered folders were removed. An error when the
    /// path is not canonical or the store is not scoped.
    pub fn folders_removed(&self, path: &str) -> Result<usize> {
        let vault = self.open_vault()?;
        let Some(removed) = agent_scope::segment_keys(path).filter(|keys| !keys.is_empty()) else {
            return Err(invalid("Not a folder path."));
        };
        let conn = self.conn()?;
        let tx = conn.unchecked_transaction()?;
        let mut count = 0;
        for row in registry(&tx)? {
            let Some(keys) = agent_scope::segment_keys(&row.path) else { continue };
            if keys.len() < removed.len() || keys[..removed.len()] != removed[..] {
                continue;
            }
            tx.execute("DELETE FROM main.agent_scope_folders WHERE vault_id = ?1 AND folder_id = ?2", [vault, row.id.as_str()])?;
            count += tx.execute("DELETE FROM local.agent_folders WHERE id = ?1", [&row.id])?;
        }
        tx.commit()?;
        Ok(count)
    }

    /// Forget what a key reaches: in one vault, or with `None` in every
    /// vault. For a key that was deleted or a vault that was dropped from a
    /// key. `revoke_key` and `set_policy` already do this themselves.
    pub fn drop_scope(&self, key_id: &str, vault_id: Option<&str>) -> Result<()> {
        let conn = self.conn()?;
        let tx = conn.unchecked_transaction()?;
        for table in ["agent_scope", "agent_scope_folders"] {
            tx.execute(
                &format!("DELETE FROM main.{table} WHERE key_id = ?1 AND (?2 IS NULL OR vault_id = ?2)"),
                params![key_id, vault_id],
            )?;
        }
        self.prune_own_registry(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Forget what every key reaches in a vault that no longer exists.
    pub fn drop_vault_scopes(&self, vault_id: &str) -> Result<()> {
        let conn = self.conn()?;
        let tx = conn.unchecked_transaction()?;
        tx.execute("DELETE FROM main.agent_scope WHERE vault_id = ?1", [vault_id])?;
        tx.execute("DELETE FROM main.agent_scope_folders WHERE vault_id = ?1", [vault_id])?;
        self.prune_own_registry(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Delete scope rows whose key no longer exists. Returns how many rows went.
    pub fn prune_scopes(&self) -> Result<usize> {
        let conn = self.conn()?;
        let tx = conn.unchecked_transaction()?;
        let mut count = 0;
        for table in ["agent_scope", "agent_scope_folders"] {
            count += tx.execute(&format!("DELETE FROM main.{table} WHERE key_id NOT IN (SELECT id FROM main.agent_keys)"), [])?;
        }
        self.prune_own_registry(&tx)?;
        tx.commit()?;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, AgentAccessStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = AgentAccessStore::open(&dir.path().join("a.db")).unwrap();
        (dir, store)
    }

    #[test]
    fn access_is_off_until_it_is_turned_on() {
        let (dir, store) = store();
        assert_eq!(store.settings().unwrap(), AgentSettings { enabled: false, port: DEFAULT_PORT });
        store.save_settings(AgentSettings { enabled: true, port: 50_000 }).unwrap();
        let again = AgentAccessStore::open(&dir.path().join("a.db")).unwrap();
        assert_eq!(again.settings().unwrap(), AgentSettings { enabled: true, port: 50_000 });
        assert!(store.save_settings(AgentSettings { enabled: true, port: 80 }).is_err());
    }

    #[test]
    fn a_key_works_until_it_is_revoked_and_is_never_stored() {
        let (dir, store) = store();
        let (key, secret) = store.create_key(" Editor ", AccessLevel::Read).unwrap();
        assert_eq!((key.name.as_str(), secret.len()), ("Editor", KEY_PREFIX.len() + 64));
        let grant = store.verify(&secret).unwrap().unwrap();
        assert_eq!((grant.key_id.as_str(), grant.access), (key.id.as_str(), AccessLevel::Read));
        assert!(store.keys().unwrap()[0].last_used_at.is_some());

        let mut wrong = secret.clone();
        wrong.replace_range(secret.len() - 1.., if secret.ends_with('0') { "1" } else { "0" });
        for bad in ["", KEY_PREFIX, &wrong, &secret.to_uppercase(), &format!("{secret} ")] {
            assert!(store.verify(bad).unwrap().is_none());
        }

        for file in std::fs::read_dir(dir.path()).unwrap().flatten() {
            let bytes = std::fs::read(file.path()).unwrap();
            let random = &secret.as_bytes()[KEY_PREFIX.len()..];
            assert!(!bytes.windows(random.len()).any(|part| part == random), "the key is on disk");
        }
        assert!(!serde_json::to_string(&store.keys().unwrap()).unwrap().contains(&secret));

        store.save_settings(AgentSettings { enabled: true, port: DEFAULT_PORT }).unwrap();
        assert!(store.still_allowed(&grant).unwrap());
        assert!(!store.still_allowed(&Grant { access: AccessLevel::Change, ..grant.clone() }).unwrap());
        assert!(store.revoke_key(&key.id).unwrap() && !store.revoke_key(&key.id).unwrap());
        assert!(store.verify(&secret).unwrap().is_none());
        assert!(!store.still_allowed(&grant).unwrap());
    }

    #[test]
    fn keys_differ_and_names_are_checked() {
        let (_dir, store) = store();
        let (_, first) = store.create_key("A", AccessLevel::Change).unwrap();
        let (_, second) = store.create_key("A", AccessLevel::Change).unwrap();
        assert_ne!(first, second);
        for bad in ["", "  ", "a\nb", &"x".repeat(61)] {
            assert!(store.create_key(bad, AccessLevel::Read).is_err());
        }
    }
}


#[cfg(test)]
#[test]
fn bridge_regression_shared_server_keeps_key_grants_local() {
    let dir=tempfile::tempdir().unwrap();
    let app=dir.path().join("app.db");
    let a=dir.path().join("one/vault.db");
    let b=dir.path().join("two/vault.db");
    std::fs::create_dir(a.parent().unwrap()).unwrap();
    std::fs::create_dir(b.parent().unwrap()).unwrap();
    let legacy=AgentAccessStore::open(&a).unwrap();
    legacy.save_settings(AgentSettings{enabled:true, port:43118}).unwrap();
    let (key,secret)=legacy.create_key("test",AccessLevel::Read).unwrap();
    drop(legacy);
    let one=AgentAccessStore::open_scoped(&app,&a).unwrap();
    let two=AgentAccessStore::open_scoped(&app,&b).unwrap();
    let (acts, vaults) = two.policy(&key.id).unwrap().unwrap();
    assert_eq!(vaults, r#"["one"]"#);
    assert_eq!(acts, r#"["read_clips","search"]"#);
    two.set_policy(&key.id, AccessLevel::Read, r#"["search"]"#, &vaults).unwrap();
    assert_eq!(two.settings().unwrap().port,43118);
    assert!(one.verify(&secret).unwrap().is_some());
    assert!(two.verify(&secret).unwrap().is_none());
    assert!(!two.revoke_key(&key.id).unwrap());
    let (second,token)=two.create_key("other",AccessLevel::Read).unwrap();
    assert!(one.verify(&token).unwrap().is_none());
    assert!(two.revoke_key(&second.id).unwrap());
    assert!(one.revoke_key(&key.id).unwrap());
    drop(one);
    assert!(AgentAccessStore::open_scoped(&app,&a).unwrap().verify(&secret).unwrap().is_none());
}

#[cfg(test)]
mod scope_tests {
    use super::*;
    use crate::agent_scope::Reach;
    use crate::folder_keys::FolderState;
    use std::fs;

    const ACTS: &str = r#"["read_clips","search"]"#;

    /// A made-up profile with an app database, and one vault with its
    /// database, its clips folder and a store that is open for it.
    struct Bench {
        dir: tempfile::TempDir,
        clips: PathBuf,
        store: AgentAccessStore,
    }

    impl Bench {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let clips = dir.path().join("vault-a/clips");
            fs::create_dir_all(&clips).unwrap();
            let store = open_vault(dir.path(), "a");
            Self { dir, clips, store }
        }

        fn app(&self) -> PathBuf {
            self.dir.path().join("app.db")
        }

        /// A key with a policy for the vaults "a" and "b", and no scope yet.
        fn key(&self) -> String {
            let (key, _) = self.store.create_key("test", AccessLevel::Read).unwrap();
            self.store.set_policy(&key.id, AccessLevel::Read, ACTS, r#"["a","b"]"#).unwrap();
            key.id
        }

        fn folder(&self, path: &str) {
            fs::create_dir_all(self.clips.join(path)).unwrap();
        }

        fn choose(&self, key: &str, folders: &[&str]) {
            let folders: Vec<_> = folders.iter().map(|path| chosen(path)).collect();
            self.store.set_scope(key, FolderMode::Only, MemoryChoice::No, &self.clips, &folders, &[]).unwrap();
        }

        fn live(&self, key: &str) -> LiveScope {
            self.store.live_scope(key, &self.clips, &[])
        }

        /// The paths of the folders that still count, and how many are gone.
        fn alive(&self, key: &str) -> (Vec<String>, usize) {
            let live = self.live(key);
            (live.scope.folders.into_iter().map(|folder| folder.path).collect(), live.gone)
        }

        fn reaches(&self, key: &str, folder: &str) -> bool {
            Reach::new(self.live(key).scope, |_| FolderState::Normal).reaches(folder)
        }

        fn sql(&self, sql: &str) {
            self.store.conn().unwrap().execute_batch(sql).unwrap();
        }
    }

    fn open_vault(profile: &Path, vault: &str) -> AgentAccessStore {
        let db = profile.join("vaults").join(vault).join("vault.db");
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        AgentAccessStore::open_scoped(&profile.join("app.db"), &db).unwrap()
    }

    fn chosen(path: &str) -> ChosenFolder {
        ChosenFolder { path: path.into(), as_protected: false }
    }

    fn paths(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn agent_scope_store_keeps_what_was_set() {
        let bench = Bench::new();
        let key = bench.key();
        bench.folder("Work/Deep");
        bench.folder("Read");
        let folders = [chosen("Read"), ChosenFolder { path: "Work/Deep".into(), as_protected: true }];
        bench.store.set_scope(&key, FolderMode::Only, MemoryChoice::YesAlsoProtected, &bench.clips, &folders, &[]).unwrap();
        let live = bench.live(&key);
        assert_eq!(live, LiveScope {
            scope: KeyScope { mode: FolderMode::Only, memory: MemoryChoice::YesAlsoProtected, folders: folders.to_vec() },
            gone: 0,
        });
        assert_eq!(bench.store.stored_scope(&key, "a").unwrap(),
            Some(StoredScope { mode: FolderMode::Only, memory: MemoryChoice::YesAlsoProtected, chosen: 2 }));
        assert!(bench.reaches(&key, "Work/Deep/x") && bench.reaches(&key, "Read") && bench.reaches(&key, "Memory"));
        assert!(!bench.reaches(&key, "Work") && !bench.reaches(&key, ""));

        // It is still there for the next store, and a new list replaces the old one.
        let again = open_vault(bench.dir.path(), "a");
        assert_eq!(again.live_scope(&key, &bench.clips, &[]), live);
        bench.choose(&key, &["Read"]);
        assert_eq!(bench.alive(&key), (paths(&["Read"]), 0));
        assert_eq!(again.stored_scope(&key, "a").unwrap().unwrap().chosen, 1);
        assert_eq!(bench.store.vault_id(), Some("a"));
    }

    #[test]
    fn agent_scope_store_refuses_folders_that_cannot_be_chosen() {
        let bench = Bench::new();
        let key = bench.key();
        bench.folder("Work");
        bench.folder("Memory/Notes");
        fs::write(bench.clips.join("file"), b"x").unwrap();
        bench.choose(&key, &["Work"]);
        for bad in ["", "Missing", "Work/Missing", "file", "Memory", "Memory/Notes", "Work/", "Work/..", "Work.", "Work ", "Work\\x", "../clips/Work"] {
            let folders = [chosen("Work"), chosen(bad)];
            assert!(bench.store.set_scope(&key, FolderMode::All, MemoryChoice::Yes, &bench.clips, &folders, &[]).is_err(), "{bad:?}");
        }
        // A refused request changed nothing.
        assert_eq!(bench.live(&key).scope, KeyScope { mode: FolderMode::Only, memory: MemoryChoice::No, folders: vec![chosen("Work")] });
        assert!(bench.store.set_scope("no such key", FolderMode::All, MemoryChoice::Yes, &bench.clips, &[], &[]).is_err());
        assert!(bench.store.set_scope_mode("no such key", "a", FolderMode::All, MemoryChoice::Yes, false).is_err());
        // A store without a vault has no folders to choose from.
        let unscoped = AgentAccessStore::open(&bench.app()).unwrap();
        assert!(unscoped.set_scope(&key, FolderMode::All, MemoryChoice::Yes, &bench.clips, &[], &[]).is_err());
        assert!(unscoped.folders_relocated("Work", "Job").is_err() && unscoped.folders_removed("Work").is_err());
    }

    #[test]
    fn agent_scope_store_a_rename_in_the_app_carries_the_choice() {
        let bench = Bench::new();
        let key = bench.key();
        bench.folder("Work");
        bench.choose(&key, &["Work"]);
        fs::rename(bench.clips.join("Work"), bench.clips.join("Job")).unwrap();
        assert_eq!(bench.store.folders_relocated("Work", "Job").unwrap(), 1);
        assert_eq!(bench.alive(&key), (paths(&["Job"]), 0));
        assert!(bench.reaches(&key, "Job/x") && !bench.reaches(&key, "Work"));
    }

    #[test]
    fn agent_scope_store_a_move_in_the_app_under_another_parent_carries_the_choice() {
        let bench = Bench::new();
        let key = bench.key();
        bench.folder("Work");
        bench.folder("Archive/2026");
        bench.choose(&key, &["Work"]);
        fs::rename(bench.clips.join("Work"), bench.clips.join("Archive/2026/Work")).unwrap();
        assert_eq!(bench.store.folders_relocated("Work", "Archive/2026/Work").unwrap(), 1);
        assert_eq!(bench.alive(&key), (paths(&["Archive/2026/Work"]), 0));
        assert!(bench.reaches(&key, "Archive/2026/Work/x") && !bench.reaches(&key, "Archive/2026") && !bench.reaches(&key, "Work"));
    }

    #[test]
    fn agent_scope_store_a_child_of_a_renamed_parent_stays_chosen() {
        let bench = Bench::new();
        let key = bench.key();
        bench.folder("Work/Deep/er");
        bench.folder("Workshop");
        bench.choose(&key, &["Work/Deep", "Work/Deep/er", "Workshop"]);
        fs::rename(bench.clips.join("Work"), bench.clips.join("Job")).unwrap();
        // Told with another case, as the file system would take it too.
        let from = if cfg!(windows) { "WORK" } else { "Work" };
        assert_eq!(bench.store.folders_relocated(from, "Job").unwrap(), 2);
        assert_eq!(bench.alive(&key), (paths(&["Job/Deep", "Job/Deep/er", "Workshop"]), 0));

        // Renamed outside the app, the child of the renamed parent is gone as well.
        fs::rename(bench.clips.join("Job"), bench.clips.join("Elsewhere")).unwrap();
        assert_eq!(bench.alive(&key), (paths(&["Workshop"]), 2));
        assert!(bench.store.folders_relocated("Job/..", "x").is_err());
        assert!(bench.store.folders_relocated("Job", "").is_err());
    }

    #[test]
    fn agent_scope_store_a_folder_made_again_under_the_same_name_is_not_the_chosen_one() {
        let bench = Bench::new();
        let key = bench.key();
        bench.folder("Work");
        bench.choose(&key, &["Work"]);
        fs::remove_dir(bench.clips.join("Work")).unwrap();
        assert_eq!(bench.alive(&key), (vec![], 1));
        bench.folder("Work");
        assert_eq!(bench.alive(&key), (vec![], 1));
        assert!(!bench.reaches(&key, "Work") && !bench.reaches(&key, "Work/x") && !bench.reaches(&key, ""));
        assert_eq!(bench.store.stored_scope(&key, "a").unwrap().unwrap().chosen, 1);

        // Another key that chooses the new folder gets it. The first key still does not.
        let other = bench.key();
        bench.choose(&other, &["Work"]);
        assert_eq!(bench.alive(&other), (paths(&["Work"]), 0));
        assert_eq!(bench.alive(&key), (vec![], 1));
    }

    #[test]
    fn agent_scope_store_a_rename_outside_the_app_drops_the_choice() {
        let bench = Bench::new();
        let key = bench.key();
        bench.folder("Work");
        bench.folder("Read");
        bench.choose(&key, &["Work", "Read"]);
        fs::rename(bench.clips.join("Work"), bench.clips.join("Job")).unwrap();
        assert_eq!(bench.alive(&key), (paths(&["Read"]), 1));
        assert!(!bench.reaches(&key, "Job") && !bench.reaches(&key, "Work") && bench.reaches(&key, "Read"));
        // Put back where it was, it is the chosen folder again.
        fs::rename(bench.clips.join("Job"), bench.clips.join("Work")).unwrap();
        assert_eq!(bench.alive(&key), (paths(&["Read", "Work"]), 0));
    }

    #[test]
    fn agent_scope_store_two_folders_swapped_outside_the_app_are_both_gone() {
        let bench = Bench::new();
        let (one, both) = (bench.key(), bench.key());
        bench.folder("Open");
        bench.folder("Private");
        bench.choose(&one, &["Open"]);
        bench.choose(&both, &["Open", "Private"]);
        fs::rename(bench.clips.join("Open"), bench.clips.join("swap")).unwrap();
        fs::rename(bench.clips.join("Private"), bench.clips.join("Open")).unwrap();
        fs::rename(bench.clips.join("swap"), bench.clips.join("Private")).unwrap();
        assert_eq!(bench.alive(&one), (vec![], 1));
        assert_eq!(bench.alive(&both), (vec![], 2));
        assert!(!bench.reaches(&one, "Open") && !bench.reaches(&one, "Private"));
    }

    #[test]
    fn agent_scope_store_a_link_is_never_a_chosen_folder() {
        let bench = Bench::new();
        let key = bench.key();
        bench.folder("Work/Inner");
        bench.folder("Other/Inner");
        let outside = bench.dir.path().join("outside/Inner");
        fs::create_dir_all(&outside).unwrap();
        if !agent_scope::test_link(&bench.clips.join("Link"), outside.parent().unwrap()) {
            eprintln!("no link could be made here: the link checks did not run");
            return;
        }
        // Not the link, and nothing that is reached through it.
        for bad in ["Link", "Link/Inner"] {
            assert!(bench.store.set_scope(&key, FolderMode::Only, MemoryChoice::No, &bench.clips, &[chosen(bad)], &[]).is_err(), "{bad}");
        }
        // A link that takes the place of a chosen folder, or of its parent, does not inherit the choice.
        bench.choose(&key, &["Work", "Work/Inner"]);
        fs::rename(bench.clips.join("Work"), bench.clips.join("Moved")).unwrap();
        assert!(agent_scope::test_link(&bench.clips.join("Work"), &bench.clips.join("Moved")));
        assert_eq!(bench.alive(&key), (vec![], 2));
        assert!(!bench.reaches(&key, "Work") && !bench.reaches(&key, "Work/Inner"));
    }

    #[test]
    fn agent_scope_store_names_that_differ_only_in_case_are_one_folder() {
        if !cfg!(windows) {
            return;
        }
        let bench = Bench::new();
        let (first, second) = (bench.key(), bench.key());
        bench.folder("Work");
        bench.choose(&first, &["work"]);
        bench.choose(&second, &["WORK", "Work"]);
        // Both hold the same folder, under the name it has on disk.
        assert_eq!(bench.alive(&first), (paths(&["Work"]), 0));
        assert_eq!(bench.alive(&second), (paths(&["Work"]), 0));
        let ids: i64 = bench.store.conn().unwrap()
            .query_row("SELECT count(DISTINCT folder_id) FROM main.agent_scope_folders", [], |row| row.get(0)).unwrap();
        assert_eq!(ids, 1);
        assert!(bench.reaches(&first, "work/x") && bench.reaches(&first, "WORK"));
    }

    #[test]
    fn agent_scope_store_composed_and_decomposed_names_are_two_folders() {
        let bench = Bench::new();
        let key = bench.key();
        let composed = "Caf\u{e9}";
        let decomposed = "Cafe\u{301}";
        bench.folder(composed);
        if fs::create_dir(bench.clips.join(decomposed)).is_err() {
            return; // A file system that treats them as one name.
        }
        bench.choose(&key, &[composed]);
        assert_eq!(bench.alive(&key), (paths(&[composed]), 0));
        assert!(bench.reaches(&key, composed) && !bench.reaches(&key, decomposed));
        // Telling the store about the other folder does not touch this one.
        assert_eq!(bench.store.folders_removed(decomposed).unwrap(), 0);
        assert_eq!(bench.store.folders_relocated(decomposed, "Tea").unwrap(), 0);
        assert_eq!(bench.alive(&key), (paths(&[composed]), 0));
    }

    #[test]
    fn agent_scope_store_work_is_not_workshop() {
        let bench = Bench::new();
        let key = bench.key();
        bench.folder("Work");
        bench.folder("Workshop");
        bench.choose(&key, &["Work", "Workshop"]);
        fs::remove_dir(bench.clips.join("Work")).unwrap();
        assert_eq!(bench.store.folders_removed("Work").unwrap(), 1);
        assert_eq!(bench.alive(&key), (paths(&["Workshop"]), 0));
        assert!(bench.reaches(&key, "Workshop") && !bench.reaches(&key, "Work"));
        fs::rename(bench.clips.join("Workshop"), bench.clips.join("Atelier")).unwrap();
        assert_eq!(bench.store.folders_relocated("Work", "Job").unwrap(), 0);
        assert_eq!(bench.store.folders_relocated("Workshop", "Atelier").unwrap(), 1);
        assert_eq!(bench.alive(&key), (paths(&["Atelier"]), 0));
    }

    #[test]
    fn agent_scope_store_a_folder_deleted_in_the_app_leaves_every_key() {
        let bench = Bench::new();
        let (first, second) = (bench.key(), bench.key());
        bench.folder("Work/Deep");
        bench.folder("Read");
        bench.choose(&first, &["Work", "Read"]);
        bench.choose(&second, &["Work/Deep"]);
        fs::remove_dir_all(bench.clips.join("Work")).unwrap();
        assert_eq!(bench.store.folders_removed("Work").unwrap(), 2);
        assert_eq!(bench.alive(&first), (paths(&["Read"]), 0));
        assert_eq!(bench.alive(&second), (vec![], 0));
        assert_eq!(bench.store.stored_scope(&second, "a").unwrap().unwrap().chosen, 0);
        // A key with no folders left reaches nothing, not everything.
        for folder in ["", "Work", "Work/Deep", "Read", "Memory"] {
            assert!(!bench.reaches(&second, folder), "{folder:?}");
        }
        assert!(bench.store.folders_removed("").is_err() && bench.store.folders_removed("Work/").is_err());
    }

    #[test]
    fn agent_scope_store_existing_keys_become_all_when_the_tables_are_made() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("app.db");
        // A database from before scopes: keys and policies, no scope tables.
        let old = AgentAccessStore::connect(&app).unwrap();
        old.execute_batch(r#"
            INSERT INTO agent_keys VALUES('k1','one','read',x'01','aaaa',1,NULL);
            INSERT INTO agent_keys VALUES('k2','two','change',x'02','bbbb',1,NULL);
            INSERT INTO agent_keys VALUES('k3','three','read',x'03','cccc',1,NULL);
            INSERT INTO agent_keys VALUES('k4','four','read',x'04','dddd',1,NULL);
            INSERT INTO agent_policy VALUES('k1','["search"]','["a","b"]');
            INSERT INTO agent_policy VALUES('k2','["search"]','[]');
            INSERT INTO agent_policy VALUES('k3','["search"]','not json');
        "#).unwrap();
        drop(old);

        let store = AgentAccessStore::open(&app).unwrap();
        let all = Some(StoredScope { mode: FolderMode::All, memory: MemoryChoice::Yes, chosen: 0 });
        assert_eq!(store.stored_scope("k1", "a").unwrap(), all);
        assert_eq!(store.stored_scope("k1", "b").unwrap(), all);
        assert_eq!(store.stored_scope("k1", "c").unwrap(), None);
        assert_eq!(store.stored_scope("k2", "a").unwrap(), None);
        assert_eq!(store.stored_scope("k3", "a").unwrap(), None);
        // No policy row at all: a key from before policies, all folders with Memory.
        assert_eq!(store.stored_scope("k4", "a").unwrap(), all);
        assert_eq!(store.live_scope("k4", dir.path(), &[]), LiveScope { scope: KeyScope::everything(), gone: 0 });
        assert_eq!(store.stored_scope("nobody", "a").unwrap(), None);
        assert_eq!(store.live_scope("nobody", dir.path(), &[]), LiveScope::nothing());

        // It happens once. A vault that is added later starts with nothing.
        store.set_policy("k2", AccessLevel::Change, r#"["search"]"#, r#"["a"]"#).unwrap();
        store.set_policy("k4", AccessLevel::Read, r#"["search"]"#, r#"["a"]"#).unwrap();
        drop(store);
        let store = AgentAccessStore::open(&app).unwrap();
        assert_eq!(store.stored_scope("k1", "a").unwrap(), all);
        assert_eq!(store.stored_scope("k2", "a").unwrap(), None);
        assert_eq!(store.stored_scope("k4", "a").unwrap(), None);
        assert_eq!(store.live_scope("k4", dir.path(), &[]), LiveScope::nothing());
    }

    #[test]
    fn agent_scope_store_a_key_from_the_vault_database_becomes_all() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("app.db");
        let (one, two) = (dir.path().join("one/vault.db"), dir.path().join("two/vault.db"));
        fs::create_dir(one.parent().unwrap()).unwrap();
        fs::create_dir(two.parent().unwrap()).unwrap();
        let legacy = AgentAccessStore::open(&one).unwrap();
        let (key, _) = legacy.create_key("old", AccessLevel::Change).unwrap();
        drop(legacy);

        let first = AgentAccessStore::open_scoped(&app, &one).unwrap();
        let second = AgentAccessStore::open_scoped(&app, &two).unwrap();
        assert!(first.policy(&key.id).unwrap().is_some());
        assert_eq!(first.live_scope(&key.id, dir.path(), &[]), LiveScope { scope: KeyScope::everything(), gone: 0 });
        assert_eq!(first.stored_scope(&key.id, "one").unwrap(),
            Some(StoredScope { mode: FolderMode::All, memory: MemoryChoice::Yes, chosen: 0 }));
        // Only in the vault it came from.
        assert_eq!(second.stored_scope(&key.id, "two").unwrap(), None);
        assert_eq!(second.live_scope(&key.id, dir.path(), &[]), LiveScope::nothing());

        // A key made now has no policy yet and is "all" until it gets one. Then it has nothing.
        let (fresh, _) = second.create_key("new", AccessLevel::Read).unwrap();
        assert_eq!(second.live_scope(&fresh.id, dir.path(), &[]).scope, KeyScope::everything());
        second.set_policy(&fresh.id, AccessLevel::Read, ACTS, r#"["two"]"#).unwrap();
        assert_eq!(second.live_scope(&fresh.id, dir.path(), &[]), LiveScope::nothing());
        drop(second);
        let second = AgentAccessStore::open_scoped(&app, &two).unwrap();
        assert_eq!(second.live_scope(&fresh.id, dir.path(), &[]), LiveScope::nothing());
    }

    #[test]
    fn agent_scope_store_a_damaged_row_reaches_nothing() {
        let bench = Bench::new();
        let key = bench.key();
        bench.folder("Work");
        bench.folder("Read");
        let set = || {
            let folders = [chosen("Work"), chosen("Read")];
            bench.store.set_scope(&key, FolderMode::All, MemoryChoice::Yes, &bench.clips, &folders, &[]).unwrap();
        };
        set();
        assert!(bench.reaches(&key, "") && bench.reaches(&key, "Anything") && bench.reaches(&key, "Memory"));

        for damage in [
            "UPDATE agent_scope SET mode='ALL'",
            "UPDATE agent_scope SET mode=''",
            "UPDATE agent_scope SET mode='everything'",
            "UPDATE agent_scope SET mode=x'616c6c'",
            "UPDATE agent_scope SET mode=1",
            "UPDATE agent_scope SET memory=7",
            "UPDATE agent_scope SET memory=-1",
            "UPDATE agent_scope SET memory='yes'",
            "UPDATE agent_scope SET memory=1.5",
            "DELETE FROM agent_scope",
            "DROP TABLE agent_scope_folders",
            "DROP TABLE local.agent_folders",
        ] {
            bench.sql(damage);
            assert_eq!(bench.live(&key), LiveScope::nothing(), "{damage}");
            for folder in ["", "Work", "Read", "Memory"] {
                assert!(!bench.reaches(&key, folder), "{damage}: {folder:?}");
            }
            if !damage.starts_with("DROP") {
                assert_eq!(bench.store.stored_scope(&key, "a").unwrap(), None, "{damage}");
                set();
            }
        }
    }

    #[test]
    fn agent_scope_store_a_damaged_folder_row_is_a_gone_folder() {
        let bench = Bench::new();
        let key = bench.key();
        bench.folder("Work");
        bench.folder("Read");
        for damage in [
            "UPDATE local.agent_folders SET file_id=x'00' WHERE path='Work'",
            "UPDATE local.agent_folders SET file_id='text' WHERE path='Work'",
            "UPDATE local.agent_folders SET volume=volume+1 WHERE path='Work'",
            "UPDATE local.agent_folders SET created=created+1 WHERE path='Work'",
            "UPDATE local.agent_folders SET volume='x' WHERE path='Work'",
            "UPDATE local.agent_folders SET path='Work/..' WHERE path='Work'",
            "UPDATE local.agent_folders SET path='../clips/Work' WHERE path='Work'",
            "UPDATE local.agent_folders SET path='Work/' WHERE path='Work'",
            "UPDATE local.agent_folders SET path='' WHERE path='Work'",
            "UPDATE local.agent_folders SET path='Read' WHERE path='Work'",
            "DELETE FROM local.agent_folders WHERE path='Work'",
            "UPDATE agent_scope_folders SET as_protected=2 WHERE folder_id=(SELECT id FROM local.agent_folders WHERE path='Work')",
            "UPDATE agent_scope_folders SET folder_id='Work' WHERE folder_id=(SELECT id FROM local.agent_folders WHERE path='Work')",
        ] {
            bench.choose(&key, &["Work", "Read"]);
            assert_eq!(bench.alive(&key), (paths(&["Read", "Work"]), 0));
            bench.sql(damage);
            assert_eq!(bench.alive(&key), (paths(&["Read"]), 1), "{damage}");
            assert!(!bench.reaches(&key, "Work") && bench.reaches(&key, "Read"), "{damage}");
            bench.sql("DELETE FROM agent_scope_folders; DELETE FROM local.agent_folders");
        }
    }

    #[test]
    fn agent_scope_store_a_scope_in_one_vault_does_not_apply_in_another() {
        let bench = Bench::new();
        let key = bench.key();
        let other_clips = bench.dir.path().join("vault-b/clips");
        fs::create_dir_all(other_clips.join("Work")).unwrap();
        bench.folder("Work");
        bench.choose(&key, &["Work"]);
        let other = open_vault(bench.dir.path(), "b");

        // The key is allowed in vault b, and has no folders there.
        assert_eq!(other.live_scope(&key, &other_clips, &[]), LiveScope::nothing());
        assert_eq!(other.stored_scope(&key, "b").unwrap(), None);
        assert_eq!(other.stored_scope(&key, "a").unwrap(),
            Some(StoredScope { mode: FolderMode::Only, memory: MemoryChoice::No, chosen: 1 }));

        // Not even when the wrong clips folder is handed to the right store, or the other way round.
        assert_eq!(other.live_scope(&key, &bench.clips, &[]), LiveScope::nothing());
        other.set_scope(&key, FolderMode::Only, MemoryChoice::Yes, &other_clips, &[], &[]).unwrap();
        assert_eq!(other.live_scope(&key, &other_clips, &[]).scope.folders, vec![]);
        assert_eq!(bench.store.live_scope(&key, &other_clips, &[]), LiveScope {
            scope: KeyScope { mode: FolderMode::Only, memory: MemoryChoice::No, folders: vec![] }, gone: 1 });
        assert_eq!(bench.alive(&key), (paths(&["Work"]), 0));

        // From the store of one vault only mode and memory of another can be set.
        bench.store.set_scope_mode(&key, "b", FolderMode::All, MemoryChoice::No, false).unwrap();
        assert_eq!(other.live_scope(&key, &other_clips, &[]).scope, KeyScope { mode: FolderMode::All, memory: MemoryChoice::No, folders: vec![] });
        other.set_scope_mode(&key, "a", FolderMode::Only, MemoryChoice::Yes, false).unwrap();
        assert_eq!(bench.live(&key).scope, KeyScope { mode: FolderMode::Only, memory: MemoryChoice::Yes, folders: vec![chosen("Work")] });
        other.set_scope_mode(&key, "a", FolderMode::Only, MemoryChoice::Yes, true).unwrap();
        assert_eq!(bench.alive(&key), (vec![], 0));
        assert_eq!(bench.store.stored_scope(&key, "a").unwrap().unwrap().chosen, 0);
    }

    #[test]
    fn agent_scope_store_scopes_go_with_the_key_and_with_the_vault() {
        let bench = Bench::new();
        let (first, second, third) = (bench.key(), bench.key(), bench.key());
        bench.folder("Work");
        let rows = |table: &str| -> i64 {
            bench.store.conn().unwrap().query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)).unwrap()
        };
        for key in [&first, &second, &third] {
            bench.choose(key, &["Work"]);
            bench.store.set_scope_mode(key, "b", FolderMode::All, MemoryChoice::Yes, false).unwrap();
        }
        assert_eq!((rows("agent_scope"), rows("agent_scope_folders"), rows("local.agent_folders")), (6, 3, 1));

        // A revoked key takes its rows along.
        assert!(bench.store.revoke_key(&first).unwrap());
        assert_eq!((rows("agent_scope"), rows("agent_scope_folders")), (4, 2));

        // A vault that is dropped from a key: through the policy, or said directly.
        bench.store.set_policy(&second, AccessLevel::Read, ACTS, r#"["b"]"#).unwrap();
        assert_eq!(bench.store.stored_scope(&second, "a").unwrap(), None);
        assert!(bench.store.stored_scope(&second, "b").unwrap().is_some());
        assert_eq!(bench.live(&second), LiveScope::nothing());
        bench.store.set_policy(&second, AccessLevel::Read, ACTS, r#"["a","b"]"#).unwrap();
        assert_eq!(bench.live(&second), LiveScope::nothing());
        bench.store.drop_scope(&third, Some("b")).unwrap();
        assert_eq!(bench.store.stored_scope(&third, "b").unwrap(), None);
        assert_eq!(bench.alive(&third), (paths(&["Work"]), 0));
        assert_eq!((rows("agent_scope"), rows("agent_scope_folders"), rows("local.agent_folders")), (2, 1, 1));

        // A key that is being removed has no vaults for a while. Its folders wait for the undo.
        bench.store.set_policy(&third, AccessLevel::Read, "[]", "[]").unwrap();
        bench.store.set_policy(&third, AccessLevel::Read, ACTS, r#"["a"]"#).unwrap();
        assert_eq!(bench.alive(&third), (paths(&["Work"]), 0));

        // A key that was deleted behind the store's back leaves orphans, and they can be swept.
        bench.sql(&format!("DELETE FROM agent_keys WHERE id='{third}'"));
        assert_eq!(bench.store.prune_scopes().unwrap(), 2);
        assert_eq!((rows("agent_scope"), rows("agent_scope_folders"), rows("local.agent_folders")), (1, 0, 0));
        bench.store.drop_vault_scopes("b").unwrap();
        assert_eq!(rows("agent_scope"), 0);
        bench.store.drop_scope(&second, None).unwrap();
    }

    #[test]
    fn agent_scope_store_writes_no_folder_name_to_the_app_database() {
        let bench = Bench::new();
        let key = bench.key();
        let name = "Zebrafinch Ledger 7731";
        bench.folder(&format!("{name}/Inner {name}"));
        bench.choose(&key, &[name, &format!("{name}/Inner {name}")]);
        fs::rename(bench.clips.join(name), bench.clips.join(format!("{name} moved"))).unwrap();
        bench.store.folders_relocated(name, &format!("{name} moved")).unwrap();
        assert_eq!(bench.alive(&key).0.len(), 2);
        let app = bench.app();
        let profile = bench.dir.path().to_path_buf();
        let Bench { dir: _dir, store, .. } = bench;
        drop(store);

        let wide: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let holds = |file: &Path| {
            let bytes = fs::read(file).unwrap();
            [name.as_bytes(), wide.as_slice()].iter().any(|needle| bytes.windows(needle.len()).any(|part| part == *needle))
        };
        let mut checked = 0;
        for file in fs::read_dir(&profile).unwrap().flatten().filter(|file| file.path().is_file()) {
            assert!(!holds(&file.path()), "the folder name is in {:?}", file.file_name());
            checked += 1;
        }
        assert!(checked >= 1 && app.is_file());
        // The same search does find it where it belongs: in the vault's own database.
        let vault = profile.join("vaults/a");
        assert!(fs::read_dir(&vault).unwrap().flatten().any(|file| holds(&file.path())));
    }

    fn listed(folders: &[(&str, &str)]) -> Vec<(String, String)> {
        folders.iter().map(|(path, id)| ((*path).to_owned(), (*id).to_owned())).collect()
    }

    fn chosen_protected(path: &str) -> ChosenFolder {
        ChosenFolder { path: path.into(), as_protected: true }
    }

    #[test]
    fn agent_scope_store_a_protected_folder_is_followed_by_its_id() {
        let bench = Bench::new();
        let key = bench.key();
        bench.folder("Private/Inner");
        bench.folder("Read");
        let alive = |list: &[(&str, &str)]| {
            let live = bench.store.live_scope(&key, &bench.clips, &listed(list));
            (live.scope.folders, live.gone)
        };
        let folders = [chosen_protected("Private"), chosen("Read")];
        bench.store.set_scope(&key, FolderMode::Only, MemoryChoice::No, &bench.clips, &folders, &listed(&[("Private", "p-1")])).unwrap();
        assert_eq!(alive(&[("Private", "p-1")]), (folders.to_vec(), 0));

        // Renamed outside the app, and then moved: it stays chosen, under the path it has now.
        fs::rename(bench.clips.join("Private"), bench.clips.join("Secret")).unwrap();
        assert_eq!(alive(&[("Secret", "p-1")]), (vec![chosen("Read"), chosen_protected("Secret")], 0));
        let path: String = bench.store.conn().unwrap()
            .query_row("SELECT path FROM local.agent_folders WHERE protected_id='p-1'", [], |row| row.get(0)).unwrap();
        assert_eq!(path, "Secret");
        fs::rename(bench.clips.join("Secret"), bench.clips.join("Read/Secret")).unwrap();
        assert_eq!(alive(&[("Other", "p-0"), ("Read/Secret", "p-1")]), (vec![chosen("Read"), chosen_protected("Read/Secret")], 0));

        // An id that is not listed any more is a folder that is gone.
        assert_eq!(alive(&[]), (vec![chosen("Read")], 1));
        assert_eq!(alive(&[("Read/Secret", "p-2")]), (vec![chosen("Read")], 1));
        // Another protected folder at the old path is not the chosen one.
        bench.folder("Private");
        assert_eq!(alive(&[("Private", "p-2")]), (vec![chosen("Read")], 1));
        // Neither is a plain folder there, whatever the registry remembers of the path.
        bench.sql("UPDATE local.agent_folders SET path='Private' WHERE protected_id='p-1'");
        assert_eq!(alive(&[]), (vec![chosen("Read")], 1));
        // A copied folder carries a copied id: with two of them none is the chosen one.
        assert_eq!(alive(&[("Private", "p-1"), ("Read/Secret", "p-1")]), (vec![chosen("Read")], 1));
        // Memory and odd spellings are never reached through the list of folders.
        for path in ["Memory", "Memory/Secret", "Read/..", "", "Read/"] {
            assert_eq!(alive(&[(path, "p-1")]), (vec![chosen("Read")], 1), "{path:?}");
        }
        assert_eq!(alive(&[("Read/Secret", "p-1")]).1, 0);
    }

    #[test]
    fn agent_scope_store_a_protected_id_counts_only_in_its_own_vault() {
        let bench = Bench::new();
        let (key, elsewhere) = (bench.key(), bench.key());
        bench.folder("Private");
        let list = listed(&[("Private", "p-1")]);
        bench.store.set_scope(&key, FolderMode::Only, MemoryChoice::No, &bench.clips, &[chosen_protected("Private")], &list).unwrap();

        // Vault b lists the same id. The key of vault a gets nothing from that, in either store.
        let other = open_vault(bench.dir.path(), "b");
        let other_clips = bench.dir.path().join("vault-b/clips");
        fs::create_dir_all(other_clips.join("Private")).unwrap();
        assert_eq!(other.live_scope(&key, &other_clips, &list), LiveScope::nothing());
        other.set_scope(&elsewhere, FolderMode::Only, MemoryChoice::No, &other_clips, &[chosen_protected("Private")], &list).unwrap();
        assert_eq!(other.live_scope(&elsewhere, &other_clips, &list).scope.folders, vec![chosen_protected("Private")]);
        assert_eq!(other.live_scope(&key, &other_clips, &list), LiveScope::nothing());
        assert_eq!(bench.store.live_scope(&elsewhere, &bench.clips, &list), LiveScope::nothing());

        // In vault a the id is gone: what vault b knows does not bring it back.
        let live = bench.store.live_scope(&key, &bench.clips, &[]);
        assert_eq!((live.scope.folders, live.gone), (vec![], 1));
        assert_eq!(bench.store.live_scope(&key, &bench.clips, &list).scope.folders, vec![chosen_protected("Private")]);
    }

    #[test]
    fn agent_scope_store_a_folder_protected_later_keeps_its_plain_choice() {
        let bench = Bench::new();
        let (key, second) = (bench.key(), bench.key());
        bench.folder("Work");
        bench.choose(&key, &["Work"]);
        let list = listed(&[("Work", "p-9")]);

        // Still the chosen folder, and still chosen as a normal one: the rules then refuse it.
        let live = bench.store.live_scope(&key, &bench.clips, &list);
        assert_eq!((live.scope.folders.clone(), live.gone), (vec![chosen("Work")], 0));
        assert!(!Reach::new(live.scope, |_| FolderState::Open).reaches("Work"));

        // Another key chooses it as protected. The first key's choice is not changed by that.
        bench.store.set_scope(&second, FolderMode::Only, MemoryChoice::No, &bench.clips, &[chosen_protected("Work")], &list).unwrap();
        assert_eq!(bench.store.live_scope(&key, &bench.clips, &list).scope.folders, vec![chosen("Work")]);
        let second_live = bench.store.live_scope(&second, &bench.clips, &list);
        assert_eq!(second_live.scope.folders, vec![chosen_protected("Work")]);
        assert!(Reach::new(second_live.scope, |_| FolderState::Open).reaches("Work/x"));

        // The plain choice goes by path and identity as before: a rename outside the app ends it.
        fs::rename(bench.clips.join("Work"), bench.clips.join("Job")).unwrap();
        let moved = listed(&[("Job", "p-9")]);
        let live = bench.store.live_scope(&key, &bench.clips, &moved);
        assert_eq!((live.scope.folders, live.gone), (vec![], 1));
        assert_eq!(bench.store.live_scope(&second, &bench.clips, &moved).scope.folders, vec![chosen_protected("Job")]);
    }

    #[test]
    fn agent_scope_store_an_older_registry_gets_the_column_for_protected_ids() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("vaults/a/vault.db");
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        rusqlite::Connection::open(&db).unwrap().execute_batch(
            "CREATE TABLE agent_folders(id TEXT PRIMARY KEY,path TEXT NOT NULL,
                volume INTEGER NOT NULL,file_id BLOB NOT NULL,created INTEGER NOT NULL)").unwrap();
        let clips = dir.path().join("vault-a/clips");
        fs::create_dir_all(clips.join("Work")).unwrap();
        for _ in 0..2 {
            let store = open_vault(dir.path(), "a");
            let (key, _) = store.create_key("test", AccessLevel::Read).unwrap();
            let list = listed(&[("Work", "p-1")]);
            store.set_scope(&key.id, FolderMode::Only, MemoryChoice::No, &clips, &[chosen_protected("Work")], &list).unwrap();
            assert_eq!(store.live_scope(&key.id, &clips, &list).scope.folders, vec![chosen_protected("Work")]);
        }
    }
}
