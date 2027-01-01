//! Saves that arrive while they cannot be filed: sealed into an inbox, filed later.
//!
//! There are two kinds of inbox. The vault's own, `.clipperfeed/inbox`, holds what arrived while the
//! vault was locked or not the open one. A folder with its own key has one too,
//! `clips/<folder>/.clipperfeed/inbox`: every save from the browser into such a folder goes through
//! it, sealed with the folder's public key, whether the folder is locked or open. An open folder is
//! filed at once, a locked one when it is unlocked ([`folder_unlocked`]). Such a save never has a
//! row in `bridge_operations` and none in `filed`: the inbox file is its journal, and the receipt in
//! `app.db` holds the request id, the file's name and hash, the folder's id and where it lay. No
//! title and no text.
//!
//! An inbox directory is shared with other programs and with sync, so its files are not trusted:
//! only names of the expected shape are looked at, a file over the size limit or a link is not
//! read, and a file that does not open stays where it is and holds up nothing beside it.
use crate::{
    catalog::{changed, failed, field, Catalog, Entry},
    hub_pipe::{self, envelope},
    services::ClipError,
    AppState, AppStateHandle,
};
use clipperfeed_core::vault::{KeyedFolder, PrivateDirectory, CLIPS_DIR};
use clipperfeed_core::VaultService;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::sync::Arc;
use tauri::{Emitter, Manager};
use vault_crypto::VaultInfo;
type Result<T> = std::result::Result<T, ClipError>;
const MAX: usize = 3 * 1024 * 1024;
/// The same for the inbox of a folder with its own key: a whole note or picture may wait there.
const LARGE: usize = 24 * 1024 * 1024;
fn limit(folder: Option<&str>) -> usize {
    if folder.is_some() { LARGE } else { MAX }
}
/// The largest file that fits into the inbox of a locked folder ([`arrive`]).
pub(crate) const ARRIVAL_MAX: usize = 16 * 1024 * 1024;
/// A note that another program put into a locked folder, and a picture such a note shows.
const NOTE: &str = "note.arrived";
const FILE: &str = "file.arrived";
fn arrival(kind: &str) -> bool {
    matches!(kind, NOTE | FILE)
}
/// The message of an article filed from the app, as the folder's inbox keeps it.
const ARTICLE: &str = "article.clip";
const NOT_READY: &str = "Unlock this folder once in ClipCatcher on this computer, then save again.";
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn notify<R: tauri::Runtime>(app: &tauri::AppHandle<R>, c: &Catalog, e: &Entry, unknown: usize) {
    let _ = app.emit(
        "waiting-clips",
        json!({"vaultId":e.vault_id,"waiting":c.waiting(e),"unknownOrigin":unknown}),
    );
}
/// Something more waits in a locked folder: the window reads again what it shows of it.
pub(crate) fn tell(app: &tauri::AppHandle, c: &Catalog, e: &Entry) {
    notify(app, c, e, 0);
}
/// The receipt of a save that waits in the vault's own inbox.
fn receipt(c: &Catalog, e: &Entry, id: &str) -> Result<Option<(String, String, String)>> {
    c.db.lock()
        .map_err(failed)?
        .query_row(
            "SELECT name,digest,state FROM inbox WHERE vault=? AND request=? AND folder IS NULL",
            params![e.vault_id, id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(failed)
}

/// A folder with its own key as a place where saves wait: its id, and where it lay when it was
/// last used, relative to `clips/`.
#[derive(Clone)]
struct Keyed {
    id: String,
    place: String,
}

/// Keep the inbox digest for crash cleanup even after publication. Undo checks the
/// separate clip digest, so a substituted inbox file is never discarded as ours.
struct FolderReceipt {
    name: String,
    digest: String,
    state: String,
    keyed: Keyed,
    clip_digest: Option<String>,
}

fn folder_receipt(c: &Catalog, e: &Entry, id: &str) -> Result<Option<FolderReceipt>> {
    c.db.lock()
        .map_err(failed)?
        .query_row(
            "SELECT name,digest,state,folder,coalesce(place,''),clip_digest FROM inbox WHERE vault=? AND request=? AND folder IS NOT NULL",
            params![e.vault_id, id],
            |r| Ok(FolderReceipt { name: r.get(0)?, digest: r.get(1)?, state: r.get(2)?, keyed: Keyed { id: r.get(3)?, place: r.get(4)? }, clip_digest: r.get(5)? }),
        )
        .optional()
        .map_err(failed)
}

/// Why a save into a folder with its own key was not taken.
enum Refused {
    /// This computer has never opened the folder, or its key is not the one it opened.
    NotReady,
    Failed(ClipError),
}
impl From<ClipError> for Refused {
    fn from(error: ClipError) -> Self {
        Refused::Failed(error)
    }
}

/// The folder as this computer knows it. A save is sealed with the pinned public key only: the
/// pin was made at the first unlock here, which proved that the key in `folder.json` belongs to
/// the folder's secret. Without a pin that key could be anybody's, and a `folder.json` that says
/// anything else than the pin is refused.
fn pinned(
    c: &Catalog,
    e: &Entry,
    found: &KeyedFolder,
) -> std::result::Result<(Keyed, VaultInfo), Refused> {
    let marker = found.marker.as_deref().ok_or(Refused::NotReady)?;
    let stated = VaultInfo::parse(marker).map_err(|_| Refused::NotReady)?;
    let id = stated.id().to_string();
    if crate::sealed_folders::remembered(c, &e.vault_id, &found.folder)?
        .is_some_and(|old| old != id)
    {
        return Err(Refused::NotReady);
    }
    let pin = c
        .pin(&id)
        .map_err(|_| Refused::NotReady)?
        .ok_or(Refused::NotReady)?;
    pin.check_pin(marker).map_err(|_| Refused::NotReady)?;
    Ok((
        Keyed {
            id,
            place: found.folder.clone(),
        },
        pin,
    ))
}

/// The id a folder states in its key files.
fn stated_id(found: &KeyedFolder) -> Option<String> {
    found
        .marker
        .as_deref()
        .and_then(|raw| VaultInfo::parse(raw).ok())
        .map(|info| info.id().to_string())
}

/// The folders with their own key that the walks of this vault have seen, and whether each is open.
fn folders(service: &VaultService) -> Vec<(Keyed, bool)> {
    let Some(root) = service.vault_path() else {
        return Vec::new();
    };
    let clips = root.join(CLIPS_DIR);
    clipperfeed_core::storage::folders_under(root)
        .into_iter()
        .filter_map(|entry| {
            let parts: Vec<_> = entry
                .root
                .strip_prefix(&clips)
                .ok()?
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect();
            let id = entry.id?.to_string();
            (!parts.is_empty()).then(|| {
                (
                    Keyed {
                        id,
                        place: parts.join("/"),
                    },
                    entry.open,
                )
            })
        })
        .collect()
}

/// Where the folder with this id lies now: where the receipt saw it, or where a walk found it
/// after it was renamed.
fn locate(service: &VaultService, keyed: &Keyed) -> Option<String> {
    let at = |place: &str| {
        service
            .keyed_folder_of(Some(place))
            .ok()
            .flatten()
            .filter(|found| stated_id(found).as_deref() == Some(keyed.id.as_str()))
            .map(|found| found.folder)
    };
    at(&keyed.place).or_else(|| {
        folders(service)
            .into_iter()
            .find(|(known, _)| known.id == keyed.id)
            .and_then(|(known, _)| at(&known.place))
    })
}

fn is_open(service: &VaultService, place: &str) -> bool {
    service.vault_path().is_some_and(|root| {
        clipperfeed_core::storage::folder_key(&root.join(CLIPS_DIR).join(place)).is_some()
    })
}

/// Write one message into an inbox and keep its receipt. `seal` is the public key it is sealed
/// with; the inbox of a plain vault keeps it as it is. The caller holds the inbox lock.
fn store(
    c: &Catalog,
    e: &Entry,
    kind: &str,
    id: &str,
    p: &Value,
    dir: &PrivateDirectory,
    seal: Option<&VaultInfo>,
    folder: Option<&Keyed>,
) -> Result<()> {
    let known = |c: &Catalog| -> Result<Option<(String, String, String)>> {
        match folder {
            None => receipt(c, e, id),
            Some(_) => Ok(folder_receipt(c, e, id)?.map(|r| (r.name, r.digest, r.state))),
        }
    };
    if known(c)?.is_some() {
        reconcile(c, e, dir, None, folder.map(|f| f.id.as_str()))?;
        if let Some((name, hash, state)) = known(c)? {
            if state != "waiting" || digest(&dir.read(&name, limit(folder.map(|f| f.id.as_str()))).map_err(failed)?) != hash {
                return Err(changed());
            }
            return Ok(());
        }
    }
    let name = format!(
        "{}.age",
        uuid::Uuid::parse_str(id).unwrap_or_else(|_| uuid::Uuid::new_v4())
    );
    let bytes =
        serde_json::to_vec(&json!({"kind":kind,"payload":p,"at":chrono::Utc::now().timestamp()}))
            .map_err(failed)?;
    let sealed = match seal {
        Some(pin) => pin.seal_inbox(&bytes).map_err(failed)?,
        None => bytes,
    };
    if sealed.len() > limit(folder.map(|f| f.id.as_str())) {
        return Err(changed());
    }
    let token = uuid::Uuid::new_v4();
    let stage = format!("clipperfeed-{name}.stage-{token}");
    let mut db = c.db.lock().map_err(failed)?;
    let tx = db.transaction().map_err(failed)?;
    tx.execute(
        "INSERT OR REPLACE INTO inbox_meta VALUES(?,?,?,?)",
        params![e.vault_id, id, kind, chrono::Utc::now().to_rfc3339()],
    )
    .map_err(failed)?;
    tx.execute(
        "INSERT INTO inbox(vault,request,name,digest,state,folder,place) VALUES(?,?,?,?,?,?,?)",
        params![
            e.vault_id,
            id,
            name,
            digest(&sealed),
            format!("writing:{token}"),
            folder.map(|f| f.id.as_str()),
            folder.map(|f| f.place.as_str())
        ],
    )
    .map_err(failed)?;
    tx.commit().map_err(failed)?;
    drop(db);
    point("receipt");
    let mut file = dir.begin_save(&stage).map_err(failed)?;
    point("created");
    file.write_all(&sealed).map_err(failed)?;
    point("written");
    file.sync_all().map_err(failed)?;
    drop(file);
    point("flushed");
    dir.publish_save(&stage).map_err(failed)?;
    point("published");
    set_state(c, e, &name, "waiting", folder.map(|f| f.id.as_str()))?;
    point("waiting");
    Ok(())
}

pub(crate) fn queue(c: &Catalog, e: &Entry, kind: &str, p: &Value) -> Result<()> {
    let _lock = c.privacy.inbox.lock().map_err(failed)?;
    if crate::migration::changing_keys(c, e)? {
        return Err(changed());
    }
    let vault = c.service(e)?;
    let pin = if c.protected(e) {
        Some(c.checked(e)?.1)
    } else {
        let manifest = vault
            .private_directory("keys")
            .map_err(failed)?
            .manifest()
            .map_err(failed)?;
        let data: Value = serde_json::from_slice(&manifest).map_err(failed)?;
        if data["vaultId"] != e.vault_id
            || data["version"] != 1
            || data.get("publicKey").is_some()
            || data.get("public_key").is_some()
        {
            return Err(changed());
        }
        None
    };
    let dir = vault.private_directory("inbox").map_err(failed)?;
    let id = field(p, "requestId")?;
    if !hub_pipe::valid_payload(kind, p) || !matches!(kind, "clip.save" | "feed.subscribe") {
        return Err(changed());
    }
    if kind == "clip.save" {
        let _: clipperfeed_core::clip_save::BridgeClipSaveInput =
            serde_json::from_value(p.clone()).map_err(failed)?;
        // The vault's inbox is not sealed with a folder's key, and in a plain vault not at all.
        if matches!(
            vault.keyed_folder_of(p["targetFolder"].as_str()),
            Ok(Some(_))
        ) {
            return Err(changed());
        }
    }
    store(c, e, kind, id, p, &dir, pin.as_ref(), None)
}

/// Seal a save into the inbox of the folder with its own key that it is meant for. The caller
/// holds the inbox lock. Needs no key: the vault and the folder may both be locked.
fn store_in_folder(
    c: &Catalog,
    e: &Entry,
    service: &VaultService,
    found: &KeyedFolder,
    kind: &str,
    id: &str,
    p: &Value,
) -> std::result::Result<Keyed, Refused> {
    let (keyed, pin) = pinned(c, e, found)?;
    // An id that is already a save waiting in the vault's own inbox stays that save.
    if receipt(c, e, id)?.is_some() {
        return Err(Refused::Failed(changed()));
    }
    let dir = service.folder_inbox(&keyed.place).map_err(failed)?;
    store(c, e, kind, id, p, &dir, Some(&pin), Some(&keyed))?;
    Ok(keyed)
}

fn set_state(c: &Catalog, e: &Entry, name: &str, state: &str, folder: Option<&str>) -> Result<()> {
    c.db.lock()
        .map_err(failed)?
        .execute(
            "UPDATE inbox SET state=? WHERE vault=? AND name=? AND folder IS ?",
            params![state, e.vault_id, name, folder],
        )
        .map_err(failed)?;
    Ok(())
}

fn waiting_result(e: &Entry, id: &str, kind: &str, name: &str) -> Value {
    if kind == "clip.save" {
        json!({"type":"clip.result","requestId":id,"vaultId":e.vault_id,"itemId":id,"filePath":format!(".clipperfeed/inbox/{name}"),"ok":true,"waiting":true})
    } else {
        json!({"type":"feed.result","requestId":id,"vaultId":e.vault_id,"subscriptionId":id,"ok":true,"waiting":true})
    }
}

/// What the browser is told about a save into a folder with its own key. While it waits: the
/// request id and the inbox file, no title. Once filed: the clip's id and the folder, no file name.
fn folder_result(e: &Entry, id: &str, r: &FolderReceipt) -> Value {
    if r.state == "filed" {
        json!({"type":"clip.result","requestId":id,"vaultId":e.vault_id,"itemId":clipperfeed_core::clip_save::inbox_clip_id(id),
            "filePath":format!("{CLIPS_DIR}/{}",r.keyed.place),"ok":true})
    } else {
        let mut result = waiting_result(e, id, "clip.save", &r.name);
        result["waitingIn"] = json!("folder");
        result
    }
}

/// The session of the open vault, when `e` is that vault and it is unlocked.
fn live<R: tauri::Runtime>(app: &tauri::AppHandle<R>, c: &Catalog, e: &Entry) -> Option<AppState> {
    if c.active().as_ref() != Some(&e.vault_id) || c.locked() {
        return None;
    }
    app.state::<AppStateHandle>().clone_state().ok()
}

/// The three bridge messages that can concern a save into a folder with its own key, for any
/// vault, open or not, locked or not. `None`: the message is not about such a save, and the
/// caller goes on as before. The reply always says all there is to say; the dispatcher takes out
/// what the asking side does not know.
pub(crate) fn folder_bridge<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    c: &Catalog,
    e: &Entry,
    kind: &str,
    p: &Value,
) -> Result<Option<Value>> {
    let id = field(p, "requestId")?;
    let _guard = c.privacy.inbox.lock().map_err(failed)?;
    let op = if kind == "clip.save" {
        id
    } else {
        field(p, "opId")?
    };
    if let Some(known) = folder_receipt(c, e, op)?.filter(|r| r.state != "filed") {
        let service = c.service(e)?;
        let place = locate(&service, &known.keyed).ok_or_else(changed)?;
        let dir = service.folder_inbox(&place).map_err(failed)?;
        reconcile(c, e, &dir, None, Some(&known.keyed.id))?;
    }
    match kind {
        "clip.save" => {
            let service = c.service(e)?;
            let keyed = match folder_receipt(c, e, id)? {
                Some(known) => known.keyed,
                None => {
                    let Ok(Some(found)) = service.keyed_folder_of(p["targetFolder"].as_str())
                    else {
                        return Ok(None);
                    };
                    // An id that already names another operation is answered by that operation.
                    let ledger = live(app, c, e).is_some_and(|state| {
                        state
                            .bridge_operations
                            .lock()
                            .is_ok_and(|store| !matches!(store.get(id), Ok(None)))
                    });
                    if ledger || receipt(c, e, id)?.is_some()
                        || serde_json::from_value::<clipperfeed_core::clip_save::BridgeClipSaveInput>(p.clone()).is_err() {
                        return Ok(None);
                    }
                    match store_in_folder(c, e, &service, &found, kind, id, p) {
                        Ok(keyed) => keyed,
                        Err(Refused::NotReady) => {
                            return Ok(Some(envelope(
                                "clip.result",
                                json!({"type":"clip.result","requestId":id,"vaultId":e.vault_id,"ok":false,
                            "error":{"code":"folder_not_ready","message":NOT_READY}}),
                            )))
                        }
                        Err(Refused::Failed(error)) => return Err(error),
                    }
                }
            };
            // An open folder is filed at once. A failure leaves the save waiting, and it is told so.
            if live(app, c, e).is_some()
                && locate(&service, &keyed).is_some_and(|place| is_open(&service, &place))
            {
                let _ = run(app, c, e, "resume", &Value::Null, Some(&keyed.id));
            }
            let known = folder_receipt(c, e, id)?.ok_or_else(changed)?;
            if known.state != "filed" {
                let place = locate(&service, &keyed).ok_or_else(changed)?;
                let dir = service.folder_inbox(&place).map_err(failed)?;
                if known.state != "waiting"
                    || !dir
                        .read(&known.name, LARGE)
                        .is_ok_and(|data| digest(&data) == known.digest)
                {
                    return Err(changed());
                }
                notify(app, c, e, 0);
            }
            Ok(Some(envelope("clip.result", folder_result(e, id, &known))))
        }
        "operationStatus" => {
            let op = field(p, "opId")?;
            let Some(known) = folder_receipt(c, e, op)? else {
                return Ok(None);
            };
            let mut data = json!({"requestId":id,"opId":op,"state":"pending"});
            if matches!(known.state.as_str(), "waiting" | "filed") {
                data["state"] = json!("done");
                data["result"] = folder_result(e, op, &known);
            }
            Ok(Some(envelope("operationStatus.result", data)))
        }
        "clip.undo" => {
            let op = field(p, "opId")?;
            let Some(known) = folder_receipt(c, e, op)? else {
                return Ok(None);
            };
            let service = c.service(e)?;
            let place = locate(&service, &known.keyed);
            let reply = |state: Value| {
                Ok(Some(envelope(
                    "clip.undo.result",
                    json!({"requestId":id,"opId":op,"state":state}),
                )))
            };
            if known.state != "filed" {
                // Still in the inbox, or on its way there: the file goes, sealed as it is.
                let Some(place) = place else {
                    return reply(json!("missing"));
                };
                let dir = service.folder_inbox(&place).map_err(failed)?;
                reconcile(c, e, &dir, None, Some(&known.keyed.id))?;
                let Some(now) = folder_receipt(c, e, op)? else {
                    return reply(json!("missing"));
                };
                if now.state != "waiting" {
                    return reply(json!("unknown"));
                }
                remove(
                    c,
                    e,
                    &dir,
                    &now.name,
                    Some(&now.digest),
                    Some(&now.keyed.id),
                )?;
                notify(app, c, e, 0);
                return reply(json!("removed"));
            }
            // Filed: the clip goes only from an open folder, and only as it was written.
            let Some(state) = live(app, c, e).filter(|_| {
                place
                    .as_deref()
                    .is_some_and(|place| is_open(&service, place))
            }) else {
                return reply(json!("expired"));
            };
            let saved: String =
                c.db.lock()
                    .map_err(failed)?
                    .query_row(
                        "SELECT saved FROM inbox_meta WHERE vault=? AND request=?",
                        params![e.vault_id, op],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(failed)?
                    .unwrap_or_default();
            let outcome = {
                let vault = state.vault.lock().map_err(failed)?;
                clipperfeed_core::clip_save::undo_inbox_clip(
                    &vault,
                    op,
                    known.clip_digest.as_deref().ok_or_else(changed)?,
                    &saved,
                    chrono::Utc::now(),
                    hub_pipe::discard,
                )
            };
            match outcome {
                Ok(outcome) => {
                    if outcome == clipperfeed_core::clip_save::ClipUndo::Removed {
                        state.library.vault_changed();
                        state.ui.changed("clips");
                    }
                    reply(json!(outcome))
                }
                Err(_) => reply(json!("unknown")),
            }
        }
        _ => Ok(None),
    }
}

pub fn bridge(
    app: &tauri::AppHandle,
    c: &Catalog,
    e: &Entry,
    kind: &str,
    p: &Value,
) -> Result<Value> {
    let id = field(p, "requestId")?;
    match kind {
        "status" => Ok(envelope(
            "hub.status",
            json!({"requestId":id,"connected":true,"version":env!("CARGO_PKG_VERSION"),"vaultId":e.vault_id,"vaultName":e.name,"vaultPath":e.path,"locked":true,"features":["vaults","waiting","feedCount"]}),
        )),
        "page.lookup" => Ok(envelope(
            "page.lookup.result",
            json!({"requestId":id,"vaultId":e.vault_id,"locked":true,"clipCount":0,"following":[],"categories":[],"complete":false}),
        )),
        "listFolders" | "listDestinations" => {
            let vault = c.service(e)?;
            let tree = clipperfeed_core::clip_save::ClipsReader::open(&vault)
                .map_err(failed)?
                .folder_tree();
            if kind == "listDestinations" {
                let names = hub_pipe::destinations(
                    tree.folders.iter().map(|f| (f.path.as_str(), f.sealed)),
                );
                return Ok(envelope(
                    "listDestinations.result",
                    json!({"requestId":id,"destinations":names}),
                ));
            }
            let folders: Vec<_> = tree
                .folders
                .iter()
                .map(|f| hub_pipe::folder_entry(&f.path, 0, f.sealed))
                .collect();
            Ok(envelope(
                "listFolders.result",
                json!({"requestId":id,"vaultId":e.vault_id,"locked":true,"folders":folders,"clips":0,"truncated":tree.truncated}),
            ))
        }
        "feed.count" => Ok(envelope(
            "feed.count.result",
            json!({"requestId":id,"vaultId":e.vault_id,"locked":true}),
        )),
        "app.open" if p["view"] != "clip" => {
            crate::show_main_window(app);
            Ok(envelope(
                "app.open.result",
                json!({"requestId":id,"state":"shown"}),
            ))
        }
        "operationStatus" => {
            let op = field(p, "opId")?;
            let mut data = json!({"requestId":id,"opId":op,"state":"unknown"});
            if let Some((name, _, state)) = receipt(c, e, op)? {
                if state == "waiting" {
                    let kind: String =
                        c.db.lock()
                            .map_err(failed)?
                            .query_row(
                                "SELECT kind FROM inbox_meta WHERE vault=? AND request=?",
                                params![e.vault_id, op],
                                |r| r.get(0),
                            )
                            .map_err(failed)?;
                    data["state"] = json!("done");
                    data["result"] = waiting_result(e, op, &kind, &name);
                }
            }
            Ok(envelope("operationStatus.result", data))
        }
        "waiting.list" => {
            let waiting = c.waiting(e);
            let db = c.db.lock().map_err(failed)?;
            // The vault's own inbox only: what waits in a folder with its own key is not listed.
            let mut stmt=db.prepare("SELECT request,saved,state FROM inbox JOIN inbox_meta USING(vault,request) WHERE vault=? AND folder IS NULL AND state IN ('waiting','filed') ORDER BY saved DESC LIMIT 100").map_err(failed)?;
            let items=stmt.query_map([&e.vault_id],|r|Ok(json!({"opId":r.get::<_,String>(0)?,"savedAt":r.get::<_,String>(1)?,"state":r.get::<_,String>(2)?}))).map_err(failed)?.collect::<rusqlite::Result<Vec<_>>>().map_err(failed)?;
            Ok(envelope(
                "waiting.list.result",
                json!({"requestId":id,"vaultId":e.vault_id,"waiting":waiting,"items":items}),
            ))
        }
        "clip.undo" => {
            let _guard = c.privacy.inbox.lock().map_err(failed)?;
            let op = field(p, "opId")?;
            let Some((name, hash, _)) = receipt(c, e, op)?.filter(|r| r.2 == "waiting") else {
                let code = if c.active().as_ref() == Some(&e.vault_id) {
                    "vault_locked"
                } else {
                    "vault_changed"
                };
                return Ok(envelope(
                    "error",
                    json!({"requestId":id,"error":{"code":code,"message":"Open the vault first."}}),
                ));
            };
            let dir = c.service(e)?.private_directory("inbox").map_err(failed)?;
            remove(c, e, &dir, &name, Some(&hash), None)?;
            notify(app, c, e, 0);
            Ok(envelope(
                "clip.undo.result",
                json!({"requestId":id,"opId":op,"state":"removed"}),
            ))
        }
        "clip.save" | "feed.subscribe" => {
            queue(c, e, kind, p)?;
            notify(app, c, e, 0);
            if c.active().as_ref() == Some(&e.vault_id) && !c.locked() {
                resume(app.clone())
            }
            let reply = if kind == "clip.save" {
                "clip.result"
            } else {
                "feed.result"
            };
            Ok(envelope(
                reply,
                waiting_result(e, id, kind, &receipt(c, e, id)?.ok_or_else(changed)?.0),
            ))
        }
        _ => Ok(envelope(
            "error",
            json!({"requestId":id,"error":{"code":"vault_locked","message":"Unlock the vault first."}}),
        )),
    }
}
pub fn resume(app: tauri::AppHandle) {
    let epoch = app.state::<Catalog>().session_epoch();
    std::thread::spawn(move || {
        let c = app.state::<Catalog>();
        if c.session_epoch() != epoch {
            return;
        }
        if let Some(e) = c.active().as_deref().and_then(|id| c.entry(id).ok()) {
            let _ = command(&app, &e, "resume", &Value::Null);
        }
    });
}

/// Call this after a folder with its own key was unlocked, once its pin is kept. Everything that
/// waited for it is filed: what the browser and the article reader saved into its inbox, including saves to subfolders. A save that cannot be filed stays where it is.
pub fn folder_unlocked<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    e: &Entry,
    folder: &str,
) -> Result<()> {
    let c = app.state::<Catalog>();
    let _guard = c.privacy.inbox.lock().map_err(failed)?;
    let service = c.service(e)?;
    let found = service
        .keyed_folder_of(Some(folder))
        .map_err(failed)?
        .ok_or_else(changed)?;
    let (keyed, _) = pinned(&c, e, &found).map_err(|_| changed())?;
    if !is_open(&service, &keyed.place) {
        return Err(changed());
    }
    run(app, &c, e, "resume", &Value::Null, Some(&keyed.id))?;
    notify(app, &c, e, 0);
    Ok(())
}

/// Whether saves wait in the inbox of `folder`, a folder with its own key, given as its path below
/// `clips/`. True for a save this computer sealed there and for a file that came by sync. It needs
/// no key and says nothing about how many or what.
pub fn folder_waits(c: &Catalog, e: &Entry, folder: &str) -> bool {
    let Ok(service) = c.service(e) else {
        return false;
    };
    let Ok(Some(found)) = service.keyed_folder_of(Some(folder)) else {
        return false;
    };
    waits(c, e, &service, &found.folder, stated_id(&found).as_deref())
}

fn waits(c: &Catalog, e: &Entry, service: &VaultService, place: &str, id: Option<&str>) -> bool {
    let receipts = id.is_some_and(|id| {
        c.db.lock().is_ok_and(|db| {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM inbox WHERE vault=? AND folder=? AND state!='filed')",
                params![e.vault_id, id],
                |r| r.get(0),
            )
            .unwrap_or(false)
        })
    });
    // Asking for the inbox makes its directory, so look first whether there is one.
    let on_disk = || {
        service.vault_path().is_some_and(|root| {
            root.join(CLIPS_DIR)
                .join(place)
                .join(".clipperfeed/inbox")
                .is_dir()
        }) && service
            .folder_inbox(place)
            .and_then(|dir| dir.names())
            .is_ok_and(|names| names.iter().any(|name| !name.starts_with("clipperfeed-")))
    };
    receipts || on_disk()
}

