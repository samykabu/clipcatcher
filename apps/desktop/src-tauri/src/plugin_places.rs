//! Cutting mat commands use one request object and return only public errors.
use crate::{plugin_commands::PluginHostState, AppStateHandle};
use clipperfeed_plugin_host::{
    catalog::cached, declarations::rows, views::*, Catalog, PluginRuntime,
};
use serde_json::{json, Value as V};
use std::{
    io::Write,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tauri::{Emitter, State};
type Reply = Result<V, V>;
fn err(code: &str) -> V {
    let message = match code {
        "catalog_unavailable" => "The catalog is not available yet.",
        "offline" => "Could not reach the catalog.",
        "not_found" => "This item is no longer available.",
        "vault_changed" => "The open vault changed.",
        "vault_locked" => "Unlock the vault first.",
        "not_allowed" => "Allow this plugin in this vault first.",
        "conflict" => "The permissions changed. Review them again.",
        "already_exists" => "This already exists.",
        "cancelled" => "Cancelled.",
        "plugin_failed" => "The plugin could not finish.",
        "stale_cursor" => "The list changed. Reload it.",
        _ => "Check the request and try again.",
    };
    json!({"code":code,"message":message})
}
fn invalid<T>(_: T) -> V {
    err("invalid_input")
}
fn failed<T>(_: T) -> V {
    err("plugin_failed")
}
fn missing<T>(_: T) -> V {
    err("not_found")
}
fn text<'a>(r: &'a V, k: &str) -> Result<&'a str, V> {
    r[k].as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| err("invalid_input"))
}
fn active(handle: &AppStateHandle) -> Result<String, V> {
    let state = handle.clone_state().map_err(|_| err("vault_locked"))?;
    let v = state.vault.lock().map_err(failed)?;
    v.portable_id().map_err(|_| err("vault_locked"))
}
pub fn bind(host: &PluginHostState, vault: Arc<Mutex<clipperfeed_core::VaultService>>) {
    let vault=Arc::downgrade(&vault);
    host.runtime
        .bind_vault(Arc::new(move || vault.upgrade()?.lock().ok()?.portable_id().ok()));
}
macro_rules! commands {
 ($($name:ident),*)=>{$(
 #[tauri::command]
 pub async fn $name(app:tauri::AppHandle,handle:State<'_,AppStateHandle>,fallback:State<'_,PluginHostState>,request:Option<V>)->Reply{
 let catalog=tauri::Manager::state::<crate::catalog::Catalog>(&app);
 let epoch=catalog.epoch();
 let request=request.unwrap_or(json!({}));
 let scoped=request.get("vaultId").is_some_and(|id| !id.is_null()) ||
     matches!(stringify!($name),"plugin_allow"|"plugin_take_back"|"plugin_options_remember"|"contributions"|"plugin_run"|"plugin_preview");
 let host=crate::session::Current::<PluginHostState>::get(&app);
 if scoped && (host.is_none() || catalog.locked()) { return Err(err("vault_locked")); }
 let rt=Arc::clone(&host.as_deref().unwrap_or(&fallback).runtime);
 let state=AppStateHandle(Arc::new(Mutex::new(handle.clone_state().ok())));
 let app=app.clone();
 let result=
  tauri::async_runtime::spawn_blocking(move||{
  let current=tauri::Manager::state::<crate::catalog::Catalog>(&app);
  // Commands of the app itself have no session and may run while a vault is locked.
  if scoped && (current.epoch()!=epoch || state.clone_state().map_err(failed)?.feed.stop.is_cancelled()){return Err(err("vault_changed"))}
  dispatch(stringify!($name),&app,&state,&rt,&request)
  }).await.map_err(failed)?;
  if scoped && (catalog.epoch()!=epoch || catalog.locked()){return Err(err("vault_changed"))}
 result
 }
 )*};
}
commands!(
    plugins_list,
    plugin_get,
    plugin_add_folder,
    plugin_set_enabled,
    plugin_delete,
    plugin_delete_undo,
    plugin_allow,
    plugin_take_back,
    plugin_update_check,
    plugin_update,
    plugin_settings_set,
    plugin_options_remember,
    contributions,
    contribution_pin,
    plugin_run,
    plugin_run_cancel,
    plugin_preview,
    plugin_file_save,
    catalog_status,
    catalog_refresh,
    catalog_page,
    catalog_entry,
    catalog_install
);

