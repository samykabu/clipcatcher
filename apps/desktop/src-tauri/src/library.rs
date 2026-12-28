//! Commands behind the Today, Reader, Clips and Search screens: lists that
//! keep their order, folder actions, filing an article as a clip, settings,
//! subscription lists and the `picture` address the window loads images from.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clipperfeed_core::library::{Counts, Library, ReadFilter, Scope};
use clipperfeed_core::pictures::{picture_type, Picture, PictureStore, MAX_PICTURE_BYTES};
use clipperfeed_core::text::{self, Segment};
use clipperfeed_core::{Error, RemovedClip, VaultItem, VaultRevision, VaultService, CLIPS_DIR};
use serde::{Deserialize, Serialize};

use crate::services::{self, ClipError};
use crate::{AppState, AppStateHandle};

pub(crate) mod agent_reach;
pub(crate) mod agent_tools;
pub(crate) mod documents;
pub(crate) mod keep_pictures;

type Reply<T> = Result<T, ClipError>;

const NUMBER_KEYS: usize = 8;
const INDEX_AGE: Duration = Duration::from_secs(2);
const KEEP_DELETED: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// What the lists and search know about one clip.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct ClipRow {
    /// Where the text is, for reading the clip again.
    pub(crate) item: VaultItem,
    pub(crate) id: String,
    pub(crate) title: String,
    /// Path of the folder under `clips/`. `None` for notes elsewhere in the vault.
    pub(crate) folder: Option<String>,
    relative_path: String,
    pub(crate) saved_at: Option<String>,
    tags: Vec<String>,
    category: Option<String>,
    pub(crate) url: String,
    feed_source: Option<String>,
    author: Option<String>,
    published: Option<String>,
    minutes: u32,
    pub(crate) rtl: bool,
    picture: Option<String>,
    #[serde(skip)]
    text: String,
    links: BTreeSet<String>,
}

impl ClipRow {
    pub(crate) fn sealed(&self) -> bool {
        crate::sealed_folders::holds(&self.item.path)
    }

    fn terms(&self) -> String {
        [&self.title, &self.url, &self.text].into_iter().chain(&self.tags).chain(&self.author)
            .map(|v| text::folded(v)).collect::<Vec<_>>().join("\n")
    }
}

use clipperfeed_core::vault::path_key;

pub(crate) type Rows = Arc<Vec<Arc<ClipRow>>>;

#[derive(Default)]
struct Index {
    rows: Rows,
    scanned: Option<Instant>,
    captures: Vec<VaultItem>,
    memo: clipperfeed_core::ScanMemo,
    known: HashMap<String, (VaultRevision, Arc<ClipRow>)>,
}

/// Shared data of these commands.
pub struct LibraryState {
    pub(crate) store: Library,
    search_db: Mutex<rusqlite::Connection>,
    pictures: PictureStore,
    deleted_dir: PathBuf,
    index: Mutex<Index>,
    // A search can read the last complete listing while a background scan holds the vault.
    searchable: Mutex<Option<(Rows, String, Instant)>>,
    /// Deleted clips that Undo can still put back, by token, with the id of
    /// the vault they came from.
    deleted: Mutex<HashMap<String, (String, Vec<RemovedClip>)>>,
    /// Copies filed from the Reader in this session, by clip id.
    filed: Mutex<HashMap<String, VaultRevision>>,
    /// Held while the preferences are read, changed and saved as one record.
    settings: Mutex<()>,
    /// Where keys for AI agents keep the folders they name, while this vault is open.
    agent_folders: Mutex<Option<Arc<clipperfeed_core::agent_access::AgentAccessStore>>>,
}

// Acquire the writer before reading index state. A deferred upgrade can fail
// immediately when the feed scheduler or another startup task is writing.
fn index_transaction(db: &rusqlite::Connection) -> rusqlite::Result<rusqlite::Transaction<'_>> {
    rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)
}