/// What waits in the inbox of `folder`: how many notes other programs put into it while it was
/// locked, and whether anything else waits there too. Needs no key.
pub(crate) fn folder_arrived(c: &Catalog, e: &Entry, folder: &str) -> (u64, bool) {
    let waits = folder_waits(c, e, folder);
    let Some((id, names)) = c.service(e).ok().filter(|_| waits).and_then(|service| {
        let found = service.keyed_folder_of(Some(folder)).ok()??;
        let id = stated_id(&found)?;
        let names = service.folder_inbox(&found.folder).and_then(|dir| dir.names()).ok()?;
        Some((id, names.len() as u64))
    }) else {
        return (0, waits);
    };
    let count = |kinds: [&str; 2]| -> u64 {
        c.db.lock().ok().and_then(|db| db.query_row(
            "SELECT count(*) FROM inbox JOIN inbox_meta USING(vault,request) WHERE vault=? AND folder=? AND state!='filed' AND kind IN (?,?)",
            params![e.vault_id, id, kinds[0], kinds[1]], |r| r.get::<_, i64>(0)).ok()).unwrap_or(0) as u64
    };
    (count([NOTE, NOTE]), names > count([NOTE, FILE]))
}

/// Seal a file that another program put into a locked folder into that folder's inbox. It needs no
/// key. `file` is its path in the folder. When this answers, the sealed copy is on the disk and was
/// read back, and the readable one may go. The same file said twice waits once. The caller holds
/// the inbox lock. `folder_locked`: this computer has never opened the folder.
pub(crate) fn arrive(
    c: &Catalog,
    e: &Entry,
    service: &VaultService,
    folder: &str,
    file: &str,
    data: &[u8],
) -> Result<()> {
    use base64::Engine;
    let found = service.keyed_folder_of(Some(folder)).map_err(failed)?.ok_or_else(changed)?;
    let (sub, name) = file.rsplit_once('/').unwrap_or(("", file));
    let target = if sub.is_empty() { found.folder.clone() } else { format!("{}/{sub}", found.folder) };
    let note = name.to_lowercase().ends_with(".md");
    let mut hash = Sha256::new();
    for part in [stated_id(&found).unwrap_or_default().as_bytes(), file.as_bytes(), data] {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    let id = uuid::Builder::from_random_bytes(hash.finalize()[..16].try_into().map_err(failed)?).into_uuid().to_string();
    let title = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let message = json!({"requestId":id,"targetFolder":target,"name":name,"title":title,
        "data":base64::engine::general_purpose::STANDARD.encode(data)});
    let keyed = match store_in_folder(c, e, service, &found, if note { NOTE } else { FILE }, &id, &message) {
        Ok(keyed) => keyed,
        Err(Refused::NotReady) => return Err(ClipError::new("folder_locked", NOT_READY)),
        Err(Refused::Failed(error)) => return Err(error),
    };
    let known = folder_receipt(c, e, &id)?.filter(|known| known.state == "waiting").ok_or_else(changed)?;
    let there = service.folder_inbox(&keyed.place).and_then(|dir| dir.read(&known.name, LARGE)).map_err(failed)?;
    if digest(&there) != known.digest {
        return Err(changed());
    }
    Ok(())
}

/// For the step that takes a folder's key away for good (removing its protection, or deleting
/// it). What waits is filed first; if anything still waits, `then` is not run and the answer is
/// `conflict`. `then` runs while no save can arrive, so none is lost with the key files.
pub fn retire_folder<R: tauri::Runtime, T>(
    app: &tauri::AppHandle<R>,
    e: &Entry,
    folder: &str,
    then: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let c = app.state::<Catalog>();
    let _guard = c.privacy.inbox.lock().map_err(failed)?;
    let service = c.service(e)?;
    let found = service
        .keyed_folder_of(Some(folder))
        .map_err(failed)?
        .ok_or_else(changed)?;
    let id = stated_id(&found).ok_or_else(changed)?;
    run(app, &c, e, "resume", &Value::Null, Some(&id))?;
    let names = service
        .folder_inbox(&found.folder)
        .and_then(|dir| dir.names())
        .map_err(failed)?;
    if !names.is_empty() || waits(&c, e, &service, &found.folder, Some(&id)) {
        return Err(ClipError::new(
            "conflict",
            "Clips are still waiting in this folder. Look at Waiting clips first.",
        ));
    }
    then()
}

/// Called in the same transaction as the durable end of retirement, including crash recovery.
pub(crate) fn clear_folder_receipts(tx: &rusqlite::Transaction<'_>, vault: &str, id: &str) -> Result<()> {
    tx.execute("DELETE FROM inbox_meta WHERE vault=?1 AND request IN (SELECT request FROM inbox WHERE vault=?1 AND folder=?2)",
        params![vault, id]).map_err(failed)?;
    tx.execute("DELETE FROM inbox WHERE vault=? AND folder=?", params![vault, id]).map_err(failed)?;
    tx.execute("DELETE FROM arrivals WHERE vault=? AND folder=?", params![vault, id]).map_err(failed)?;
    Ok(())
}

/// An article the reader files into a locked folder with its own key: sealed into the folder's
/// inbox and filed at the next unlock. `None` when `folder` is not such a folder or is open, and
/// the caller then writes the clip as ever. `admitted` is the clip as it would be written.
pub(crate) fn article_into_locked_folder(
    state: &AppState,
    folder: &str,
    admitted: &Value,
) -> Result<Option<String>> {
    let Some(app) = state.ui.0.get() else {
        return Ok(None);
    };
    let c = app.state::<Catalog>();
    let Some(e) = c.active().as_deref().and_then(|id| c.entry(id).ok()) else {
        return Ok(None);
    };
    let _guard = c.privacy.inbox.lock().map_err(failed)?;
    if !live(app, &c, &e).is_some_and(|current| Arc::ptr_eq(&current.vault, &state.vault)) {
        return Err(changed());
    }
    let service = c.service(&e)?;
    let Ok(Some(found)) = service.keyed_folder_of(Some(folder)) else {
        return Ok(None);
    };
    if is_open(&service, &found.folder) {
        return Ok(None);
    }
    let id = field(admitted, "id")?.to_owned();
    match store_in_folder(&c, &e, &service, &found, ARTICLE, &id, admitted) {
        Ok(_) => {
            notify(app, &c, &e, 0);
            Ok(Some(id))
        }
        Err(Refused::NotReady) => Err(ClipError::new("folder_locked", NOT_READY)),
        Err(Refused::Failed(error)) => Err(error),
    }
}

/// Take back an article that waits in a folder's inbox.
pub(crate) fn article_undo(state: &AppState, id: &str) -> Result<()> {
    let gone = || {
        ClipError::new(
            "clip_unavailable",
            "This copy can no longer be undone. Delete it in Clips.",
        )
    };
    let app = state.ui.0.get().ok_or_else(gone)?;
    let c = app.state::<Catalog>();
    let e = c
        .active()
        .as_deref()
        .and_then(|id| c.entry(id).ok())
        .ok_or_else(gone)?;
    let _guard = c.privacy.inbox.lock().map_err(failed)?;
    let known = folder_receipt(&c, &e, id)?
        .filter(|known| known.state == "waiting")
        .ok_or_else(gone)?;
    let service = c.service(&e)?;
    let place = locate(&service, &known.keyed).ok_or_else(gone)?;
    let dir = service.folder_inbox(&place).map_err(failed)?;
    remove(
        &c,
        &e,
        &dir,
        &known.name,
        Some(&known.digest),
        Some(&known.keyed.id),
    )?;
    notify(app, &c, &e, 0);
    Ok(())
}

/// One inbox of the open vault: its own, or that of an open folder with its own key.
struct Place {
    dir: PrivateDirectory,
    key: Option<Arc<vault_crypto::Vault>>,
    folder: Option<Keyed>,
}

/// File a `clip.save` whose place lies in a folder with its own key: straight into the folder,
/// sealed with its key, with no ledger row. A save from a folder's inbox is filed in that folder
/// and nowhere else, whatever the file says. Answers the clip's id and the hash of its file.
fn file_keyed(
    state: &AppState,
    service: &VaultService,
    from: Option<&Keyed>,
    p: Value,
) -> Option<(String, String)> {
    let found = service.keyed_folder_of(p["targetFolder"].as_str()).ok()??;
    let id = stated_id(&found)?;
    if from.is_some_and(|from| from.id != id) || !is_open(service, &found.folder) {
        return None;
    }
    let input = serde_json::from_value(p).ok()?;
    let vault = state.vault.lock().ok()?;
    let filed = clipperfeed_core::clip_save::file_inbox_clip(&vault, input);
    drop(vault);
    state.library.vault_changed();
    filed.outcome.ok.then_some(())?;
    point("clip_written");
    Some((filed.outcome.item_id?, filed.sha256?))
}

/// Put a file that waited in the inbox of the folder `from` where it was dropped, sealed with the
/// folder's key. Answers its path in the folder now, and whether its own name was taken.
fn file_arrival(
    state: &AppState,
    service: &VaultService,
    from: &Keyed,
    key: &vault_crypto::Vault,
    id: &str,
    p: &Value,
) -> Option<(String, bool)> {
    use base64::Engine;
    let folder = p["targetFolder"].as_str()?;
    let found = service.keyed_folder_of(Some(folder)).ok()??;
    if stated_id(&found)? != from.id || !is_open(service, &found.folder) {
        return None;
    }
    let name = p["name"].as_str().filter(|name| !name.contains('/') && !name.to_lowercase().ends_with(".age"))?;
    let data = base64::engine::general_purpose::STANDARD.decode(p["data"].as_str()?).ok()?;
    let at = format!("{CLIPS_DIR}/{folder}/{name}");
    let token = uuid::Uuid::parse_str(id).unwrap_or_else(|_| uuid::Uuid::new_v4());
    let vault = state.vault.lock().ok()?;
    let placed = clipperfeed_core::migrate::place(service.vault_path()?, &at, &data, key, token).ok()?;
    drop(vault);
    state.library.vault_changed();
    let inside = placed.strip_prefix(&format!("{CLIPS_DIR}/{}/", found.folder))?.to_owned();
    Some((inside, placed != at))
}

/// File an article that waited in the inbox of the folder `from`.
fn file_article(
    state: &AppState,
    service: &VaultService,
    from: &Keyed,
    p: Value,
) -> Option<String> {
    let found = service.keyed_folder_of(p["folder"].as_str()).ok()??;
    if stated_id(&found)? != from.id || !is_open(service, &found.folder) {
        return None;
    }
    chrono::DateTime::from_timestamp(p["captured_secs"].as_i64()?, 0)?;
    let admitted = serde_json::from_value(p).ok()?;
    let vault = state.vault.lock().ok()?;
    let saved = crate::services::save_clip(&vault, admitted).ok()?;
    drop(vault);
    state.library.vault_changed();
    Some(saved.clip_id)
}

pub fn command<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    e: &Entry,
    cmd: &str,
    r: &Value,
) -> Result<Value> {
    let c = app.state::<Catalog>();
    let _guard = c.privacy.inbox.lock().map_err(failed)?;
    run(app, &c, e, cmd, r, None)
}