static RUN: Mutex<Option<(String, Arc<AtomicBool>)>> = Mutex::new(None);
static FILE: Mutex<Option<(String, String, String, String)>> = Mutex::new(None);
/// How long Undo can bring a deleted plugin back. The window offers it for
/// 10 s after the answer arrives (`toast` in `overlays.tsx`); the second more
/// is for the way there and back.
const UNDO_SECONDS: u32 = 11;
static OFFLINE: AtomicBool = AtomicBool::new(false);

#[test]
fn review_cancel_keeps_registration_until_exit() {
    let flag = Arc::new(AtomicBool::new(false));
    *RUN.lock().unwrap() = Some(("test".into(), flag.clone()));
    close_session();
    assert!(flag.load(Ordering::Acquire));
    assert!(RUN.lock().unwrap().take().is_some());
}

/// How long the timer of a removal sleeps. `left_ms` is what the clock says
/// is left until the end that was answered, between 11 and 12 s when the clock
/// is steady. The clock may have been set since, so it is only believed
/// inside those bounds: Undo never gets less than was promised.
fn undo_sleep(left_ms: i64) -> std::time::Duration {
    let (least, most) = (i64::from(UNDO_SECONDS) * 1000, i64::from(UNDO_SECONDS + 1) * 1000);
    std::time::Duration::from_millis(left_ms.clamp(least, most) as u64)
}

/// Uninstall the plugin whose time for Undo is over: the removal that
/// `token` was given for. A timer ends only its own removal, never by the
/// clock, so a clock that was set back cannot take the Undo of a plugin that
/// was removed later. The wait is in the app's database, so this needs no
/// session and holds on to none: a vault switch can neither lose the removal
/// nor be kept waiting by it. A plugin that waits is loaded nowhere. The open
/// vault lets go of its rows when its plugins are listed next, every other
/// vault when it opens. Gives the plugins that are gone.
///
/// `timer` is what keeps a vault that opens from finishing this removal. It
/// ends here, with the timer, on every way out: when the registry cannot be
/// opened or refuses the change, and when this panics. The next vault that
/// opens then finishes what this could not.
fn finish_removal(timer: clipperfeed_plugin_host::RemovalTimer, registry: &Path, managed: &Path, plugin_id: &str, token: &str) -> Vec<String> {
    use clipperfeed_plugin_host::StoreError::NotFound;
    let _timer = timer;
    let Ok(store) = clipperfeed_plugin_host::PluginStore::open(registry, managed) else { return Vec::new() };
    let mut ended = store.end_removal(plugin_id, token).unwrap_or_default();
    ended.retain(|id| matches!(store.uninstall(id), Ok(()) | Err(NotFound(_))));
    ended
}

/// Review 7: the timer of a removal could not reach the registry when its
/// time came. The timer is over, so nothing keeps the removal for it: the
/// next vault that opens finishes it. Until the timer ended, opening a vault
/// did not, whatever the clock said.
#[test]
fn review_a_timer_that_failed_leaves_its_removal_to_the_next_vault() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let open = |vault: &str| crate::plugin_commands::init_plugin_host(root, root.join(format!("{vault}.db"))).unwrap().0.runtime;
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../crates/plugin-host/tests/fixtures/echo-plugin");
    let (registry, managed) = (root.join("app.db"), root.join("plugins"));
    let a = open("a");
    let id = a.store().install_from_folder(&fixture).unwrap().plugin_id;
    let (_, timer) = a.remove_with_undo(&id, "token", UNDO_SECONDS).unwrap();
    a.store().conn().execute("UPDATE plugin_removing SET expires_at=1", []).unwrap();
    drop(a);
    let b = open("b");
    assert!(managed.join(&id).exists(), "a vault that opened ended the Undo by the clock");
    drop(b);

    // The registry cannot be opened this once: its place is below a file.
    std::fs::write(root.join("file"), "").unwrap();
    assert!(finish_removal(timer, &root.join("file").join("app.db"), &managed, &id, "token").is_empty());
    assert!(managed.join(&id).exists());
    // It can again, and the next vault opens.
    let b = open("b");
    assert!(!managed.join(&id).exists(), "the removal still waits for a timer that is gone");
    assert_eq!(b.undo_removal("token").unwrap(), None);
    assert!(clipperfeed_plugin_host::PluginStore::open(&registry, &managed).unwrap().due_removals(i64::MAX).unwrap().is_empty());
}

