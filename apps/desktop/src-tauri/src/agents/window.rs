use super::*;
use crate::catalog::Catalog;
use clipperfeed_core::agent_scope::{ChosenFolder, FolderMode, MemoryChoice, MEMORY_FOLDER};
use clipperfeed_core::folder_keys::FolderState;
use serde_json::{json, Value};
use tauri::Manager;
fn invalid() -> ClipError {
    ClipError::new("invalid_input", "Check the key settings.")
}
fn missing() -> ClipError {
    ClipError::new("not_found", "Key not found.")
}
fn level(acts: &Value) -> Reply<AccessLevel> {
    let a = acts.as_array().ok_or_else(invalid)?;
    if a.is_empty()
        || a.iter().any(|v| {
            !matches!(
                v.as_str(),
                Some("read_clips" | "search" | "save_clips" | "manage_feeds")
            )
        })
    {
        return Err(invalid());
    }
    Ok(
        if a.iter().any(|v| v == "save_clips" || v == "manage_feeds") {
            AccessLevel::Change
        } else {
            AccessLevel::Read
        },
    )
}
fn stale() -> ClipError {
    ClipError::new("stale", "A folder changed while this was open. Look at your choice again.")
}

/// The open vault, as far as keys need it: the store that knows its folders,
/// and how to ask whether a folder is protected.
struct OpenVault {
    hub: AgentHub,
    id: String,
    root: std::path::PathBuf,
}

impl OpenVault {
    fn of(access: &AgentAccess) -> Option<Self> {
        let hub = access.ready().ok()?.hub.clone();
        let id = hub.access.vault_id()?.to_owned();
        let root = {
            let vault = hub.state.vault.lock().ok()?;
            crate::services::vault_root(&vault).ok()?.to_path_buf()
        };
        Some(Self { hub, id, root })
    }

    fn clips(&self) -> std::path::PathBuf {
        self.root.join(clipperfeed_core::CLIPS_DIR)
    }

    fn state(&self, folder: &str) -> FolderState {
        (self.hub.folder_state)(&self.root, folder)
    }

    /// The word the window uses for the state of a folder.
    fn shown(&self, folder: &str) -> &'static str {
        match self.state(folder) {
            FolderState::Normal => "normal",
            FolderState::Locked => "locked",
            FolderState::Open => "open",
        }
    }

    fn memory_choice(&self, wanted: bool) -> MemoryChoice {
        match (wanted, self.state(MEMORY_FOLDER)) {
            (false, _) => MemoryChoice::No,
            (true, FolderState::Normal) => MemoryChoice::Yes,
            (true, _) => MemoryChoice::YesAlsoProtected,
        }
    }

    /// The folders the form offers. Memory has its own checkbox.
    fn folders(&self) -> Reply<Value> {
        let paths = {
            let vault = self.hub.state.vault.lock().map_err(ClipError::other)?;
            vault.list_folders().map_err(failed)?
        };
        let items: Vec<Value> = paths.iter().filter(|path| !clipperfeed_core::agent_scope::is_memory(path))
            .map(|path| json!({ "path": path, "protection": self.shown(path) })).collect();
        Ok(json!({ "vaultId": self.id, "items": items, "memory": self.shown(MEMORY_FOLDER) }))
    }

    /// What a key reaches here right now, with folder names.
    fn scope(&self, key_id: &str) -> Value {
        let live = self.hub.access.live_scope(key_id, &self.clips(), &self.hub.protected());
        let folders: Vec<Value> = live.scope.folders.iter().map(|folder| json!({
            "path": folder.path, "protection": self.shown(&folder.path),
            "left": !folder.as_protected && self.state(&folder.path) != FolderState::Normal,
        })).collect();
        let memory = match live.scope.memory {
            MemoryChoice::No => false,
            MemoryChoice::Yes => self.state(MEMORY_FOLDER) == FolderState::Normal,
            MemoryChoice::YesAlsoProtected => true,
        };
        json!({ "vaultId": self.id, "mode": live.scope.mode.stored(), "memory": memory,
            "chosen": folders.len() + live.gone, "gone": live.gone, "folders": folders })
    }
}

