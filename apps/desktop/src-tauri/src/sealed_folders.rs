//! Protected folders share the vault's session but have independent keys.
use crate::{
    catalog::{self, changed, failed, field, Catalog, Entry},
    hello, migration, privacy,
    services::ClipError,
    AppState, AppStateHandle,
};
use clipperfeed_core::{
    folder_keys::{self, FolderState},
    storage,
    vault::FolderSecret,
    VaultService, CLIPS_DIR,
};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc};
use tauri::Manager;
use vault_crypto::{Vault, VaultInfo};
type Reply<T> = Result<T, ClipError>;

pub(crate) fn holds(path: &Path) -> bool {
    storage::folder_root(path).is_some()
}

fn damaged() -> ClipError {
    ClipError::new("folder_damaged", "Check the key files for this folder.")
}
fn locked() -> ClipError {
    ClipError::new("folder_locked", "Unlock this folder first.")
}
fn wrong() -> ClipError {
    ClipError::new("wrong_secret", "Could not unlock this folder.")
}
fn missing() -> ClipError {
    ClipError::new("not_found", "This protected folder is unavailable.")
}

pub(crate) fn announce(c: &Catalog) -> Reply<()> {
    let db = c.db.lock().map_err(failed)?;
    let mut stmt = db
        .prepare("SELECT v.path,f.path,f.id FROM folders f JOIN vaults v ON v.id=f.vault")
        .map_err(failed)?;
    let mut rows = stmt.query([]).map_err(failed)?;
    while let Some(row) = rows.next().map_err(failed)? {
        let root: String = row.get(0).map_err(failed)?;
        let path: String = row.get(1).map_err(failed)?;
        let id: String = row.get(2).map_err(failed)?;
        validate(&path)?;
        storage::known_folder(
            &Path::new(&root).join(CLIPS_DIR).join(path),
            id.parse().ok(),
        );
    }
    Ok(())
}

fn validate(path: &str) -> Reply<()> {
    if path.contains(['\\', ':']) || path.split('/').any(|s| matches!(s, "" | "." | "..")) {
        return Err(missing());
    }
    Ok(())
}

pub(crate) fn remembered(c: &Catalog, vault: &str, path: &str) -> Reply<Option<String>> {
    c.db.lock()
        .map_err(failed)?
        .query_row(
            "SELECT id FROM folders WHERE vault=? AND path=? COLLATE NOCASE",
            [vault, path],
            |r| r.get(0),
        )
        .optional()
        .map_err(failed)
}

pub(crate) fn remember(c: &Catalog, vault: &str, path: &str, info: &VaultInfo) -> Reply<()> {
    let id = info.id().to_string();
    let mut db = c.db.lock().map_err(failed)?;
    let tx = db.transaction().map_err(failed)?;
    tx.execute(
        "INSERT OR IGNORE INTO pins VALUES(?,?)",
        params![id, info.json()],
    )
    .map_err(failed)?;
    let pin: Vec<u8> = tx
        .query_row("SELECT manifest FROM pins WHERE id=?", [&id], |r| r.get(0))
        .map_err(failed)?;
    info.check_pin(&pin).map_err(|_| damaged())?;
    tx.execute("INSERT INTO folders(vault,id,path,state) VALUES(?,?,?,'protected') ON CONFLICT(vault,id) DO UPDATE SET path=excluded.path",
        [vault,&id,path]).map_err(failed)?;
    tx.commit().map_err(failed)
}

pub(crate) fn authenticate(
    c: &Catalog,
    v: &VaultService,
    path: &str,
    info: &VaultInfo,
    how: &Value,
) -> Reply<Arc<Vault>> {
    let with = match how["kind"].as_str() {
        Some("passphrase") => FolderSecret::Password(field(how, "passphrase")?),
        Some("recovery") => FolderSecret::RecoveryKey(field(how, "recoveryKey")?),
        Some("hello") => FolderSecret::Key(hello::unlock_id(c, &info.id().to_string(), info)?),
        _ => return Err(wrong()),
    };
    v.folder_key(path, Some(info), with).map_err(|e| match e {
        clipperfeed_core::Error::WrongSecret => wrong(),
        _ => damaged(),
    })
}