/// The work of [`command`]. The caller holds the inbox lock. With `only`, nothing but the inbox
/// of the folder with that id is looked at.
fn run<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    c: &Catalog,
    e: &Entry,
    cmd: &str,
    r: &Value,
    only: Option<&str>,
) -> Result<Value> {
    if c.active().as_ref() != Some(&e.vault_id) || c.locked() {
        return Err(changed());
    }
    let key = c.privacy.key.lock().map_err(failed)?.clone();
    if c.protected(e) && key.is_none() {
        return Err(changed());
    }
    let service = c.service(e)?;
    let state = app
        .state::<AppStateHandle>()
        .clone_state()
        .map_err(failed)?;
    let db = clipperfeed_core::storage::open(&state.feed.db_path).map_err(failed)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS filed(request TEXT PRIMARY KEY,data TEXT)")
        .map_err(failed)?;
    if only.is_none() {
        // A cold session may not have walked the folder tree yet.
        service.list_folders().map_err(failed)?;
    }
    let known = folders(&service);
    let mut places = Vec::new();
    if only.is_none() {
        places.push(Place {
            dir: service.private_directory("inbox").map_err(failed)?,
            key,
            folder: None,
        });
    }
    for (keyed, open) in &known {
        if !*open || only.is_some_and(|id| id != keyed.id) {
            continue;
        }
        let Ok(Some(found)) = service.keyed_folder_of(Some(&keyed.place)) else {
            continue;
        };
        if !pinned(c, e, &found).is_ok_and(|(current, _)| current.id == keyed.id) {
            continue;
        }
        let Some(root) = service.vault_path() else {
            continue;
        };
        let Some(key) =
            clipperfeed_core::storage::folder_key(&root.join(CLIPS_DIR).join(&keyed.place))
        else {
            continue;
        };
        // A folder whose inbox cannot be opened is passed over: the others are still filed.
        let Ok(dir) = service.folder_inbox(&keyed.place) else {
            continue;
        };
        places.push(Place {
            dir,
            key: Some(key),
            folder: Some(keyed.clone()),
        });
    }
    let mut items = vec![];
    let mut cleanup_failed = std::collections::HashSet::new();
    let mut unknown: usize = 0;
    for place in &places {
        let dir = &place.dir;
        let within = place.folder.as_ref();
        let scope = within.map(|keyed| keyed.id.as_str());
        let mut cleanup = |id: &str, name: &str, hash: &str| -> Result<()> {
            c.db.lock().map_err(failed)?.execute(
            "UPDATE inbox SET state='filed' WHERE vault=? AND name=? AND folder IS ? AND digest=?",
            params![e.vault_id,name,scope,hash]).map_err(failed)?;
            if dir.discard(name, hash).is_err() {
                cleanup_failed.insert(id.to_owned());
            }
            Ok(())
        };
        let names = reconcile(c, e, dir, Some(&db), within.map(|keyed| keyed.id.as_str()))?;
        for name in names {
            if c.locked() {
                return Err(changed());
            }
            let bytes = match dir.read(&name, limit(scope)) {
                Ok(bytes) => bytes,
                Err(_) => {
                    let id = format!("unreadable-{name}");
                    if r["requestId"] == id && cmd == "waiting_clip_discard" {
                        remove(c, e, dir, &name, None, scope)?;
                        notify(app, c, e, unknown);
                        return Ok(Value::Null);
                    }
                    let item = json!({"requestId":id,"state":"failed","title":name,"folder":within.map(|keyed| keyed.place.as_str()),"arrivedAt":0,"sizeBytes":0,"clipId":null});
                    if r["requestId"] == id && cmd == "waiting_clip_get" {
                        return Ok(
                            json!({"requestId":id,"state":"failed","title":name,"folder":within.map(|keyed| keyed.place.as_str()),"arrivedAt":0,"sizeBytes":0,"clipId":null,"markdown":UNREADABLE,"claimedUrl":null,"pictures":0}),
                        );
                    }
                    items.push(item);
                    continue;
                }
            };
            let hash = digest(&bytes);
            let mut msg = match place.key.as_ref().map(|k| k.open(&bytes)) {
                None => serde_json::from_slice(&bytes).unwrap_or_default(),
                Some(Ok(vault_crypto::Opened::Unknown(v))) => {
                    serde_json::from_slice::<Value>(&v).unwrap_or_default()
                }
                _ => Value::Null,
            };
            let kind = msg["kind"].as_str().unwrap_or("").to_owned();
            let at = msg["at"].as_i64().unwrap_or_default();
            let mut p = msg.get_mut("payload").map(Value::take).unwrap_or_default();
            // An article's message names itself and its folder with other words than a browser's.
            let (claim_key, folder_key) = if kind == ARTICLE {
                ("id", "folder")
            } else {
                ("requestId", "targetFolder")
            };
            let claim = p[claim_key].as_str().unwrap_or("").to_owned();
            let rec = match within {
                None => receipt(c, e, &claim)?,
                Some(keyed) => folder_receipt(c, e, &claim)?
                    .filter(|known| known.keyed.id == keyed.id)
                    .map(|known| {
                        // Only a locally authenticated payload may follow a renamed folder.
                        if known.digest == hash && known.keyed.place != keyed.place {
                            if let Some(rest) = p[folder_key]
                                .as_str()
                                .and_then(|target| target.strip_prefix(&known.keyed.place))
                            {
                                if rest.is_empty() || rest.starts_with('/') {
                                    p[folder_key] = json!(format!("{}{rest}", keyed.place));
                                }
                            }
                        }
                        (known.name, known.digest, known.state)
                    }),
            };
            let rec = rec.filter(|(n, h, _)| n == &name && h == &hash);
            let done = rec.as_ref().is_some_and(|(_, _, s)| s == "filed");
            let trusted = rec
                .as_ref()
                .is_some_and(|(_, _, s)| matches!(s.as_str(), "pending" | "waiting"));
            let recorded = trusted || rec.as_ref().is_some_and(|(_, _, s)| s == "filed");
            let id = if recorded {
                claim.clone()
            } else {
                format!("unknown-{hash}")
            };
            // Its place lies in a folder with its own key: it is filed there directly and leaves no row in `filed`.
            let target = r.get("folder").unwrap_or(&p[folder_key]);
            let keyed_place = within.is_some()
                || (kind == "clip.save"
                    && matches!(service.keyed_folder_of(target.as_str()), Ok(Some(_))));
            // An accepted unknown item is identified by its digest, never its claimed request ID.
            let already = if keyed_place {
                done && recorded
            } else {
                db.query_row("SELECT EXISTS(SELECT 1 FROM filed WHERE request=? AND (? OR json_extract(data,'$.sourceName')=?))",params![id,recorded,name],|r|r.get::<_,bool>(0)).map_err(failed)?
            };
            if already {
                cleanup(&id, &name, &hash)?;
                continue;
            }
            if trusted {
                set_state(c, e, &name, "waiting", scope)?;
            }
            if !trusted && within.is_none() {
                unknown += 1
            }
            if !matches!(cmd, "waiting_clips" | "resume") && r["requestId"] != id {
                continue;
            }
            let mut item = json!({"requestId":id,"state":if trusted{"failed"}else{"unknown_origin"},"title":p["title"],"folder":p[folder_key],"arrivedAt":at,"sizeBytes":bytes.len(),"clipId":null});
            if cmd == "waiting_clip_get" {
                item["markdown"] = if arrival(&kind) {
                    use base64::Engine;
                    let data = base64::engine::general_purpose::STANDARD.decode(p["data"].as_str().unwrap_or_default());
                    json!(if kind == NOTE { String::from_utf8_lossy(&data.unwrap_or_default()).into_owned() } else { String::new() })
                } else {
                    p["markdown"].clone()
                };
                item["claimedUrl"] = p["url"].clone();
                item["pictures"] = json!(0);
                return Ok(item);
            }
            if cmd == "waiting_clip_discard" {
                remove(c, e, dir, &name, Some(&hash), scope)?;
                notify(app, c, e, unknown.saturating_sub(1));
                return Ok(Value::Null);
            }
            if (trusted && cmd == "resume") || cmd == "waiting_clip_accept" {
                if !p.is_object() {
                    return Err(changed());
                }
                if arrival(&kind) {
                    if let Some(folder) = r.get("folder") {
                        p[folder_key] = folder.clone();
                    }
                    let filed = within.zip(place.key.as_ref())
                        .and_then(|(from, key)| file_arrival(&state, &service, from, key, &id, &p).map(|done| (from, done)));
                    if let Some((from, (now, taken))) = filed {
                        if taken {
                            crate::migration::folder_job::arrivals::kept_both(c, e, &from.id, &now)?;
                        }
                        // Nothing is kept of it: the same note may be dropped again.
                        let _ = remove(c, e, dir, &name, Some(&hash), scope);
                        state.ui.changed("clips");
                        if cmd == "waiting_clip_accept" {
                            item["state"] = json!("filed");
                            notify(app, c, e, unknown);
                            return Ok(item);
                        }
                        continue;
                    }
                    items.push(item);
                    continue;
                }
                p[claim_key] = json!(id);
                if let Some(folder) = r.get("folder") {
                    p[folder_key] = folder.clone()
                }
                let valid = if kind == ARTICLE {
                    within.is_some()
                } else {
                    hub_pipe::valid_payload(&kind, &p)
                };
                if valid {
                    // The clip's id, and for a folder with its own key the hash of the clip's file.
                    let filed: Option<(Value, Option<String>)> = match kind.as_str() {
                        "clip.save" if keyed_place => file_keyed(&state, &service, within, p)
                            .map(|(clip, sha)| (json!(clip), Some(sha))),
                        ARTICLE => within
                            .and_then(|from| file_article(&state, &service, from, p))
                            .map(|clip| (json!(clip), None)),
                        "clip.save" => hub_pipe::dispatch_local(&state, &kind, p)
                            .ok()
                            .filter(|v| v["payload"]["ok"] == true)
                            .map(|v| (v["payload"]["itemId"].clone(), None)),
                        "feed.subscribe" if within.is_none() => {
                            // Earlier builds finalized outages. Reopen only that same waiting feed.
                            db.execute(
                            "DELETE FROM bridge_operations WHERE request_id=?1 AND op_kind='feed.subscribe'
                             AND json_extract(request_json,'$.validation')='Unreachable'
                             AND json_extract(request_json,'$.payload.feedUrl')=?2
                             AND (result_json IS NULL OR json_extract(result_json,'$.error.code')='feed_unreachable')",
                            params![id, p["feedUrl"].as_str()],
                        ).map_err(failed)?;
                            tauri::async_runtime::block_on(hub_pipe::subscribe(&state, &id, &p))
                                .ok()
                                .filter(|v| v["payload"]["ok"] == true)
                                .map(|v| (v["payload"]["itemId"].clone(), None))
                        }
                        _ => continue,
                    };
                    if let Some((clip, sha)) = filed {
                        item["state"] = json!("filed");
                        if !trusted {
                            item["sourceName"] = json!(name);
                        }
                        item["clipId"] = clip;
                        if keyed_place {
                            // No row in `filed`: it would keep the title. The receipt says it is filed.
                            if let Some(sha) = sha {
                                c.db.lock().map_err(failed)?.execute("UPDATE inbox SET state='filed',clip_digest=? WHERE vault=? AND name=? AND folder IS ? AND digest=?",
                                params![sha, e.vault_id, name, scope,hash]).map_err(failed)?;
                            }
                            point("filed");
                            state.ui.changed("clips");
                        } else {
                            db.execute(
                                "INSERT OR REPLACE INTO filed VALUES(?,?)",
                                [id.clone(), item.to_string()],
                            )
                            .map_err(failed)?;
                        }
                        cleanup(&id, &name, &hash)?;
                        point("cleaned");
                        if cmd == "waiting_clip_accept" {
                            notify(app, c, e, unknown.saturating_sub(1));
                            return Ok(item);
                        }
                        continue;
                    }
                }
            }
            items.push(item)
        }
    }
    if !matches!(cmd, "waiting_clips" | "resume") {
        return Err(ClipError::new("not_found", "Waiting item unavailable."));
    }
    if only.is_some() {
        return Ok(json!(items));
    }
    let mut stmt = db.prepare("SELECT data FROM filed").map_err(failed)?;
    for raw in stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(failed)?
    {
        let mut item: Value = serde_json::from_str(&raw.map_err(failed)?).map_err(failed)?;
        if let Some(row) = item.as_object_mut() {
            row.remove("sourceName");
        }
        if item["requestId"]
            .as_str()
            .is_some_and(|id| cleanup_failed.contains(id))
        {
            item["state"] = json!("failed");
            item["cleanupFailed"] = json!(true);
        }
        items.push(item);
    }
    // A locked folder says only that something waits in it: no number, no title, no time.
    for (keyed, open) in &known {
        if !*open && waits(c, e, &service, &keyed.place, Some(&keyed.id)) {
            items.push(json!({"requestId":format!("folder-{}",keyed.id),"state":"folder_locked","title":null,"folder":keyed.place,"arrivedAt":0,"sizeBytes":0,"clipId":null}));
        }
    }
    if cmd == "resume" {
        notify(app, c, e, unknown)
    }
    Ok(json!(items))
}

