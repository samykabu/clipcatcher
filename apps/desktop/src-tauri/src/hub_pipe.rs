//! Local bridge server and the v1 request dispatcher.

use clipperfeed_core::clip_save::{
    undo_clip_for_bridge, write_clip_for_bridge, BridgeClipSaveInput,
    BridgeOperation, ClipPageIndex, ClipUndo, ClipsReader,
};
use clipperfeed_core::subscriptions::normalize_feed_url;
use clipperfeed_core::{AddSubscriptionInput, Error, UpdateSubscription, VaultState};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::AppState;

#[cfg(any(windows, test))]
const HUB_PIPE_NAME: &str = r"\\.\pipe\clipperfeed-hub";

#[cfg(any(windows, test))]
pub(crate) fn pipe_name(profile: Option<&str>) -> String {
    profile.map_or_else(|| HUB_PIPE_NAME.into(), |name| format!("{HUB_PIPE_NAME}-{name}"))
}

const PROTOCOL_VERSION: u64 = 1;
const MAX_MESSAGE_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHROME_HOST_RESPONSE_BYTES: usize = 1024 * 1024;
const FEED_SUBSCRIBE: &str = "feed.subscribe";
const MAX_LOOKUP_FEEDS: usize = 32;
const MAX_LOOKUP_CATEGORIES: usize = 256;
/// Leaves room for the rest of the reply inside the host's five-second wait.
const LOOKUP_BUDGET: std::time::Duration = std::time::Duration::from_millis(2_500);

type Failure = (&'static str, &'static str);
type Reply = Result<Value, Failure>;

const INVALID: Failure = (
    "invalid_request",
    "Request does not match the bridge contract.",
);
const INTERNAL: Failure = ("internal", "The hub could not complete the request.");
const DUPLICATE: Failure = (
    "duplicate_request",
    "Request ID belongs to another operation.",
);
const VAULT_UNAVAILABLE: Failure = ("vault_unavailable", "The vault is unavailable.");
const VAULT_READ_ONLY: Failure = ("vault_read_only", "The vault is not readable or writable.");

pub(crate) fn envelope(kind: &str, payload: Value) -> Value {
    json!({"protocolVersion": PROTOCOL_VERSION, "type": kind, "payload": payload})
}

fn bridge_error((code, message): Failure) -> Value {
    json!({"code": code, "message": message})
}

fn error_reply(id: Option<&str>, failure: Failure) -> Value {
    envelope(
        "error",
        json!({"requestId": id, "error": bridge_error(failure)}),
    )
}

fn bounded_text(value: &Value, max: usize) -> bool {
    value
        .as_str()
        .is_some_and(|s| !s.is_empty() && s.chars().count() <= max)
}

fn http_url(value: &Value) -> bool {
    let Some(raw) = value.as_str() else {
        return false;
    };
    (raw.starts_with("http://") || raw.starts_with("https://"))
        && !raw
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
        && raw.split('%').skip(1).all(|part| {
            part.as_bytes()
                .get(..2)
                .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
        })
        && url::Url::parse(raw).is_ok_and(|url| url.has_host())
}

fn optional(payload: &Value, key: &str, check: impl FnOnce(&Value) -> bool) -> bool {
    payload.get(key).is_none_or(check)
}

fn tags_valid(value: &Value) -> bool {
    value.as_array().is_some_and(|tags| {
        tags.len() <= 32
            && tags
                .iter()
                .enumerate()
                .all(|(i, tag)| bounded_text(tag, 64) && !tags[..i].contains(tag))
    })
}

pub(crate) fn valid_payload(kind: &str, payload: &Value) -> bool {
    let keys: &[&str] = match kind {
        "status"
            if optional(payload, "client", |v| {
                matches!(v.as_str(), Some("extension" | "native-host" | "hub"))
            }) =>
        {
            &["requestId", "client"]
        }
        "listDestinations" | "listFolders" => &["requestId"],
        "page.lookup"
            if http_url(&payload["url"])
                && optional(payload, "title", |v| bounded_text(v, 512))
                && optional(payload, "feedUrls", |v| {
                    v.as_array()
                        .is_some_and(|urls| urls.len() <= MAX_LOOKUP_FEEDS && urls.iter().all(http_url))
                }) =>
        {
            &["requestId", "url", "title", "feedUrls"]
        }
        "clip.undo" if bounded_text(&payload["opId"], 128) => &["requestId", "opId"],
        "app.open"
            if match payload.get("view").map(Value::as_str) {
                Some(Some("clip")) => bounded_text(&payload["itemId"], 512),
                None | Some(Some("feeds")) => payload.get("itemId").is_none(),
                _ => false,
            } =>
        {
            &["requestId", "view", "itemId"]
        }
        "operationStatus" if bounded_text(&payload["opId"], 128) => &["requestId", "opId"],
        "clip.save"
            if bounded_text(&payload["title"], 512)
                && http_url(&payload["url"])
                && optional(payload, "tags", tags_valid)
                && optional(payload, "category", |v| bounded_text(v, 256))
                && optional(payload, "feedSource", http_url)
                && clipperfeed_core::web_page::PageMetadata::valid_payload(payload)
                && optional(payload, "targetFolder", |v| {
                    v.as_str()
                        .is_some_and(|folder| !folder.is_empty() && folder.len() <= 256)
                }) =>
        {
            &[
                "requestId",
                "mode",
                "title",
                "url",
                "capturedAt",
                "markdown",
                "tags",
                "category",
                "feedSource", "author", "published", "site", "lang", "dir",
                "targetFolder",
            ]
        }
        FEED_SUBSCRIBE
            if http_url(&payload["feedUrl"])
                && optional(payload, "title", |v| bounded_text(v, 256))
                && optional(payload, "category", |v| bounded_text(v, 256))
                && optional(payload, "pollIntervalMinutes", |v| {
                    v.as_f64()
                        .is_some_and(|n| (1.0..=1440.0).contains(&n) && n.fract() == 0.0)
                }) =>
        {
            &[
                "requestId",
                "feedUrl",
                "title",
                "category",
                "pollIntervalMinutes",
            ]
        }
        _ => return false,
    };
    payload
        .as_object()
        .is_some_and(|obj| obj.keys().all(|key| keys.contains(&key.as_str())))
}