/// The clock was set back between two removals. The timer of the first one
/// knows a later end than the second removal has; it must leave that one alone.
#[test]
fn review_a_removal_timer_ends_only_its_own_removal() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, managed) = (dir.path().join("app.db"), dir.path().join("plugins"));
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../crates/plugin-host/tests/fixtures/echo-plugin");
    let store = clipperfeed_plugin_host::PluginStore::open(&registry, &managed).unwrap();
    let manifest = std::fs::read_to_string(fixture.join("manifest.json")).unwrap();
    for id in ["dev.test.first", "dev.test.second"] {
        let folder = dir.path().join(id);
        std::fs::create_dir(&folder).unwrap();
        std::fs::copy(fixture.join("echo_plugin.wasm"), folder.join("echo_plugin.wasm")).unwrap();
        std::fs::write(folder.join("manifest.json"), manifest.replace("dev.clipperfeed.echo", id)).unwrap();
        assert_eq!(store.install_from_folder(&folder).unwrap().plugin_id, id);
    }
    // 1000 is the end of the first removal. The clock goes back; the second ends "earlier".
    store.remove_later("dev.test.first", "first", 1000).unwrap();
    store.remove_later("dev.test.second", "second", 900).unwrap();
    let timer = clipperfeed_plugin_host::RemovalTimer::start;

    // A timer whose removal was undone in time ends nothing.
    assert!(finish_removal(timer("undone"), &registry, &managed, "dev.test.first", "undone").is_empty());
    assert_eq!(finish_removal(timer("first"), &registry, &managed, "dev.test.first", "first"), ["dev.test.first"]);
    assert!(!managed.join("dev.test.first").exists());
    assert!(managed.join("dev.test.second").exists(), "the second plugin went with the first");
    assert_eq!(store.keep_after_all("second").unwrap().as_deref(), Some("dev.test.second"), "its Undo was cut short");
    assert!(store.get_instance("dev.test.second").unwrap().is_some());
    // The second timer comes after its Undo: nothing is left for it.
    assert!(finish_removal(timer("second"), &registry, &managed, "dev.test.second", "second").is_empty());
    assert!(store.get_instance("dev.test.second").unwrap().is_some());

    // The clock cannot shorten the sleep below the time for Undo, nor stretch it.
    let s = std::time::Duration::from_secs;
    assert_eq!(undo_sleep(-3_600_000), s(11));
    assert_eq!(undo_sleep(11_400), std::time::Duration::from_millis(11_400));
    assert_eq!(undo_sleep(3_600_000), s(12));
}