pub(crate) fn decorate(s: &AppState, v: &VaultService, path: &str, item: &mut Value) -> Reply<()> {
    let root = crate::services::vault_root(v)?;
    let dir = root.join(CLIPS_DIR).join(path);
    if storage::folder_ticket(&dir).is_none() {
        return Ok(());
    }
    let info = v.keyed_folder_info(path).ok();
    let mut state = if info.is_none() {
        "damaged"
    } else if folder_keys::folder_state(root, path) == FolderState::Open {
        "open"
    } else {
        "locked"
    };
    let mut id = info.as_ref().map(|i| i.id().to_string());
    if let Some(c) = s.ui.0.get().and_then(|a| a.try_state::<Catalog>()) {
        let vault = c.active().ok_or_else(changed)?;
        let old = remembered(&c, &vault, path)?;
        if let Some(info) = info.as_ref() {
            if old.is_some() && old != id
                || c.pin(id.as_ref().unwrap())?.is_some_and(|pin| pin != *info)
            {
                state = "damaged";
            } else if old.is_none() {
                // A move in Explorer changes the path, never the pin. Do not adopt a second
                // copy over an existing path or pin a key just because a walk found it.
                let previous: Option<String> =
                    c.db.lock()
                        .map_err(failed)?
                        .query_row(
                            "SELECT path FROM folders WHERE vault=? AND id=?",
                            params![vault, info.id().to_string()],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(failed)?;
                if previous.as_deref().is_none_or(|p| {
                    root.join(CLIPS_DIR)
                        .join(p)
                        .try_exists()
                        .is_ok_and(|present| !present)
                }) {
                    c.db.lock().map_err(failed)?.execute(
                        "INSERT INTO folders(vault,id,path,state) VALUES(?,?,?,'protected') ON CONFLICT(vault,id) DO UPDATE SET path=excluded.path",
                        params![vault,info.id().to_string(),path]).map_err(failed)?;
                } else {
                    state = "damaged";
                }
            }
        } else {
            id = old;
        }
        if let Some(id) = &id {
            let db = c.db.lock().map_err(failed)?;
            let job: Option<(String, Option<String>)> = db
                .query_row(
                    "SELECT state,job FROM folders WHERE vault=? AND id=?",
                    [&vault, id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(failed)?;
            if let Some((phase, job)) = job {
                if phase == "converting" && state == "open" {
                    state = "converting";
                }
                item["job"] = job
                    .and_then(|j| serde_json::from_str(&j).ok())
                    .unwrap_or(Value::Null);
            }
        }
    }
    item["protection"] = json!(state);
    if let Some(id) = id {
        item["folderId"] = json!(id);
    }
    Ok(())
}

fn status(s: &AppState, c: &Catalog, e: &Entry, v: &VaultService, path: &str) -> Reply<Value> {
    let mut f = json!({});
    decorate(s, v, path, &mut f)?;
    if f["protection"].is_null() {
        return Err(missing());
    }
    let enabled = f["folderId"]
        .as_str()
        .is_some_and(|id| hello::enabled(c, id));
    let (job, result) = migration::folder_job::status(c, e, path)?;
    let total = job["total"].as_u64().unwrap_or(0);
    let done = job["done"].as_u64().unwrap_or(0);
    let percent = (total > 0).then(|| done.saturating_mul(100) / total);
    let readable = if job.is_null() {
        let arrived = match f["folderId"].as_str() {
            Some(id) if f["protection"] == "open" => migration::folder_job::arrived(c, e, path, id)?,
            _ => 0,
        };
        result["skipped"].as_u64().unwrap_or(0) + arrived
    } else if job["kind"] == "folder_unprotect" {
        done
    } else {
        total.saturating_sub(done)
    };
    let (arrived, waiting) = crate::inbox::folder_arrived(c, e, path);
    let recent = match f["folderId"].as_str() {
        Some(id) if f["protection"] == "open" => migration::folder_job::arrivals::recent(c, e, id)?,
        _ => Vec::new(),
    };
    Ok(
        json!({"state":f["protection"],"job":job,"percent":percent,"lastResult":result,
        "notProtected":readable,"hello":enabled,"waiting":waiting,"arrived":arrived,"recent":recent}),
    )
}

/// The conversion job calls this after releasing its vault guard.
/// The bridge always takes the page index before the vault.
pub(crate) fn scrub(s: &AppState, path: &str) -> Reply<()> {
    validate(path)?;
    let mut pages = s.bridge_index.lock().map_err(failed)?;
    let vault = s.vault.lock().map_err(failed)?;
    crate::library::documents::scrub(s, &vault, path)?;
    *pages = Default::default();
    let id = vault.portable_id().map_err(failed)?;
    drop(vault);
    drop(pages);
    purge(s, &id);
    Ok(())
}

fn purge(s: &AppState, id: &str) {
    if let Some(pdf) =
        s.ui.0
            .get()
            .and_then(crate::session::Current::<crate::pdf::PdfJobs>::get)
    {
        pdf.purge_folders();
    }
    s.inference
        .pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    crate::undo::clear_vault(id);
    crate::library::documents::hub::snapshot::clear();
}

fn close(c: &Catalog, e: &Entry, s: &AppState, path: Option<&str>, epoch: i64) -> Reply<Value> {
    migration::folder_job::stop();
    let _turn = c
        .privacy
        .folder_turn
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    c.check_session(&e.vault_id, epoch)?;
    {
        let vault = s.vault.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(path) = path {
            vault.lock_folder(path).map_err(failed)?;
        } else {
            vault.lock_folders();
        }
        c.privacy
            .folder_recovery
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        s.library.purge_folders();
    }
    *s.bridge_index.lock().unwrap_or_else(|e| e.into_inner()) = Default::default();
    purge(s, &e.vault_id);
    c.check_session(&e.vault_id, epoch)?;
    let bumped = c.bump_folders();
    let session = match s.ui.current() {
        Some(app) => privacy::session(app, c, e),
        None => catalog::session(c)?,
    };
    bumped?;
    Ok(session)
}

pub(crate) fn hide(app: &tauri::AppHandle) {
    let Some(c) = app.try_state::<Catalog>() else {
        return;
    };
    let epoch = c.session_epoch();
    let Some(e) = c.active().and_then(|id| c.entry(&id).ok()) else {
        return;
    };
    if let Ok(s) = app.state::<AppStateHandle>().clone_state() {
        if !storage::folders_under(&e.path).is_empty() {
            let _ = close(&c, &e, &s, None, epoch);
        }
    }
}

pub(crate) fn run<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    c: &Catalog,
    s: &AppState,
    cmd: &str,
    r: &Value,
) -> Reply<Value> {
    s.require_current()?;
    let epoch = c.session_epoch();
    let generation = c.epoch();
    c.check(r)?;
    let e = c.entry(field(r, "vaultId")?)?;
    let path = field(r, "path")?;
    validate(path)?;
    let v = c.service(&e)?;
    let dir = e.path.join(CLIPS_DIR).join(path);
    if !v.list_folders().map_err(failed)?.iter().any(|p| p == path)
        || storage::folder_ticket(&dir).is_none()
    {
        return Err(missing());
    }
    if cmd == "folder_lock" {
        let anyway = r["unsaved"] == "close";
        let closing =
            s.ui.current()
                .map(|app| crate::flush::closing(app, "lock", anyway));
        if closing.as_ref().is_some_and(|f| f.held(anyway)) {
            return Err(privacy::lock_blocker("unsaved"));
        }
        return close(c, &e, s, Some(path), epoch);
    }
    if cmd == "folder_protection_status" {
        return status(s, c, &e, &v, path);
    }
    let unlock = cmd == "folder_unlock";
    let known = remembered(c, &e.vault_id, path)?;
    let spare = |id: &str| {
        catalog::directory(&c.base, &e.vault_id).map(|d| d.join("folders").join(id).join("spare"))
    };
    if unlock && v.keyed_folder_info(path).is_err() {
        let id = known.as_deref().ok_or_else(damaged)?;
        let pin = c.pin(id)?.ok_or_else(damaged)?;
        v.repair_folder(path, &pin, &spare(&pin.id().to_string())?)
            .map_err(|_| damaged())?;
    }
    let info = v.keyed_folder_info(path).map_err(|_| damaged())?;
    let id = info.id().to_string();
    if known.is_some_and(|old| old != id)
        || c.pin(&id)?.is_some_and(|pin| pin != info)
        || c.list()?.iter().any(|e| e.vault_id == id)
    {
        return Err(damaged());
    }
    let spare = spare(&id)?;
    if unlock && c.pin(&id)?.is_some() && spare.is_dir() {
        v.repair_folder(path, &info, &spare)
            .map_err(|_| damaged())?;
    }
    let ticket = v.folder_ticket(path).map_err(|_| damaged())?;
    let open = || folder_keys::folder_state(&e.path, path) == FolderState::Open;
    if !unlock && !open() {
        return Err(locked());
    }
    // No session or vault mutex during a password stretch or Windows prompt.
    let key = || authenticate(c, &v, path, &info, &r["current"]);
    let mut admitted = None;
    let mut replacement = None;
    let mut recovery = None;
    let mut blob = None;
    match cmd {
        "folder_unlock" => admitted = Some(authenticate(c, &v, path, &info, &r["with"])?),
        "folder_password_change" => {
            let next = field(r, "next")?;
            if r["current"]["passphrase"] == next || folder_keys::check_password(next).is_err() {
                return Err(ClipError::new(
                    "weak_passphrase",
                    "Choose five different random words and at least 20 characters.",
                ));
            }
            replacement = Some((
                "passphrase.age",
                key()?.wrap_passphrase(next).map_err(failed)?,
            ));
        }
        "folder_recovery_new" => recovery = Some(key()?.wrap_recovery().map_err(failed)?),
        "folder_recovery_cancel" | "folder_recovery_confirm" => (),
        "folder_hello_set" if r["enabled"] == true => {
            if r["current"]["kind"] == "hello" {
                return Err(wrong());
            }
            blob = Some(migration::hello_blob(key()?.as_ref())?);
        }
        "folder_hello_set" if r["enabled"] == false => (),
        _ => return Err(missing()),
    }
    let _turn = c.privacy.folder_turn.lock().map_err(failed)?;
    let guard = s.vault.lock().map_err(failed)?;
    c.check_session(&e.vault_id, epoch)?;
    if generation != c.epoch() || v.keyed_folder_info(path).ok().as_ref() != Some(&info) {
        return Err(changed());
    }
    if let Some(key) = admitted {
        remember(c, &e.vault_id, path, &info)?;
        v.keep_folder_spare(path, &spare).map_err(failed)?;
        v.admit_folder(ticket, key).map_err(|_| locked())?;
        s.library.vault_changed();
        drop(guard);
        if let Err(error) = crate::inbox::folder_unlocked(app, &e, path) {
            drop(_turn);
            close(c, &e, s, Some(path), epoch)?;
            return Err(error);
        }
        let tree = crate::library::documents::listing(s, "folders_tree", r)?;
        if let Some(app) = s.ui.current() {
            migration::folder_job::unlocked(app, path)?;
            crate::library::documents::hub::changed(
                app,
                &["folders", "clips", "tags", "categories", "home"],
            );
        }
        return Ok(tree);
    }
    if !open() {
        return Err(locked());
    }
    if cmd == "folder_hello_set" {
        if let Some(blob) = blob {
            c.db.lock()
                .map_err(failed)?
                .execute(
                    "INSERT OR REPLACE INTO hello VALUES(?,?)",
                    params![id, blob],
                )
                .map_err(failed)?;
        } else {
            migration::hello_drop(c, &id)?;
        }
        return status(s, c, &e, &v, path);
    }
    let mut pending = c.privacy.folder_recovery.lock().map_err(failed)?;
    if let Some((text, wrap)) = recovery {
        pending.insert(id, wrap);
        return Ok(json!({"recoveryKey":text.as_str()}));
    }
    if cmd == "folder_recovery_confirm" {
        let wrap = pending.get(&id).ok_or_else(missing)?;
        info.unlock_recovery(field(r, "recoveryKey")?.trim(), wrap)
            .map_err(|_| wrong())?;
        replacement = Some(("recovery.age", wrap.clone()));
    }
    if let Some((name, wrap)) = replacement {
        v.replace_folder_wrap(path, &info, name, &wrap)
            .map_err(failed)?;
        v.keep_folder_spare(path, &spare).map_err(failed)?;
    }
    if cmd.starts_with("folder_recovery_") {
        pending.remove(&id);
    }
    Ok(Value::Null)
}

macro_rules! commands {($($name:ident),*)=>{$(
#[tauri::command]
pub(crate) async fn $name(app:tauri::AppHandle,request:Value)->Reply<Value>{
    tauri::async_runtime::spawn_blocking(move || {
        let c = app.state::<Catalog>();
        let epoch = c.epoch();
        let state = app.state::<AppStateHandle>().clone_state().map_err(failed)?;
        let result = run(&app,&c,&state,stringify!($name),&request);
        if stringify!($name) != "folder_lock" && (epoch != c.epoch() || c.locked()) { return Err(changed()); }
        result
    }).await.map_err(failed)?
}
)*}}
commands!(
    folder_unlock,
    folder_lock,
    folder_protection_status,
    folder_password_change,
    folder_recovery_new,
    folder_recovery_confirm,
    folder_recovery_cancel,
    folder_hello_set
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::documents;
    use clipperfeed_core::WriteClipInput;
    use std::fs;
    use vault_crypto::hello::Fake;

    const MARK: &str = "PrivateMarker174862";
    const URL: &str = "https://example.test/privateaddress174862";
    const TAG: &str = "privatetag174862";
    const PICTURE: &[u8] = b"\x89PNG\r\n\x1a\nPrivatePicture174862";

    fn contains_marker(bytes: &[u8]) -> bool {
        [MARK, "privateaddress174862", TAG, "PrivatePicture174862"]
            .iter()
            .any(|marker| bytes.windows(marker.len()).any(|w| w == marker.as_bytes()))
    }

    fn leaks(path: &Path) -> bool {
        fs::read_dir(path).unwrap().any(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() {
                return leaks(&path);
            }
            contains_marker(&fs::read(path).unwrap())
        })
    }

    fn database_leaks(db: &rusqlite::Connection) -> bool {
        let mut tables = db.prepare("SELECT name FROM sqlite_master WHERE type='table' AND sql NOT LIKE 'CREATE VIRTUAL TABLE%'").unwrap();
        for name in tables.query_map([], |r| r.get::<_, String>(0)).unwrap() {
            let name = name.unwrap().replace('"', "\"\"");
            let mut stmt = db.prepare(&format!("SELECT * FROM \"{name}\"")).unwrap();
            let n = stmt.column_count();
            let mut rows = stmt.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                for i in 0..n {
                    use rusqlite::types::ValueRef;
                    if let ValueRef::Text(b) | ValueRef::Blob(b) = row.get_ref(i).unwrap() {
                        if contains_marker(b) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    #[test]
    fn sealed_folders_stores_and_late_reader() {
        for encrypted in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let base = temp.path();
            let planted = base.join("leak");
            fs::write(&planted, MARK).unwrap();
            assert!(leaks(base));
            fs::remove_file(planted).unwrap();
            let c = Catalog::open(base).unwrap();
            let e = c.register(&base.join("notes"), None).unwrap();
            let db_path = catalog::directory(base, &e.vault_id)
                .unwrap()
                .join("vault.db");
            let phrase = "violet orange red yellow green";
            if encrypted {
                let recovery = c
                    .initialize_with_hello(&e, Some(phrase), false)
                    .unwrap()
                    .unwrap();
                let key = c
                    .authenticate(
                        &e,
                        &json!({"kind":"recovery","recoveryKey":recovery.as_str()}),
                    )
                    .unwrap();
                let key = Arc::new(key);
                storage::bind(&e.path, &db_path, Some(key.clone()));
                *c.privacy.key.lock().unwrap() = Some(key);
            }
            let s =
                crate::build_state(db_path.clone(), Some(db_path.with_file_name("config.json")))
                    .unwrap();
            let db = storage::open(&db_path).unwrap();
            let v = c.service(&e).unwrap();
            fs::create_dir_all(e.path.join("clips/Private")).unwrap();
            let key = Arc::new(Vault::generate(uuid::Uuid::new_v4()).unwrap());
            let (recovery, wrap) = key.wrap_recovery().unwrap();
            v.seal_folder(
                "Private",
                key.clone(),
                &key.wrap_passphrase(phrase).unwrap(),
                &wrap,
            )
            .unwrap();
            *c.active.lock().unwrap() = Some(e.vault_id.clone());
            use tauri::test::{mock_builder, mock_context, noop_assets};
            let app = mock_builder()
                .manage(c)
                .manage(AppStateHandle(Arc::new(std::sync::Mutex::new(Some(s)))))
                .build(mock_context(noop_assets()))
                .unwrap();
            let c = app.state::<Catalog>();
            let s = app.state::<AppStateHandle>().clone_state().unwrap();
            let request = |cmd, mut args: Value| {
                args["vaultId"] = json!(e.vault_id);
                args["generation"] = json!(c.epoch());
                args["path"] = json!("Private");
                run(app.handle(), &c, &s, cmd, &args)
            };
            v.lock_folders();
            let current = json!({"kind":"recovery","recoveryKey":recovery.as_str()});
            request("folder_unlock", json!({"with":current})).unwrap();
            assert_eq!(
                remembered(&c, &e.vault_id, "Private").unwrap(),
                Some(key.info().id().to_string())
            );
            hello::pretend(Some(Arc::new(Fake::new())));
            let status = request(
                "folder_hello_set",
                json!({"enabled":true,"current":current}),
            )
            .unwrap();
            assert!(status["hello"] == true);
            request("folder_lock", json!({})).unwrap();
            request("folder_unlock", json!({"with":{"kind":"hello"}})).unwrap();
            request("folder_hello_set", json!({"enabled":false})).unwrap();
            hello::pretend(None);
            let new = request("folder_recovery_new", json!({"current":current})).unwrap();
            assert!(request("folder_recovery_confirm", current.clone()).is_err());
            request("folder_recovery_confirm", new.clone()).unwrap();
            assert!(authenticate(&c, &v, "Private", key.info(), &current).is_err());
            let saved = v
                .write_clip(&WriteClipInput {
                    title: "Page".into(),
                    url: URL.into(),
                    body: format!("Text {MARK} ![alt](https://example.test/{MARK}.png)"),
                    tags: vec![TAG.into()],
                    subdir: Some("Private".into()),
                    ..Default::default()
                })
                .unwrap();
            v.save_attachment("Private", "sample.png", PICTURE)
                .unwrap();
            let picture = || crate::library::vault_picture(&v, "clips/Private/sample.png");
            assert!(picture().is_some());
            s.library.captured(&saved, "Page");
            let req = json!({"id":saved.id,"draft":"one","markdown":MARK});
            documents::clip(&s, "draft_keep", &req).unwrap();
            let doc = documents::clip(&s, "clip_get", &req).unwrap();
            assert!(doc["sealed"] == true && doc["draft"]["markdown"] == MARK);
            let reader = crate::plugin_commands::clip_reader(s.vault.clone(), s.feed.stop.clone());
            let check_external = || {
                for body in [false, true] {
                    assert!(matches!(
                        reader(&saved.id, body),
                        Err(clipperfeed_plugin_host::HostError::NotFound)
                    ));
                }
                let call = |kind| {
                    crate::hub_pipe::dispatch_local(&s, kind, json!({"requestId":"probe","url":URL}))
                        .unwrap()["payload"].clone()
                };
                let lookup = call("page.lookup");
                assert_eq!(lookup["clipCount"], 0);
                assert!(lookup["clip"].is_null());
                let folders = call("listFolders");
                assert_eq!(folders["clips"], 0);
                let destinations = call("listDestinations");
                for list in [&folders["folders"], &destinations["destinations"]] {
                    assert!(list.as_array().unwrap().iter().any(|f| {
                        f == &json!({"path":"Private","protected":true})
                    }));
                }
            };
            check_external();
            let page = documents::listing(
                &s,
                "clips_page",
                &json!({"query":{"search":MARK},"limit":10}),
            )
            .unwrap();
            assert!(page["items"][0]["sealed"] == true);
            assert!(!database_leaks(&db));
            assert!(!leaks(base));
            if encrypted {
                for table in ["clip_index", "clip_history", "folded_clips_v2"] {
                    assert_eq!(
                        db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                            .get::<_, i64>(0))
                            .unwrap(),
                        0
                    );
                }
            }
            // Plant pre-conversion records and prove both the detector and the scrub.
            db.execute(
                "INSERT INTO bridge_operations(request_id,op_kind,request_json,result_json,created_at)
                 VALUES('before-protection','clip.save',?,?,'2026-12-01T00:00:00Z')",
                [
                    json!({"targetFolder":"Private","markdown":MARK}).to_string(),
                    json!({"itemId":saved.id}).to_string(),
                ],
            )
            .unwrap();
            db.execute(
                "UPDATE library_documents SET value=? WHERE kind='draft'",
                [req.to_string()],
            )
            .unwrap();
            assert!(database_leaks(&db));
            scrub(&s, "Private").unwrap();
            assert!(s.bridge_operations.lock().unwrap().get("before-protection").unwrap().is_none());
            assert!(!database_leaks(&db));
            assert!(!leaks(base));
            let before = c.session_epoch();
            {
                let (ready, waiting) = std::sync::mpsc::channel();
                let (finish, done) = std::sync::mpsc::channel();
                std::thread::scope(|readers| {
                    let (c, v, s) = (&c, &v, &s);
                    let slow = readers.spawn(move || {
                        let epoch = c.epoch();
                        let rows = s.library.rows(v).unwrap();
                        assert_eq!(rows.len(), 1);
                        ready.send(()).unwrap();
                        done.recv_timeout(std::time::Duration::from_secs(30))
                            .unwrap();
                        (epoch == c.epoch()).then_some(rows)
                    });
                    waiting
                        .recv_timeout(std::time::Duration::from_secs(30))
                        .unwrap();
                    let session = request("folder_lock", json!({})).unwrap();
                    assert!(session["state"] == "open" && session["generation"] == c.epoch());
                    finish.send(()).unwrap();
                    assert!(slow.join().unwrap().is_none());
                });
            }
            assert_eq!(before, c.session_epoch());
            check_external();
            assert!(picture().is_none());
            assert!(s.library.rows(&v).unwrap().is_empty());
            assert!(documents::clip(&s, "clip_get", &req).is_err());
            for cmd in ["clip_links", "clip_save", "draft_keep"] {
                assert!(documents::clip(&s, cmd, &req).is_err(), "{cmd}");
            }
            documents::clip(&s, "draft_drop", &req).unwrap();
            let hidden = documents::clip(&s, "clip_by_title", &json!({"title":"Page"})).unwrap();
            assert!(hidden.is_null());
            let page = documents::listing(
                &s,
                "clips_page",
                &json!({"query":{"search":MARK},"limit":10}),
            )
            .unwrap();
            assert_eq!(page["items"], json!([]));
            assert!(!database_leaks(&db));
            assert!(!database_leaks(&c.db.lock().unwrap()));
            assert!(!leaks(base));
            let tree = documents::listing(&s, "folders_tree", &json!({})).unwrap();
            assert!(tree["folders"]
                .as_array()
                .unwrap()
                .iter()
                .any(|x| x["path"] == "Private" && x["protection"] == "locked" && x["clips"] == 0));
            fs::remove_file(e.path.join("clips/Private/.clipperfeed/folder.json")).unwrap();
            request(
                "folder_unlock",
                json!({"with":{"kind":"recovery","recoveryKey":new["recoveryKey"]}}),
            )
            .unwrap();
            let doc = documents::clip(&s, "clip_get", &req).unwrap();
            assert!(doc["draft"]["markdown"] == MARK);
            documents::release_folder_drafts(&s, &key).unwrap();
            let released: String = db.query_row(
                "SELECT json_extract(value,'$.markdown') FROM library_documents WHERE kind='draft' AND id=?",
                [&saved.id], |row| row.get(0),
            ).unwrap();
            assert!(released == MARK);
            v.lock_folders();
            drop(s);
            drop(db);
            if encrypted {
                storage::bind(&e.path, &db_path, None);
            }
        }
    }
}