fn request_id(request: &Value) -> Option<&str> {
    request["payload"]
        .get("requestId")
        .filter(|value| bounded_text(value, 128))
        .and_then(Value::as_str)
}

async fn dispatch(state: &AppState, bytes: &[u8]) -> Value {
    if bytes.len() > MAX_MESSAGE_BYTES {
        return error_reply(None, INVALID);
    }
    let Ok(request) = serde_json::from_slice::<Value>(bytes) else {
        return error_reply(None, INVALID);
    };
    use tauri::Manager;
    let live=state.ui.0.get().and_then(|app|app.state::<crate::AppStateHandle>().clone_state().ok());
    let state=live.as_ref().unwrap_or(state);
    let payload = &request["payload"];
    let id = request_id(&request);
    let Some(request_id) = id else {
        return error_reply(None, INVALID);
    };
    if !request.as_object().is_some_and(|obj| obj.len() == 3) {
        return error_reply(id, INVALID);
    }
    match request["protocolVersion"].as_u64() {
        Some(PROTOCOL_VERSION) => {}
        Some(_) => {
            return error_reply(
                id,
                ("version_mismatch", "The hub speaks bridge protocol v1."),
            )
        }
        None => return error_reply(id, INVALID),
    }
    let kind = request["type"].as_str().unwrap_or_default();
    let mut scoped = payload.clone();
    let protected = match scoped.as_object_mut().and_then(|o| o.remove("protectedFolders")) {
        None => false,
        Some(Value::Bool(true)) if matches!(kind,"clip.save"|"operationStatus"|"listFolders"|"listDestinations") => true,
        _ => return error_reply(id, INVALID),
    };
    let target = scoped.as_object_mut().and_then(|o|o.remove("vaultId"));
    if let Some(v) = &target {
        if !v.as_str().is_some_and(|s|uuid::Uuid::parse_str(s).is_ok_and(|u|u.to_string()==s))
            || matches!(kind,"vault.list"|"status") {return error_reply(id,INVALID)}
    }
    let mut generation = None;
    if let Some(app) = state.ui.0.get() {
        let c = app.state::<crate::catalog::Catalog>();
        // The session: a save from the browser is not turned away because a folder was locked.
        generation = Some(c.session_epoch());
        if c.switching.load(std::sync::atomic::Ordering::Acquire) {
            return error_reply(id, ("vault_changed","The active vault has changed."));
        }
        let simple = scoped.as_object().is_some_and(|o|o.len()==1);
        if kind == "vault.list" {
            if !simple {return error_reply(id,INVALID)}
            // An extension that shows how far a vault is encrypted marks its request id `state-`,
            // and a native host that knows the two fields passes it on as `host-state-`. Everybody
            // else gets the list as it always was: an older extension refuses a vault with a field
            // it does not know, and an older host refuses to pass one on.
            return match c.bridge_list(request_id.starts_with("host-state-")){
                Ok(vaults)=>{
                    let mut data=json!({"requestId":request_id,"vaults":vaults});
                    if let Some(open)=&c.active() {data["openVaultId"]=json!(open)}
                    envelope("vault.list.result",data)
                },
                Err(_)=>error_reply(id,INTERNAL)
            }
        }
        if matches!(kind,"waiting.list"|"feed.count") {
            if !simple {return error_reply(id,INVALID)}
        } else if !valid_payload(kind,&scoped) {return error_reply(id,INVALID)}
        if kind == "app.open" && simple && target.is_none() {
            crate::show_main_window(app);
            return envelope("app.open.result", json!({"requestId": request_id, "state":"shown"}));
        }
        let active = c.active();
        let Some(dest)=target.as_ref().and_then(Value::as_str).or(active.as_deref()) else {
            return error_reply(id, VAULT_UNAVAILABLE)
        };
        let Ok(e)=c.entry(dest) else {return error_reply(id,("vault_unknown","Vault not listed."))};
        if !e.path.is_dir() {return error_reply(id,VAULT_UNAVAILABLE)}
        let other=c.active().as_deref()!=Some(dest);
        if other && matches!(kind,"page.lookup"|"app.open") {
            return error_reply(id,("vault_changed","Open that vault first."))
        }
        if kind == "status" {
            let mut data = json!({"requestId":request_id,"connected":true,
                "version":env!("CARGO_PKG_VERSION"),"vaultPath":e.path});
            if scoped["client"] == "native-host" {
                data["vaultId"] = json!(e.vault_id);
                data["vaultName"] = json!(crate::catalog::bridge_name(&e.name));
                data["locked"] = json!(c.locked());
                data["features"] = json!(["vaults","waiting","feedCount"]);
                if scoped["requestId"].as_str().is_some_and(|id| id.starts_with("host-meta-")) {
                    data["features"] = json!(["vaults","waiting","feedCount","pageMetadata"]);
                }
                if scoped["requestId"].as_str().is_some_and(|id| id.starts_with("host-folders-meta-")) {
                    data["features"] = json!(["vaults","waiting","feedCount","pageMetadata","protectedFolders"]);
                }
            }
            return envelope("hub.status", data);
        }
        if matches!(kind,"clip.save"|"operationStatus"|"clip.undo") {
            match crate::inbox::folder_bridge(app, &c, &e, kind, &scoped) {
                Ok(Some(mut reply)) => {
                    let result = if kind == "operationStatus" { reply["payload"].get_mut("result") } else { reply.get_mut("payload") };
                    if let Some(data) = result.and_then(Value::as_object_mut) {
                        if !protected {
                            data.remove("waitingIn");
                            if data.get("error").is_some_and(|v| v["code"] == "folder_not_ready") {
                                data.get_mut("error").unwrap()["code"] = json!("internal");
                            }
                        }
                        if target.is_none() {
                            data.remove("vaultId");
                            if !protected { data.remove("waiting"); }
                        }
                    }
                    return reply;
                }
                Ok(None) => (),
                Err(_) => return error_reply(id, INTERNAL),
            }
        }
        let inbox_only = other || c.locked() || kind == "waiting.list";
        // Check waiting first. Once the inbox stops reporting the request,
        // the filed receipt is already visible in the vault.
        let waiting = if !inbox_only && matches!(kind, "operationStatus" | "clip.undo" | "clip.save" | FEED_SUBSCRIBE) {
            let op = scoped.get("opId").unwrap_or(&scoped["requestId"]);
            let query = json!({"requestId":request_id,"opId":op});
            let Ok(status) = crate::inbox::bridge(app, &c, &e, "operationStatus", &query) else {
                return error_reply(id, INTERNAL);
            };
            let result = &status["payload"]["result"];
            if result.is_null() {
                None
            } else if kind == "clip.undo" {
                // Filing may have won the inbox lock. Fall through to the filed receipt then.
                match crate::inbox::bridge(app, &c, &e, kind, &scoped) {
                    Ok(reply) if reply["payload"]["error"]["code"] == "vault_locked" => None,
                    Ok(reply) => Some(reply),
                    Err(_) => return error_reply(id, INTERNAL),
                }
            } else if kind == "operationStatus" {
                Some(status)
            } else {
                let expected = if kind == "clip.save" { "clip.result" } else { "feed.result" };
                if result["type"] != expected { return error_reply(id, DUPLICATE); }
                Some(envelope(expected, result.clone()))
            }
        } else {
            None
        };
        if inbox_only || waiting.is_some() {
            let mut result = waiting.unwrap_or_else(|| crate::inbox::bridge(app,&c,&e,kind,&scoped)
                .unwrap_or_else(|_|error_reply(id,VAULT_UNAVAILABLE)));
            if kind == "operationStatus" && result["payload"]["state"] == "unknown" {
                // An absent inbox entry says nothing about the closed vault's receipts.
                return error_reply(id, if other { CHANGED } else { ("vault_locked","Unlock the vault to check this save.") });
            }
            if target.is_none() && matches!(kind,"clip.save"|"feed.subscribe"|"page.lookup"|"listFolders"|"operationStatus") {
                let data=if kind=="operationStatus" {result["payload"].get_mut("result")}else{result.get_mut("payload")};
                if let Some(o)=data.and_then(Value::as_object_mut){o.remove("vaultId");o.remove("waiting");o.remove("locked");}
            }
            if !protected { legacy_folders(&mut result); }
            return result
        }
        if !app.state::<crate::AppStateHandle>().clone_state().is_ok_and(|now|std::sync::Arc::ptr_eq(&now.vault,&state.vault)) {
            return error_reply(id,("vault_changed","The active vault has changed."))
        }
        if kind=="feed.count" {
            let state=state.clone();
            let req=request_id.to_owned();
            let result=tokio::task::spawn_blocking(move||feed_count(&state,&req,&e.vault_id)).await.unwrap_or(Err(INTERNAL));
            if c.locked() || Some(c.session_epoch())!=generation {return error_reply(id,("vault_changed","The active vault has changed."))}
            return result.unwrap_or_else(|e|error_reply(id,e))
        }
    }
    let payload=&scoped;
    if !valid_payload(kind, payload) {
        return error_reply(id, INVALID);
    }

    let result = if kind == FEED_SUBSCRIBE {
        subscribe(state, request_id, payload).await
    } else {
        let state = state.clone();
        let kind = kind.to_owned();
        let payload = payload.clone();
        tokio::task::spawn_blocking(move || dispatch_local(&state, &kind, payload))
            .await
            .unwrap_or(Err(INTERNAL))
    };
    let mut response = result.unwrap_or_else(|failure| error_reply(id, failure));
    if let Some(app)=state.ui.0.get() {
        let c=app.state::<crate::catalog::Catalog>();
        let committed = matches!(kind, "clip.save" | FEED_SUBSCRIBE) && response["payload"]["ok"] == true
            || kind == "clip.undo" && response["payload"]["state"] == "removed";
        if !committed && (c.locked() || Some(c.session_epoch()) != generation) {
            return error_reply(id, CHANGED);
        }
        if let Some(v)=target {
            match response["type"].as_str(){
                Some("clip.result"|"feed.result"|"page.lookup.result"|"listFolders.result")=>response["payload"]["vaultId"]=v,
                Some("operationStatus.result") if response["payload"]["result"].is_object()=>response["payload"]["result"]["vaultId"]=v,
                _=>{}
            }
        }
    }
    if !protected { legacy_folders(&mut response); }
    response
}