pub(crate) fn close_session() {
    if let Some((_,cancel)) = RUN.lock().unwrap().as_ref() { cancel.store(true, Ordering::Release); }
    FILE.lock().unwrap().take();
}
fn same_set(a: &V, b: &V) -> bool {
    a.is_array() && rows(a).len() == rows(b).len() && rows(b).iter().all(|v| rows(a).contains(v))
}
fn consent(r: &V, id: &str, vault: &str, permissions: &V) -> Result<(), V> {
    if r["pluginId"] != id
        || r["vaultId"] != vault
        || !same_set(&r["capabilities"], &permissions["capabilities"])
        || !same_set(&r["hosts"], &permissions["hosts"])
        || !matches!(r["keep"].as_str(), Some("once" | "always"))
    {
        return Err(err("conflict"));
    }
    Ok(())
}
fn dispatch(
    op: &str,
    app: &tauri::AppHandle,
    handle: &AppStateHandle,
    rt: &Arc<PluginRuntime>,
    r: &V,
) -> Reply {
    let id = r["pluginId"].as_str().unwrap_or("");
    let named = r["vaultId"].as_str();
    let current = active(handle).ok();
    {
        let mut file = FILE.lock().map_err(failed)?;
        if file
            .as_ref()
            .is_some_and(|(_, v, _, _)| Some(v) != current.as_ref())
        {
            *file = None
        }
    }
    rt.store()
        .clear_session(current.as_deref().unwrap_or(""))
        .map_err(failed)?;
    if named.is_some() && named != current.as_deref() {
        if current.is_none() {
            return Err(err("vault_locked"));
        }
        let mut error = err("vault_changed");
        error["detail"] = json!({"kind":"vault","openVaultId":current});
        return Err(error);
    }
    let vault = || named.ok_or_else(|| err("invalid_input"));
    let detail = |id: &str| -> Reply {
        let mut d = rt.detail(named, id).map_err(missing)?;
        if let Some(v) = named {
            let s = handle.clone_state().map_err(failed)?;
            let guard = s.vault.lock().map_err(failed)?;
            let name = guard
                .vault_path()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
                .unwrap_or(v);
            d["allowances"] = json!([{"vaultId":v,"vaultName":name,"locked":false,"allowedAt":rt.store().preferences(v,id,"approval").map_err(failed)?["at"]}]);
        }
        Ok(d)
    };
    let changed = |id: &str| {
        let _ = app.emit("plugins-changed", json!({"pluginId":id}));
    };
    let list = || -> Result<Vec<V>, V> {
        // A plugin that waits to be removed is not among them, and one that is
        // gone leaves nothing in the open vault.
        let installed = {
            let store = rt.store();
            store.forget_removed().map_err(failed)?;
            store.list_instances().map_err(failed)?
        };
        installed.iter().map(|i| detail(&i.plugin_id)).collect()
    };
    match op {
        "plugins_list" => Ok(V::Array(list()?)),
        "plugin_get" => detail(id),
        "plugin_add_folder" => {
            let m = rt
                .store()
                .install_from_folder(Path::new(text(r, "folder")?))
                .map_err(|e| {
                    if matches!(e, clipperfeed_plugin_host::StoreError::Duplicate(_)) {
                        err("already_exists")
                    } else {
                        invalid(e)
                    }
                })?;
            changed(&m.plugin_id);
            detail(&m.plugin_id)
        }
        "plugin_set_enabled" => {
            if r["enabled"].as_bool().ok_or_else(|| invalid(()))? {
                rt.enable(id).map_err(|_| err("not_allowed"))?;
            } else {
                rt.disable(id).map_err(missing)?;
            }
            changed(id);
            detail(id)
        }
        "plugin_delete" => {
            let d = detail(id)?;
            if d["bundled"] == true {
                return Err(err("not_allowed"));
            }
            let token = uuid::Uuid::new_v4().to_string();
            let (expires, timer) = rt.remove_with_undo(id, &token, UNDO_SECONDS).map_err(missing)?;
            let (later, registry, managed) = {
                let store = rt.store();
                (app.clone(), store.conn().path().map(std::path::PathBuf::from), store.managed_root().to_owned())
            };
            if let Some(registry) = registry {
                let (removed, token) = (id.to_owned(), token.clone());
                std::thread::spawn(move || {
                    std::thread::sleep(undo_sleep(expires * 1000 - chrono::Utc::now().timestamp_millis()));
                    for id in finish_removal(timer, &registry, &managed, &removed, &token) {
                        let _ = later.emit("plugins-changed", json!({"pluginId":id}));
                    }
                });
            }
            changed(id);
            Ok(json!({"undo":{"token":token,"expiresAt":expires}}))
        }
        "plugin_delete_undo" => {
            let key = rt
                .undo_removal(text(r, "token")?)
                .map_err(failed)?
                .ok_or_else(|| missing(()))?;
            changed(&key);
            detail(&key)
        }
        "plugin_allow" => {
            let v = vault()?;
            let m = rt.manifest(id).map_err(missing)?;
            consent(r, id, v, &clipperfeed_plugin_host::catalog::permissions(&m))?;
            if r["keep"] == "once" {
                rt.approve_once(v, &m)
            } else {
                rt.approve(v, id, &m.version, &m.approval())
            }
            .map_err(failed)?;
            changed(id);
            detail(id)
        }
        "plugin_take_back" => {
            rt.store()
                .forget(vault()?, id, "approval")
                .map_err(failed)?;
            rt.disable(id).map_err(failed)?;
            changed(id);
            detail(id)
        }
        "plugin_settings_set" | "plugin_options_remember" => {
            let m = rt.manifest(id).map_err(missing)?;
            let store = rt.store();
            let values = &r["values"];
            let answer = if op == "plugin_options_remember" {
                let v = vault()?;
                if values.is_null() {
                    store.forget(v, id, "options").map_err(failed)?;
                } else {
                    store
                        .fields(v, &m, "options", Some(values))
                        .map_err(invalid)?;
                }
                V::Null
            } else {
                let saved = match named {
                    Some(v) => store.fields(v, &m, "settings", Some(values)),
                    None => store.app_settings(&m, Some(values)),
                }
                .map_err(invalid)?;
                saved["values"].clone()
            };
            drop(store);
            changed(id);
            Ok(answer)
        }
        "contributions" => {
            vault()?;
            let mut all = empty_places();
            for d in list()? {
                for p in PLACES {
                    for c in rows(&d["places"][p]) {
                        if c["ready"] == true || p == "folderMenu" {
                            all[p].as_array_mut().unwrap().push(c.clone())
                        }
                    }
                }
            }
            Ok(all)
        }
        "contribution_pin" => {
            let m = rt.manifest(id).map_err(missing)?;
            rt.store()
                .pin(
                    &m,
                    text(r, "place")?,
                    text(r, "command")?,
                    r["pinned"].as_bool().ok_or_else(|| invalid(()))?,
                )
                .map_err(invalid)?;
            changed(id);
            Ok(V::Null)
        }
        "plugin_run" | "plugin_preview" => run(handle, rt, vault()?, id, r, op == "plugin_preview"),
        "plugin_run_cancel" => {
            let run = RUN.lock().map_err(failed)?;
            let key = text(r, "runId")?;
            if run.as_ref().is_some_and(|(id, _)| id == key) {
                if let Some((_, cancelled)) = run.as_ref() {
                    cancelled.store(true, Ordering::Release)
                }
            }
            Ok(V::Null)
        }
        "plugin_file_save" => {
            let mut saved = FILE.lock().map_err(failed)?;
            let (key, v, format, body) = saved.as_ref().ok_or_else(|| missing(()))?;
            if key != text(r, "fileId")? || Some(v) != current.as_ref() {
                return Err(missing(()));
            }
            let path = Path::new(text(r, "path")?);
            if !path.is_absolute()
                || path.extension().and_then(|e| e.to_str()) != Some(format.as_str())
                || path.to_string_lossy().chars().skip(2).any(|c| c == ':')
            {
                return Err(invalid(()));
            }
            let catalog = tauri::Manager::state::<crate::catalog::Catalog>(app);
            crate::services::check_destination(Some(&catalog), path).map_err(invalid)?;
            let mut file = std::fs::File::create_new(path).map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    err("already_exists")
                } else {
                    invalid(e)
                }
            })?;
            file.write_all(body.as_bytes()).map_err(failed)?;
            *saved = None;
            Ok(json!({"path":path}))
        }
        "plugin_update_check" => {
            refresh(app, rt)?;
            Ok(V::Array(
                list()?
                    .into_iter()
                    .filter(|d| id.is_empty() || d["id"] == id)
                    .collect(),
            ))
        }
        "plugin_update" | "catalog_install" => install(app, rt, op, r, named, id),
        "catalog_refresh" => refresh(app, rt),
        "catalog_status" => status(rt),
        "catalog_page" | "catalog_entry" => catalog_view(rt, r, op == "catalog_entry"),
        _ => Err(invalid(())),
    }
}