const UNREADABLE: &str = "In File Explorer, open .clipperfeed/inbox in this vault. Make this file available offline or move the entry out of the folder, then reopen the waiting list.";

fn point(_step: &str) {
    #[cfg(test)]
    crate::encrypted_tests::stop_at(_step);
}

fn forget(c: &Catalog, e: &Entry, name: &str, folder: Option<&str>) -> Result<()> {
    let db = c.db.lock().map_err(failed)?;
    let tx = db.unchecked_transaction().map_err(failed)?;
    tx.execute(
        "DELETE FROM inbox_meta WHERE vault=?1 AND request IN
        (SELECT request FROM inbox WHERE vault=?1 AND name=?2 AND folder IS ?3)",
        params![e.vault_id, name, folder],
    )
    .map_err(failed)?;
    tx.execute(
        "DELETE FROM inbox WHERE vault=? AND name=? AND folder IS ?",
        params![e.vault_id, name, folder],
    )
    .map_err(failed)?;
    tx.commit().map_err(failed)
}

fn remove(
    c: &Catalog,
    e: &Entry,
    dir: &PrivateDirectory,
    name: &str,
    hash: Option<&str>,
    folder: Option<&str>,
) -> Result<()> {
    // The caller holds the inbox lock through both the intent and its resolution.
    let previous: Option<String> =
        c.db.lock()
            .map_err(failed)?
            .query_row(
                "SELECT state FROM inbox WHERE vault=? AND name=? AND folder IS ?",
                params![e.vault_id, name, folder],
                |r| r.get(0),
            )
            .optional()
            .map_err(failed)?;
    set_state(c, e, name, "removing", folder)?;
    point("removing");
    let removal = match hash {
        Some(hash) => dir.discard(name, hash).map_err(failed),
        None => dir
            .discard_unreadable(name, limit(folder))
            .map_err(|_| ClipError::new("storage_failure", UNREADABLE)),
    };
    if let Err(error) = removal {
        if let Some(state) = previous {
            if dir
                .names()
                .is_ok_and(|names| names.iter().any(|n| n == name))
            {
                set_state(c, e, name, &state, folder)?;
            }
        }
        return Err(error);
    }
    point("unlinked");
    forget(c, e, name, folder)?;
    point("forgotten");
    Ok(())
}