pub(super) fn folder_entry(path: &str, clips: usize, sealed: bool) -> Value {
    if sealed { json!({"path":path,"protected":true}) } else { json!({"path":path,"clips":clips}) }
}

pub(super) fn destinations<'a>(entries: impl Iterator<Item=(&'a str, bool)>) -> Vec<Value> {
    let mut entries: Vec<_> = entries.take(256).collect();
    entries.sort();
    entries.into_iter().map(|(path,sealed)| if sealed {json!({"path":path,"protected":true})} else {json!(path)}).collect()
}

fn legacy_folders(reply: &mut Value) {
    if let Some(rows) = reply["payload"].get_mut("folders").and_then(Value::as_array_mut) {
        for row in rows.iter_mut().filter(|v| v["protected"] == true) {
            *row = json!({"path":row["path"],"clips":0});
        }
    }
    if let Some(rows) = reply["payload"].get_mut("destinations").and_then(Value::as_array_mut) {
        for row in rows.iter_mut().filter(|v| v.is_object()) {
            *row = row["path"].take();
        }
    }
}

fn feed_count(state:&AppState,id:&str,vault:&str)->Reply{
    let subscriptions=state.subscriptions.lock().map_err(|_|INTERNAL)?.list().map_err(|_|INTERNAL)?;
    let feeds=state.feeds.lock().map_err(|_|INTERNAL)?;
    let mut rows=Vec::new();
    let mut unread=0;
    let mut failing=0;
    let total=subscriptions.len();
    for sub in subscriptions{
        let count=feeds.list_entries(&sub.id,true).map_err(|_|INTERNAL)?.len();
        unread+=count;
        failing+=usize::from(sub.error.is_some());
        if rows.len()<200 {
            let title=sub.title.as_deref().filter(|s|!s.is_empty()).unwrap_or("Feed");
            rows.push(json!({"subscriptionId":sub.id,"title":cut(title,256),"unread":count}));
        }
    }
    Ok(envelope("feed.count.result",json!({"requestId":id,"feeds":total,"vaultId":vault,"locked":false,"unread":unread,"failing":failing,"items":rows})))
}