fn run(
    handle: &AppStateHandle,
    rt: &PluginRuntime,
    vault: &str,
    id: &str,
    r: &V,
    preview: bool,
) -> Reply {
    let detail = rt.detail(Some(vault), id).map_err(missing)?;
    if detail["allowedHere"] != true || detail["enabled"] != true {
        return Err(err("not_allowed"));
    }
    let input = &r["input"];
    let kind = text(input, "kind")?;
    let required = if kind == "folder" { "clips" } else { kind };
    let name = if preview {
        let p = text(r, "previewId")?;
        let commands = rows(&detail["commands"]);
        let place = if kind == "block" {
            "codeBlocks"
        } else {
            "sidebarPanel"
        };
        rows(&detail["places"][place])
            .iter()
            .find(|c| c["preview"] == p && c["input"] == required)
            .and_then(|c| c["command"].as_str())
            .or_else(|| {
                commands
                    .iter()
                    .find(|c| c["preview"] == p && c["input"] == required)
                    .and_then(|c| c["name"].as_str())
            })
            .ok_or_else(|| err("not_allowed"))?
    } else {
        let cmd = text(r, "command")?;
        if !rows(&detail["commands"])
            .iter()
            .any(|c| c["name"] == cmd && c["input"] == required)
        {
            return Err(err("not_allowed"));
        }
        cmd
    };
    let mut body = String::new();
    match kind {
        "none" => {}
        "selection" | "block" | "document" => {
            body = input["text"]
                .as_str()
                .ok_or_else(|| invalid(()))?
                .to_owned()
        }
        "clip" | "clips" | "folder" => {
            let state = handle.clone_state().map_err(failed)?;
            let ids = match kind {
                "clip" => vec![text(input, "id")?.to_owned()],
                "clips" => {
                    serde_json::from_value::<Vec<String>>(input["ids"].clone()).map_err(invalid)?
                }
                _ => {
                    let folder = input["path"].as_str().ok_or_else(|| invalid(()))?;
                    let guard = state.vault.lock().map_err(failed)?;
                    state
                        .library
                        .rows(&guard)
                        .map_err(missing)?
                        .iter()
                        .filter(|c| {
                            !c.sealed() && c.folder.as_ref().is_some_and(|f| {
                                folder.is_empty()
                                    || f == folder
                                    || f.starts_with(&format!("{folder}/"))
                            })
                        })
                        .map(|c| c.id.clone())
                        .collect()
                }
            };
            let read = crate::plugin_commands::clip_reader(state.vault,state.feed.stop.clone());
            for key in ids {
                if active(handle)? != vault {
                    return Err(err("vault_changed"));
                }
                let clip: V =
                    serde_json::from_str(&read(&key, true).map_err(missing)?).map_err(failed)?;
                if !body.is_empty() {
                    body.push('\n')
                }
                body.push_str(clip["body"].as_str().unwrap_or_default());
                if body.len() > 262144 {
                    return Err(invalid(()));
                }
            }
        }
        _ => return Err(invalid(())),
    }
    let mut req = json!({"command":name,"text":body,"block":input["block"],"direction":input["direction"],"theme":r["theme"],"options":r["options"]});
    if preview {
        req["preview"] = r["previewId"].clone();
    }
    let cancelled = Arc::new(AtomicBool::new(false));
    let run = if preview {
        None
    } else {
        Some(text(r, "runId")?)
    };
    if let Some(key) = run {
        let mut slot = RUN.lock().map_err(failed)?;
        if slot.is_some() {
            return Err(err("vault_busy"));
        }
        *slot = Some((key.to_owned(), cancelled.clone()));
    }
    let result = rt.execute_cancellable(vault, id, &req, cancelled.clone());
    if run.is_some() {
        let mut slot = RUN.lock().map_err(failed)?;
        *slot = None;
        if cancelled.load(Ordering::Acquire) {
            return Err(err("cancelled"));
        }
    }
    if active(handle)? != vault {
        return Err(err("vault_changed"));
    }
    let result = match result {
        Ok(v) => v,
        Err(_) if preview => return Ok(json!({"kind":"failed","text":null})),
        Err(e) => return Err(failed(e)),
    };
    if result["nothing"].is_string() {
        return Ok(json!({"kind":"nothing","text":result["nothing"]}));
    }
    if result["error"].is_string() {
        return Ok(json!({"kind":if preview{"failed"}else{"error"},"text":result["error"]}));
    }
    if preview {
        let mut p = result["preview"].clone();
        p["kind"] = "drawn".into();
        p["shape"] = result["shape"].clone();
        p["paper"] = result["paper"].clone();
        p["pages"] = 1.into();
        return Ok(p);
    }
    if let Some(file) = result["file"].as_str() {
        let key = uuid::Uuid::new_v4().to_string();
        let format = text(&result, "format")?;
        let mut output=FILE.lock().map_err(failed)?;
        if handle.clone_state().map_err(failed)?.feed.stop.is_cancelled(){return Err(err("vault_changed"))}
        *output =
            Some((key.clone(), vault.into(), format.into(), file.into()));
        return Ok(
            json!({"kind":"file","fileId":key,"format":format,"sizeBytes":file.len(),"suggestedName":format!("{name}.{format}")}),
        );
    }
    if result["edit"]["replace"].is_string() {
        return Ok(json!({"kind":"edit","replace":result["edit"]["replace"]}));
    }
    if result["edit"]["insertAfter"].is_string() {
        return Ok(json!({"kind":"edit_after","insertAfter":result["edit"]["insertAfter"]}));
    }
    Ok(json!({"kind":"done"}))
}
#[cfg(test)]
thread_local! { static SAMPLE: std::cell::RefCell<Option<Catalog>> = const { std::cell::RefCell::new(None) }; }
fn catalog() -> Result<Catalog, V> {
    #[cfg(test)]
    if let Some(c)=SAMPLE.with(|s|s.borrow().clone()) {return Ok(c)}
    let no = || err("catalog_unavailable");
    let url = option_env!("CLIPPERFEED_CATALOG_URL").ok_or_else(no)?;
    let root = serde_json::from_str(option_env!("CLIPPERFEED_CATALOG_ROOT").ok_or_else(no)?)
        .map_err(|_| no())?;
    Catalog::new(url, root).map_err(|_| no())
}
pub(crate) fn status(rt: &PluginRuntime) -> Reply {
    let cache = cached(&rt.store()).map_err(failed)?;
    let index = &cache["index"];
    let plugins = rows(&index["plugins"]);
    let state = if catalog().is_err() {
        "not_configured"
    } else if cache.is_null() {
        "never_loaded"
    } else if seconds(&index["expires"]).unwrap_or(0) <= chrono::Utc::now().timestamp() {
        "expired"
    } else if OFFLINE.load(Ordering::Relaxed) {
        "offline"
    } else {
        "fresh"
    };
    let categories=rows(&index["categories"]).iter().map(|c|json!({"id":c["id"],"name":localized(&c["name"]),"plugins":plugins.iter().filter(|p|p["category"]==c["id"]).count()})).collect::<Vec<_>>();
    Ok(
        json!({"state":state,"lastCheckedAt":seconds(&cache["checked"]),"plugins":plugins.len(),"categories":categories}),
    )
}
fn refresh(app: &tauri::AppHandle, rt: &PluginRuntime) -> Reply {
    let result = catalog()?.refresh(rt);
    // The vault may have been switched while the index was fetched. What the
    // new index revokes ends in the runtime of the vault that is open now, too.
    if let Some(now) = crate::session::Current::<PluginHostState>::get(app) {
        if !std::ptr::eq(Arc::as_ptr(&now.runtime), rt) {
            let _ = clipperfeed_plugin_host::catalog::reconcile(&now.runtime);
        }
    }
    OFFLINE.store(result.is_err(), Ordering::Relaxed);
    let s = status(rt)?;
    let _ = app.emit("catalog-changed", json!({"status":s}));
    result.map_err(|_| err("offline"))?;
    let _ = app.emit("plugins-changed", json!({"pluginId":null}));
    Ok(s)
}
fn catalog_view(rt: &PluginRuntime, r: &V, detail: bool) -> Reply {
    let client = catalog()?;
    let cache = cached(&rt.store()).map_err(failed)?;
    let index = &cache["index"];
    if cache.is_null() {
        return Err(err("catalog_unavailable"));
    }
    let query = r["text"].as_str().unwrap_or_default().to_lowercase();
    let mut items = vec![];
    for p in rows(&index["plugins"]) {
        let Some(v) = latest(index, p) else { continue };
        let id = text(p, "pluginId")?;
        if detail && r["pluginId"] != id {
            continue;
        }
        let name = localized(&p["name"]);
        let summary = localized(&p["summary"]);
        if r["category"].as_str().is_some_and(|c| p["category"] != c)
            || r["checkedOnly"] == true && v["review"]["level"] != "checked"
            || !format!("{name} {summary} {id} {} {}", p["publisher"], p["tags"])
                .to_lowercase()
                .contains(&query)
        {
            continue;
        }
        let permissions = catalog_permissions(p, v);
        let mut item = json!({"id":id,"name":name,"summary":summary,"publisher":p["publisher"],"category":p["category"],"version":v["version"],"sizeBytes":v["package"]["size"],"updatedAt":seconds(&v["published"]).unwrap_or_default(),"review":review(v),"canSendOut":permissions["canSendOut"]==true,"installed":rt.manifest(id).ok().map(|m|m.version),"installing":false});
        if detail {
            let content = if p["details"].is_object() {
                client.details(rt, id).map_err(|_| err("offline"))?
            } else {
                V::Null
            };
            item["writeUp"] = localized(&content["details"]["writeUp"]).into();
            item["licence"] = p["licence"].clone();
            item["sourceUrl"] = p["source"].clone();
            item["permissions"] = permissions;
            item["changes"] = json!(rows(&content["details"]["changes"]));
            item["pictures"] = content["pictures"].clone();
            return Ok(item);
        }
        items.push(item)
    }
    if detail {
        return Err(missing(()));
    }
    let serial = clipperfeed_plugin_host::package_hash(
        json!([index["serial"], query, r["category"], r["checkedOnly"]])
            .to_string()
            .as_bytes(),
    );
    let start = if let Some(cursor) = r["cursor"].as_str() {
        cursor
            .strip_prefix(&format!("{serial}/"))
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|n| *n <= items.len())
            .ok_or_else(|| err("stale_cursor"))?
    } else {
        0
    };
    let end = (start + r["limit"].as_u64().unwrap_or(30).clamp(1, 200) as usize).min(items.len());
    Ok(
        json!({"items":items[start..end],"total":items.len(),"nextCursor":(end<items.len()).then(||format!("{serial}/{end}"))}),
    )
}
fn install(
    app: &tauri::AppHandle,
    rt: &PluginRuntime,
    op: &str,
    r: &V,
    vault: Option<&str>,
    id: &str,
) -> Reply {
    let client = catalog()?;
    let existing = rt.manifest(id).is_ok();
    if op == "catalog_install" && existing {
        return Err(err("already_exists"));
    }
    if op == "plugin_update" && !existing {
        return Err(missing(()));
    }
    let started = chrono::Utc::now().timestamp();
    refresh(app, rt)?;
    let cache = cached(&rt.store()).map_err(failed)?;
    let p = rows(&cache["index"]["plugins"])
        .iter()
        .find(|p| p["pluginId"] == id)
        .ok_or_else(|| missing(()))?;
    let v = if let Some(version) = r["version"].as_str() {
        rows(&p["versions"])
            .iter()
            .find(|v| v["version"] == version)
    } else {
        latest(&cache["index"], p)
    }
    .ok_or_else(|| missing(()))?;
    let mut review = None;
    let rights: Vec<String>;
    if op == "plugin_update" && r["allowMore"].is_object() {
        let vault = vault.ok_or_else(|| err("not_allowed"))?;
        consent(&r["allowMore"], id, vault, &v["permissions"])?;
        if r["allowMore"]["keep"] != "always" {
            return Err(err("not_allowed"));
        }
        rights = serde_json::from_value(v["permissions"]["approval"].clone()).map_err(invalid)?;
        review = Some((vault, rights.as_slice()));
    }
    client
        .install_reviewed(rt, id, text(v, "version")?, review)
        .map_err(|_| err("not_allowed"))?;
    let _ = app.emit("plugins-changed", json!({"pluginId":id}));
    if op == "plugin_update" {
        return rt.detail(vault, id).map_err(failed);
    }
    let job = json!({"id":uuid::Uuid::new_v4(),"kind":"catalog_install","phase":"done","done":1,"total":1,"current":null,"vaultId":null,"canPause":false,"startedAt":started,"error":null});
    let _ = app.emit("job-changed", json!({"job":job}));
    Ok(job)
}