impl LibraryState {
    pub(crate) fn open(db_path: &Path) -> clipperfeed_core::Result<Self> {
        let mut index=Index::default();
        if clipperfeed_core::storage::vault_encrypted(db_path){
            let db=clipperfeed_core::storage::open(db_path)?;
            let rebuild:bool = db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name IN ('clip_search','folded_clips'))", [], |r| r.get(0))?;
            let db = index_transaction(&db)?;
            if rebuild { db.execute_batch("DROP TABLE IF EXISTS folded_clips")?; }
            db.execute_batch("CREATE TABLE IF NOT EXISTS clip_index(path TEXT PRIMARY KEY,id TEXT,hash TEXT,data BLOB,edit INTEGER,body BLOB);
                CREATE VIRTUAL TABLE IF NOT EXISTS folded_clips_v2 USING fts5(terms, tokenize='trigram case_sensitive 1', content='',contentless_delete=1);
                CREATE TABLE IF NOT EXISTS pending_paths(source TEXT PRIMARY KEY, destination TEXT);
                CREATE INDEX IF NOT EXISTS clip_index_id ON clip_index(id);
                CREATE TABLE IF NOT EXISTS clip_history(id TEXT,hash TEXT,PRIMARY KEY(id,hash))")?;
            let mut stmt=db.prepare("SELECT data,body,rowid FROM clip_index")?;
            let mut decoder=zstd::bulk::Decompressor::new().map_err(|e|Error::io(db_path,e))?;
            for bytes in stmt.query_map([],|r|Ok((r.get::<_,Vec<u8>>(0)?,r.get::<_,Vec<u8>>(1)?,r.get::<_,i64>(2)?)))?{
                let (data,body,rid)=bytes?;
                if let Ok(mut row)=serde_json::from_slice::<ClipRow>(&data){
                    if row.sealed() { continue; }
                    let size=zstd::zstd_safe::get_frame_content_size(&body).ok().flatten()
                        .filter(|n| *n<=vault_crypto::MAX_CONTENT as u64)
                        .ok_or_else(||Error::SerializeError("Invalid index size".into()))?;
                    let plain=decoder.decompress(&body,size as usize).map_err(|e|Error::io(db_path,e))?;
                    row.text=String::from_utf8(plain).map_err(|_|Error::SerializeError("Invalid index".into()))?;
                    if rebuild {
                        db.execute("INSERT INTO folded_clips_v2(rowid,terms) VALUES(?,?)", rusqlite::params![rid,row.terms()])?;
                    }
                    // Reuse only listing metadata. Mutations still verify the full revision.
                    let item = &row.item;
                    if let Ok(meta) = std::fs::symlink_metadata(&item.path) {
                        if let Ok(time) = meta.modified() {
                            let ms = time.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64);
                            if meta.len() == item.size_bytes && ms.ok() == Some(item.modified_ms) {
                                index.memo.insert(item.path.clone(), ((meta.len(), time), item.clone()));
                            }
                        }
                    }
                    let row=Arc::new(row);
                    index.known.insert(path_key(&row.relative_path),(row.item.revision.clone(),row.clone()));
                    Arc::make_mut(&mut index.rows).push(row);
                }
            }
            drop(stmt);
            let pending: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM pending_paths)", [], |r| r.get(0))?;
            if rebuild {
                db.execute_batch("DROP TABLE IF EXISTS clip_search")?;
            }
            db.commit()?;
            Arc::make_mut(&mut index.rows).sort_by(newest_first);
            // A move, undo or external edit can invalidate the index just before exit.
            if !index.rows.is_empty() && index.memo.len() == index.rows.len()
                && !pending {
                index.scanned = Some(Instant::now());
            }
        }
        let state = Self {
            store: Library::open(db_path)?,
            search_db: Mutex::new(clipperfeed_core::storage::open(db_path)?),
            pictures: PictureStore::open_with(&db_path.with_file_name("pictures"),
                if cfg!(test) { clipperfeed_core::net::NetworkAccess::Any } else { clipperfeed_core::net::NetworkAccess::Public })?,
            deleted_dir: db_path.with_file_name("deleted-clips"),
            index: Mutex::new(index),
            searchable: Default::default(),
            deleted: Default::default(),
            filed: Default::default(),
            settings: Default::default(),
            agent_folders: Default::default(),
        };
        Ok(state)
    }

    pub(crate) fn indexed_search(&self,query:&str)->Reply<Option<BTreeSet<String>>> {
        let query = text::folded(query);
        let path=self.deleted_dir.with_file_name("vault.db");
        if !clipperfeed_core::storage::vault_encrypted(&path) || query.trim().is_empty() ||
            query.split_whitespace().any(|w|w.chars().count()<3) {return Ok(None)}
        if self.index.try_lock().map_or(true, |index| index.rows.iter().any(|row| row.sealed())) {
            return Ok(None);
        }
        let words=query.split_whitespace().map(|w|format!("\"{}\"",w.replace('"',"\"\""))).collect::<Vec<_>>().join(" AND ");
        let db=self.search_db.lock().map_err(ClipError::other)?;
        let mut stmt=db.prepare("SELECT id FROM clip_index WHERE rowid IN (SELECT rowid FROM folded_clips_v2 WHERE folded_clips_v2 MATCH ?)").map_err(ClipError::other)?;
        let ids=stmt.query_map([words],|r|r.get(0)).map_err(ClipError::other)?.collect::<rusqlite::Result<_>>().map_err(ClipError::other)?;
        Ok(Some(ids))
    }

    /// The session ends: pictures remembered in memory go, and one still on its way is not kept.
    pub(crate) fn forget_pictures(&self) {
        self.pictures.forget();
    }

    /// Housekeeping at startup: old picture copies and clips deleted long ago.
    pub(crate) fn tidy(&self) {
        self.pictures.trim();
        Self::tidy_deleted(&self.deleted_dir);
    }

    pub(crate) fn tidy_deleted(dir: &Path) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let old = entry.metadata().and_then(|meta| meta.modified()).ok()
                .and_then(|at| at.elapsed().ok()).is_some_and(|age| age > KEEP_DELETED);
            if old && entry.path().extension().is_some_and(|ext| ext == "md" || ext == "age" || ext == "markdown") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// The bridge already knows the new file and its committed revision.
    /// Verify just that file on the next read instead of walking the vault.
    pub(crate) fn captured(&self, saved: &clipperfeed_core::vault::WriteClipResult, title: &str) {
        if crate::sealed_folders::holds(&saved.path) || !clipperfeed_core::storage::vault_encrypted(&saved.path) {
            return self.vault_changed();
        }
        if let Ok(mut index) = self.index.lock() {
            if let Ok(mut snapshot) = self.searchable.lock() { snapshot.take(); }
            if index.scanned.is_some() && !index.known.contains_key(&path_key(&saved.relative_path)) {
                let revision = saved.revision.clone();
                index.captures.push(VaultItem {
                    id: saved.id.clone(), synthetic_id: false, path: saved.path.clone(),
                    relative_path: saved.relative_path.clone(), title: title.into(),
                    modified_unix: revision.modified_ms / 1000,
                    indexed_modified_unix: Some(revision.modified_ms / 1000),
                    modified_ms: revision.modified_ms, size_bytes: revision.size_bytes, revision,
                });
            } else {
                index.scanned = None;
            }
        }
    }

    pub(crate) fn purge_folders(&self) {
        let mut index = self.index.lock().unwrap_or_else(|e| e.into_inner());
        index.rows = Arc::default();
        index.scanned = None;
        index.captures.clear();
        index.memo.clear();
        index.known.retain(|_, (_, row)| !row.sealed());
        self.searchable.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.deleted.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.filed.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.pictures.clear_memory();
    }

    /// The next list reads the vault again.
    /// Keys for AI agents name folders. From now on they hear of every folder
    /// the app renames, moves or deletes.
    pub(crate) fn watch_folders(&self, store: Arc<clipperfeed_core::agent_access::AgentAccessStore>) {
        if let Ok(mut watched) = self.agent_folders.lock() {
            *watched = Some(store);
        }
    }

    /// The app renamed or moved a folder: a key that names it keeps it. If
    /// this fails the key loses the folder, it never gains one.
    pub(crate) fn folder_relocated(&self, from: &str, to: &str) {
        if let Some(store) = self.agent_folders.lock().ok().and_then(|watched| watched.clone()) {
            let _ = store.folders_relocated(from, to);
        }
    }

    /// The app deleted a folder: it leaves every key, also if one is made again under its name.
    pub(crate) fn folder_removed(&self, path: &str) {
        if let Some(store) = self.agent_folders.lock().ok().and_then(|watched| watched.clone()) {
            let _ = store.folders_removed(path);
        }
    }

    pub(crate) fn vault_changed(&self) {
        if let Ok(mut index) = self.index.lock() {
            index.scanned = None;
            if let Ok(mut snapshot) = self.searchable.lock() { snapshot.take(); }
        }
    }

    // A failed or interrupted rename leaves an intent, never permission to
    // accept a different id. Reconcile from disk before reusing its source.
    pub(crate) fn prepare_paths(&self, vault: &VaultService, from: Option<&str>, to: Option<&str>) -> clipperfeed_core::Result<()> {
        let connection = || self.search_db.lock().map_err(|_| Error::NotSupported("Index unavailable".into()));
        if let Some(dest) = to {
            let reuse = {
                let db = connection()?;
                let mut stmt = db.prepare_cached("SELECT source FROM pending_paths")?;
                let dest = path_key(dest);
                let mut pending = stmt.query([])?;
                let mut overlap = false;
                while let Some(row) = pending.next()? {
                    let source = path_key(&row.get::<_, String>(0)?);
                    if Path::new(&dest).starts_with(&source) || Path::new(&source).starts_with(&dest) {
                        overlap = true;
                        break;
                    }
                }
                overlap
            };
            if reuse {
                self.vault_changed();
                self.rows(vault).map_err(|_| Error::NotSupported("Could not refresh the clip index.".into()))?;
            }
        }
        if let Some(source) = from {
            connection()?.execute("INSERT OR REPLACE INTO pending_paths VALUES (?,?)", [Some(source), to])?;
            self.vault_changed();
        }
        Ok(())
    }

    // Close the old path in the persistent index before another writer can reuse it.
    pub(crate) fn paths_changed(&self, vault: &VaultService) {
        self.vault_changed();
        if clipperfeed_core::storage::vault_encrypted(&self.deleted_dir.with_file_name("vault.db")) {
            // A committed file operation still needs its undo if a refresh fails.
            // rows leaves the scan invalid on error and retries on the next read.
            let _ = self.rows(vault);
        }
    }

    pub(crate) fn rows(&self, vault: &VaultService) -> Reply<Rows> {
        let mut index = self.index.lock().map_err(ClipError::other)?;
        let recent = index.scanned.is_some_and(|at| at.elapsed() < INDEX_AGE);
        if recent && index.captures.is_empty() {
            return Ok(Arc::clone(&index.rows));
        }
        services::vault_root(vault)?;
        let path=self.deleted_dir.with_file_name("vault.db");
        let encrypted=clipperfeed_core::storage::vault_encrypted(&path);
        let captures = std::mem::take(&mut index.captures);
        let incremental = index.scanned.is_some() && encrypted && !captures.is_empty();
        // Any failed update forces an authoritative refresh on the next request.
        let previous = index.scanned.take();
        let items = if incremental {
            captures
        } else if encrypted {
            vault.scan_changed(&mut index.memo).map_err(ClipError::other)?.items
        } else {
            vault.scan().map_err(ClipError::other)?.items
        };
        let fresh_count = items.len();
        let mut known = HashMap::with_capacity(items.len());
        let mut seen = BTreeSet::new();
        let mut rows = Vec::with_capacity(items.len());
        let mut encoder=zstd::bulk::Compressor::new(1).map_err(ClipError::other)?;
        let mut fresh = HashMap::new();
        if encrypted {
            let changed: Vec<_> = items.iter().filter(|item| !index.known.get(&path_key(&item.relative_path))
                .is_some_and(|(rev,row)|rev==&item.revision && row.relative_path == item.relative_path && row.id == item.id)).collect();
            std::thread::scope(|scope| {
                let jobs: Vec<_> = changed.chunks(changed.len().div_ceil(8).max(1)).map(|chunk|
                    scope.spawn(move || chunk.iter().filter_map(|&item| {
                        let doc=services::document(vault,item.clone()).ok()?;
                        Some((item.relative_path.clone(),Arc::new(clip_row(doc,item.clone()))))
                    }).collect::<Vec<_>>())
                ).collect();
                for job in jobs { fresh.extend(job.join().unwrap()); }
            });
        }
        // A disappearing unique id may have moved and changed between scans.
        // A second copy must never be treated as its predecessor.
        let mut prior = HashMap::new();
        if encrypted && !incremental {
            for (_, row) in index.known.values() {
                if row.sealed() { continue; }
                prior.entry(row.id.as_str()).and_modify(|p| *p = None).or_insert(Some(row));
            }
            let mut ids = BTreeSet::new();
            for item in &items {
                if !ids.insert(&item.id) { prior.remove(item.id.as_str()); }
            }
        }
        // A capture needs one short index transaction. Reuse the open keyed
        // connection, leaving longer background scans on their own connection.
        let shared = incremental.then(|| self.search_db.lock()).transpose().map_err(ClipError::other)?;
        let separate = (encrypted && !incremental).then(|| clipperfeed_core::storage::open(&path))
            .transpose().map_err(ClipError::other)?;
        let tx = shared.as_deref().or(separate.as_ref()).map(index_transaction)
            .transpose().map_err(ClipError::other)?;
        let journal = std::cell::OnceCell::new();
        let decrypted = |source: &str, hash: &str| {
            let db = journal.get_or_init(|| rusqlite::Connection::open_with_flags(
                path.with_file_name("migration.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
            ).ok());
            db.as_ref().is_some_and(|db| db.query_row(
                "SELECT EXISTS(SELECT 1 FROM work, migration WHERE path=? AND phase='removed'
                 AND outcome='converted' AND lower(hex(digest))=? AND stage IN ('files','retry')
                 AND json_extract(job,'$.kind')='decrypt')",
                [source, hash], |r| r.get::<_,bool>(0)
            ).unwrap_or(false))
        };
        for item in items {
            if !seen.insert(item.id.clone()) && !encrypted {
                continue;
            }
            let key = item.relative_path.clone();
            let identity = path_key(&key);
            let old = index.known.get(&identity);
            let row = match old {
                Some((revision, row)) if *revision == item.revision && row.id == item.id && row.relative_path == key => Arc::clone(row),
                _ if encrypted => match fresh.remove(&key) {Some(row)=>row,None=>continue},
                _ => match services::document(vault, item.clone()) {
                    Ok(document) => Arc::new(clip_row(document, item.clone())),
                    Err(_) => continue,
                },
            };
            if let Some(tx)=tx.as_ref().filter(|_| !row.sealed()) {
                if !old.is_some_and(|(_,old)|Arc::ptr_eq(old,&row)){
                    if old.is_some_and(|(_,old)|old.id!=item.id && !old.item.synthetic_id) {
                        return Err(ClipError::new("conflict","A different clip appeared at this path. Check the vault."));
                    }
                    let hash=&item.revision.content_hash;
                    let rollback:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM clip_history WHERE id=? AND hash=?)", [&item.id,hash],|r|r.get(0)).map_err(ClipError::other)?;
                    if rollback {
                        // Decrypting an unchanged note restores its original bytes. Require the
                        // unique encrypted predecessor and this job's verified output digest.
                        let restored = prior.get(item.id.as_str()).and_then(|old| *old).is_some_and(|old|
                            old.relative_path.strip_suffix(".age") == Some(key.as_str())
                                && decrypted(&old.relative_path, hash));
                        if !restored { return Err(ClipError::new("conflict","An earlier clip version returned. Check the vault.")); }
                    }
                    tx.execute("INSERT OR IGNORE INTO clip_history SELECT id,hash FROM clip_index WHERE path=? AND hash<>?",[&key,hash]).map_err(ClipError::other)?;
                    if let Some(Some(old)) = prior.get(item.id.as_str()) {
                        let old_hash = &old.item.revision.content_hash;
                        if old.relative_path != key && old_hash != hash {
                            tx.execute("INSERT OR IGNORE INTO clip_history VALUES (?,?)",
                                [&item.id, old_hash]).map_err(ClipError::other)?;
                        }
                    }
                    let body=encoder.compress(row.text.as_bytes()).map_err(ClipError::other)?;
                    let rid:i64=tx.query_row("INSERT INTO clip_index VALUES(?,?,?,?,1,?) ON CONFLICT(path) DO UPDATE SET id=excluded.id,hash=excluded.hash,data=excluded.data,body=excluded.body,edit=edit+1 RETURNING rowid",
                        rusqlite::params![key,item.id,hash,serde_json::to_vec(row.as_ref()).map_err(ClipError::other)?,body],|r|r.get(0)).map_err(ClipError::other)?;
                    tx.execute("DELETE FROM folded_clips_v2 WHERE rowid=?",[rid]).map_err(ClipError::other)?;
                    tx.execute("INSERT INTO folded_clips_v2(rowid,terms) VALUES(?,?)",rusqlite::params![rid,row.terms()]).map_err(ClipError::other)?;
                }
            }
            known.insert(identity, (item.revision, Arc::clone(&row)));
            rows.push(row);
        }
        if incremental && rows.len() != fresh_count {
            return Err(ClipError::unavailable());
        }
        if let Some(tx)=tx{
            if index.known.is_empty() && tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='feed_entries')", [], |r| r.get::<_,bool>(0)).map_err(ClipError::other)? {
                documents::hub::search::index_articles(&tx)?;
            }
            if !incremental {
                for (identity, (_, old)) in &index.known {
                    let key = &old.relative_path;
                    if !old.sealed() && known.get(identity).is_some_and(|(_, row)| row.relative_path == *key) { continue; }
                    tx.execute("DELETE FROM folded_clips_v2 WHERE rowid=(SELECT rowid FROM clip_index WHERE path=?)",[key]).map_err(ClipError::other)?;
                    tx.execute("DELETE FROM clip_index WHERE path=?",[key]).map_err(ClipError::other)?;
                }
                tx.execute("DELETE FROM pending_paths", []).map_err(ClipError::other)?;
            }
            tx.commit().map_err(ClipError::other)?;
        }
        if incremental {
            rows.extend(index.rows.iter().cloned());
            index.known.extend(known);
            index.scanned = previous;
        } else {
            index.known = known;
            index.scanned = Some(Instant::now());
        }
        rows.sort_by(newest_first);
        index.rows = Arc::new(rows);
        if let Ok(mut snapshot) = self.searchable.lock() {
            *snapshot = vault.read_vault_id().ok().map(|id| (index.rows.clone(), id, Instant::now()));
        }
        Ok(Arc::clone(&index.rows))
    }
}