// Caller holds the inbox lock. The vault database is available only after unlock.
// `folder` is the id of the folder whose inbox `dir` is, or `None` for the vault's own.
fn reconcile(
    c: &Catalog,
    e: &Entry,
    dir: &PrivateDirectory,
    db: Option<&rusqlite::Connection>,
    folder: Option<&str>,
) -> Result<Vec<String>> {
    let mut names = dir.names().map_err(failed)?;
    let receipts = {
        let catalog = c.db.lock().map_err(failed)?;
        let mut stmt = catalog.prepare("SELECT request,name,state,digest FROM inbox WHERE vault=?1 AND state!='filed' AND folder IS ?2").map_err(failed)?;
        let rows = stmt
            .query_map(params![e.vault_id, folder], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(failed)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(failed)?
    };
    for (request, name, state, hash) in receipts {
        if state == "removing" {
            // Never remove a substituted file. Leave it for explicit review.
            if names.contains(&name) && dir.discard(&name, &hash).is_err() {
                continue;
            }
            forget(c, e, &name, folder)?;
            names.retain(|n| n != &name);
            continue;
        }
        if state == "pending" || state.starts_with("writing:") {
            let prefix = format!("clipperfeed-{name}.stage-");
            for stage in names.clone().into_iter().filter(|n| n.starts_with(&prefix)) {
                let owned = state.strip_prefix("writing:") == stage.strip_prefix(&prefix);
                if !owned && state != "pending" {
                    continue;
                }
                let Ok(data) = dir.read(&stage, limit(folder)) else {
                    continue;
                };
                let actual = digest(&data);
                if actual == hash && !names.contains(&name) {
                    if dir.publish_save(&stage).is_err() {
                        continue;
                    }
                    names.push(name.clone());
                } else if !owned || dir.discard(&stage, &actual).is_err() {
                    continue;
                }
                names.retain(|n| n != &stage);
            }
            if names.contains(&name) {
                if dir.read(&name, limit(folder)).is_ok_and(|data| digest(&data) == hash) {
                    set_state(c, e, &name, "waiting", folder)?;
                }
            } else if !names.iter().any(|n| n.starts_with(&prefix)) {
                forget(c, e, &name, folder)?;
            }
        } else if state == "waiting" && !names.contains(&name) {
            if folder.is_some() {
                // A folder's saves leave no row in `filed`. The file is gone: so is the save.
                forget(c, e, &name, folder)?;
                continue;
            }
            let Some(db) = db else { continue };
            let filed: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM filed WHERE request=?)",
                    [&request],
                    |r| r.get(0),
                )
                .map_err(failed)?;
            if filed {
                set_state(c, e, &name, "filed", folder)?;
            } else {
                forget(c, e, &name, folder)?;
            }
        }
    }
    Ok(names)
}