pub(crate) fn daily_check(app:tauri::AppHandle, runtime:Arc<PluginRuntime>){
    if catalog().is_err(){return}
    tauri::async_runtime::spawn_blocking(move||{
        if let Ok(current)=status(&runtime){
            if current["lastCheckedAt"].as_i64().is_none_or(|at|chrono::Utc::now().timestamp()-at>=86400){
                let _=refresh(&app,&runtime);
            }
        }
    });
}

#[cfg(test)]
pub(crate) fn sample(h:&tauri::AppHandle, handle:&AppStateHandle, rt:&Arc<PluginRuntime>, clip:&str, base:&Path, answers:&mut V) {
    let id="dev.example.diagrams";
    let v=active(handle).unwrap();
    let mut call=|name:&str,mut r:V|{
        r["pluginId"]=json!(id);
        r["vaultId"]=json!(v);
        let answer=dispatch(name,h,handle,rt,&r).unwrap_or_else(|e|panic!("{name}: {e}"));
        answers[name]=answer.clone();
        answer
    };
    let dist=Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/diagrams/dist").canonicalize().unwrap();
    call("plugin_add_folder",json!({"folder":dist}));
    call("plugin_get",json!({}));
    let manifest=rt.manifest(id).unwrap();
    let mut consent=clipperfeed_plugin_host::catalog::permissions(&manifest);
    consent["keep"]=json!("always");
    call("plugin_allow",consent);
    call("plugin_set_enabled",json!({"enabled":true}));
    call("plugins_list",json!({}));
    call("contributions",json!({}));
    call("contribution_pin",json!({"place":"editorToolbar","command":"make-diagram","pinned":true}));
    call("plugin_settings_set",json!({"values":{}}));
    call("plugin_options_remember",json!({"values":null}));
    call("plugin_preview",json!({"previewId":"diagram","input":{"kind":"selection","text":"A -> B","block":"","direction":"ltr"},"theme":"light","options":{}}));
    let result=call("plugin_run",json!({"command":"save-svg","input":{"kind":"clips","ids":[clip]},"theme":"light","options":{},"runId":"save"}));
    call("plugin_file_save",json!({"fileId":result["fileId"],"path":base.join("diagram.svg")}));
    call("plugin_run_cancel",json!({"runId":"save"}));
    call("plugin_take_back",json!({}));
    let del=call("plugin_delete",json!({}));
    call("plugin_delete_undo",del["undo"].clone());
    rt.uninstall(id).unwrap();
    SAMPLE.with(|s|s.replace(Some(clipperfeed_plugin_host::catalog::tests::serve())));
    call("catalog_refresh",json!({}));
    call("catalog_page",json!({}));
    call("catalog_entry",json!({}));
    call("catalog_install",json!({"version":"1.2.1"}));
    call("plugin_update_check",json!({}));
    let mut review=clipperfeed_plugin_host::catalog::permissions(&manifest);
    review["pluginId"]=json!(id);
    review["vaultId"]=json!(v);
    review["keep"]=json!("always");
    call("plugin_update",json!({"version":"1.2.2","allowMore":review}));
    SAMPLE.with(|s|s.replace(None));
}