fn clip_folder(folder: &str) -> Option<String> {
    let (top, rest) = folder.split_once('/').unwrap_or((folder, ""));
    top.eq_ignore_ascii_case(CLIPS_DIR).then(|| rest.to_owned())
}

pub(crate) use clipperfeed_core::text::{percent_decoded, resolve_link};

fn clip_row(document: services::ClipDocument, item: VaultItem) -> ClipRow {
    let card = document.card;
    let text = text::markdown_text(&clipperfeed_core::home::project_reading_text(&document.markdown));
    let picture = clipperfeed_core::web_page::destinations(&document.markdown, true).into_iter().next().and_then(|(_, target)| {
        if target.starts_with("https://") || target.starts_with("http://") {
            // Marked as a clip's picture: `picture` keeps it off the disk where the vault asks for that.
            Some(format!("clip:{target}"))
        } else {
            resolve_link(&card.folder, &percent_decoded(&target)).map(|path| format!("vault:{path}"))
        }
    });
    ClipRow {
        links: documents::targets(&document.markdown,&card.folder),
        item,
        minutes: clipperfeed_core::home::estimate_minutes(Some(&text)).minutes,
        rtl: match document.frontmatter.dir.as_deref() {
            Some("rtl") => true,
            Some("ltr") => false,
            _ => text::is_rtl(if card.title.is_empty() { &text } else { &card.title }),
        },
        folder: clip_folder(&card.folder),
        id: card.id,
        title: card.title,
        relative_path: card.relative_path,
        saved_at: card.captured_date,
        tags: card.tags,
        category: card.category,
        url: document.frontmatter.url,
        feed_source: card.feed_source,
        author: document.frontmatter.author,
        published: document.frontmatter.published,
        picture,
        text,
    }
}