fn vault_failure(error: Error) -> Failure {
    match error {
        Error::VaultNotFound { .. }
        | Error::VaultIdentityMismatch { .. }
        | Error::VaultReparsePoint(_) => VAULT_UNAVAILABLE,
        Error::VaultReadOnly { .. } | Error::VaultDestinationReadOnly { .. } => VAULT_READ_ONLY,
        Error::Io { source, .. } if source.kind() == std::io::ErrorKind::PermissionDenied => {
            VAULT_READ_ONLY
        }
        _ => INTERNAL,
    }
}

/// Open the clips folder and let go of the vault, so a long walk blocks nobody.
fn clips_reader(state: &AppState) -> Result<ClipsReader, Failure> {
    let vault = state.vault.lock().map_err(|_| INTERNAL)?;
    ClipsReader::open(&vault).map_err(vault_failure)
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

const CHANGED: Failure = ("vault_changed", "The active vault has changed.");

impl AppState {
    // Teardown takes this same lock to cancel the session and clear the index.
    pub(crate) fn bridge_session(&self) -> Result<std::sync::MutexGuard<'_, ClipPageIndex>, Failure> {
        let guard = self.bridge_index.lock().map_err(|_| INTERNAL)?;
        use tauri::Manager;
        if self.feed.stop.is_cancelled() || self.ui.0.get().is_some_and(|app|
            app.state::<crate::catalog::Catalog>().locked() || self.ui.current().is_none()
        ) {
            return Err(CHANGED);
        }
        Ok(guard)
    }
}

/// Answers for the popup before anything is saved. Only the address and title of
/// the page arrive here, never its text.
fn page_lookup(state: &AppState, payload: &Value) -> Reply {
    let mut index = state.bridge_session()?;
    let url = payload["url"].as_str().ok_or(INVALID)?;
    let reader = clips_reader(state)?;
    let found = reader.find_page(url, &mut index, std::time::Instant::now() + LOOKUP_BUDGET);
    let mut reply = json!({
        "requestId": payload["requestId"], "clipCount": found.count, "complete": found.complete,
        "following": [], "categories": []
    });
    if let Some(clip) = found.latest {
        reply["clip"] = json!({
            "itemId": cut(&clip.id, 512), "title": cut(&clip.title, 512),
            "filePath": cut(&clip.relative_path, 1024)
        });
    }
    {
        let subscriptions = state.subscriptions.lock().map_err(|_| INTERNAL)?;
        let mut following = Vec::new();
        for feed in payload["feedUrls"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let Ok(normalized) = normalize_feed_url(feed) else { continue };
            let known = subscriptions.get_by_normalized_url(&normalized).map_err(|_| INTERNAL)?;
            if let Some(known) = known {
                let mut entry = json!({"feedUrl": feed});
                if let Some(topic) = known.topic.filter(|topic| !topic.is_empty()) {
                    entry["category"] = json!(cut(&topic, 256));
                }
                following.push(entry);
            }
        }
        reply["following"] = json!(following);
    }
    // The scope needs the vault, so read it before taking the classifier.
    let scope = state.vault.lock().map_err(|_| INTERNAL)?.classifier_scope();
    let classifier = state.classifier.lock().map_err(|_| INTERNAL)?;
    let categories = classifier.list_categories().map_err(|_| INTERNAL)?;
    let name = |value: &str| (!value.is_empty()).then(|| cut(value, 256));
    reply["categories"] = categories
        .iter()
        .filter_map(|category| name(&category.name))
        .take(MAX_LOOKUP_CATEGORIES)
        .collect();
    if let (Some(scope), Some(title)) = (scope, payload["title"].as_str()) {
        let text = clipperfeed_core::VaultService::classifier_snapshot(title, "");
        // A missing suggestion is normal, so a classifier error only hides it.
        let suggested = classifier
            .classify_scoped(&scope, "", &text)
            .ok()
            .filter(|(_, suggestion)| !suggestion.abstain)
            .and_then(|(_, suggestion)| suggestion.category)
            .and_then(|pick| categories.iter().find(|category| category.id == pick.category_id))
            .and_then(|category| name(&category.name));
        if let Some(suggested) = suggested {
            reply["suggestedCategory"] = json!(suggested);
        }
    }
    Ok(envelope("page.lookup.result", reply))
}

/// Tests delete the file, so they never fill the user's recycle bin.
#[cfg(not(test))]
pub(super) use clipperfeed_core::clip_save::move_to_recycle_bin as discard;
#[cfg(test)]
pub(super) fn discard(path: &std::path::Path) -> std::io::Result<()> {
    std::fs::remove_file(path)
}