/// What a key reaches in each of its vaults. Folder names only for the open
/// vault: the names of the others stay in their own databases.
fn scopes(store: &AgentAccessStore, open: Option<&OpenVault>, key_id: &str, vaults: &Value) -> Reply<Value> {
    let mut list = vec![];
    for vault in vaults.as_array().into_iter().flatten().filter_map(Value::as_str) {
        list.push(match open.filter(|open| open.id == vault) {
            Some(open) => open.scope(key_id),
            None => match store.stored_scope(key_id, vault).map_err(failed)? {
                Some(stored) => json!({ "vaultId": vault, "mode": stored.mode.stored(), "memory": stored.memory != MemoryChoice::No,
                    "chosen": stored.chosen, "gone": null, "folders": null }),
                // Nothing stored, or damaged: the key reaches nothing there.
                None => json!({ "vaultId": vault, "mode": "only", "memory": false, "chosen": 0, "gone": null, "folders": null }),
            },
        });
    }
    Ok(json!(list))
}

/// One vault of the `scopes` a form sent.
struct Wanted {
    vault: String,
    mode: FolderMode,
    memory: bool,
    /// (path, the protection the form showed). `None` keeps the stored folders.
    folders: Option<Vec<(String, String)>>,
}

/// Read the `scopes` of a request and refuse them, before anything is saved,
/// when the form showed a folder differently from how it is now.
fn wanted(r: &Value, vaults: &Value, open: Option<&OpenVault>) -> Reply<Option<Vec<Wanted>>> {
    let Some(given) = r.get("scopes").filter(|given| !given.is_null()) else { return Ok(None) };
    let mut list = vec![];
    for one in given.as_array().ok_or_else(invalid)? {
        let vault = one["vaultId"].as_str().ok_or_else(invalid)?.to_owned();
        let listed = vaults.as_array().is_some_and(|ids| ids.iter().any(|id| *id == vault.as_str()));
        if !listed || list.iter().any(|known: &Wanted| known.vault == vault) {
            return Err(invalid());
        }
        let mode = one["mode"].as_str().and_then(FolderMode::from_stored).ok_or_else(invalid)?;
        let memory = one["memory"].as_bool().ok_or_else(invalid)?;
        let mut folders = None;
        if let Some(open) = open.filter(|open| open.id == vault) {
            if one["memoryProtection"].as_str().is_some_and(|seen| seen != open.shown(MEMORY_FOLDER)) {
                return Err(stale());
            }
            if let Some(chosen) = one.get("folders").filter(|chosen| !chosen.is_null()) {
                let existing = {
                    let vault = open.hub.state.vault.lock().map_err(ClipError::other)?;
                    vault.list_folders().map_err(failed)?
                };
                let mut paths = vec![];
                for folder in chosen.as_array().ok_or_else(invalid)? {
                    let path = folder["path"].as_str().ok_or_else(invalid)?;
                    let seen = folder["protection"].as_str().ok_or_else(invalid)?;
                    if !existing.iter().any(|known| known == path) || seen != open.shown(path) {
                        return Err(stale());
                    }
                    paths.push((path.to_owned(), seen.to_owned()));
                }
                folders = Some(paths);
            }
        } else if one.get("folders").is_some_and(|chosen| !chosen.is_null()) {
            // Folders can only be chosen in the vault that is open.
            return Err(stale());
        }
        list.push(Wanted { vault, mode, memory, folders });
    }
    Ok(Some(list))
}

/// Save what the form chose. A vault of the key that is not named keeps what
/// it has, and a vault that never got a choice reaches nothing.
fn save_scopes(store: &AgentAccessStore, open: Option<&OpenVault>, key_id: &str, wanted: &[Wanted]) -> Reply<()> {
    for one in wanted {
        match (open.filter(|open| open.id == one.vault), &one.folders) {
            (Some(open), Some(folders)) => {
                let chosen: Vec<ChosenFolder> = folders.iter()
                    .map(|(path, seen)| ChosenFolder { path: path.clone(), as_protected: seen != "normal" }).collect();
                open.hub.access.set_scope(key_id, one.mode, open.memory_choice(one.memory), &open.clips(), &chosen, &open.hub.protected())
                    // A folder that left between the check and now.
                    .map_err(|_| stale())?;
            }
            (open, _) => {
                let kept = store.stored_scope(key_id, &one.vault).map_err(failed)?.map(|stored| stored.memory);
                let memory = match (one.memory, open, kept) {
                    (false, ..) => MemoryChoice::No,
                    (true, Some(open), _) => open.memory_choice(true),
                    // Chosen as protected before, in a vault that is not open now.
                    (true, None, Some(MemoryChoice::YesAlsoProtected)) => MemoryChoice::YesAlsoProtected,
                    (true, None, _) => MemoryChoice::Yes,
                };
                store.set_scope_mode(key_id, &one.vault, one.mode, memory, false).map_err(failed)?;
            }
        }
    }
    Ok(())
}