/// What a card or list row shows about one clip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClipSummary {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    sealed: bool,
    id: String,
    title: String,
    folder: Option<String>,
    relative_path: String,
    saved_at: Option<String>,
    tags: Vec<String>,
    category: Option<String>,
    url: String,
    feed_source: Option<String>,
    author: Option<String>,
    published: Option<String>,
    excerpt: String,
    minutes: u32,
    rtl: bool,
    read: bool,
    picture: Option<String>,
}

fn summary(row: &ClipRow, read: &BTreeSet<String>) -> ClipSummary {
    ClipSummary {
        sealed: row.sealed(),
        id: row.id.clone(),
        title: row.title.clone(),
        folder: row.folder.clone(),
        relative_path: row.relative_path.clone(),
        saved_at: row.saved_at.clone(),
        tags: row.tags.clone(),
        category: row.category.clone(),
        url: row.url.clone(),
        feed_source: row.feed_source.clone(),
        author: row.author.clone(),
        published: row.published.clone(),
        // The text often opens with the title as a heading; the card shows the title already.
        excerpt: text::excerpt(row.text.trim_start().strip_prefix(row.title.as_str()).unwrap_or(&row.text), 220),
        minutes: row.minutes,
        rtl: row.rtl,
        read: read.contains(&row.id),
        picture: row.picture.clone(),
    }
}

pub(crate) fn within(folder: &str, parent: &str) -> bool {
    parent.is_empty() || folder == parent
        || folder.strip_prefix(parent).is_some_and(|rest| rest.starts_with('/'))
}

fn storage(error: Error) -> ClipError {
    if matches!(error, Error::FolderLocked(_)) { return ClipError::new("folder_locked","Unlock this folder first."); }
    if matches!(error, Error::FolderDamaged(_)) { return ClipError::new("folder_damaged","Check the key files for this folder."); }
    ClipError::new("storage_failure", match error {
        Error::NotSupported(reason) | Error::InvalidFeedUrl(reason) => reason,
        _ => "ClipCatcher could not use its local storage. Try again.".into(),
    })
}