pub(super) fn dispatch_local(state: &AppState, kind: &str, payload: Value) -> Reply {
    let id = &payload["requestId"];
    match kind {
        "status" => {
            let vault = state.vault.lock().map_err(|_| INTERNAL)?;
            let path = vault
                .vault_path()
                .filter(|path| path.is_absolute())
                .ok_or(VAULT_UNAVAILABLE)?;
            if !matches!(vault.state(), VaultState::Ready | VaultState::ReadOnly) {
                return Err(VAULT_UNAVAILABLE);
            }
            Ok(envelope(
                "hub.status",
                json!({
                    "requestId": id, "connected": true,
                    "version": env!("CARGO_PKG_VERSION"), "vaultPath": path.to_string_lossy()
                }),
            ))
        }
        "clip.save" => {
            let _session = state.bridge_session()?;
            let input: BridgeClipSaveInput =
                serde_json::from_value(payload).map_err(|_| INVALID)?;
            let vault = state.vault.lock().map_err(|_| INTERNAL)?;
            // The folder inbox must handle these before the ordinary receipt ledger.
            if input.target_folder.as_deref().is_some_and(|path| vault.vault_path().is_some_and(|root|
                clipperfeed_core::folder_keys::folder_state(root,path) != clipperfeed_core::folder_keys::FolderState::Normal)) {
                return Err(("folder_not_ready","Unlock the protected folder before saving."));
            }
            let store = state.bridge_operations.lock().map_err(|_| INTERNAL)?;
            let replay = store.get(&input.request_id).map_err(|_| INTERNAL)?.is_some_and(|op| op.result_json.is_some());
            // Both inline images and legacy picture links need ](. Avoid a vault-wide ID lookup without either.
            let may_have_pictures = input.markdown.contains("](");
            let result = write_clip_for_bridge(&vault, &store, input).map_err(|_| INTERNAL)?;
            if let Some(id) = result.item_id.as_ref().filter(|_| !replay && may_have_pictures) {
                crate::library::keep_pictures::start(state, id);
            }
            state.ui.changed("clips");
            Ok(envelope(
                "clip.result",
                serde_json::to_value(result).map_err(|_| INTERNAL)?,
            ))
        }
        "listDestinations" => {
            let tree = clips_reader(state)?.folder_tree();
            let destinations = destinations(tree.folders.iter().map(|f| (f.path.as_str(), f.sealed)));
            Ok(envelope(
                "listDestinations.result",
                json!({"requestId": id, "destinations": destinations}),
            ))
        }
        "listFolders" => {
            let tree = clips_reader(state)?.folder_tree();
            let folders: Vec<_> = tree
                .folders
                .iter()
                .map(|folder| folder_entry(&folder.path, folder.clips as usize, folder.sealed))
                .collect();
            Ok(envelope(
                "listFolders.result",
                json!({
                    "requestId": id, "folders": folders, "clips": tree.clips,
                    "truncated": tree.truncated
                }),
            ))
        }
        "page.lookup" => page_lookup(state, &payload),
        "clip.undo" => {
            let _session = state.bridge_session()?;
            let op_id = payload["opId"].as_str().ok_or(INVALID)?;
            let vault = state.vault.lock().map_err(|_| INTERNAL)?;
            let store = state.bridge_operations.lock().map_err(|_| INTERNAL)?;
            let outcome = undo_clip_for_bridge(&vault, &store, op_id, discard)
                .map_err(vault_failure)?;
            if outcome == ClipUndo::Removed {
                state.library.vault_changed();
            state.ui.changed("clips");
            }
            Ok(envelope(
                "clip.undo.result",
                json!({"requestId": id, "opId": op_id, "state": outcome}),
            ))
        }
        "app.open" => {
            state.ui.open(json!({"view": payload.get("view"), "itemId": payload.get("itemId")}));
            Ok(envelope("app.open.result", json!({"requestId": id, "state": "shown"})))
        }
        "operationStatus" => {
            let op_id = payload["opId"].as_str().ok_or(INVALID)?;
            let store = state.bridge_operations.lock().map_err(|_| INTERNAL)?;
            let mut payload = json!({"requestId": id, "opId": op_id});
            match store.get(op_id).map_err(|_| INTERNAL)? {
                None => payload["state"] = json!("unknown"),
                Some(op) => match op.result_json {
                    None => payload["state"] = json!("pending"),
                    Some(result) => {
                        payload["state"] = json!("done");
                        payload["result"] = serde_json::from_str(&result).map_err(|_| INTERNAL)?;
                    }
                },
            }
            Ok(envelope("operationStatus.result", payload))
        }
        _ => Err(INVALID),
    }
}

const UNREACHABLE: Failure = ("feed_unreachable", "The feed could not be opened. Wait a moment, then try again.");

#[derive(Clone, Copy, Deserialize, Serialize)]
enum FeedValidation {
    Valid,
    Invalid,
    Unreachable,
}

async fn validate_feed(url: &str) -> FeedValidation {
    use clipperfeed_core::{discovery, feed, net::NetworkAccess};
    use std::sync::OnceLock;
    use std::time::Duration;

    static FETCHER: OnceLock<discovery::Fetcher> = OnceLock::new();
    let fetch = FETCHER.get_or_init(|| discovery::default_fetcher_with(
            feed::MAX_FEED_BYTES,
            // Tests serve feeds from this computer; the app never may.
            if cfg!(test) { NetworkAccess::Any } else { NetworkAccess::Public },
        ));
    // Leave time for the receipt and reply within the host's five-second wait.
    let Ok(Ok(page)) = tokio::time::timeout(Duration::from_secs(4), fetch(url)).await else {
        return FeedValidation::Unreachable;
    };
    if !(200..300).contains(&page.status) {
        return FeedValidation::Unreachable;
    }
    let xml = page
        .body
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(&page.body);
    if xml.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'<')
        || feed::parse_feed(&page.body).is_err()
    {
        return FeedValidation::Invalid;
    }
    FeedValidation::Valid
}

#[derive(Deserialize, Serialize)]
struct FeedIntent {
    payload: Value,
    validation: FeedValidation,
    existing_id: Option<String>,
}