pub(crate) fn recover(c: &Catalog, e: &Entry) -> Result<()> {
    let _guard = c.privacy.inbox.lock().map_err(failed)?;
    let vault = c.service(e)?;
    if vault.portable_id().map_err(failed)? != e.vault_id {
        return Err(changed());
    }
    let dir = vault.private_directory("inbox").map_err(failed)?;
    reconcile(c, e, &dir, None, None)?;
    let interrupted = {
        let db = c.db.lock().map_err(failed)?;
        let mut stmt = db.prepare("SELECT DISTINCT folder,place FROM inbox WHERE vault=? AND folder IS NOT NULL AND (state IN ('pending','removing') OR state LIKE 'writing:%')").map_err(failed)?;
        let rows = stmt
            .query_map([&e.vault_id], |r| {
                Ok(Keyed {
                    id: r.get(0)?,
                    place: r.get(1)?,
                })
            })
            .map_err(failed)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(failed)?
    };
    for keyed in interrupted {
        if let Some(place) = locate(&vault, &keyed) {
            if let Ok(dir) = vault.folder_inbox(&place) {
                reconcile(c, e, &dir, None, Some(&keyed.id))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    use clipperfeed_core::storage;
    use std::{path::Path, sync::Mutex};
    use tauri::test::{mock_builder, mock_context, noop_assets};
    use vault_crypto::Vault;

    fn mock(c: Catalog, e: &Entry, base: &Path) -> tauri::App<tauri::test::MockRuntime> {
        c.select(&e.vault_id).unwrap();
        *c.active.lock().unwrap() = Some(e.vault_id.clone());
        let db = base.join("vaults").join(&e.vault_id).join("vault.db");
        let state = crate::build_state(db.clone(), Some(db.with_file_name("config.json"))).unwrap();
        mock_builder()
            .manage(c)
            .manage(AppStateHandle(Arc::new(Mutex::new(Some(state)))))
            .build(mock_context(noop_assets()))
            .unwrap()
    }

    fn pin(c: &Catalog, key: &Vault) {
        c.db.lock()
            .unwrap()
            .execute(
                "INSERT INTO pins VALUES(?,?)",
                params![key.info().id().to_string(), key.info().json()],
            )
            .unwrap();
    }

    fn marker(e: &Entry, key: &Vault) {
        let dir = e.path.join("clips/Private/.clipperfeed");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("folder.json"), key.info().json()).unwrap();
        storage::bind_folder(&e.path.join("clips/Private"), Some(key.info().id()), None);
    }

    fn page() -> Value {
        let mut p = payload();
        p["targetFolder"] = json!("Private");
        p
    }

    #[test]
    fn protected_saves() {
        for encrypted in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let base = tmp.path();
            let c = Catalog::open(base).unwrap();
            let e = c.register(&base.join("vault"), None).unwrap();
            let db = base.join("vaults").join(&e.vault_id).join("vault.db");
            if encrypted {
                let key = Arc::new(Vault::generate(e.vault_id.parse().unwrap()).unwrap());
                fs::write(e.path.join(".clipperfeed/vault.json"), key.info().json()).unwrap();
                pin(&c, &key);
                storage::bind(&e.path, &db, Some(key.clone()));
                *c.privacy.key.lock().unwrap() = Some(key);
            }
            let app = mock(c, &e, base);
            let h = app.handle();
            let c = h.state::<Catalog>();
            let v = c.service(&e).unwrap();
            let key = Arc::new(Vault::generate(uuid::Uuid::new_v4()).unwrap());
            marker(&e, &key);
            let send = |kind, p: &Value| {
                folder_bridge(h, &c, &e, kind, p).unwrap().unwrap()["payload"].clone()
            };
            assert_eq!(
                send("clip.save", &page())["error"]["code"],
                "folder_not_ready"
            );
            crate::sealed_folders::remember(&c, &e.vault_id, "Private", key.info()).unwrap();
            let other = Vault::generate(uuid::Uuid::new_v4()).unwrap();
            pin(&c, &other);
            marker(&e, &other);
            assert_eq!(
                send("clip.save", &page())["error"]["code"],
                "folder_not_ready"
            );
            marker(&e, &Vault::generate(key.info().id()).unwrap());
            assert_eq!(
                send("clip.save", &page())["error"]["code"],
                "folder_not_ready"
            );
            marker(&e, &key);
            c.privacy
                .locked
                .store(encrypted, std::sync::atomic::Ordering::Release);
            let op = json!({"requestId":"check","opId":"op-test"});
            let saved = send("clip.save", &page());
            assert_eq!(saved["waitingIn"], "folder");
            assert_eq!(send("clip.save", &page()), saved);
            assert_eq!(send("operationStatus", &op)["result"], saved);
            assert_eq!(c.waiting(&e), 0);
            assert!(folder_waits(&c, &e, "Private"));
            assert_eq!(send("clip.undo", &op)["state"], "removed");
            assert!(!folder_waits(&c, &e, "Private"));
            assert_eq!(send("clip.save", &page())["waiting"], true);
            c.privacy
                .locked
                .store(false, std::sync::atomic::Ordering::Release);
            let items = command(h, &e, "waiting_clips", &Value::Null).unwrap();
            assert_eq!(items.as_array().unwrap().len(), 1);
            assert_eq!(items[0]["state"], "folder_locked");
            assert!(items[0]["title"].is_null());
            let article = json!({"id":"rss-queued","title":"Article","folder":"Private",
                "captured_secs":1700000000u64,"url":"https://example.org/article","category":null,
                "feed_source":"https://example.org/feed","markdown":"Article marker"});
            let found = v.keyed_folder_of(Some("Private")).unwrap().unwrap();
            assert!(store_in_folder(&c, &e, &v, &found, ARTICLE, "rss-queued", &article).is_ok());
            let dir = v.folder_inbox("Private").unwrap();
            let bad = format!("{}.age", uuid::Uuid::new_v4());
            dir.create(&bad, b"broken").unwrap();
            let keys = e.path.join("clips/Private/.clipperfeed/keys");
            fs::create_dir_all(&keys).unwrap();
            let (recovery, wrap) = key.wrap_recovery().unwrap();
            fs::write(keys.join("recovery.age"), wrap).unwrap();
            fs::write(
                keys.join("passphrase.age"),
                key.wrap_passphrase("violet orange red yellow green")
                    .unwrap(),
            )
            .unwrap();
            let state = h.state::<AppStateHandle>().clone_state().unwrap();
            let request = json!({"vaultId":e.vault_id,"generation":c.epoch(),"path":"Private",
                "with":{"kind":"recovery","recoveryKey":recovery.as_str()}});
            let status =
                crate::sealed_folders::run(h, &c, &state, "folder_protection_status", &request)
                    .unwrap();
            assert_eq!(status["waiting"], true);
            crate::sealed_folders::run(h, &c, &state, "folder_unlock", &request).unwrap();
            assert_eq!(dir.names().unwrap(), vec![bad]);
            assert_eq!(
                folder_receipt(&c, &e, "rss-queued").unwrap().unwrap().state,
                "filed"
            );
            assert!(crate::services::read_clip(&v, "rss-queued").is_ok());
            assert!(send("operationStatus", &op)["result"]
                .get("waiting")
                .is_none());
            assert_eq!(send("clip.undo", &op)["state"], "removed");
            let mut another = page();
            another["requestId"] = json!("open");
            let result = send("clip.save", &another);
            assert_eq!(result["ok"], true);
            assert!(result.get("waiting").is_none());
            assert_eq!(send("clip.save", &another), result);
            let conn = storage::open(&db).unwrap();
            for table in ["bridge_operations", "filed"] {
                assert_eq!(
                    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                        .get::<_, i64>(0))
                        .unwrap(),
                    0
                );
            }
            storage::forget_folder(&e.path.join("clips/Private"));
            storage::bind(&e.path, &db, None);
        }
    }

    /// Notes that another program put into a locked folder: sealed without a key, filed by the unlock.
    #[test]
    fn notes_dropped_into_a_locked_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let c = Catalog::open(base).unwrap();
        let e = c.register(&base.join("vault"), None).unwrap();
        let app = mock(c, &e, base);
        let h = app.handle();
        let c = h.state::<Catalog>();
        let key = Arc::new(Vault::generate(uuid::Uuid::new_v4()).unwrap());
        marker(&e, &key);
        let root = e.path.join("clips/Private");
        let drop_in = |notes: &[(&str, &[u8])]| {
            for (note, data) in notes {
                fs::create_dir_all(root.join(note).parent().unwrap()).unwrap();
                fs::write(root.join(note), data).unwrap();
            }
            let names: Vec<String> = notes.iter().map(|(note, _)| note.to_string()).filter(|n| n.ends_with(".md")).collect();
            crate::migration::folder_job::arrivals::seal_dropped(&c, &e, "Private", &names).unwrap()
        };
        // A folder this computer never opened: whose key it has is not known.
        assert_eq!(drop_in(&[("n.md", b"one")]), [("n.md".to_string(), Some("needs_unlock"))]);
        assert_eq!(fs::read(root.join("n.md")).unwrap(), b"one");
        crate::sealed_folders::remember(&c, &e.vault_id, "Private", key.info()).unwrap();

        let big = vec![b'x'; 4 * 1024 * 1024];
        let done = drop_in(&[("n.md", b"one"), ("Sub/deep.md", b"deep ![](p.png)"), ("Sub/p.png", b"picture"), ("big.md", &big)]);
        assert!(done.len() == 3 && done.iter().all(|(_, left)| left.is_none()), "{done:?}");
        for gone in ["n.md", "Sub/deep.md", "Sub/p.png", "big.md"] {
            assert!(!root.join(gone).exists(), "{gone}");
        }
        assert_eq!(folder_arrived(&c, &e, "Private"), (3, false));
        // The same name again, with other text and with the same.
        drop_in(&[("n.md", b"two")]);
        drop_in(&[("n.md", b"one")]);
        assert_eq!(folder_arrived(&c, &e, "Private"), (4, false));
        // Nothing of them can be read before the unlock.
        let dir = c.service(&e).unwrap().folder_inbox("Private").unwrap();
        for name in dir.names().unwrap() {
            let bytes = dir.read(&name, LARGE).unwrap();
            assert!(!bytes.windows(7).any(|part| part == b"picture"));
        }
        let items = command(h, &e, "waiting_clips", &Value::Null).unwrap();
        assert!(items.as_array().unwrap().iter().all(|item| item["title"].is_null()));

        let keys = root.join(".clipperfeed/keys");
        fs::create_dir_all(&keys).unwrap();
        let (recovery, wrap) = key.wrap_recovery().unwrap();
        fs::write(keys.join("recovery.age"), wrap).unwrap();
        fs::write(keys.join("passphrase.age"), key.wrap_passphrase("violet orange red yellow green").unwrap()).unwrap();
        let state = h.state::<AppStateHandle>().clone_state().unwrap();
        let request = json!({"vaultId":e.vault_id,"generation":c.epoch(),"path":"Private",
            "with":{"kind":"recovery","recoveryKey":recovery.as_str()}});
        crate::sealed_folders::run(h, &c, &state, "folder_unlock", &request).unwrap();
        let opened = |name: &str| match key.open(&fs::read(root.join(name)).unwrap()).unwrap() {
            vault_crypto::Opened::Verified(data) => data.to_vec(),
            _ => panic!("not sealed by this folder"),
        };
        let mut both = vec![opened("n.md.age"), opened("n 2.md.age")];
        both.sort();
        assert_eq!(both, [b"one".to_vec(), b"two".to_vec()]);
        assert_eq!(opened("Sub/deep.md.age"), b"deep ![](p.png)");
        assert_eq!(opened("Sub/p.png.age"), b"picture");
        assert_eq!(opened("big.md.age"), big);
        assert_eq!(folder_arrived(&c, &e, "Private"), (0, false));
        assert!(dir.names().unwrap().is_empty());
        let status = crate::sealed_folders::run(h, &c, &state, "folder_protection_status", &request).unwrap();
        assert_eq!(status["recent"][0]["kind"], "kept_both");
        assert_eq!(status["recent"][0]["name"], "n 2.md");
        // Notes without an id of this app are clips of the folder they were put in.
        state.library.vault_changed();
        let rows = state.library.rows(&state.vault.lock().unwrap()).unwrap();
        let mut found: Vec<_> = rows.iter().map(|row| (row.folder.clone().unwrap_or_default(), row.title.clone())).collect();
        found.sort();
        let of = |folder: &str, title: &str| (folder.to_string(), title.to_string());
        assert_eq!(found, [of("Private", "big"), of("Private", "n"), of("Private", "n 2"), of("Private/Sub", "deep")]);
        storage::forget_folder(&root);
    }

    #[test]
    fn folder_worker() {
        let Ok(mode) = std::env::var("CF_CRASH_MODE") else {
            return;
        };
        let base = std::env::current_dir().unwrap();
        let c = Catalog::open(&base).unwrap();
        let e = c.list().unwrap().pop().unwrap();
        let app = mock(c, &e, &base);
        let h = app.handle();
        let c = h.state::<Catalog>();
        match mode.as_str() {
            "save" => {
                folder_bridge(h, &c, &e, "clip.save", &page()).unwrap();
            }
            "undo" => {
                folder_bridge(
                    h,
                    &c,
                    &e,
                    "clip.undo",
                    &json!({"requestId":"undo","opId":"op-test"}),
                )
                .unwrap();
            }
            _ => {
                let mut secret = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut secret).unwrap();
                c.service(&e)
                    .unwrap()
                    .unlock_folder(
                        "Private",
                        None,
                        clipperfeed_core::vault::FolderSecret::RecoveryKey(&secret),
                    )
                    .unwrap();
                folder_unlocked(h, &e, "Private").unwrap();
            }
        }
    }

    #[test]
    fn folder_inbox_kills() {
        let key = Arc::new(Vault::generate(uuid::Uuid::new_v4()).unwrap());
        let (secret, wrap) = key.wrap_recovery().unwrap();
        let pass = key
            .wrap_passphrase("seven quiet lamps guard this drawer")
            .unwrap();
        for (mode, steps) in [
            (
                "save",
                &[
                    "receipt",
                    "created",
                    "written",
                    "flushed",
                    "published",
                    "waiting",
                ][..],
            ),
            ("undo", &["removing", "unlinked", "forgotten"][..]),
            ("file", &["clip_written", "filed", "cleaned"][..]),
        ] {
            for step in steps {
                let tmp = tempfile::tempdir().unwrap();
                let base = tmp.path();
                let c = Catalog::open(base).unwrap();
                let e = c.register(&base.join("vault"), None).unwrap();
                let v = c.service(&e).unwrap();
                v.create_folder("Private").unwrap();
                v.seal_folder("Private", key.clone(), &pass, &wrap).unwrap();
                v.lock_folder("Private").unwrap();
                pin(&c, &key);
                if mode != "save" {
                    let found = v.keyed_folder_of(Some("Private")).unwrap().unwrap();
                    assert!(
                        store_in_folder(&c, &e, &v, &found, "clip.save", "op-test", &page())
                            .is_ok()
                    );
                }
                drop(c);
                crate::encrypted_tests::kill_at(
                    base,
                    "inbox::tests::folder_worker",
                    step,
                    mode,
                    secret.to_string().as_bytes(),
                );
                let c = Catalog::open(base).unwrap();
                let app = mock(c, &e, base);
                let h = app.handle();
                let c = h.state::<Catalog>();
                let dir = v.folder_inbox("Private").unwrap();
                if mode == "file" {
                    storage::bind_folder(
                        &e.path.join("clips/Private"),
                        Some(key.info().id()),
                        Some(key.clone()),
                    );
                    folder_unlocked(h, &e, "Private").unwrap();
                    assert!(dir.names().unwrap().is_empty());
                    assert_eq!(
                        folder_receipt(&c, &e, "op-test").unwrap().unwrap().state,
                        "filed"
                    );
                    assert_eq!(
                        fs::read_dir(e.path.join("clips/Private"))
                            .unwrap()
                            .flatten()
                            .filter(|f| f.file_name().to_string_lossy().ends_with(".md.age"))
                            .count(),
                        1
                    );
                } else {
                    assert_eq!(
                        dir.names().unwrap().len(),
                        usize::from(mode == "save" && !matches!(*step, "receipt" | "created")),
                        "{mode} {step}"
                    );
                    let saved = folder_bridge(h, &c, &e, "clip.save", &page())
                        .unwrap()
                        .unwrap();
                    assert_eq!(saved["payload"]["waiting"], true);
                    assert_eq!(dir.names().unwrap().len(), 1);
                }
                storage::forget_folder(&e.path.join("clips/Private"));
            }
        }
    }

    fn payload() -> Value {
        json!({"requestId":"op-test","title":"waiting","url":"https://example.org","mode":"page","markdown":"synthetic","capturedAt":"2026-12-25T12:00:00Z"})
    }

    #[test]
    fn inbox_worker() {
        let Ok(mode) = std::env::var("CF_CRASH_MODE") else {
            return;
        };
        let base = std::env::current_dir().unwrap();
        let c = Catalog::open(&base).unwrap();
        let e = c.list().unwrap().pop().unwrap();
        if mode == "save" {
            queue(&c, &e, "clip.save", &payload()).unwrap();
        } else {
            let dir = c.service(&e).unwrap().private_directory("inbox").unwrap();
            let (name, hash, _) = receipt(&c, &e, "op-test").unwrap().unwrap();
            let _guard = c.privacy.inbox.lock().unwrap();
            let digest = if mode == "undo" {
                hash
            } else {
                digest(&dir.read(&name, MAX).unwrap())
            };
            remove(&c, &e, &dir, &name, Some(&digest), None).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn bridge_final_denied_undo() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let e = c.register(&tmp.path().join("vault"), None).unwrap();
        queue(&c, &e, "clip.save", &payload()).unwrap();
        let dir = c.service(&e).unwrap().private_directory("inbox").unwrap();
        let (name, hash, _) = receipt(&c, &e, "op-test").unwrap().unwrap();
        let path = e.path.join(".clipperfeed/inbox").join(&name);
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&path)
            .unwrap();
        let _guard = c.privacy.inbox.lock().unwrap();
        assert!(remove(&c, &e, &dir, &name, Some(&hash), None).is_err());
        drop(held);
        reconcile(&c, &e, &dir, None, None).unwrap();
        assert!(path.exists());
        assert_eq!(c.waiting(&e), 1);
        remove(&c, &e, &dir, &name, Some(&hash), None).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn inbox_kills() {
        for mode in ["save", "undo", "discard"] {
            let steps: &[&str] = if mode == "save" {
                &[
                    "receipt",
                    "created",
                    "written",
                    "flushed",
                    "published",
                    "waiting",
                ]
            } else {
                &["removing", "unlinked", "forgotten"]
            };
            for &step in steps {
                let tmp = tempfile::tempdir().unwrap();
                let c = Catalog::open(tmp.path()).unwrap();
                let e = c.register(&tmp.path().join("vault"), None).unwrap();
                if mode != "save" {
                    queue(&c, &e, "clip.save", &payload()).unwrap();
                }
                drop(c);
                crate::encrypted_tests::kill_at(
                    tmp.path(),
                    "inbox::tests::inbox_worker",
                    step,
                    mode,
                    &[],
                );
                let c = Catalog::open(tmp.path()).unwrap();
                let expected = mode == "save" && !matches!(step, "receipt" | "created");
                assert_eq!(c.waiting(&e), i64::from(expected), "{mode} {step}");
                let dir = e.path.join(".clipperfeed/inbox");
                assert_eq!(
                    fs::read_dir(dir).unwrap().count(),
                    usize::from(expected),
                    "{mode} {step}"
                );
                if expected {
                    queue(&c, &e, "clip.save", &payload()).unwrap();
                    assert_eq!(c.waiting(&e), 1);
                } else {
                    assert!(receipt(&c, &e, "op-test").unwrap().is_none());
                }
            }
        }
    }

    #[test]
    fn round_two_inbox_stage() {
        interrupted(true);
    }
    #[test]
    fn round_two_inbox_unlink() {
        interrupted(false);
    }

    fn interrupted(stage: bool) {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let e = c.register(&tmp.path().join("vault"), None).unwrap();
        queue(&c, &e, "clip.save", &payload()).unwrap();
        let dir = c.service(&e).unwrap().private_directory("inbox").unwrap();
        let name = dir.names().unwrap().pop().unwrap();
        let file = e.path.join(".clipperfeed/inbox").join(&name);
        if stage {
            set_state(&c, &e, &name, "pending", None).unwrap();
            fs::rename(
                &file,
                file.with_file_name(format!("clipperfeed-{name}.stage-{}", uuid::Uuid::new_v4())),
            )
            .unwrap();
        } else {
            fs::remove_file(&file).unwrap();
        }
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE filed(request TEXT)")
            .unwrap();
        reconcile(&c, &e, &dir, Some(&db), None).unwrap();
        assert_eq!(file.exists(), stage);
        assert_eq!(c.waiting(&e), i64::from(stage));
    }
}