fn vault_failure(vault: &VaultService, error: Error) -> ClipError {
    match error {
        Error::VaultPathOutside(_) =>
            ClipError::new("invalid_folder", "Choose a different folder name."),
        Error::Io { ref source, .. } if source.kind() == std::io::ErrorKind::AlreadyExists =>
            ClipError::new("folder_exists", "A folder with this name already exists."),
        Error::Io { ref source, .. } if source.kind() == std::io::ErrorKind::DirectoryNotEmpty =>
            ClipError::new("folder_not_empty", "Move or delete what is in this folder first."),
        error => services::edit_error(vault, error),
    }
}

fn check_ids(ids: &[String], limit: usize) -> Reply<()> {
    if ids.len() > limit || ids.iter().any(|id| id.is_empty() || id.len() > 512) {
        return Err(ClipError::new("invalid_input", "Too many items were requested at once."));
    }
    Ok(())
}

/// Run `work` away from the window's thread.
async fn run<T: Send + 'static>(
    handle: &AppStateHandle, work: impl FnOnce(&AppState) -> Reply<T> + Send + 'static,
) -> Reply<T> {
    let state = handle.clone_state().map_err(ClipError::other)?;
    tauri::async_runtime::spawn_blocking(move || {
        state.require_current()?;
        work(&state)
    }).await.map_err(ClipError::other)?
}

// ---------------------------------------------------------------- articles

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Shelf {
    All,
    Later,
    Starred,
}

fn shelf_ids(state: &AppState, shelf: Shelf) -> Reply<Option<BTreeSet<String>>> {
    let file = |name| state.feed.db_path.with_file_name(name);
    Ok(match shelf {
        Shelf::All => None,
        Shelf::Later => Some(crate::read_bookmarks(&file("read-later.json")).map_err(ClipError::other)?),
        Shelf::Starred => {
            let saved: crate::Favorites = crate::read_json(&file("favorites.json")).map_err(ClipError::other)?;
            Some(saved.articles)
        }
    })
}