fn feed_result(receipt: &BridgeOperation) -> Result<Option<Value>, Failure> {
    if receipt.op_kind != FEED_SUBSCRIBE {
        return Err(DUPLICATE);
    }
    receipt
        .result_json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| INTERNAL)
}

pub(crate) async fn subscribe(state: &AppState, id: &str, payload: &Value) -> Reply {
    let lookup_state = state.clone();
    let lookup_id = id.to_owned();
    let receipt = tokio::task::spawn_blocking(move || {
        let store = lookup_state
            .bridge_operations
            .lock()
            .map_err(|_| INTERNAL)?;
        store.get(&lookup_id).map_err(|_| INTERNAL)
    })
    .await
    .map_err(|_| INTERNAL)??;

    let validation = if let Some(receipt) = receipt {
        if let Some(result) = feed_result(&receipt)? {
            return Ok(envelope("feed.result", result));
        }
        None
    } else {
        let url = payload["feedUrl"].as_str().ok_or(INVALID)?;
        tokio::select! {
            biased;
            _ = state.feed.stop.cancelled() => return Err(CHANGED),
            validation = validate_feed(url) => Some(validation),
        }
    };

    let state = state.clone();
    let id = id.to_owned();
    let payload = payload.clone();
    let result = tokio::task::spawn_blocking(move || finish_feed(&state, &id, payload, validation))
        .await
        .map_err(|_| INTERNAL)??;
    Ok(envelope("feed.result", result))
}

fn finish_feed(
    state: &AppState,
    id: &str,
    payload: Value,
    validation: Option<FeedValidation>,
) -> Reply {
    let _session = state.bridge_session()?;
    let store = state.bridge_operations.lock().map_err(|_| INTERNAL)?;
    let subscriptions = state.subscriptions.lock().map_err(|_| INTERNAL)?;
    let receipt = match store.get(id).map_err(|_| INTERNAL)? {
        Some(receipt) => receipt,
        None => {
            let validation = validation.ok_or(INTERNAL)?;
            // No mutation was admitted. The same queued request can validate again.
            if matches!(validation, FeedValidation::Unreachable) {
                return Ok(json!({"type":"feed.result","requestId":id,"ok":false,
                    "error":bridge_error(UNREACHABLE)}));
            }
            let existing_id = if matches!(validation, FeedValidation::Valid) {
                let normalized = normalize_feed_url(payload["feedUrl"].as_str().ok_or(INVALID)?)
                    .map_err(|_| INVALID)?;
                subscriptions
                    .get_by_normalized_url(&normalized)
                    .map_err(|_| INTERNAL)?
                    .map(|sub| sub.id)
            } else {
                None
            };
            // Persist the dedup decision before add so a retry after add replays
            // the original alreadySubscribed value.
            let intent = FeedIntent {
                payload,
                validation,
                existing_id,
            };
            let request_json = serde_json::to_string(&intent).map_err(|_| INTERNAL)?;
            store
                .admit(id, FEED_SUBSCRIBE, &request_json)
                .map_err(|_| INTERNAL)?
        }
    };
    if let Some(result) = feed_result(&receipt)? {
        return Ok(result);
    }
    let intent: FeedIntent = serde_json::from_str(&receipt.request_json).map_err(|_| INTERNAL)?;
    let result = match intent.validation {
        FeedValidation::Valid => {
            let input = AddSubscriptionInput {
                feed_url: intent.payload["feedUrl"]
                    .as_str()
                    .ok_or(INTERNAL)?
                    .to_owned(),
                title: intent.payload["title"].as_str().map(str::to_owned),
                topic: intent.payload["category"].as_str().map(str::to_owned),
                poll_interval_minutes: intent.payload["pollIntervalMinutes"]
                    .as_f64()
                    .map(|n| n as i64),
            };
            let sub = subscriptions.add(&input).map_err(|_| INTERNAL)?;
            state.ui.changed("subscriptions");
            if let Some(interval) = input
                .poll_interval_minutes
                .filter(|n| *n != sub.poll_interval_minutes)
            {
                subscriptions
                    .update(
                        &sub.id,
                        &UpdateSubscription {
                            poll_interval_minutes: Some(interval),
                            ..Default::default()
                        },
                    )
                    .map_err(|_| INTERNAL)?;
            }
            json!({
                "type": "feed.result", "requestId": id, "ok": true,
                "alreadySubscribed": intent.existing_id.as_deref() == Some(sub.id.as_str()),
                "subscriptionId": sub.id
            })
        }
        failure => {
            let error = match failure {
                FeedValidation::Invalid => (
                    "feed_invalid",
                    "There is no feed at this address. Try the home page of the site.",
                ),
                _ => UNREACHABLE,
            };
            json!({"type": "feed.result", "requestId": id, "ok": false, "error": bridge_error(error)})
        }
    };
    if !store
        .complete(id, FEED_SUBSCRIBE, &result.to_string())
        .map_err(|_| INTERNAL)?
    {
        let receipt = store.get(id).map_err(|_| INTERNAL)?.ok_or(INTERNAL)?;
        return feed_result(&receipt)?.ok_or(INTERNAL);
    }
    Ok(result)
}

async fn exchange(pipe: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin), state: &AppState) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let length = pipe.read_u32_le().await? as usize;
    let reply = if length <= MAX_MESSAGE_BYTES {
        let mut bytes = vec![0; length];
        pipe.read_exact(&mut bytes).await?;
        let reply = dispatch(state, &bytes).await.to_string();
        if reply.len() > MAX_CHROME_HOST_RESPONSE_BYTES {
            eprintln!("ClipCatcher hub reply exceeded the response byte limit");
            let request = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            error_reply(
                request_id(&request),
                ("internal", "The hub reply exceeded the response byte limit."),
            )
            .to_string()
        } else {
            reply
        }
    } else {
        error_reply(None, INVALID).to_string()
    };
    pipe.write_u32_le(reply.len() as u32).await?;
    pipe.write_all(reply.as_bytes()).await?;
    // DisconnectNamedPipe discards unread bytes. The host closes after its reply.
    let _ = pipe.read(&mut [0]).await;
    Ok(())
}