fn describe(store: &AgentAccessStore, open: Option<&OpenVault>, k: AgentKey) -> Reply<Value> {
    let mut key = json!(k);
    key["scopes"] = json!([]);
    if let Some((a, v)) = store.policy(&k.id).map_err(failed)? {
        key["acts"] = serde_json::from_str(&a).map_err(|_| invalid())?;
        key["vaults"] = serde_json::from_str(&v).map_err(|_| invalid())?;
        key["scopes"] = scopes(store, open, &k.id, &key["vaults"])?;
    } else {
        key["acts"] = if k.access == AccessLevel::Change {
            json!(["read_clips", "search", "save_clips", "manage_feeds"])
        } else {
            json!(["read_clips", "search"])
        };
        // An older grant can only be identified when its vault is opened.
        key["vaults"] = json!([]);
    }
    Ok(key)
}
pub(crate) async fn window(app: &tauri::AppHandle, cmd: &str, r: &Value) -> Reply<Value> {
    let access = app.state::<AgentAccess>();
    let c = app.state::<Catalog>();

    if cmd == "agent_client_setup" {
        agent_open_editor(
            access,
            serde_json::from_value(r["client"].clone()).map_err(|_| invalid())?,
        )
        .await
        .map_err(|_| ClipError::new("unsupported", "Could not open the editor."))?;
        return Ok(Value::Null);
    }
    service(&access, &c, cmd, r).await
}
pub(crate) async fn service(
    access: &AgentAccess,
    c: &Catalog,
    cmd: &str,
    r: &Value,
) -> Reply<Value> {
    let store = AgentAccessStore::open(&c.app_db()).map_err(failed)?;
    let open = OpenVault::of(access);
    let open = open.as_ref();
    if cmd == "agents_set" {
        // Port-only edits also write the enabled flag. Serialize the whole read-modify-write.
        let policy = agent_tools::POLICY.write().await;
        let mut settings = store.settings().map_err(failed)?;
        if let Some(v) = r.get("port") {
            settings.port = v
                .as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .filter(|p| *p >= MIN_PORT)
                .ok_or_else(invalid)?;
        }
        if let Some(v) = r.get("enabled") {
            settings.enabled = v.as_bool().ok_or_else(invalid)?;
        }
        store.save_settings(settings).map_err(failed)?;
        drop(policy);
        if let Ok(inner) = access.ready() {
            inner.apply().await?;
        }
    }
    let mut undo = Value::Null;
    if cmd.starts_with("agent_key_") {
        let _policy = agent_tools::POLICY.write().await;
        if cmd == "agent_key_remove" {
            let id = r["id"].as_str().ok_or_else(invalid)?;
            // A missing vault or unreadable old policy can prevent Undo, never revocation.
            let previous = store
                .keys()
                .map_err(failed)?
                .into_iter()
                .find(|k| k.id == id)
                .ok_or_else(missing)?;
            let previous = describe(&store, open, previous).ok();
            if previous.as_ref().is_some_and(|v| v["acts"] == json!([])) {
                return Err(missing());
            }
            store
                .set_policy(id, AccessLevel::Read, "[]", "[]")
                .map_err(failed)?;
            // set_policy replaces the row on every restore and removal.
            let removal: i64 = c.db.lock().map_err(crate::catalog::failed)?
                .query_row("SELECT rowid FROM agent_policy WHERE id=?1", [id], |row| row.get(0))
                .map_err(crate::catalog::failed)?;
            let removed = id.to_string();
            let db = c.app_db();
            if let Some(previous) = previous.filter(|v| v["vaults"] != json!([])) {
                undo = crate::undo::keep("", "agent_key_remove_undo", previous)?;
            }
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(31)).await;
                if let Ok(db) = rusqlite::Connection::open(db) {
                    let _ = db.execute(
                        "DELETE FROM agent_keys WHERE id=?1 AND id IN
                         (SELECT id FROM agent_policy WHERE rowid=?2 AND acts='[]')",
                        rusqlite::params![removed, removal],
                    );
                    let _ = db.execute(
                        "DELETE FROM agent_policy WHERE id NOT IN (SELECT id FROM agent_keys)",
                        [],
                    );
                    // The folders the key named waited for an undo. They go with it.
                    for table in ["agent_scope", "agent_scope_folders"] {
                        let _ = db.execute(
                            &format!("DELETE FROM {table} WHERE key_id NOT IN (SELECT id FROM agent_keys)"),
                            [],
                        );
                    }
                }
            });
        } else {
            let previous = if cmd == "agent_key_remove_undo" {
                crate::undo::take("", cmd, r["token"].as_str().ok_or_else(invalid)?)?
            } else if cmd == "agent_key_add" {
                Value::Null
            } else {
                let key = store
                    .keys()
                    .map_err(failed)?
                    .into_iter()
                    .find(|k| r["id"] == k.id)
                    .ok_or_else(missing)?;
                let v = describe(&store, open, key)?;
                if v["acts"] == json!([]) || v["vaults"] == json!([]) {
                    return Err(missing());
                }
                v
            };
            let acts = if cmd == "agent_key_remove_undo" {
                &previous["acts"]
            } else {
                r.get("acts").unwrap_or(&previous["acts"])
            };
            let vaults = if cmd == "agent_key_remove_undo" {
                &previous["vaults"]
            } else {
                r.get("vaults").unwrap_or(&previous["vaults"])
            };
            let allowed = c.list()?;
            let ids = vaults.as_array().ok_or_else(invalid)?;
            if ids.is_empty()
                || ids
                    .iter()
                    .any(|id| !allowed.iter().any(|e| *id == e.vault_id))
            {
                return Err(invalid());
            }
            let grant = level(acts)?;
            // Checked before anything is saved: a form that is out of date changes nothing.
            let chosen = if cmd == "agent_key_remove_undo" { None } else { wanted(r, vaults, open)? };
            if cmd == "agent_key_add" {
                let (k, secret) = store
                    .create_key(r["name"].as_str().ok_or_else(invalid)?, grant)
                    .map_err(failed)?;
                if let Err(e) =
                    store.set_policy(&k.id, grant, &acts.to_string(), &vaults.to_string())
                {
                    store.revoke_key(&k.id).map_err(failed)?;
                    return Err(failed(e));
                }
                // A vault without a choice reaches nothing, so a key is never wider than what was asked.
                if let Err(e) = save_scopes(&store, open, &k.id, chosen.as_deref().unwrap_or_default()) {
                    store.revoke_key(&k.id).map_err(failed)?;
                    return Err(e);
                }
                return Ok(json!({"key":describe(&store,open,k)?,"secret":secret}));
            }
            let id = previous["id"].as_str().ok_or_else(missing)?;
            store
                .set_policy(id, grant, &acts.to_string(), &vaults.to_string())
                .map_err(failed)?;
            save_scopes(&store, open, id, chosen.as_deref().unwrap_or_default())?;
        }
    }
    let settings = store.settings().map_err(failed)?;
    let mut view = if let Ok(inner) = access.ready() {
        json!(inner.view().await?)
    } else {
        json!({"enabled":settings.enabled,"running":false,"port":settings.port,"address":address(settings.port),"problem":null})
    };
    let mut keys = vec![];
    for k in store.keys().map_err(failed)? {
        let v = describe(&store, open, k)?;
        if v["acts"] != json!([]) {
            keys.push(v)
        }
    }
    view["keys"] = json!(keys);
    view["folders"] = match open {
        Some(open) => open.folders()?,
        None => Value::Null,
    };
    Ok(if cmd == "agent_key_remove" {
        json!({"access":view,"undo":undo})
    } else {
        view
    })
}

#[test]
fn window_grants_follow_the_selected_vault() {
    use clipperfeed_core::agent_access::{AccessLevel, AgentAccessStore};
    let dir = tempfile::tempdir().unwrap();
    let path = |id: &str| {
        let p = dir.path().join(id);
        std::fs::create_dir(&p).unwrap();
        p.join("vault.db")
    };
    let db = dir.path().join("app.db");
    let one = AgentAccessStore::open_scoped(&db, &path("one")).unwrap();
    let two = AgentAccessStore::open_scoped(&db, &path("two")).unwrap();
    let store = AgentAccessStore::open(&db).unwrap();
    let (key, secret) = store.create_key("test", AccessLevel::Read).unwrap();
    store
        .save_settings(clipperfeed_core::agent_access::AgentSettings {
            enabled: true,
            port: 43118,
        })
        .unwrap();
    store
        .set_policy(&key.id, AccessLevel::Read, r#"["search"]"#, r#"["two"]"#)
        .unwrap();
    assert!(one.verify(&secret).unwrap().is_none());
    let grant = two.verify(&secret).unwrap().unwrap();
    store
        .set_policy(&key.id, AccessLevel::Read, "[]", "[]")
        .unwrap();
    assert!(!two.still_allowed(&grant).unwrap());
}