// ------------------------------------------------------------------ filing

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FiledCopy {
    clip_id: String,
    title: String,
    folder: Option<String>,
    relative_path: String,
    /// True while this session can still take the copy back.
    undo: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct Filing {
    /// Folders behind keys 1 to 8. The empty path is the Clips folder itself.
    targets: Vec<String>,
    suggested: Option<String>,
    copies: Vec<FiledCopy>,
}

/// Keep the numbers people know. Only missing folders leave, and new ones join at the end.
fn number_keys(state: &AppState, folders: &[String], rows: &Rows) -> Reply<Vec<String>> {
    let store = &state.library.store;
    let _settings = state.library.settings.lock().map_err(ClipError::other)?;
    let mut preferences = store.preferences().map_err(storage)?;
    let mut keys: Vec<String> = preferences.filing.iter()
        .filter(|path| path.is_empty() || folders.contains(path)).take(NUMBER_KEYS).cloned().collect();
    let mut spare: Vec<(usize, usize)> = folders.iter().enumerate().filter(|(_, path)| !keys.contains(path))
        .map(|(at, path)| (rows.iter().filter(|row| row.folder.as_deref() == Some(path)).count(), at)).collect();
    spare.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut added: Vec<usize> = spare.into_iter().take(NUMBER_KEYS - keys.len()).map(|(_, at)| at).collect();
    added.sort_unstable();
    keys.extend(added.into_iter().map(|at| folders[at].clone()));
    if keys.is_empty() {
        keys.push(String::new());
    }
    if keys != preferences.filing {
        preferences.filing.clone_from(&keys);
        store.save_preferences(&preferences).map_err(storage)?;
    }
    Ok(keys)
}

/// The folder most copies from this feed went to, or one named like its category.
fn suggested_folder(rows: &Rows, folders: &[String], feed: &str, category: Option<&str>) -> Option<String> {
    let mut used = BTreeMap::<&str, usize>::new();
    for row in rows.iter().filter(|row| row.feed_source.as_deref() == Some(feed)) {
        if let Some(folder) = row.folder.as_deref().filter(|folder| !folder.is_empty()) {
            *used.entry(folder).or_default() += 1;
        }
    }
    if let Some((folder, _)) = used.into_iter().max_by_key(|(_, count)| *count) {
        return Some(folder.to_owned());
    }
    let category = text::folded(category?.trim());
    folders.iter().find(|path| text::folded(path.rsplit('/').next().unwrap_or(path)) == category).cloned()
}

fn article_filing_now(state: &AppState, id: &str) -> Reply<Filing> {
    let (card, _) = state.library.store.article(id).map_err(storage)?
        .ok_or_else(|| ClipError::new("entry_unavailable", "This article is no longer stored."))?;
    let sub = state.subscriptions.lock().map_err(ClipError::other)?.get(&card.subscription_id).map_err(storage)?;
    let vault = state.vault.lock().map_err(ClipError::other)?;
    let rows = state.library.rows(&vault)?;
    let folders = vault.list_folders().map_err(|e| vault_failure(&vault, e))?;
    drop(vault);
    let targets = number_keys(state, &folders, &rows)?;
    let filed = state.library.filed.lock().map_err(ClipError::other)?;
    Ok(Filing {
        targets,
        suggested: sub.and_then(|sub| suggested_folder(&rows, &folders, &sub.feed_url, sub.topic.as_deref())),
        copies: rows.iter().filter(|row| !card.url.is_empty() && row.url == card.url).map(|row| FiledCopy {
            clip_id: row.id.clone(),
            title: row.title.clone(),
            folder: row.folder.clone(),
            relative_path: row.relative_path.clone(),
            undo: filed.contains_key(&row.id),
        }).collect(),
    })
}

fn file_article(state: &AppState, id: &str, folder: &str) -> Reply<FiledCopy> {
    file_article_to(state, id, folder, false)
}

fn file_article_to(state: &AppState, id: &str, folder: &str, allow_wait: bool) -> Reply<FiledCopy> {
    let category = state.library.settings.lock().map_err(ClipError::other)?;
    let (card, _) = state.library.store.article(id).map_err(storage)?
        .ok_or_else(|| ClipError::new("entry_unavailable", "This article is no longer stored."))?;
    let sub = state.subscriptions.lock().map_err(ClipError::other)?.get(&card.subscription_id).map_err(storage)?
        .ok_or_else(|| ClipError::new("subscription_unavailable", "This subscription no longer exists."))?;
    let entry = state.feeds.lock().map_err(ClipError::other)?.list_entries(&card.subscription_id, false).map_err(storage)?
        .iter().find(|row| row.id == id).map(services::FeedEntry::from)
        .ok_or_else(|| ClipError::new("entry_unavailable", "This article is no longer stored."))?;
    let title = card.title.clone();
    let whole_page = documents::settings(state)?["whatToSave"] == "page";
    let admitted = services::AdmittedRssClip::capture(sub.clone(), entry, whole_page).into_folder(folder);
    if allow_wait {
        let message = serde_json::to_value(&admitted).map_err(ClipError::other)?;
        if let Some(clip_id) = crate::inbox::article_into_locked_folder(state, folder, &message)? {
            return Ok(FiledCopy {
                clip_id, title, folder: Some(folder.to_owned()), relative_path: String::new(), undo: true,
            });
        }
    }
    let (saved, scope, sealed) = {
        let vault = state.vault.lock().map_err(ClipError::other)?;
        let saved = services::save_clip(&vault, admitted)?;
        let doc = services::read_clip(&vault, &saved.clip_id)?;
        let revision = doc.revision;
        state.library.filed.lock().map_err(ClipError::other)?.insert(saved.clip_id.clone(), revision);
        (saved, vault.classifier_scope(), doc.sealed)
    };
    drop(category);
    state.library.vault_changed();
    if !sealed { keep_pictures::start(state, &saved.clip_id); }
    if let Some(scope) = scope.filter(|_| !sealed) {
        state.inference.clip_saved(scope.clone(), &saved.clip_id);
        let vault_id = scope.trim_end_matches(':').split_once(':').map_or_else(String::new, |(_, id)| id.to_owned());
        let payload = clipperfeed_plugin_host::ClipSavedPayload {
            item_id: saved.clip_id.clone(),
            vault_id,
            title: title.clone(),
            url: card.url,
            category: sub.topic,
            feed_source: Some(sub.feed_url),
            tags: None,
            capture_mode: Some(if whole_page { "page" } else { "article" }.into()),
            saved_at: crate::now_unix_millis(),
        };
        state.plugin_bus.emit(
            clipperfeed_plugin_host::PluginEventType::ClipSaved,
            serde_json::to_value(&payload).unwrap_or_else(|_| serde_json::json!({})),
        );
    }
    Ok(FiledCopy {
        clip_id: saved.clip_id,
        title,
        folder: Some(folder.to_owned()),
        relative_path: saved.relative_path,
        undo: true,
    })
}

fn unfile(state:&AppState,clip_id:String)->Reply<()> {
        let vault = state.vault.lock().map_err(ClipError::other)?;
        let revision = state.library.filed.lock().map_err(ClipError::other)?.get(&clip_id).cloned()
            .ok_or_else(|| ClipError::new("clip_unavailable", "This copy can no longer be undone. Delete it in Clips."))?;
        vault.remove_clip(&clip_id, Some(&revision), |_| Ok(())).map_err(|e| vault_failure(&vault, e))?;
        state.library.paths_changed(&vault);
        state.library.filed.lock().map_err(ClipError::other)?.remove(&clip_id);
        Ok(())

}

// ------------------------------------------------------------------- clips

// Agents get this from `agent_reach`, limited to what their key reaches.
#[cfg(test)]
#[derive(Debug, Serialize)]
pub(crate) struct FolderCount {
    path: String,
    /// Clips in this folder and the folders inside it.
    count: usize,
}

// Agents get this from `agent_reach`, limited to what their key reaches.
#[cfg(test)]
#[derive(Debug, Serialize)]
pub(crate) struct Folders {
    vault: String,
    total: usize,
    /// Notes in the vault outside the Clips folder.
    other: usize,
    folders: Vec<FolderCount>,
}

// Agents get this from `agent_reach`, limited to what their key reaches.
#[cfg(test)]
fn folders_now(state: &AppState) -> Reply<Folders> {
    let vault = state.vault.lock().map_err(ClipError::other)?;
    let rows = state.library.rows(&vault)?;
    let paths = vault.list_folders().map_err(|e| vault_failure(&vault, e))?;
    let mut counts = HashMap::<&str, usize>::new();
    for folder in rows.iter().filter_map(|row| row.folder.as_deref()) {
        let mut path = folder;
        while !path.is_empty() {
            *counts.entry(path).or_default() += 1;
            path = path.rsplit_once('/').map_or("", |(parent, _)| parent);
        }
    }
    let total = rows.iter().filter(|row| row.folder.is_some()).count();
    Ok(Folders {
        vault: vault.vault_path().map(services::shown_path).unwrap_or_default(),
        total,
        other: rows.len() - total,
        folders: paths.into_iter().map(|path| FolderCount { count: counts.get(path.as_str()).copied().unwrap_or(0), path }).collect(),
    })
}

fn read_clips(state: &AppState, vault: &VaultService) -> Reply<BTreeSet<String>> {
    let id = vault.read_vault_id().map_err(|e| vault_failure(vault, e))?;
    state.library.store.read_clips(&id).map_err(storage)
}

#[derive(Debug, Serialize)]
pub(crate) struct Moved {
    #[serde(skip)]
    undo: Vec<serde_json::Value>,
    /// Ids after the move. A note without its own id gets a new one.
    ids: Vec<String>,
    failed: Vec<String>,
    #[serde(skip)]
    draft_failures: BTreeSet<String>,
    message: Option<String>,
}

fn move_clips(state: &AppState, ids: &[String], folder: &str, allowed: impl Fn(&str) -> bool) -> Reply<Moved> {
    move_clips_checked(state, ids, folder, allowed, &HashMap::new(), None)
}

fn move_clips_checked(state: &AppState, ids: &[String], folder: &str, allowed: impl Fn(&str) -> bool,
    confirmed: &HashMap<String, String>, undo: Option<&serde_json::Value>) -> Reply<Moved> {
    use clipperfeed_core::folder_keys::folder_id_at;
    use serde_json::json;
    let parent = |path: &str| path.rsplit_once('/').and_then(|(dir, _)| clip_folder(dir));
    let vault = state.vault.lock().map_err(ClipError::other)?;
    let read = read_clips(state, &vault)?;
    let vault_id = vault.read_vault_id().map_err(|e| vault_failure(&vault, e))?;
    let mut moved = Moved { ids: vec![], failed: vec![], draft_failures: BTreeSet::new(), message: None, undo: vec![] };
    for id in ids {
        let mut endpoints = None;
        let from = confirmed.get(id);
        let authorized = |path: &str| allowed(path) && (from.is_none() || parent(path).as_ref() == from);
        let result = documents::move_with_draft(state, &vault, id, folder, authorized, from.is_some(), |item, target| {
            let source = parent(&item.relative_path);
            let source_key = folder_id_at(&item.path);
            let target_key = folder_id_at(target);
            if let Some(m) = undo {
                // Folder deletion also uses this path, without keys or permission to leave.
                return source.as_deref() == m["from"].as_str()
                    && ((from.is_none() && m.get("fromKey").is_none())
                        || (m["fromKey"] == json!(source_key) && m["toKey"] == json!(target_key)));
            }
            endpoints = source.map(|path| (path, source_key, target_key));
            true
        });
        match result {
            Ok(clip) => {
                if let (Some((to, to_key, from_key)), Some(from)) = (endpoints, parent(&clip.relative_path)) {
                    moved.undo.push(json!({"folder":to,"from":from,"ids":[clip.id],
                        "fromKey":from_key,"toKey":to_key,"leave":from_key.is_some() && to_key.is_none()}));
                }
                if clip.id != *id && read.contains(id) {
                    state.library.store.set_clips_read(&vault_id, std::slice::from_ref(&clip.id), true).map_err(storage)?;
                }
                moved.ids.push(clip.id);
            }
            Err(error) => {
                if matches!(error, Error::DraftNeedsSave) { moved.draft_failures.insert(id.clone()); }
                moved.failed.push(id.clone());
                moved.message.get_or_insert(vault_failure(&vault, error).message().to_owned());
            }
        }
    }
    state.library.paths_changed(&vault);
    Ok(moved)
}

#[derive(Debug, Serialize)]
pub(crate) struct Deleted {
    token: String,
    deleted: usize,
    failed: Vec<String>,
    message: Option<String>,
}

pub(crate) fn keep_deleted(dir: &Path, clip: &RemovedClip, token: &str, n: usize) -> std::io::Result<()> {
    let folder;
    let dir = if let Some(id) = clip.folder {
        folder = dir.with_file_name("folders").join(id.to_string()).join("deleted-clips");
        std::fs::create_dir_all(&folder)?;
        folder.as_path()
    } else {
        dir
    };
    let name = clip.relative_path.rsplit(['/', '\\']).next().unwrap_or("clip.md");
    let mut file = std::fs::File::create_new(dir.join(format!("{}-{n}-{name}", &token[..8])))?;
    std::io::Write::write_all(&mut file, &clip.bytes)?;
    file.sync_all()
}

fn delete_clips(state: &AppState, ids: &[String]) -> Reply<Deleted> {
    let vault = state.vault.lock().map_err(ClipError::other)?;
    let vault_id = vault.read_vault_id().map_err(|e| vault_failure(&vault, e))?;
    let dir = &state.library.deleted_dir;
    std::fs::create_dir_all(dir).map_err(ClipError::other)?;
    let token = uuid::Uuid::new_v4().to_string();
    let mut taken = Vec::new();
    let mut reply = Deleted { token: token.clone(), deleted: 0, failed: vec![], message: None };
    for (n, id) in ids.iter().enumerate() {
        // The copy is on disk before the original leaves the vault.
        let keep = |clip: &RemovedClip| keep_deleted(dir, clip, &token, n);
        match vault.remove_clip(id, None, keep) {
            Ok(clip) => taken.push(clip),
            Err(error) => {
                reply.failed.push(id.clone());
                reply.message.get_or_insert(vault_failure(&vault, error).message().to_owned());
            }
        }
    }
    reply.deleted = taken.len();
    state.library.deleted.lock().map_err(ClipError::other)?.insert(token, (vault_id, taken));
    state.library.paths_changed(&vault);
    Ok(reply)
}

fn restore_clips(state: &AppState, token: &str) -> Reply<usize> {
    let vault = state.vault.lock().map_err(ClipError::other)?;
    let vault_id = vault.read_vault_id().map_err(|e| vault_failure(&vault, e))?;
    let clips = {
        let mut deleted = state.library.deleted.lock().map_err(ClipError::other)?;
        let (from, _) = deleted.get(token)
            .ok_or_else(|| ClipError::new("clip_unavailable", "This can no longer be undone. Deleted clips stay in the deleted clips folder for 30 days."))?;
        if *from != vault_id {
            return Err(ClipError::new("clip_unavailable", "These clips came from another vault. Open that vault, then undo."));
        }
        deleted.remove(token).map(|(_, clips)| clips).unwrap_or_default()
    };
    let mut left = Vec::new();
    let mut failure = None;
    let total = clips.len();
    for clip in clips {
        if let Err(error) = vault.restore_clip(&clip) {
            failure = Some(vault_failure(&vault, error));
            left.push(clip);
        }
    }
    state.library.paths_changed(&vault);
    if let Some(error) = failure {
        state.library.deleted.lock().map_err(ClipError::other)?.insert(token.to_owned(), (vault_id, left));
        return Err(error);
    }
    Ok(total)
}

pub(crate) async fn deleted_clips_reveal(handle: &AppStateHandle) -> Reply<()> {
    run(&handle, |state| {
        std::fs::create_dir_all(&state.library.deleted_dir).map_err(ClipError::other)?;
        open::that(&state.library.deleted_dir).map_err(ClipError::other)
    }).await
}

// ---------------------------------------------------------------- settings

pub(crate) fn startup_get(app: tauri::AppHandle) -> bool {
    use tauri_plugin_autostart::ManagerExt;
    if !matches!(clipperfeed_core::paths::profile(), Ok(None)) {
        return false;
    }
    app.autolaunch().is_enabled().unwrap_or(false)
}

pub(crate) fn startup_set(app: tauri::AppHandle, enabled: bool) -> Reply<bool> {
    use tauri_plugin_autostart::ManagerExt;
    // The entry in Windows belongs to the user's own app.
    if !matches!(clipperfeed_core::paths::profile(), Ok(None)) {
        return Err(ClipError::new("startup_failed", "A separate profile cannot start with Windows."));
    }
    let startup = app.autolaunch();
    if enabled { startup.enable() } else { startup.disable() }
        .map_err(|_| ClipError::new("startup_failed", "Windows did not accept this change."))?;
    Ok(startup.is_enabled().unwrap_or(enabled))
}

// ------------------------------------------------------- feeds, categories

const MAX_OPML_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct CategoryOverview {
    /// Missing for a name that only feeds or clips use so far.
    id: Option<uuid::Uuid>,
    name: String,
    clips: usize,
    feeds: usize,
}

fn categories_now(state: &AppState) -> Reply<Vec<CategoryOverview>> {
    let mut found = BTreeMap::<String, CategoryOverview>::new();
    fn entry<'a>(found: &'a mut BTreeMap<String, CategoryOverview>, name: &str) -> &'a mut CategoryOverview {
        found.entry(name.to_owned()).or_insert_with(|| CategoryOverview { id: None, name: name.to_owned(), clips: 0, feeds: 0 })
    }
    for sub in state.subscriptions.lock().map_err(ClipError::other)?.list().map_err(storage)? {
        if let Some(name) = sub.topic.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
            entry(&mut found, name).feeds += 1;
        }
    }
    // Categories stay usable while the vault is away.
    let rows = state.vault.lock().map_err(ClipError::other).and_then(|vault| state.library.rows(&vault)).unwrap_or_default();
    for name in rows.iter().filter_map(|row| row.category.as_deref()) {
        entry(&mut found, name).clips += 1;
    }
    for category in state.classifier.lock().map_err(ClipError::other)?.list_categories().map_err(storage)? {
        entry(&mut found, &category.name).id = Some(category.id);
    }
    Ok(found.into_values().collect())
}