#[cfg(unix)]
#[path = "../../../../crates/native-host/src/socket.rs"]
mod socket;

#[cfg(unix)]
pub(crate) fn start(state: AppState, _: Option<&str>) {
    tauri::async_runtime::spawn(async move {
        if let Err(error) = serve_unix(state).await {
            eprintln!("ClipCatcher hub socket stopped: {error}");
        }
    });
}

#[cfg(unix)]
async fn serve_unix(state: AppState) -> std::io::Result<()> {
    use std::os::unix::fs::FileTypeExt;
    use tokio::net::UnixListener;
    let path = socket::path()?;
    // Single-instance startup has already excluded another running desktop.
    if path.symlink_metadata().is_ok_and(|m| m.file_type().is_socket()) {
        std::fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(path)?;
    loop {
        let (mut stream, _) = listener.accept().await?;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), exchange(&mut stream, &state)).await;
    }
}

#[cfg(windows)]
pub(crate) use windows::start;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};
    use std::ptr::null_mut;
    use std::time::Duration;
    use tokio::net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions};
    use tokio::time::sleep;

    const REQUEST_DEADLINE: Duration = Duration::from_millis(10_000);

    pub(crate) fn start(state: AppState, profile: Option<&str>) {
        let name = pipe_name(profile);
        tauri::async_runtime::spawn(async move {
            let result = match create(&name) {
                Ok(pipe) => serve(pipe, &state).await,
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                eprintln!("ClipCatcher hub pipe stopped: {error}");
            }
        });
    }

    pub(super) fn create(name: &str) -> io::Result<NamedPipeServer> {
        let sid = current_user_sid()?;
        let sddl: Vec<u16> = format!("D:P(A;;GA;;;{sid})")
            .encode_utf16()
            .chain([0])
            .collect();
        let mut descriptor = LocalMemory(null_mut());
        // SAFETY: the SDDL is NUL-terminated and the output is freed by LocalMemory.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut descriptor.0,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut attrs = SecurityAttributes {
            length: std::mem::size_of::<SecurityAttributes>() as u32,
            descriptor: descriptor.0,
            inherit: 0,
        };
        // SAFETY: Win32 copies the security descriptor during creation. Neither
        // the descriptor nor the containing attributes outlive this call.
        unsafe {
            ServerOptions::new()
                .pipe_mode(PipeMode::Message)
                .reject_remote_clients(true)
                .first_pipe_instance(true)
                .max_instances(1)
                .create_with_security_attributes_raw(name, (&raw mut attrs).cast())
        }
    }

    pub(super) async fn serve(mut pipe: NamedPipeServer, state: &AppState) -> io::Result<()> {
        loop {
            match pipe.connect().await {
                Ok(()) => {
                    tokio::select! {
                        biased;
                        _ = sleep(REQUEST_DEADLINE) => {}
                        _ = exchange(&mut pipe, state) => {}
                    }
                }
                Err(error) if error.raw_os_error() == Some(232) => {} // Client closed before connect.
                Err(error) => return Err(error),
            }
            pipe.disconnect()?;
        }
    }

    fn current_user_sid() -> io::Result<String> {
        const TOKEN_QUERY: u32 = 0x0008;
        const TOKEN_USER: u32 = 1;
        const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
        let mut token = null_mut();
        let mut size = 0;
        // SAFETY: the token belongs to this process and all output buffers are
        // live and aligned. TOKEN_USER starts with its SID pointer.
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let _token = OwnedHandle::from_raw_handle(token);
            if GetTokenInformation(token, TOKEN_USER, null_mut(), 0, &mut size) != 0
                || io::Error::last_os_error().raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER)
            {
                return Err(io::Error::last_os_error());
            }
            let mut user = vec![0usize; (size as usize).div_ceil(std::mem::size_of::<usize>())];
            if GetTokenInformation(token, TOKEN_USER, user.as_mut_ptr().cast(), size, &mut size)
                == 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut sid = LocalMemory(null_mut());
            if ConvertSidToStringSidW(user[0] as RawHandle, &mut sid.0) == 0 {
                return Err(io::Error::last_os_error());
            }
            let ptr = sid.0.cast::<u16>();
            let len = (0..).find(|&i| *ptr.add(i) == 0).unwrap();
            Ok(String::from_utf16_lossy(std::slice::from_raw_parts(
                ptr, len,
            )))
        }
    }

    #[cfg(test)]
    #[tokio::test]
    async fn windows_pipe_dacl_grants_only_current_user() {
        use std::os::windows::io::AsRawHandle;

        const SE_FILE_OBJECT: u32 = 1;
        const DACL_SECURITY_INFORMATION: u32 = 4;
        const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

        #[repr(C)]
        struct Acl {
            revision: u8,
            reserved1: u8,
            size: u16,
            ace_count: u16,
            reserved2: u16,
        }

        #[repr(C)]
        struct AccessAllowedAce {
            ace_type: u8,
            flags: u8,
            size: u16,
            mask: u32,
            sid_start: u32,
        }

        #[link(name = "advapi32")]
        extern "system" {
            fn GetSecurityInfo(
                handle: RawHandle,
                object_type: u32,
                security_info: u32,
                owner: *mut RawHandle,
                group: *mut RawHandle,
                dacl: *mut *mut Acl,
                sacl: *mut RawHandle,
                descriptor: *mut RawHandle,
            ) -> u32;
            fn GetAce(acl: *mut Acl, index: u32, ace: *mut RawHandle) -> i32;
        }

        let name = format!("{HUB_PIPE_NAME}-dacl-{}", std::process::id());
        let pipe = create(&name).unwrap();
        let mut descriptor = LocalMemory(null_mut());
        let mut dacl = null_mut();
        let mut ace = null_mut();
        let mut sid = LocalMemory(null_mut());
        // SAFETY: the descriptor owns the ACL and ACE, and LocalMemory frees both allocations.
        let granted_sid = unsafe {
            let status = GetSecurityInfo(
                pipe.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut descriptor.0,
            );
            assert_eq!(status, 0, "GetSecurityInfo returned {status}");
            assert!(!dacl.is_null(), "A null DACL grants unrestricted access");
            assert_eq!((*dacl).ace_count, 1);
            assert_ne!(
                GetAce(dacl, 0, &mut ace),
                0,
                "{}",
                io::Error::last_os_error()
            );
            assert_eq!(*ace.cast::<u8>(), ACCESS_ALLOWED_ACE_TYPE);
            let ace = ace.cast::<AccessAllowedAce>();
            let trustee = (&raw mut (*ace).sid_start).cast();
            assert_ne!(ConvertSidToStringSidW(trustee, &mut sid.0), 0);
            let ptr = sid.0.cast::<u16>();
            let len = (0..).find(|&i| *ptr.add(i) == 0).unwrap();
            String::from_utf16(std::slice::from_raw_parts(ptr, len)).unwrap()
        };
        assert_eq!(granted_sid, current_user_sid().unwrap());
        let excluded = ["S-1-5-11", "S-1-1-0", "S-1-5-32-544", "S-1-5-32-545"];
        assert!(!excluded.contains(&granted_sid.as_str()));
    }

    #[repr(C)]
    struct SecurityAttributes {
        length: u32,
        descriptor: RawHandle,
        inherit: i32,
    }

    struct LocalMemory(RawHandle);

    impl Drop for LocalMemory {
        fn drop(&mut self) {
            // SAFETY: these conversion APIs allocate with LocalAlloc.
            if !self.0.is_null() {
                unsafe { LocalFree(self.0) };
            }
        }
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> RawHandle;
        fn LocalFree(memory: RawHandle) -> RawHandle;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(process: RawHandle, access: u32, token: *mut RawHandle) -> i32;
        fn GetTokenInformation(
            token: RawHandle,
            class: u32,
            information: *mut c_void,
            length: u32,
            returned_length: *mut u32,
        ) -> i32;
        fn ConvertSidToStringSidW(sid: RawHandle, output: *mut RawHandle) -> i32;
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl: *const u16,
            revision: u32,
            descriptor: *mut RawHandle,
            size: *mut u32,
        ) -> i32;
    }
}