/// Give a feed a category, or none. Suggestions learn from it when they can.
fn set_feed_category(state: &AppState, id: &str, name: Option<&str>) -> Reply<()> {
    let name = name.map(str::trim).filter(|name| !name.is_empty());
    state.subscriptions.lock().map_err(ClipError::other)?.update(id, &clipperfeed_core::UpdateSubscription {
        title: None, topic: Some(name.map(str::to_owned)), poll_interval_minutes: None, enabled: None,
    }).map_err(storage)?;
    let classifier = state.classifier.lock().map_err(ClipError::other)?;
    let Ok(sub) = uuid::Uuid::parse_str(id) else { return Ok(()) };
    let current = classifier.list_feed_topics().map_err(storage)?.into_iter().find(|topic| topic.subscription_id == sub);
    if let Some(current) = &current {
        let _ = classifier.remove_feed_topic(sub, current.id);
    }
    if let Some(name) = name {
        let known = classifier.list_categories().map_err(storage)?.into_iter().find(|category| category.name == name);
        let category = match known {
            Some(category) => Ok(category),
            None => classifier.create_category(name),
        };
        if let Ok(category) = category {
            // Refused until the feed has articles to learn from. The category itself is already saved.
            let _ = classifier.set_feed_topic(sub, category.id, None);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- pictures

/// Read a picture that lies in the vault.
pub(crate) fn vault_picture(vault: &VaultService, relative: &str) -> Option<Picture> {
    use std::io::Read;
    let relative = resolve_link("", relative)?;
    let mut path = services::vault_root(vault).ok()?.join(relative);
    if clipperfeed_core::storage::sealed_at(&path) && path.extension().is_none_or(|x| x!="age") {
        path.as_mut_os_string().push(".age");
    }
    let (_guards, file) = services::guarded_file(vault, &path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_PICTURE_BYTES as u64 * 4).read_to_end(&mut bytes).ok()?;
    let bytes = clipperfeed_core::storage::decode(&path,&bytes).ok()?;
    Some(Picture { mime: picture_type(&bytes)?, bytes })
}

/// True when the web pictures of clips must leave nothing on disk: the vault is encrypted, or partly
/// so while it is converted. The store alone knows only the vault's database.
pub(crate) fn unwritten(state: &AppState) -> bool {
    use tauri::Manager;
    clipperfeed_core::storage::vault_encrypted(&state.library.deleted_dir.with_file_name("vault.db"))
        || state.ui.0.get().and_then(|app| app.try_state::<crate::catalog::Catalog>())
            .map_or_else(|| state.vault.try_lock().map_or(true, |v| v.vault_path().is_some_and(|root|
                !clipperfeed_core::storage::folders_under(root).is_empty())), |catalog| catalog.guards_pictures())
}

/// A web picture of a clip, through the guarded store. `unwritten`: it stays in memory, bytes and address.
/// None when web pictures are switched off for the whole app, and once the vault locked or closed.
pub(crate) async fn clip_picture(state: &AppState, address: &str, unwritten: bool) -> Option<Picture> {
    if state.feed.stop.is_cancelled() || !state.library.store.preferences().ok()?.pictures {
        return None;
    }
    let found = if unwritten {
        state.library.pictures.get_unwritten(address).await
    } else {
        state.library.pictures.get(address).await
    };
    found.ok().filter(|_| !state.feed.stop.is_cancelled())
}

async fn picture(state: AppState, target: String) -> Option<Picture> {
    if let Some(relative) = target.strip_prefix("vault:") {
        let relative = relative.to_owned();
        return tauri::async_runtime::spawn_blocking(move || {
            vault_picture(&*state.vault.lock().ok()?, &relative)
        }).await.ok()?;
    }
    if let Some(address) = target.strip_prefix("clip:") {
        return clip_picture(&state, address, unwritten(&state)).await;
    }
    // The store keeps pictures of an encrypted vault in memory only.
    if !state.library.store.preferences().ok()?.pictures {
        return None;
    }
    state.library.pictures.get(&target).await.ok()
}

/// Answer `picture` addresses: the path is an encoded web address (a picture of a feed), `clip:` and
/// the web address of a picture in a clip, or `vault:` and a path inside the vault.
pub(crate) fn serve_picture<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>, request: tauri::http::Request<Vec<u8>>, responder: tauri::UriSchemeResponder,
) {
    use tauri::Manager;
    let target = percent_decoded(request.uri().path().trim_start_matches('/'));
    let app = app.clone();
    let epoch=app.try_state::<crate::catalog::Catalog>().map(|c|c.epoch());
    let state = app.state::<AppStateHandle>().clone_state();
    tauri::async_runtime::spawn(async move {
        let found = match state {
            Ok(state) => picture(state, target).await,
            Err(_) => None,
        };
        let found = found.filter(|_| !app.try_state::<crate::catalog::Catalog>().is_some_and(|c|c.locked() || Some(c.epoch())!=epoch));
        let response = tauri::http::Response::builder().header("x-content-type-options", "nosniff");
        let response = match found {
            Some(picture) => response.header("content-type", picture.mime)
                .header("cache-control", "no-store").body(picture.bytes),
            None => response.status(404).header("cache-control", "no-store").body(Vec::new()),
        };
        if let Ok(response) = response {
            responder.respond(response);
        }
    });
}

#[cfg(test)]
#[path = "library_tests.rs"]
mod tests;

/// The order of every list of clips: newest first. Clips saved in the same second follow their titles,
/// numbers by value ("Notebook 9" before "Notebook 10"); the id settles the rest, so paging never shifts.
pub(crate) fn newest_first(a: &Arc<ClipRow>, b: &Arc<ClipRow>) -> std::cmp::Ordering {
    b.saved_at.cmp(&a.saved_at).then_with(|| text::natural_cmp(&a.title, &b.title)).then_with(|| a.id.cmp(&b.id))
}