#[cfg(test)]
#[path = "hub_pipe_test.rs"]
mod tests;

#[cfg(all(windows,test))]
pub(crate) fn session_test(state:&AppState, active:&str,other:&str) {
    let send=|kind:&str, mut p:Value| {
        p["requestId"]=json!("op");
        let bytes=serde_json::to_vec(&envelope(kind,p)).unwrap();
        let reply=tauri::async_runtime::block_on(dispatch(state,&bytes));
        reply["payload"].clone()
    };
    assert!(send("status",json!({"client":"extension"})).get("features").is_none());
    let status=send("status",json!({"client":"native-host"}));
    assert_eq!(status["features"],json!(["vaults","waiting","feedCount"]));
    let list=send("vault.list",json!({}));
    assert_eq!(list["openVaultId"],active);
    // Without the mark of a host that knows them, no vault says more than the seven old fields:
    // not for a plain id, and not for the extension's own mark that no such host passed on.
    let ask=|id:&str| {
        let bytes=serde_json::to_vec(&envelope("vault.list",json!({"requestId":id}))).unwrap();
        tauri::async_runtime::block_on(dispatch(state,&bytes))["payload"].clone()
    };
    for old in [list.clone(),ask("state-op")] {
        for vault in old["vaults"].as_array().unwrap() {
            assert_eq!(vault.as_object().unwrap().len(),7,"{vault}");
        }
    }
    let told=ask("host-state-op");
    assert_eq!((&told["requestId"],&told["openVaultId"]),(&json!("host-state-op"),&list["openVaultId"]));
    for (vault,old) in told["vaults"].as_array().unwrap().iter().zip(list["vaults"].as_array().unwrap()) {
        // The old fields say what they said, and the new one agrees with them.
        for key in ["vaultId","name","open","encrypted","locked","available","waiting"] {assert_eq!(vault[key],old[key]);}
        assert_eq!(vault["encryption"],if vault["encrypted"]==true {"full"} else {"none"});
        assert!(vault.get("encryptedPercent").is_none());
    }
    assert_eq!(list["vaults"].as_array().unwrap().iter().filter(|v|v["open"]==true).count(),1);
    assert_eq!(send("page.lookup",json!({"vaultId":other,"url":"https://example.org","feedUrls":[]}))["error"]["code"],"vault_changed");
    for id in [active,other] {
        let target=json!({"vaultId":id});
        let counts=send("feed.count",target.clone());
        assert_eq!(counts["locked"],true);
        assert!(counts.get("items").is_none());
        assert_eq!(send("listFolders",target.clone())["clips"],0);
        assert_eq!(send("listDestinations",target.clone())["destinations"],json!(["Examples"]));
        let save=json!({"vaultId":id,"title":"waiting","url":"https://example.org","mode":"page","markdown":"Sample","capturedAt":"2026-12-25T12:00:00Z"});
        let saved=send("clip.save",save.clone());
        assert_eq!(saved["waiting"],true,"{saved}");
        assert_eq!(send("clip.save",save),saved);
        assert_eq!(send("waiting.list",target.clone())["waiting"],1);
        let op=json!({"vaultId":id,"opId":"op"});
        assert_eq!(send("operationStatus",op.clone())["result"],saved);
        assert_eq!(send("clip.undo",op.clone())["state"],"removed");
        assert_eq!(send("feed.subscribe",json!({"vaultId":id,"feedUrl":"https://example.org/feed"}))["waiting"],true);
        assert_eq!(send("clip.undo",op)["state"],"removed");
    }
}
