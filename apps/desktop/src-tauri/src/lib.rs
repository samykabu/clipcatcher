//! Tauri commands for the desktop vault, feeds and bridge.

mod hub_pipe;
mod privacy;
mod device;
mod taskbar;
mod notice;
mod obsidian_import;
mod flush;
mod migration;
mod hello;
mod session;
mod inbox;
#[cfg(test)] mod encrypted_tests;
pub mod services;
mod browser;
mod startup;
mod login;
mod agents;
mod library;
mod catalog;
mod undo;
mod commands;
mod sealed_folders;
pub mod pdf;
pub mod plugin_commands;
mod plugin_places;
mod update;
mod whats_new;

use std::{
    collections::{BTreeSet, VecDeque},
    path::Path,
    sync::{Arc, Mutex},
};
use tauri::{Emitter, Manager};

use clipperfeed_core::clip_save::BridgeOperationStore;
use clipperfeed_core::{
    fetcher, real_fetcher, scheduler, ClassifierService, FeedStore,
    SchedulerConfig, SchedulerHandle, Subscription, SubscriptionService,
    VaultRevision, VaultService,
};
use serde::{Deserialize, Serialize};
use services::{
    ClipDocument, ClipError, DiscoveryService, EntryService, FeedCandidate,
    FeedService,
};

/// Current unix time in milliseconds (T043 RS-8: the unified plugin-facing
/// event payloads carry unix-millis timestamps — `savedAt`/`classifiedAt`).
fn now_unix_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Shared app state held by Tauri's manager. `VaultService` and
/// `SubscriptionService` are interior-mutable in core; the `Mutex` around
/// each serializes command access. The service fields are `Arc`-wrapped so
/// [`AppStateRef`] can hand cheap clones to async commands without moving
/// the state out of the handle.
pub struct AppState {
    pub vault: std::sync::Arc<Mutex<VaultService>>,
    pub subscriptions: std::sync::Arc<Mutex<SubscriptionService>>,
    /// Feed-side store on the SAME database file as `subscriptions`: carries
    /// `feed_fetch_state.next_poll_after`, the retry gate surfaced as
    /// `SubscriptionView.retry_after` (M2 round-3 strategy #10).
    pub feeds: std::sync::Arc<Mutex<FeedStore>>,
    bridge_index: Arc<Mutex<clipperfeed_core::clip_save::ClipPageIndex>>,
    pub bridge_operations: std::sync::Arc<Mutex<BridgeOperationStore>>,
    pub feed: Arc<FeedService>,
    pub entries: Arc<EntryService>,
    pub discovery: Arc<DiscoveryService>,
    pub classifier: Arc<Mutex<ClassifierService>>,
    inference: ClipInference,
    /// Plugin event bus (F11). Fire-and-forget fan-out of clip.saved /
    /// clip.classified / feed.item.upserted to subscribed plugins. Empty (a
    /// no-op) until plugins subscribe. Kept in AppState so the clip-saved
    /// handler and the plugin commands share one bus.
    pub plugin_bus: Arc<clipperfeed_plugin_host::PluginBus>,
    pub ui: UiEvents,
    library: Arc<library::LibraryState>,
}

/// Tells the window that data changed outside its own commands (a clip or feed
/// sent by the browser, a background poll). Silent until the app is running.
#[derive(Clone, Default)]
pub struct UiEvents(Arc<std::sync::OnceLock<tauri::AppHandle>>);

impl AppState {
    fn require_current(&self) -> ClipResult<()> {
        if self.feed.stop.is_cancelled() || (self.ui.0.get().is_some() && self.ui.current().is_none()) {
            return Err(catalog::changed());
        }
        Ok(())
    }
}

impl UiEvents {
    fn current(&self) -> Option<&tauri::AppHandle> {
        self.0.get().filter(|app| {
            app.state::<AppStateHandle>().clone_state().is_ok_and(|state|
                Arc::ptr_eq(&state.ui.0, &self.0) && !state.feed.stop.is_cancelled())
        })
    }
    /// `_kind` is `subscriptions`, `entries` or `clips`. The window reloads
    /// affected lists. A capture does not change feed counts.
    pub(crate) fn changed(&self, kind: &'static str) {
        if let Some(app) = self.current() {
            let kinds: &[&str] = if kind == "clips" {
                &["clips","folders","tags","home"]
            } else {
                &["clips","folders","articles","feeds","home"]
            };
            library::documents::hub::changed(app,kinds);
        }
    }

    /// Bring the window to the front and tell it what the browser asked for.
    pub(crate) fn open(&self, target: serde_json::Value) {
        if let Some(app) = self.current() {
            show_main_window(app);
            let mut request = target;
            request["vaultId"] = serde_json::json!(app.state::<catalog::Catalog>().active());
            let _ = app.emit("open-request", request);
        }
    }
}

/// Announce one stored feed entry to plugins and to the window. Every store
/// that writes entries needs this: background polls, manual polls and imports
/// each own a separate connection.
pub(crate) fn announce_entries(
    store: &mut FeedStore,
    bus: Arc<clipperfeed_plugin_host::PluginBus>,
    ui: UiEvents,
) {
    // Built from the unified FeedItemUpsertedPayload (unix-millis publishedAt).
    // Identity and metadata only; core never passes the entry body.
    store.set_feed_entry_upserted_handler(move |event| {
        let payload = clipperfeed_plugin_host::FeedItemUpsertedPayload {
            entry_id: event.entry_id.clone(),
            feed_id: event.subscription_id.clone(),
            title: event.title.clone(),
            url: event.permalink.clone(),
            published_at: event.published_at,
        };
        bus.emit(
            clipperfeed_plugin_host::PluginEventType::FeedItemUpserted,
            serde_json::to_value(&payload).unwrap_or_else(|_| serde_json::json!({})),
        );
        ui.changed("entries");
    });
}

impl Clone for AppState {
    fn clone(&self) -> Self {
        Self {
            vault: std::sync::Arc::clone(&self.vault),
            subscriptions: std::sync::Arc::clone(&self.subscriptions),
            feeds: std::sync::Arc::clone(&self.feeds),
            bridge_index: self.bridge_index.clone(),
            bridge_operations: std::sync::Arc::clone(&self.bridge_operations),
            feed: std::sync::Arc::clone(&self.feed),
            entries: std::sync::Arc::clone(&self.entries),
            discovery: std::sync::Arc::clone(&self.discovery),
            classifier: Arc::clone(&self.classifier),
            inference: self.inference.clone(),
            plugin_bus: Arc::clone(&self.plugin_bus),
            ui: self.ui.clone(),
            library: Arc::clone(&self.library),
        }
    }
}

/// Error type for commands: serializes to a plain string for the UI.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct CommandError(String);

impl CommandError {
    fn new(msg: impl Into<String>) -> Self {
        CommandError(msg.into())
    }
}

impl Serialize for CommandError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl From<clipperfeed_core::Error> for CommandError {
    fn from(err: clipperfeed_core::Error) -> Self {
        CommandError(err.to_string())
    }
}

type CmdResult<T> = std::result::Result<T, CommandError>;

/// Open the command-side stores without starting background work.
pub fn build_state(
    db_path: std::path::PathBuf,
    config_path: Option<std::path::PathBuf>,
) -> Result<AppState, String> {
    // Default: a fresh plugin bus (tests / non-plugin callers). The running hub
    // uses `build_state_with_bus` so `AppState.plugin_bus` is the SAME Arc the
    // plugin runtime subscribes on (FR-005 / T040).
    build_state_with_bus(db_path, config_path, Arc::new(clipperfeed_plugin_host::PluginBus::new()))
}

/// Open the command-side stores with a shared plugin event bus. The bus Arc
/// MUST be the same one the plugin runtime holds, so a runtime subscription is
/// observed by the clip-saved / feed-upsert handlers (FR-005 / T040).
pub fn build_state_with_bus(
    db_path: std::path::PathBuf,
    config_path: Option<std::path::PathBuf>,
    plugin_bus: Arc<clipperfeed_plugin_host::PluginBus>,
) -> Result<AppState, String> {
    let ui = UiEvents::default();
    let mut vault = VaultService::new(config_path.as_deref()).map_err(|e| e.to_string())?;
    let subscriptions = SubscriptionService::open(&db_path).map_err(|e| e.to_string())?;
    // Same database file as the subscription store (core requires opening
    // it after subscriptions so the tables exist); read via `fetch_state`
    // for the retry gate.
    let mut feeds = FeedStore::open(&db_path).map_err(|e| e.to_string())?;
    let mut bridge_operations = BridgeOperationStore::open(&db_path).map_err(|e| e.to_string())?;
    // Plugin event bus (F11, T028): fan clip.saved / clip.classified /
    // feed.item.upserted out to subscribed plugins. Payloads carry identity +
    // metadata only, never body text (Principle II). The caller supplies the
    // shared Arc so both the clip-saved and feed-upsert handlers and the
    // plugin runtime share one bus.
    // F09 classifier: same DB file; ClassifierService::open runs the migration
    // chain (incl. v5) so the classifier tables exist.
    let classifier = Arc::new(Mutex::new(
        ClassifierService::open(&db_path).map_err(|e| e.to_string())?,
    ));
    // A synced folder can have a marker before this computer has its first pin.
    if clipperfeed_core::storage::vault_encrypted(&db_path) && vault.vault_path().is_some() {
        vault.list_folders().map_err(|e| e.to_string())?;
    }
    let library = Arc::new(library::LibraryState::open(&db_path).map_err(|e| e.to_string())?);
    if clipperfeed_core::storage::vault_encrypted(&db_path) {
        let index = Arc::clone(&library);
        vault.before_path_change(Box::new(move |vault, from, to| index.prepare_paths(vault, from, to)));
    }
    let vault = Arc::new(Mutex::new(vault));
    let inference = ClipInference {
        ui: ui.clone(),
        indexed: clipperfeed_core::storage::vault_encrypted(&db_path).then(|| Arc::clone(&library)),
        vault: Arc::clone(&vault),
        classifier: Arc::clone(&classifier),
        pending: Default::default(),
    };
    let on_saved = inference.clone();
    let saved_library = Arc::clone(&library);
    let bus_for_saved = Arc::clone(&plugin_bus);
    bridge_operations.set_clip_saved_handler(move |event| {
        let id = &event.payload.vault_id;
        saved_library.captured(&event.saved, &event.payload.title);
        if sealed_folders::holds(&event.saved.path) { return; }
        on_saved.clip_saved(format!("{}:{id}:", id.len()), &event.payload.item_id);
        // Forward to the plugin bus (fire-and-forget; no-op if no subscribers).
        // T043 (RS-8): built from the unified ClipSavedPayload — ONE itemId
        // scheme + unix-millis savedAt (closes the R8/R9 id/unit defects).
        let payload = clipperfeed_plugin_host::ClipSavedPayload {
            item_id: event.payload.item_id.clone(),
            vault_id: event.payload.vault_id.clone(),
            title: event.payload.title.clone(),
            url: event.payload.url.clone(),
            category: event.payload.category.clone(),
            feed_source: event.payload.feed_source.clone(),
            tags: if event.payload.tags.is_empty() {
                None
            } else {
                Some(event.payload.tags.clone())
            },
            capture_mode: Some(format!("{:?}", event.payload.capture_mode).to_lowercase()),
            saved_at: now_unix_millis(),
        };
        bus_for_saved.emit(
            clipperfeed_plugin_host::PluginEventType::ClipSaved,
            serde_json::to_value(&payload).unwrap_or_else(|_| serde_json::json!({})),
        );
    });
    announce_entries(&mut feeds, Arc::clone(&plugin_bus), ui.clone());
    let subscriptions = Arc::new(Mutex::new(subscriptions));
    let feeds = Arc::new(Mutex::new(feeds));
    let client = Arc::new(fetcher::build_client().map_err(|e| e.to_string())?);
    Ok(AppState {
        library,
        vault,
        feed: Arc::new(FeedService {
            stop: Default::default(),
            announce: Some((Arc::clone(&plugin_bus), ui.clone())),
            db_path,
            subscriptions: Arc::clone(&subscriptions),
            fetcher: real_fetcher(client),
        }),
        entries: Arc::new(EntryService(Arc::clone(&feeds))),
        discovery: Arc::new(DiscoveryService::default()),
        bridge_index: Default::default(),
        bridge_operations: Arc::new(Mutex::new(bridge_operations)),
        subscriptions,
        feeds,
        classifier,
        inference,
        plugin_bus,
        ui,
    })
}

// ---------------------------------------------------------------------------
// DTOs for the React UI (kept in this crate; core owns the domain types).
// ---------------------------------------------------------------------------

/// Subscription row for the feeds view (core `Subscription` reshaped for UI).
#[derive(Debug, Clone, Serialize)]
pub struct SubscriptionView {
    pub id: String,
    pub feed_url: String,
    pub title: Option<String>,
    pub topic: Option<String>,
    pub poll_interval_minutes: i64,
    pub enabled: bool,
    /// Unix seconds of last successful fetch, if any.
    pub last_fetched_at: Option<i64>,
    /// Last error message, if any.
    pub error: Option<String>,
    /// Retry gate (M2 round-3 strategy #10): absolute Unix seconds before the
    /// next poll may run — `FeedStore::fetch_state(id).next_poll_after` on the
    /// SAME database. ALWAYS present: serializes as `null` when there is no
    /// gate (no `skip_serializing_if`).
    pub retry_after: Option<i64>,
}

/// THE one mapping of a subscription for the window: row + fetch-state gate
/// from the same database.
/// Read errors propagate (strategy: "Propagate read errors").
pub fn subscription_view(
    s: &Subscription,
    feeds: &FeedStore,
) -> std::result::Result<SubscriptionView, clipperfeed_core::Error> {
    Ok(SubscriptionView {
        id: s.id.clone(),
        feed_url: s.feed_url.clone(),
        title: s.title.clone(),
        topic: s.topic.clone(),
        poll_interval_minutes: s.poll_interval_minutes,
        enabled: s.enabled,
        last_fetched_at: s.last_fetched_at,
        error: s.error.clone(),
        retry_after: feeds.fetch_state(&s.id)?.next_poll_after,
    })
}

// ---------------------------------------------------------------------------
// Commands. Each locks the handle, borrows the state, runs, returns.
// ---------------------------------------------------------------------------

/// Late-bound state handle: `run()` builds the services in `setup` (needs the
/// app handle for paths) and stores them.
#[derive(Clone)]
pub struct AppStateHandle(Arc<Mutex<Option<AppState>>>);

/// Clone the shared state out of the handle so a command can drop the lock
/// BEFORE any `.await`. [`AppState`] is cheaply clonable (Arc clones of the
/// services), so the command future stays `Send` across awaits without
/// holding the handle's `MutexGuard` (not `Send`).
impl AppStateHandle {
    fn clone_state(&self) -> CmdResult<AppState> {
        let guard = self
            .0
            .lock()
            .map_err(|e| CommandError::new(e.to_string()))?;
        guard
            .as_ref()
            .cloned()
            .ok_or_else(|| CommandError::new("app state not ready"))
    }
}

/// For `async` commands: the state is cloned
/// (cheap `Arc` clones) and the handle's mutex is released before the body
/// runs, so the returned future is `Send` even across `.await` points.
/// `$s` binds an owned [`AppState`]; its service fields are `Arc` clones.
macro_rules! with_state_owned {
    ($handle:expr, |$s:ident| $body:expr) => {
        match $handle.clone_state() {
            Ok($s) => $body,
            Err(e) => Err(e),
        }
    };
}

/// Discover feed candidates for a site URL (F04 add-feed flow).
async fn discover(
    handle: &AppStateHandle,
    url: String,
) -> CmdResult<Vec<FeedCandidate>> {
    with_state_owned!(handle, |s| {
        s.discovery.discover(&url).await.map_err(CommandError::new)
    })
}

/// Validate a feed URL before subscribing (F02/F03 gate).
async fn validate_candidate(
    handle: &AppStateHandle,
    url: String,
) -> CmdResult<bool> {
    with_state_owned!(handle, |s| {
        s.discovery.validate(&url).await.map_err(CommandError::new)
    })
}

type ClipResult<T> = Result<T, ClipError>;

async fn with_vault<T: Send + 'static>(
    handle: &AppStateHandle,
    work: impl FnOnce(&VaultService) -> ClipResult<T> + Send + 'static,
) -> ClipResult<T> {
    let state = handle.clone_state().map_err(ClipError::other)?;
    tauri::async_runtime::spawn_blocking(move || {
        state.require_current()?;
        let vault = state.vault.lock().map_err(ClipError::other)?;
        work(&vault)
    })
    .await
    .map_err(ClipError::other)?
}

async fn clip_reveal(handle: &AppStateHandle, id: String) -> ClipResult<()> {
    with_vault(&handle, move |vault| services::reveal_clip(vault, &id)).await
}

// Receipt replay fixtures still exercise older persisted data without exposing legacy IPC.
#[cfg(test)]
mod rss_fixtures {
    use super::*;
    pub(super) const RSS_CLIP_SAVE: &str = "rss.clip.save";

    #[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
    #[serde(rename_all = "camelCase", tag = "kind", deny_unknown_fields)]
    pub(super) enum RssSaveIntent {
        Save,
        Copy { token: String },
    }

    #[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub(super) struct RssSaveRequest {
        pub(super) subscription_id: String,
        pub(super) entry_id: String,
        pub(super) intent: RssSaveIntent,
    }

    #[derive(Deserialize, Serialize)]
    struct RssSaveReceipt {
        vault_scope: String,
        request: RssSaveRequest,
        clip: Option<services::AdmittedRssClip>,
    }

    pub(super) fn rss_save_input(payload: serde_json::Value) -> ClipResult<RssSaveRequest> {
        serde_json::from_value(payload).map_err(|_| ClipError::new("invalid_input", "Invalid RSS save request."))
    }

    pub(super) fn save_cached_feed_clip(
        state: &AppState, vault: &VaultService, request: RssSaveRequest,
    ) -> ClipResult<services::RssSavedClip> {
        let uuid = |id: &str| uuid::Uuid::parse_str(id).is_ok_and(|value| value.to_string() == id);
        if !uuid(&request.subscription_id) || !uuid(&request.entry_id) {
            return Err(ClipError::new("invalid_input", "Invalid cached RSS item."));
        }
        let scope = vault.classifier_scope().ok_or_else(ClipError::unavailable)?;
        let operation = match &request.intent {
            RssSaveIntent::Save => format!("rss:save:{scope}{}:{}", request.subscription_id, request.entry_id),
            RssSaveIntent::Copy { token } if uuid(token) => format!("rss:copy:{token}"),
            RssSaveIntent::Copy { .. } => return Err(ClipError::new("invalid_input", "Invalid copy token.")),
        };
        let storage_error = |_| ClipError::new("storage_failure", "The RSS save receipt is unavailable. Try again.");
        let store = state.bridge_operations.lock().map_err(ClipError::other)?;
        let receipt = match store.get(&operation).map_err(storage_error)? {
            Some(receipt) => receipt,
            None => {
                let sub = state.subscriptions.lock().map_err(ClipError::other)?
                    .get(&request.subscription_id).map_err(storage_error)?
                    .ok_or_else(|| ClipError::new("subscription_unavailable", "This subscription no longer exists."))?;
                let entry = state.feeds.lock().map_err(ClipError::other)?
                    .list_entries(&request.subscription_id, false).map_err(storage_error)?
                    .iter().find(|row| row.id == request.entry_id).map(services::FeedEntry::from)
                    .ok_or_else(|| ClipError::new("entry_unavailable", "This cached item is unavailable."))?;
                let admitted = RssSaveReceipt {
                    vault_scope: scope.clone(), request: request.clone(), clip: Some(services::AdmittedRssClip::new(sub, entry)),
                };
                let json = serde_json::to_string(&admitted).map_err(|_| ClipError::new("storage_failure", "Could not store RSS save receipt."))?;
                store.admit(&operation, RSS_CLIP_SAVE, &json).map_err(storage_error)?
            }
        };
        let invalid = || ClipError::new("invalid_input", "This save token belongs to another operation.");
        if receipt.op_kind != RSS_CLIP_SAVE {
            return Err(invalid());
        }
        let admitted: RssSaveReceipt = serde_json::from_str(&receipt.request_json)
            .map_err(|_| ClipError::new("storage_failure", "The admitted RSS save receipt is invalid."))?;
        if admitted.vault_scope != scope || admitted.request != request {
            return Err(invalid());
        }
        let read_outcome = |json: &str| serde_json::from_str(json)
            .map_err(|_| ClipError::new("storage_failure", "The completed RSS save receipt is invalid."));
        if let Some(result) = receipt.result_json {
            return read_outcome(&result);
        }
        let saved = services::save_clip(vault, admitted.clip.ok_or_else(invalid)?)?;
        let result = serde_json::to_string(&saved)
            .map_err(|_| ClipError::new("storage_failure", "Could not record the RSS save."))?;
        if store.complete(&operation, RSS_CLIP_SAVE, &result).map_err(storage_error)? {
            state.inference.clip_saved(scope, &saved.clip_id);
            library::keep_pictures::start(state, &saved.clip_id);
            Ok(saved)
        } else {
            let json = store.get(&operation).map_err(storage_error)?.and_then(|receipt| receipt.result_json)
                .ok_or_else(|| ClipError::new("storage_failure", "The completed RSS save receipt is unavailable."))?;
            read_outcome(&json)
        }
    }
}
#[cfg(test)]
use {rss_fixtures::*, services::ClipEditOutcome};

fn read_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> CmdResult<T> {
    if clipperfeed_core::storage::vault_encrypted(&path.with_file_name("vault.db")) {
        let raw=private_json(path,None)?;
        return raw.map(|v|serde_json::from_str(&v).map_err(|e|CommandError::new(e.to_string()))).unwrap_or_else(||Ok(T::default()));
    }
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| CommandError::new(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(CommandError::new(e.to_string())),
    }
}

fn private_json(path:&Path, value:Option<String>)->CmdResult<Option<String>> {
    use rusqlite::OptionalExtension;
    let run=||->rusqlite::Result<Option<String>>{
        let db=clipperfeed_core::storage::open(&path.with_file_name("vault.db"))?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS private_json(name TEXT PRIMARY KEY,value TEXT NOT NULL)")?;
        let name=path.file_name().unwrap().to_string_lossy();
        if let Some(value)=value {
            db.execute("INSERT OR REPLACE INTO private_json VALUES(?,?)",[name.as_ref(),&value])?;
            return Ok(None)
        }
        db.query_row("SELECT value FROM private_json WHERE name=?",[name.as_ref()],|r|r.get(0)).optional()
    };
    run().map_err(|_|CommandError::new("Private storage unavailable".to_string()))
}

fn update_json<T: serde::de::DeserializeOwned + Default + Serialize>(
    path: &Path,
    update: impl FnOnce(&mut T),
) -> CmdResult<T> {
    use std::io::Write;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("json.lock"))
        .map_err(|e| CommandError::new(e.to_string()))?;
    lock.lock().map_err(|e| CommandError::new(e.to_string()))?;
    let mut value = read_json(path)?;
    update(&mut value);
    if clipperfeed_core::storage::vault_encrypted(&path.with_file_name("vault.db")) {
        private_json(path,Some(serde_json::to_string(&value).map_err(|e|CommandError::new(e.to_string()))?))?;
        return Ok(value)
    }
    let pending = path.with_extension("json.tmp");
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::File::create(&pending)?;
        serde_json::to_writer(&mut file, &value)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&pending, path)
    };
    write().map_err(|e| CommandError::new(e.to_string()))?;
    Ok(value)
}

fn set_membership(ids: &mut BTreeSet<String>, id: String, selected: bool) {
    if selected {
        ids.insert(id);
    } else {
        ids.remove(&id);
    }
}

fn read_bookmarks(path: &Path) -> CmdResult<BTreeSet<String>> {
    read_json(path)
}

fn update_bookmark(path: &Path, entry_id: String, saved: bool) -> CmdResult<()> {
    update_json(path, |ids| set_membership(ids, entry_id, saved)).map(|_| ())
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct Favorites {
    feeds: BTreeSet<String>,
    articles: BTreeSet<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum FavoriteKind {
    Feed,
    Article,
}

fn update_favorite(path: &Path, kind: FavoriteKind, id: String, selected: bool) -> CmdResult<Favorites> {
    if id.trim().is_empty() || id.contains('\0') {
        return Err(CommandError::new("Favorite ID must be nonblank."));
    }
    update_json(path, |favorites: &mut Favorites| {
        let ids = match kind {
            FavoriteKind::Feed => &mut favorites.feeds,
            FavoriteKind::Article => &mut favorites.articles,
        };
        set_membership(ids, id, selected);
    })
}

/// Open a URL in the user's default browser (reader "Open original").
/// Only http/https — anything else is refused here, before any OS call.
fn open_url(_app: tauri::AppHandle, url: String) -> CmdResult<()> {
    let parsed = url::Url::parse(&url).map_err(|e| CommandError::new(e.to_string()))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(CommandError::new(format!(
                "unsupported URL scheme: {other}"
            )))
        }
    }
    open::that(&url).map_err(|e| CommandError::new(e.to_string()))
}

/// Quit, from the tray. The window first writes what is unsaved. It answers through the main
/// thread, so the wait happens on another one. A window that is gone (it does not even say that it
/// heard) holds nothing back; one that is alive is waited for while it writes.
/// `anyway`: quit also when the window says that something could not be written ("Close anyway").
/// Without it the app stays when something is unwritten, or still being written at the end of the
/// wait: the window comes to the front and says so itself.
fn quit_app(app: &tauri::AppHandle, anyway: bool) {
    let app = app.clone();
    std::thread::spawn(move || {
        let closing = flush::closing(&app, "quit", anyway);
        if closing.held(anyway) {
            drop(closing);
            show_main_window(&app);
            return;
        }
        // The app ends when its last window is gone, so the page
        // is closed before the browser behind it is ended.
        sealed_folders::hide(&app);
        let windows = app.webview_windows();
        if windows.is_empty() {
            app.exit(0);
        }
        for window in windows.into_values() {
            let _ = window.destroy();
        }
    });
}

/// Tray menu for background operation.
fn setup_tray(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::menu::{MenuBuilder, MenuItemBuilder};
    let show = MenuItemBuilder::with_id("show", "Show ClipCatcher").build(app)?;
    let quit = MenuItemBuilder::with_id("quit", "Quit").build(app)?;
    let menu = MenuBuilder::new(app).items(&[&show, &quit]).build()?;
    if let Some(icon) = app.default_window_icon().cloned() {
        let _tray = tauri::tray::TrayIconBuilder::with_id("desktop")
            .icon(icon)
            .menu(&menu)
            .on_menu_event(|app, event| match event.id.as_ref() {
                "show" => show_main_window(app),
                "quit" => quit_app(app, false),
                _ => {}
            })
            .build(app)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// F09 local classifier commands (categories, labels, feed topics, suggestions,
// retention). DTOs mirror packages/contracts/schemas/classifier/v1.
// ---------------------------------------------------------------------------

/// A reader-defined category (classifier/v1/category.json). Serializes
/// camelCase to match the shared schema (F09-07 / Principle III).
#[cfg(test)]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClassifierCategoryView {
    id: String,
    name: String,
    created_at: i64,
}

/// A confirmed clip label (classifier/v1/confirmed-label.json).
#[cfg(test)]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ConfirmedLabelView {
    id: String,
    clip_path: String,
    category_id: String,
    confirmed_at: i64,
}

/// A feed topic assignment (classifier/v1/feed-topic.json).
#[cfg(test)]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct FeedTopicView {
    id: String,
    subscription_id: String,
    category_id: String,
    created_at: i64,
}

/// Evidence basis shown to the reader (classifier/v1/classifier-suggestion.json).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SuggestionEvidenceBasisView {
    clip_label_count: i64,
    feed_topic_count: i64,
}

/// A suggested category (classifier/v1/classifier-suggestion.json).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SuggestedCategoryView {
    category_id: String,
    score: f64,
    evidence_basis: SuggestionEvidenceBasisView,
}

/// A classifier suggestion (never auto-confirmed). The schema requires the
/// INACTIVE branch fields to be ABSENT (not null): when abstain, `category` is
/// omitted and `reason` present; when suggesting, `reason` is omitted and
/// `category` present (F09-07). `skip_serializing_if` drops the None side.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClassifierSuggestionView {
    clip_path: String,
    abstain: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<SuggestedCategoryView>,
}

/// Activity-retention setting (classifier/v1/classifier-settings.json).
#[cfg(test)]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClassifierSettingsView {
    activity_retention: bool,
}

#[cfg(test)]
fn category_view(c: &clipperfeed_core::ClassifierCategory) -> ClassifierCategoryView {
    ClassifierCategoryView {
        id: c.id.to_string(),
        name: c.name.clone(),
        created_at: c.created_at,
    }
}

#[cfg(test)]
fn label_view(l: &clipperfeed_core::ClassifierConfirmedLabel) -> ConfirmedLabelView {
    ConfirmedLabelView {
        id: l.id.to_string(),
        clip_path: l.clip_path.clone(),
        category_id: l.category_id.to_string(),
        confirmed_at: l.confirmed_at,
    }
}

#[cfg(test)]
fn feed_topic_view(f: &clipperfeed_core::ClassifierFeedTopic) -> FeedTopicView {
    FeedTopicView {
        id: f.id.to_string(),
        subscription_id: f.subscription_id.to_string(),
        category_id: f.category_id.to_string(),
        created_at: f.created_at,
    }
}

fn suggestion_view(s: &clipperfeed_core::classifier::Suggestion) -> ClassifierSuggestionView {
    ClassifierSuggestionView {
        clip_path: s.clip_path.clone(),
        abstain: s.abstain,
        reason: s.reason.map(|r| match r {
            clipperfeed_core::classifier::AbstainReason::InsufficientEvidence =>
                "insufficient_evidence".to_string(),
            clipperfeed_core::classifier::AbstainReason::Ambiguous => "ambiguous".to_string(),
        }),
        category: s.category.as_ref().map(|c| SuggestedCategoryView {
            category_id: c.category_id.to_string(),
            score: c.score,
            evidence_basis: SuggestionEvidenceBasisView {
                clip_label_count: c.clip_label_count,
                feed_topic_count: c.feed_topic_count,
            },
        }),
    }
}

fn contract_error() -> ClipError {
    ClipError::new("invalid_input", "The classifier request is invalid.")
}

fn storage_error() -> ClipError {
    ClipError::new("storage_failure", "Classifier data is unavailable. Try again.")
}

fn classifier_error(error: clipperfeed_core::Error) -> ClipError {
    use clipperfeed_core::Error;
    match error {
        Error::Classifier { reason } if reason.starts_with("category not found") =>
            ClipError::new("category_unavailable", "This category no longer exists."),
        Error::Classifier { reason } if reason == "subscription not found" =>
            ClipError::new("subscription_unavailable", "This subscription no longer exists."),
        Error::Classifier { reason } if reason == "stale feed assignment" =>
            ClipError::new("stale_assignment", "Reload the current feed topic before changing it."),
        Error::DbError(rusqlite_error) if rusqlite_error.sqlite_error_code()
            .is_some_and(|code| code as i32 == 19) =>
            ClipError::new("storage_failure", "The classifier could not commit this change."),
        Error::Classifier { .. } => contract_error(),
        _ => storage_error(),
    }
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClassifierEnvelope<T> {
    version: u32,
    input: T,
}

#[cfg(test)]
fn classifier_input<T: serde::de::DeserializeOwned>(request: Option<serde_json::Value>) -> ClipResult<T> {
    // Object shape first: serde_json::from_value happily deserializes a
    // positional array into a struct (e.g. [2, {...}] for an envelope, []
    // for EmptyInput, [10, 20, "<digest>"] for a revision). The v2 wire
    // contract is objects only, so reject arrays before deserializing.
    let request = request.ok_or_else(contract_error)?;
    if !request.is_object() || !request.get("input").is_some_and(serde_json::Value::is_object) {
        return Err(contract_error());
    }
    let envelope: ClassifierEnvelope<T> = serde_json::from_value(request)
        .map_err(|_| contract_error())?;
    if envelope.version != 2 {
        return Err(contract_error());
    }
    Ok(envelope.input)
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyInput {}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameInput {
    #[serde(deserialize_with = "classifier_name")]
    name: String,
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameInput {
    id: WireUuid,
    #[serde(deserialize_with = "classifier_name")]
    name: String,
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdInput {
    id: WireUuid,
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SetLabelInput {
    selection: ClassifierClipSelection,
    category_id: WireUuid,
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectionInput {
    selection: ClassifierClipSelection,
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SetTopicInput {
    subscription_id: WireUuid,
    category_id: WireUuid,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    expected_assignment_id: Option<WireUuid>,
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RemoveTopicInput {
    subscription_id: WireUuid,
    expected_assignment_id: WireUuid,
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetentionInput {
    enabled: bool,
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(try_from = "String")]
struct WireUuid(uuid::Uuid);

#[cfg(test)]
impl TryFrom<String> for WireUuid {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        uuid::Uuid::parse_str(&value).ok().filter(|id| id.to_string() == value)
            .map(Self).ok_or("Invalid UUID")
    }
}

#[cfg(test)]
fn classifier_name<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let name = String::deserialize(input)?;
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 120 || name.contains('\0') {
        return Err(serde::de::Error::custom("invalid category name"));
    }
    Ok(name.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ClassifierClipSelection {
    #[serde(rename = "clipKey")]
    clip_key: String,
    revision: VaultRevision,
}

impl<'de> serde::de::Deserialize<'de> for ClassifierClipSelection {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        // Object shape first: a positional array (["<key>", {...}]) must not
        // deserialize as field order.
        let value = serde_json::Value::deserialize(input).map_err(serde::de::Error::custom)?;
        if !value.is_object() {
            return Err(serde::de::Error::custom("selection must be an object"));
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Fields {
            clip_key: String,
            #[serde(deserialize_with = "classifier_revision")]
            revision: VaultRevision,
        }
        let fields: Fields = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        Ok(Self { clip_key: fields.clip_key, revision: fields.revision })
    }
}

fn classifier_revision<'de, D: serde::Deserializer<'de>>(input: D) -> Result<VaultRevision, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Fields {
        size_bytes: u64,
        modified_ms: i64,
        content_hash: String,
    }
    // Reject positional arrays ([10, 20, "<digest>"]) before the struct
    // deserializer accepts them as field order.
    let value = serde_json::Value::deserialize(input).map_err(serde::de::Error::custom)?;
    if !value.is_object() {
        return Err(serde::de::Error::custom("revision must be an object"));
    }
    let fields: Fields = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
    Ok(VaultRevision {
        size_bytes: fields.size_bytes, modified_ms: fields.modified_ms, content_hash: fields.content_hash,
    })
}

#[cfg(test)]
impl ClassifierClipSelection {
    fn validate(&self) -> ClipResult<()> {
        const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
        if self.clip_key.is_empty() || self.clip_key.len() > 1536 || self.clip_key.contains('\0')
            || self.revision.size_bytes > MAX_SAFE_INTEGER
            || self.revision.modified_ms < 0 || self.revision.modified_ms as u64 > MAX_SAFE_INTEGER {
            return Err(contract_error());
        }
        VaultRevision::parse(&self.revision).map_err(|_| contract_error())
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EvidenceRevisionView {
    evidence_revision: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StampedSuggestion {
    selection: ClassifierClipSelection,
    evidence_revision: String,
    suggestion: ClassifierSuggestionView,
}

type PendingSuggestion = tokio::sync::watch::Receiver<Option<ClipResult<StampedSuggestion>>>;

#[derive(Clone)]
struct ClipInference {
    ui: UiEvents,
    indexed: Option<Arc<library::LibraryState>>,
    vault: Arc<Mutex<VaultService>>,
    classifier: Arc<Mutex<ClassifierService>>,
    pending: Arc<Mutex<VecDeque<(String, PendingSuggestion)>>>,
}

impl ClipInference {
    fn clip_saved(&self, scope: String, item_id: &str) {
        let clip_key = scope + item_id;
        let (sender, receiver) = tokio::sync::watch::channel(None);
        if let Ok(mut pending) = self.pending.lock() {
            if pending.len() >= 128 {
                pending.pop_front();
            }
            pending.push_back((clip_key.clone(), receiver));
        }
        let inference = self.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let result = (|| {
                let vault = inference.vault.lock().map_err(|_| storage_error())?;
                let classifier = inference.classifier.lock().map_err(|_| storage_error())?;
                // This is a provisional suggestion. get() reconciles the full vault and
                // verifies both revisions before returning it. Avoid decrypting every
                // file under the vault lock on each encrypted browser capture.
                let clip = if let Some(library) = &inference.indexed {
                    let id = services::key_item(&vault, &clip_key)?;
                    let rows = library.rows(&vault)?;
                    let mut matches = rows.iter().filter(|row| row.id == id);
                    let row = matches.next().ok_or_else(ClipError::unavailable)?;
                    if matches.next().is_some() {
                        return Err(ClipError::unavailable());
                    }
                    services::document(&vault, row.item.clone())?
                } else {
                    services::prepare_classifier(&vault, &classifier, &clip_key, None)?
                };
                classify_document(&vault, &classifier, clip_key, clip)
            })();
            let suggested = result.as_ref().is_ok_and(|stamp| stamp.suggestion.category.is_some());
            sender.send_replace(Some(result));
            if suggested {
                inference.ui.changed("clips");
            }
        });
    }

    #[cfg(test)]
    async fn get(&self, selection: &ClassifierClipSelection) -> ClipResult<Option<StampedSuggestion>> {
        let cached = self.pending.lock().map_err(|_| storage_error())?.iter().rev()
            .find(|(key, _)| key == &selection.clip_key).map(|(_, result)| result.clone());
        let result = if let Some(mut cached) = cached {
            match tokio::time::timeout(std::time::Duration::from_millis(750), cached.wait_for(Option::is_some)).await {
                Ok(Ok(value)) => value.as_ref().cloned().transpose()?,
                Ok(Err(_)) => return Err(storage_error()),
                Err(_) => return Err(ClipError::new("timeout", "The saved suggestion is still pending. Try again.")),
            }
        } else {
            None
        };
        let inference = self.clone();
        let selection = selection.clone();
        // The passive watch above is bounded to 750 ms, but the vault lookup
        // and reconciliation that follow it must share the same end-to-end
        // deadline: an unbounded spawn_blocking here lets the command hang
        // forever when the vault lock is contended.
        tokio::time::timeout(
            CLASSIFIER_COMMAND_TIMEOUT,
            tauri::async_runtime::spawn_blocking(move || {
                let vault = inference.vault.lock().map_err(|_| storage_error())?;
                if let Some(result) = result {
                    let classifier = inference.classifier.lock().map_err(|_| storage_error())?;
                    services::prepare_classifier(&vault, &classifier, &selection.clip_key, Some(&selection.revision))?;
                    let revision = classifier.evidence_revision().map_err(classifier_error)?;
                    Ok((result.selection == selection && result.evidence_revision == revision.to_string()).then_some(result))
                } else {
                    let clip = services::classifier_document(&vault, &selection.clip_key)?;
                    if clip.revision != selection.revision {
                        return Err(ClipError::new("revision_conflict", "Reload the clip before requesting a suggestion."));
                    }
                    Ok(None)
                }
            }),
        )
        .await
        .map_err(|_| ClipError::new("timeout", "The suggestion request timed out. Try again."))?
        .map_err(|_| storage_error())?
    }
}

/// End-to-end budget for one manual classification request (reclassify /
/// cached suggestion lookup). Mirrors the Home command budget.
#[cfg(test)]
const CLASSIFIER_COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(10_000);

fn classify_document(
    vault: &VaultService, classifier: &ClassifierService, clip_key: String, clip: ClipDocument,
) -> ClipResult<StampedSuggestion> {
    let scope = vault.classifier_scope().ok_or_else(ClipError::unavailable)?;
    if clip.sealed { return Err(ClipError::unavailable()); }
    let (revision, suggestion) = classifier.classify_scoped(&scope, &clip.card.relative_path, &clip.classifier_snapshot)
        .map_err(classifier_error)?;
    Ok(StampedSuggestion {
        selection: ClassifierClipSelection { clip_key, revision: clip.revision },
        evidence_revision: revision.to_string(),
        suggestion: suggestion_view(&suggestion),
    })
}

#[cfg(test)]
fn classify_guarded(
    vault: &VaultService,
    inference: &ClipInference,
    selection: &ClassifierClipSelection,
) -> ClipResult<StampedSuggestion> {
    selection.validate()?;
    let classifier = inference.classifier.lock().map_err(|_| storage_error())?;
    let clip = services::prepare_classifier(vault, &classifier, &selection.clip_key, Some(&selection.revision))?;
    classify_document(vault, &classifier, selection.clip_key.clone(), clip)
}

#[cfg(test)]
#[derive(Serialize)]
struct ConfirmedClipEditView {
    #[serde(flatten)]
    edit: ClipEditOutcome,
    label: Option<ConfirmedLabelView>,
}

#[cfg(test)]
fn classify_request(
    vault: &VaultService, inference: &ClipInference, request: Option<serde_json::Value>,
) -> ClipResult<StampedSuggestion> {
    let input: SelectionInput = classifier_input(request)?;
    classify_guarded(vault, inference, &input.selection).map_err(ClipError::classifier)
}

// Keep the large classifier fixtures from competing with the classifier latency gate.
#[cfg(test)]
static LARGE_VAULT_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Earlier versions saved the chosen vault to `%APPDATA%\ClipperFeed` (the old
/// product name, still the name of that folder), which
/// this app never reads at startup. Copy it once so the choice is not lost.
fn adopt_earlier_config(config: &Path) {
    use clipperfeed_core::paths;
    let Ok(root) = paths::app_data_root() else { return };
    let earlier = root.join(paths::APP_DIR_NAME).join(paths::CONFIG_FILE_NAME);
    let chosen = |path: &Path| {
        clipperfeed_core::AppConfig::load_from(path).is_ok_and(|config| config.vault_path.is_some())
    };
    if !chosen(config) && chosen(&earlier) {
        if let Err(error) = std::fs::copy(&earlier, config) {
            eprintln!("could not carry over the earlier vault choice: {error}");
        }
    }
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        taskbar::again(app);
    } else {
        startup::raise();
    }
}

/// Give a separate profile its own instance lock and folders. Without one,
/// nothing changes.
fn separate(config: &mut tauri::Config, profile: Option<&clipperfeed_core::paths::Profile>) {
    let Some(profile) = profile else { return };
    // The identifier names the instance lock; the override moves every
    // folder, the browser's own included.
    config.identifier = format!("{}.{}", config.identifier, profile.name);
    config.app.app_directories_override =
        Some(tauri::utils::config::AppDirectoriesOverride::Root(profile.dir.clone()));
    // Nobody should take it for their own app.
    for window in &mut config.app.windows {
        window.title = format!("{} (separate copy: {})", window.title, profile.name);
    }
}

struct BridgeFallback(AppState);

/// Ends the open session: first its work, then, when nothing uses the vault any more, its keys.
///
/// Callers hold `privacy.serial` and have set `switching`, so every wait in here ends at `until`:
/// the scheduler's last round, the inbox, the vault. (The PDF job has its own five seconds.)
///
/// `false`: the work of a vault with keys in memory did not come to rest in time. Its workers are
/// ended, its keys are NOT forgotten (somebody still writes with them), and the session waits in
/// `privacy.parting` for the next call, which goes on where this one stopped. The caller gives
/// `switching` and its turn back and comes again (`privacy::owe`); it must not say "locked".
/// A vault without keys in memory is closed anyway: there is nothing to keep back, and whoever
/// still writes owns its own copy of the session until it is done.
fn close_session(app:&tauri::AppHandle,c:&catalog::Catalog,until:std::time::Instant) -> bool {
    migration::folder_job::stop();
    if let Ok(state) = app.state::<AppStateHandle>().clone_state() {
        let mut index = state.bridge_index.lock().unwrap_or_else(|e| e.into_inner());
        state.feed.stop.cancel();
        state.library.forget_pictures();
        *index = Default::default();
    }
    library::documents::hub::output::close_session();
    plugin_places::close_session();
    library::documents::hub::snapshot::clear();
    let mut scheduler=app.state::<Mutex<Option<SchedulerHandle>>>().lock().unwrap().take();
    let mut rested=true;
    if let Some(worker)=scheduler.as_mut() {
        worker.stop();
        rested=tauri::async_runtime::block_on(worker.join_within(until.saturating_duration_since(std::time::Instant::now())));
        if rested {scheduler=None;}
    }
    if let Some(pdf)=app.state::<session::Slot<pdf::PdfJobs>>().take() {pdf.stop();}
    app.state::<agents::AgentAccess>().end_locked();
    c.privacy.listener.end_locked();
    if let Some(host) = app.state::<session::Slot<plugin_commands::PluginHostState>>().take() {
        host.runtime.cancel_session();
    }
    let parted=c.privacy.parting.lock().unwrap_or_else(|e|e.into_inner()).take();
    let old=app.state::<AppStateHandle>().0.lock().unwrap().take().or(parted);
    // In the order of the locks: the inbox, then the vault. Each with an end.
    let inbox=privacy::turn_by(&c.privacy.inbox,until);
    rested=rested && inbox.is_some() && old.as_ref().is_none_or(|state|privacy::turn_by(&state.vault,until).is_some());
    if !rested && c.privacy.key.lock().unwrap_or_else(|e|e.into_inner()).is_some() {
        drop(inbox);
        *c.privacy.parting.lock().unwrap_or_else(|e|e.into_inner())=old;
        // The scheduler's last round is waited for again by the next call.
        if scheduler.is_some() {*app.state::<Mutex<Option<SchedulerHandle>>>().lock().unwrap()=scheduler;}
        return false;
    }
    if let Some(id)=c.active(){undo::clear_vault(&id);}
    c.forget();
    true
}

fn activate(app:&tauri::AppHandle,data_dir:&Path,session_dir:&Path,db_path:std::path::PathBuf,config_path:std::path::PathBuf)->Result<(),Box<dyn std::error::Error>>{
            // Plugin platform (F11, T040): build the plugin runtime FIRST so
            // its shared event bus Arc is the SAME one AppState.plugin_bus
            // emits to (FR-005). One runtime, two consumers.
            let (plugin_host, plugin_bus) =
                plugin_commands::init_plugin_host(&data_dir, db_path.clone()).map_err(|e| format!("plugin host: {e}"))?;
            let state = build_state_with_bus(db_path.clone(), Some(config_path), Arc::clone(&plugin_bus))
                .map_err(|e| format!("build state: {e}"))?;
            let settings = catalog::manage(app, &app.state::<catalog::Catalog>(), "app_settings_get", serde_json::json!({})).map_err(|e|e.message().to_owned())?;
            let mut prefs = state.library.store.preferences()?;
            if prefs.pictures != (settings["pictures"] == true) {
                prefs.pictures = settings["pictures"] == true;
                state.library.store.save_preferences(&prefs)?;
            }
            if settings["catalogDailyCheck"]==true {
                plugin_places::daily_check(app.clone(),Arc::clone(&plugin_host.runtime));
            }
            let plugin_vault = Arc::clone(&state.vault);
            let stop=state.feed.stop.clone();
            let library = Arc::clone(&state.library);
            std::thread::spawn(move || library.tidy());
            let ui = state.ui.clone();
            let _ = ui.0.set(app.clone());
            let subscriptions = SubscriptionService::open(&db_path)?;
            let mut feed_store = FeedStore::open(&db_path)?;
            announce_entries(&mut feed_store, Arc::clone(&plugin_bus), ui);
            let client = Arc::new(fetcher::build_client()?);
            let scheduler = tauri::async_runtime::block_on(async {
                scheduler::start(
                    subscriptions,
                    feed_store,
                    client,
                    SchedulerConfig::default(),
                )
            })?;
            let handle = app.state::<AppStateHandle>();
            *handle.0.lock().map_err(|e| format!("state lock: {e}"))? = Some(state);

            pdf::setup(app, &session_dir, &plugin_host.runtime);
            plugin_places::bind(&plugin_host, Arc::clone(&plugin_vault));
            plugin_host.runtime.set_clip_reader(plugin_commands::clip_reader(plugin_vault,stop));
            app.state::<session::Slot<plugin_commands::PluginHostState>>().set(plugin_host);

            // Startup reload (FR-004 / RS-5 FR-010 / SC-008): reload every
            // enabled plugin. Per-plugin failures are isolated (mark_failed);
            // only a store-level error would propagate, and the store is
            // already open, so this never fails app start.
            {
                let state_ref = session::Current::<plugin_commands::PluginHostState>::get(app).ok_or("plugin session closed")?;
                match state_ref.runtime.reload_enabled() {
                    Ok(count) => {
                        if count > 0 {
                            eprintln!("[plugin-runtime] reloaded {count} enabled plugin(s) at startup");
                        }
                    }
                    Err(e) => {
                        // A reload error here is a store-level failure; log it
                        // but do not fail app start (the hub stays usable).
                        eprintln!("[plugin-runtime] startup reload error: {e}");
                    }
                }
            }


            *app.state::<Mutex<Option<SchedulerHandle>>>().lock().map_err(|_| "scheduler lock")? = Some(scheduler);
            let catalog=app.state::<catalog::Catalog>();
            catalog.privacy.listener.end_locked();
            app.state::<agents::AgentAccess>().start(handle.clone_state()?);
            Ok(())
}

/// Builds and runs the Tauri app.
pub fn run() {
    let profile = clipperfeed_core::paths::profile().unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(2)
    });
    let mut context = tauri::generate_context!();
    separate(context.config_mut(), profile.as_ref());
    #[cfg(debug_assertions)]
    if probing() {
        let profile = profile.as_ref().expect("Probe requires a separate profile");
        assert_eq!(std::env::var_os("CF_PROBE_ROOT").as_deref(), Some(profile.dir.as_os_str()));
        assert!(std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_none());
        assert!(context.config().identifier.ends_with(&format!(".{}", profile.name)));
        println!("probe {}", profile.name);
    }
    context.config_mut().app.windows[0].create=false;
    let separate_copy = profile.is_some();
    let updates = update::Source::of(context.config());
    let stays = Arc::new(std::sync::OnceLock::new());
    let browser_stays = stays.clone();
    tauri::Builder::default()
        // First, so a second start hands over before it opens the database.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // The start at sign-in finds the app running: nobody asked for its window.
            if !login::by_system(args) {
                show_main_window(app);
            }
        }))
        // Second, so it only waits when no other instance is running.
        .plugin(
            tauri::plugin::Builder::<_, ()>::new("browser-ended")
                .setup(move |app, _| {
                    let local = app.path().app_local_data_dir()?;
                    browser::wait_until_free(&local, browser::LONGEST_WAIT).inspect_err(|error| {
                        let _ = browser_stays.set(startup::lock_file_reason(error));
                    })?;
                    #[cfg(windows)]
                    browser::clear_reports(&local);
                    Ok(())
                })
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(Default::default(), Some(vec![login::HIDDEN])))
        // Only for update.rs: the window has no permission for the plugin's own commands.
        .plugin(update::plugin(updates.as_ref()))
        .manage(update::Updates::new(updates, separate_copy))
        .register_asynchronous_uri_scheme_protocol("picture", |context, request, responder| {
            library::serve_picture(context.app_handle(), request, responder);
        })
        .manage(AppStateHandle(Default::default()))
        .manage(agents::AgentAccess::default())
        .manage(flush::Flush::default())
        .manage(obsidian_import::Import::default())
        .manage(session::Slot::<plugin_commands::PluginHostState>::default())
        .manage(session::Slot::<pdf::PdfJobs>::default())
        .manage(Mutex::<Option<SchedulerHandle>>::default())
        .on_window_event(|window, event| {
            // Back from the tray or to the front: the taskbar button is told the progress again.
            if matches!(event, tauri::WindowEvent::Focused(true)) && window.label() == "main" {
                taskbar::again(window.app_handle());
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                // Closing is an orderly end: the window writes what is unsaved first. With the tray
                // the page lives on hidden; without it the window goes once it has answered.
                let app = window.app_handle().clone();
                let hidden = app.tray_by_id("desktop").is_some() && window.hide().is_ok();
                let window = window.clone();
                api.prevent_close();
                std::thread::spawn(move || {
                    // A hidden window keeps its vault and locks its protected folders.
                    if hidden {
                        return flush::hide(&app);
                    }
                    // Without a tray the window is the app. Something that could not be written
                    // keeps it open; the window says so and offers "Close anyway".
                    let closing = flush::closing(&app, "close", false);
                    if !closing.held(false) {
                        sealed_folders::hide(&app);
                        let _ = window.destroy();
                    }
                });
            }
        })
        .invoke_handler(commands::handler())
        .setup(move |app| {
            // Tauri panics on a returned setup error. Request a normal exit instead.
            let step = std::cell::Cell::new("app folder");
            if let Err(error) = initialize(app, profile.as_ref(), &step) {
                startup::failed(startup::Reason::new(step.get(), error.as_ref()), separate_copy);
                app.handle().exit(2);
            }
            Ok(())
        })
        .build(context)
        .unwrap_or_else(|error| {
            let reason = stays.get().copied().unwrap_or_else(|| startup::Reason::new("app frame", &error));
            startup::failed(reason, separate_copy);
            std::process::exit(2)
        })
        .run(|app, event| {
            // A click on the Dock icon while the window is hidden.
            #[cfg(target_os = "macos")]
            if matches!(event, tauri::RunEvent::Reopen { has_visible_windows: false, .. }) {
                show_main_window(app);
            }
            // Tray Quit calls AppHandle::exit and reaches the same exit event.
            if matches!(event, tauri::RunEvent::Exit) {
                if let Some(c) = app.try_state::<catalog::Catalog>() { c.forget(); }
                if let Some(pdf) = session::Current::<pdf::PdfJobs>::get(app) {
                    pdf.stop();
                }
                if let Some(state) = app.try_state::<Mutex<Option<SchedulerHandle>>>() {
                    if let Some(scheduler) = state.lock().ok().and_then(|mut handle| handle.take())
                    {
                        scheduler.stop();
                        tauri::async_runtime::block_on(scheduler.join());
                    }
                }
                // A new start must not be handed to an app that is ending.
                tauri_plugin_single_instance::destroy(app);
                #[cfg(windows)]
                browser::end(app);
                // Last: "Restart to update" starts the setup file now, when nothing of the app
                // is left to interrupt.
                update::finish(app);
            }
        });
}

/// `step` always names the part that runs, for the reason when it fails.
fn initialize(app: &mut tauri::App, profile: Option<&clipperfeed_core::paths::Profile>, step: &std::cell::Cell<&'static str>) -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("app data dir: {e}"))?;
    std::fs::create_dir_all(&data_dir)
        .map_err(|e| format!("mkdir {}: {e}", data_dir.display()))?;
    let config_path = data_dir.join("config.json");
    #[cfg(debug_assertions)]
    if probing() {
        let root = &profile.ok_or("missing probe profile")?.dir;
        assert!(data_dir.starts_with(root) && app.path().app_local_data_dir()?.starts_with(root));
        let handle = app.handle().clone();
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            // The test's "quit" is the tray's Quit, so the same way out is the one that is tested.
            quit_app(&handle, false);
        });
    }
    // Before anything is made here: was this profile in use before this start?
    let had_list = data_dir.join("app.db").exists();
    let had_library = data_dir.join("clipperfeed.db").exists();
    if profile.is_none() && !had_list {
        adopt_earlier_config(&config_path);
    }
    step.set("vault list");
    let catalog = catalog::Catalog::open(&data_dir).map_err(|e| e.message().to_owned())?;
    // "What's new" is for someone who used an older version, not for a first start.
    let known = had_library || (had_list && catalog.list().is_ok_and(|vaults| !vaults.is_empty()));
    app.manage(whats_new::begin(&catalog, known));
    step.set("browser files");
    #[cfg(windows)]
    migration::clear_webview(&catalog,&app.path().app_local_data_dir()?).map_err(|e|e.message().to_owned())?;
    step.set("vault folder");
    let session_dir = catalog.dir().map_err(|e| e.message().to_owned())?;
    let db_path = session_dir.join(if catalog.active().is_some() { "vault.db" } else { "clipperfeed.db" });
    let config_path = session_dir.join("config.json");
    step.set("plugins");
    // The fallback owns no vault database and must never run guest code.
    let (plugins, _) = plugin_commands::init_plugin_host(&data_dir, catalog.app_db())?;
    plugins.runtime.bind_vault(Arc::new(|| None));
    // A plugin deleted just before the app closed: nobody can undo that now.
    plugins.runtime.finish_removals(i64::MAX).map_err(|e| e.to_string())?;
    app.manage(plugins);
    app.manage(catalog);
    let catalog=app.state::<catalog::Catalog>();
    step.set("browser bridge");
    // The pipe outlives every session. Its fallback must never own the first vault.
    let bridge=build_state_with_bus(data_dir.join("locked.db"),Some(data_dir.join("locked-empty.json")),Arc::new(clipperfeed_plugin_host::PluginBus::new()))?;
    let _=bridge.ui.0.set(app.handle().clone());
    app.manage(BridgeFallback(bridge.clone()));
    step.set("vault");
    if catalog.locked() {
        // "Never on this computer": the hub opens the vault itself, before there is a window to
        // show a lock screen. If that does not work the vault is locked as always.
        if !privacy::open_by_itself(app.handle(), &catalog) {
            catalog.privacy.listener.start(bridge.clone());
        }
    } else {
        activate(app.handle(),&data_dir,&session_dir,db_path,config_path)?;
        if catalog.active().is_some(){inbox::resume(app.handle().clone());}
    }
    step.set("window");
    let config=&app.config().app.windows[0];
    let window=tauri::WebviewWindowBuilder::from_config(app,config)?;
    #[cfg(windows)]
    let window=window.with_environment(browser::environment(&windows::core::HSTRING::from(app.path().app_local_data_dir()?.as_os_str()))?);
    let settings = catalog::app_settings(&catalog, "app_settings_get", &serde_json::json!({}), false, Ok)
        .map_err(|e| e.message().to_owned())?;
    let hidden = login::hidden(&catalog, login::by_system(std::env::args_os()));
    let window=window.visible(!hidden);
    let _main=window.content_protected(settings["contentProtection"] == true).build()?;
    privacy::watch_session(&_main)?;
    taskbar::watch(app.handle());
    migration::folder_job::arrivals::watch(app.handle());
    obsidian_import::resume(app.handle());
    // Windows is asked beside the start whether Windows Hello is set up; the window hears the answer.
    hello::watch(app.handle());
    #[cfg(windows)]
    browser::watch(app);
    step.set("tray");
    setup_tray(app)?;
    // Without a tray icon there would be no way to the window.
    if hidden && app.tray_by_id("desktop").is_none() {
        show_main_window(app.handle());
    }
    login::renew(app.handle(), &catalog);
    hub_pipe::start(bridge,profile.map(|profile| profile.name.as_str()));
    #[cfg(windows)]
    update::begin(app.handle());
    Ok(())
}

pub fn main() {
    run();
}

#[cfg(debug_assertions)]
pub(crate) fn probing() -> bool {
    std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--probe"))
}

fn restart_after_migration(app: &tauri::AppHandle) {
    if let Some(catalog) = app.try_state::<catalog::Catalog>() {
        login::show_next(&catalog);
    }
    // The test parent must own every replacement PID and allocate a fresh CDP port.
    #[cfg(debug_assertions)]
    if probing() {
        return app.exit(75);
    }
    app.request_restart()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipperfeed_core::{AddSubscriptionInput, UpdateSubscription};

    fn temp_state() -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("clipperfeed.db");
        let config = dir.path().join("config.json");
        let state = build_state(db, Some(config)).unwrap();
        (dir, state)
    }


    #[test]
    fn only_a_profile_changes_the_instance_lock_the_folders_and_the_pipe() {
        let shipped: tauri::Config = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(shipped.identifier, "app.clipperfeed.desktop");
        assert_eq!(shipped.app.app_directories_override, None);
        let mut config = shipped.clone();
        separate(&mut config, None);
        assert_eq!(config, shipped);
        assert_eq!(hub_pipe::pipe_name(None), r"\\.\pipe\clipperfeed-hub");

        let dir = std::env::temp_dir().join("check-1");
        let profile = clipperfeed_core::paths::Profile { dir: dir.clone(), name: "check-1".into() };
        separate(&mut config, Some(&profile));
        assert_eq!(config.identifier, "app.clipperfeed.desktop.check-1");
        assert_eq!(config.app.app_directories_override,
            Some(tauri::utils::config::AppDirectoriesOverride::Root(dir)));
        assert_eq!(hub_pipe::pipe_name(Some("check-1")), r"\\.\pipe\clipperfeed-hub-check-1");
    }

    #[test]
    fn a_vault_chosen_in_the_app_is_still_there_after_a_restart() {
        let (dir, state) = temp_state();
        let root = dir.path().join("Notes");
        std::fs::create_dir_all(&root).unwrap();
        // The command passes no config path; the service must use its own.
        state.vault.lock().unwrap().choose_vault(&root, None).unwrap();
        drop(state);
        let restarted = build_state(
            dir.path().join("clipperfeed.db"),
            Some(dir.path().join("config.json")),
        )
        .unwrap();
        let vault = restarted.vault.lock().unwrap();
        assert_eq!(vault.vault_path(), Some(root.canonicalize().unwrap().as_path()));
    }

    fn select_test_vault(dir: &tempfile::TempDir, state: &AppState, name: &str) {
        let root = dir.path().join(name);
        std::fs::create_dir_all(&root).unwrap();
        state.vault.lock().unwrap().choose_vault(&root, Some(&dir.path().join("config.json"))).unwrap();
    }

    fn saved_selection(state: &AppState, id: &str) -> ClassifierClipSelection {
        let vault = state.vault.lock().unwrap();
        let clip = services::read_clip(&vault, id).unwrap();
        ClassifierClipSelection {
            clip_key: vault.classifier_scope().unwrap() + id,
            revision: clip.revision,
        }
    }

    /// Wait for the suggestion of the newest save. `get` itself only waits
    /// 750 ms for it, and then asks the caller to try again.
    fn wait_newest_suggestion(state: &AppState) {
        let mut newest = state.inference.pending.lock().unwrap().back().unwrap().1.clone();
        tauri::async_runtime::block_on(async {
            let limit = std::time::Duration::from_secs(120);
            tokio::time::timeout(limit, newest.wait_for(Option::is_some)).await
                .expect("the worker must finish").unwrap();
        });
    }

    #[test]
    fn classifier_runs_after_bridge_and_rss_saves_and_never_on_open_or_replay() {
        let _heavy_fixture = LARGE_VAULT_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let (dir, state) = temp_state();
        select_test_vault(&dir, &state, "vault");
        {
            let vault = state.vault.lock().unwrap();
            let classifier = state.classifier.lock().unwrap();
            let category = classifier.create_category("Engineering").unwrap();
            for index in 0..3 {
                let training = vault.write_clip(&clipperfeed_core::vault::WriteClipInput {
                    title: format!("Rust with Cargo ownership {index}"),
                    category: Some(category.name.clone()),
                    ..Default::default()
                }).unwrap();
                classifier.set_clip_label(&(vault.classifier_scope().unwrap() + &training.id),
                    category.id, "Rust with Cargo ownership").unwrap();
            }
            let original = vault.write_clip(&clipperfeed_core::vault::WriteClipInput {
                title: "Rust with Cargo".into(),
                url: "https://example.test/old".into(),
                ..Default::default()
            }).unwrap();
            services::open_clip(&vault, &classifier, &original.id, true).unwrap();
        }
        assert!(state.inference.pending.lock().unwrap().is_empty());
        let bridge = serde_json::json!({
            "requestId": "classifier-bridge",
            "mode": "article",
            "title": "Rust and cargo for builds",
            "url": "https://example.test/bridge",
            "capturedAt": "2026-12-17T00:00:00Z",
            "markdown": "PRIVATE_BODY_SENTINEL",
        });
        let result = hub_pipe::dispatch_local(&state, "clip.save", bridge.clone()).unwrap();
        assert_eq!(result["payload"]["ok"], true);
        let id = result["payload"]["itemId"].as_str().unwrap();
        let selection = saved_selection(&state, id);
        wait_newest_suggestion(&state);
        let suggested = tauri::async_runtime::block_on(state.inference.get(&selection)).unwrap().unwrap();
        assert!(!suggested.suggestion.abstain);
        assert_eq!(state.inference.pending.lock().unwrap().len(), 1);
        assert_eq!(hub_pipe::dispatch_local(&state, "clip.save", bridge).unwrap(), result);
        assert_eq!(state.inference.pending.lock().unwrap().len(), 1);

        let subscription = state.subscriptions.lock().unwrap().add(&AddSubscriptionInput {
            feed_url: "https://example.test/rss".into(),
            title: None, topic: None, poll_interval_minutes: None,
        }).unwrap();
        let parsed = clipperfeed_core::feed::parse_feed(br#"<rss version="2.0"><channel><title>Test</title>
            <link>https://example.test/</link><description>Test feed</description><item>
            <guid>entry</guid><title>Rust and cargo with ownership</title><link>https://example.test/rss-entry</link>
            <description>Collects locally</description></item></channel></rss>"#).unwrap();
        let entry_id = {
            let feeds = state.feeds.lock().unwrap();
            feeds.upsert_entries(&subscription.id, &parsed.entries).unwrap();
            feeds.list_entries(&subscription.id, false).unwrap().remove(0).id
        };
        {
            let vault = state.vault.lock().unwrap();
            save_cached_feed_clip(&state, &vault, RssSaveRequest {
                subscription_id: subscription.id.clone(), entry_id: entry_id.clone(), intent: RssSaveIntent::Save,
            }).unwrap();
            // The save returns while the worker is still waiting for this vault lock.
            let pending = state.inference.pending.lock().unwrap();
            assert_eq!(pending.len(), 2);
            assert!(pending.back().unwrap().1.borrow().is_none());
        }
        let key = state.inference.pending.lock().unwrap().back().unwrap().0.clone();
        let rss = {
            let vault = state.vault.lock().unwrap();
            let clip = services::classifier_document(&vault, &key).unwrap();
            ClassifierClipSelection { clip_key: key, revision: clip.revision }
        };
        wait_newest_suggestion(&state);
        let suggestion = tauri::async_runtime::block_on(state.inference.get(&rss)).unwrap().unwrap();
        assert!(!suggestion.suggestion.abstain);
        assert_ne!(suggested.suggestion.clip_path, suggestion.suggestion.clip_path);
        let vault = state.vault.lock().unwrap();
        assert!(!classify_guarded(&vault, &state.inference, &selection).unwrap().suggestion.abstain);
        let db = rusqlite::Connection::open(dir.path().join("clipperfeed.db")).unwrap();
        let counts: (i64, i64) = db.query_row(
            "SELECT (SELECT count(*) FROM clip_labels), (SELECT count(*) FROM classifier_training_records)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!(counts, (3, 3));
    }

    /// Speed only: one guarded suggestion in a vault of 300 labelled clips.
    #[test]
    fn classifier_guarded_suggestion_p95_is_within_twice_the_budget() {
        let _heavy_fixture = LARGE_VAULT_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let (dir, state) = temp_state();
        select_test_vault(&dir, &state, "vault");
        let vault = state.vault.lock().unwrap();
        let classifier = state.classifier.lock().unwrap();
        let category = classifier.create_category("Engineering").unwrap();
        let asked = vault.write_clip(&clipperfeed_core::vault::WriteClipInput {
            title: "Rust and cargo for builds".into(),
            ..Default::default()
        }).unwrap();
        let scope = vault.classifier_scope().unwrap();
        let clips = vault.vault_path().unwrap().join("clips");
        for index in 0..300 {
            let id = format!("scale-{index}");
            std::fs::write(clips.join(format!("{id}.md")), format!(
                "---\nid: {id}\ntitle: Rust with cargo ownership\ncategory: Engineering\n---\n"
            )).unwrap();
            classifier.set_clip_label(&(scope.clone() + &id), category.id, "Rust with cargo ownership").unwrap();
        }
        let key = scope + &asked.id;
        let clip = services::prepare_classifier(&vault, &classifier, &key, None).unwrap();
        let selection = ClassifierClipSelection { clip_key: key.clone(), revision: clip.revision.clone() };
        let measured = classify_document(&vault, &classifier, key, clip).unwrap();
        assert!(measured.suggestion.category.unwrap().evidence_basis.clip_label_count >= 300);
        drop(classifier);
        let request = serde_json::json!({"version":2,"input":{"selection":selection}});
        // Load on the PC comes and goes, so one good batch of five is enough.
        // On a slow PC the limit follows a plain read of the same clips.
        let budget = std::time::Duration::from_millis(2 * clipperfeed_core::classifier::LATENCY_BUDGET_MS as u64);
        let mut batches = Vec::new();
        let fast = (0..5).any(|_| {
            let (mut plain, mut guarded) = (Vec::new(), Vec::new());
            for _ in 0..20 {
                let start = std::time::Instant::now();
                let files = std::fs::read_dir(&clips).unwrap()
                    .map(|file| std::fs::read(file.unwrap().path()).unwrap()).count();
                plain.push(start.elapsed());
                assert_eq!(files, 301);
                let start = std::time::Instant::now();
                assert!(!classify_request(&vault, &state.inference, Some(request.clone())).unwrap().suggestion.abstain);
                guarded.push(start.elapsed());
            }
            plain.sort();
            guarded.sort();
            batches.push(format!("p95 {:?}, plain read p95 {:?}, medians {:?} {:?}", guarded[18], plain[18], guarded[10], plain[10]));
            guarded[18] < budget.max(plain[18] * 4)
        });
        assert!(fast, "the guarded suggestion is slow: {batches:#?}");
    }

    #[test]
    fn classifier_confirmation_is_vault_scoped_guarded_and_reconciles_markdown() {
        use clipperfeed_core::vault::WriteClipInput;
        let (dir, state) = temp_state();
        let db = rusqlite::Connection::open(dir.path().join("clipperfeed.db")).unwrap();
        let classifier = state.classifier.lock().unwrap();
        let category = classifier.create_category("Engineering").unwrap();
        let input = WriteClipInput {
            id: Some("same-id".into()),
            title: "Rust and cargo".into(),
            url: "https://example.test/private?secret=yes".into(),
            body: "PRIVATE_BODY_SENTINEL".into(),
            ..Default::default()
        };
        select_test_vault(&dir, &state, "vault-a");
        let first = state.vault.lock().unwrap().write_clip(&input).unwrap();
        let a = saved_selection(&state, &first.id);
        {
            let vault = state.vault.lock().unwrap();
            let label = services::change_clip_label(&vault, &classifier, &a.clip_key, &a.revision, Some(category.id))
                .unwrap().label.unwrap();
            assert_eq!(label.clip_path, first.relative_path);
            assert!(services::change_clip_label(&vault, &classifier, &a.clip_key, &a.revision, None).is_err());
            let doc = services::open_clip(&vault, &classifier, &first.id, true).unwrap();
            assert_eq!(serde_json::to_value(doc).unwrap()["category"], "Engineering");
        }
        let samples = || db.prepare("SELECT text_snapshot FROM classifier_training_records ORDER BY source_ref")
            .unwrap().query_map([], |r| r.get::<_, String>(0)).unwrap()
            .collect::<rusqlite::Result<Vec<_>>>().unwrap();
        let count_activity = || db.query_row("SELECT count(*) FROM classifier_activity", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(samples(), ["Rust and cargo"]);
        assert_eq!(count_activity(), 0);
        classifier.set_activity_retention(true).unwrap();

        select_test_vault(&dir, &state, "vault-b");
        let second = state.vault.lock().unwrap().write_clip(&input).unwrap();
        let b = saved_selection(&state, &second.id);
        assert_eq!(first.relative_path, second.relative_path);
        assert_ne!(a.clip_key, b.clip_key);
        {
            let vault = state.vault.lock().unwrap();
            assert!(services::change_clip_label(&vault, &classifier, &a.clip_key, &b.revision, Some(category.id)).is_err());
            assert!(services::change_clip_label(&vault, &classifier, &(b.clip_key.clone() + "-missing"), &b.revision, Some(category.id)).is_err());
            let request = serde_json::from_value(serde_json::json!({
                "id": second.id, "expected_relative_path": second.relative_path,
                "classifier_key": b.clip_key, "expected_revision": b.revision, "body": input.body,
                "properties": { "category": { "operation": "set", "value": "Engineering" } },
            })).unwrap();
            services::edit_clip(&vault, request, Some(&classifier)).unwrap();
            let fresh = services::open_clip(&vault, &classifier, &second.id, true).unwrap();
            assert_eq!(samples(), ["Rust and cargo", "Rust and cargo"]);
            assert_eq!(count_activity(), 1);
            assert_eq!(serde_json::to_value(&fresh).unwrap()["confirmed_category_id"], category.id.to_string());
            services::change_clip_label(&vault, &classifier, &b.clip_key, &fresh.revision, None).unwrap();
            let cleared = services::read_clip(&vault, &second.id).unwrap();
            assert!(serde_json::to_value(cleared).unwrap()["category"].is_null());
            assert_eq!(samples(), ["Rust and cargo"]);
        }
        select_test_vault(&dir, &state, "vault-a");
        let edited = std::fs::read_to_string(&first.path).unwrap()
            .replace("Engineering", "External");
        std::fs::write(&first.path, edited).unwrap();
        let vault = state.vault.lock().unwrap();
        let doc = services::open_clip(&vault, &classifier, &first.id, false).unwrap();
        assert_eq!(serde_json::to_value(doc).unwrap()["category"], "External");
        assert!(samples().is_empty());
        assert_eq!(count_activity(), 1);
        db.execute_batch(
            "CREATE TRIGGER reject_training BEFORE INSERT ON classifier_training_records
             BEGIN SELECT RAISE(ABORT, 'test write failure'); END;"
        ).unwrap();
        let key = vault.classifier_scope().unwrap() + &first.id;
        let doc = services::read_clip(&vault, &first.id).unwrap();
        let outcome = services::change_clip_label(&vault, &classifier, &key, &doc.revision, Some(category.id)).unwrap();
        assert!(matches!(outcome.edit.evidence_sync, services::EvidenceSync::Pending { .. }));
        assert!(outcome.label.is_none());
        let committed = services::read_clip(&vault, &first.id).unwrap();
        assert_eq!(committed.revision, outcome.edit.revision);
        assert_eq!(serde_json::to_value(committed).unwrap()["category"], "Engineering");
        assert!(samples().is_empty());
    }

    fn rss_request(state: &AppState) -> RssSaveRequest {
        let sub = state.subscriptions.lock().unwrap().add(&AddSubscriptionInput {
            feed_url: "https://example.test/offline-rss".into(),
            title: Some("Offline fixture".into()), topic: None, poll_interval_minutes: None,
        }).unwrap();
        let parsed = clipperfeed_core::feed::parse_feed(br#"<rss version="2.0"><channel><title>Test</title>
            <link>https://example.test/</link><description>Test feed</description><item>
            <guid>entry</guid><title>Rust and cargo for builds</title><link>https://example.test/rss-entry</link>
            <description>PRIVATE_BODY_SENTINEL</description></item></channel></rss>"#).unwrap();
        let feeds = state.feeds.lock().unwrap();
        feeds.upsert_entries(&sub.id, &parsed.entries).unwrap();
        let entry = feeds.list_entries(&sub.id, false).unwrap().remove(0);
        RssSaveRequest { subscription_id: sub.id, entry_id: entry.id, intent: RssSaveIntent::Save }
    }

    fn local_rss_save(state: &AppState, request: RssSaveRequest) -> ClipResult<services::RssSavedClip> {
        let vault = state.vault.lock().unwrap();
        let request = rss_save_input(serde_json::to_value(request).unwrap())?;
        save_cached_feed_clip(state, &vault, request)
    }

    fn read_suggestion(state: &AppState, id: &str) -> Option<StampedSuggestion> {
        let selection = saved_selection(state, id);
        // On a busy PC the answer can take longer than one short wait.
        let cutoff = std::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            match tauri::async_runtime::block_on(state.inference.get(&selection)) {
                Err(error) if serde_json::to_value(&error).unwrap()["code"] == "timeout" && std::time::Instant::now() < cutoff => {}
                result => return result.unwrap(),
            }
        }
    }

    #[test]
    fn classifier_s1_s2_s3_rss_receipt_replays_copies_and_resumes_after_publication() {
        let (dir, state) = temp_state();
        select_test_vault(&dir, &state, "vault");
        let request = rss_request(&state);
        let (first, replay) = std::thread::scope(|thread| {
            let a = thread.spawn(|| local_rss_save(&state, request.clone()).unwrap());
            let b = thread.spawn(|| local_rss_save(&state, request.clone()).unwrap());
            (a.join().unwrap(), b.join().unwrap())
        });
        assert_eq!(first, replay);
        assert!(read_suggestion(&state, &first.clip_id).is_some());
        assert_eq!(state.inference.pending.lock().unwrap().len(), 1, "only completion winner enqueues");
        let mut copy = request.clone();
        copy.intent = RssSaveIntent::Copy { token: uuid::Uuid::new_v4().to_string() };
        let db_path = dir.path().join("clipperfeed.db");
        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.execute_batch("CREATE TRIGGER reject_completion BEFORE UPDATE ON bridge_operations
            WHEN NEW.op_kind = 'rss.clip.save' BEGIN SELECT RAISE(ABORT,'stop before receipt completion'); END;").unwrap();
        assert!(local_rss_save(&state, copy.clone()).is_err());
        let files = || state.vault.lock().unwrap().scan().unwrap().items;
        let published = files();
        assert_eq!(published.len(), 2);
        let second = published.iter().find(|item| item.id != first.clip_id).unwrap();
        let bytes = std::fs::read(&second.path).unwrap();
        assert_eq!(state.inference.pending.lock().unwrap().len(), 1);
        db.execute_batch("DROP TRIGGER reject_completion").unwrap();
        let broken = second.path.with_file_name("broken.md");
        std::fs::write(&broken, "---\nid: [\n---\n").unwrap();
        assert!(local_rss_save(&state, copy.clone()).is_err(), "uncertain lookup cannot resume");
        std::fs::remove_file(broken).unwrap();
        let mut mismatched = copy.clone();
        mismatched.entry_id = uuid::Uuid::new_v4().to_string();
        assert!(local_rss_save(&state, mismatched).is_err());
        let resumed = local_rss_save(&state, copy.clone()).unwrap();
        assert_eq!(resumed.clip_id, second.id, "resume must reuse the published ID");
        assert_eq!(std::fs::read(&second.path).unwrap(), bytes, "resume must avoid rewriting the published bytes");
        assert_eq!(local_rss_save(&state, copy.clone()).unwrap(), resumed);
        assert_eq!(files().len(), 2);
        assert!(read_suggestion(&state, &resumed.clip_id).is_some());
        assert_eq!(state.inference.pending.lock().unwrap().len(), 2);
        assert_eq!(db.query_row("SELECT count(*) FROM bridge_operations WHERE op_kind = 'rss.clip.save' AND result_json IS NOT NULL",
            [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        state.feeds.lock().unwrap().clear_entries(&request.subscription_id).unwrap();
        let reopened = build_state(db_path, Some(dir.path().join("config.json"))).unwrap();
        assert_eq!(local_rss_save(&reopened, request).unwrap(), first, "receipt replay survives cache eviction and reopen");
        assert!(reopened.inference.pending.lock().unwrap().is_empty());
        select_test_vault(&dir, &reopened, "another-vault");
        assert!(local_rss_save(&reopened, copy).is_err());
        assert!(reopened.vault.lock().unwrap().scan().unwrap().items.is_empty());
    }

    fn managed_samples(state: &AppState, root: &Path, count: usize) -> Vec<std::path::PathBuf> {
        let category = state.classifier.lock().unwrap().create_category("Engineering").unwrap();
        let scope = state.vault.lock().unwrap().classifier_scope().unwrap();
        let classifier = state.classifier.lock().unwrap();
        (0..count).map(|i| {
            let id = format!("rust-sample-{i}");
            let path = root.join("clips").join(format!("{id}.md"));
            std::fs::write(&path, format!(
                "---\nid: {id}\ntitle: How the compiler uses Rust and Cargo\ncategory: Engineering\n---\nBODY_SENTINEL\n",
            )).unwrap();
            classifier.set_clip_label(&(scope.clone() + &id), category.id, "How the compiler uses Rust and Cargo").unwrap();
            path
        }).collect()
    }

    fn manual_request(state: &AppState, selection: &ClassifierClipSelection) -> ClipResult<StampedSuggestion> {
        let vault = state.vault.lock().unwrap();
        classify_request(&vault, &state.inference, Some(serde_json::json!({
            "version": 2, "input": { "selection": selection },
        })))
    }

    #[test]
    fn classifier_v1_v2_v4_prepares_verified_sources_on_each_inference_trigger() {
        for route in ["rss", "bridge", "manual", "reopen"] {
            let (dir, state) = temp_state();
            select_test_vault(&dir, &state, "vault");
            let labels = managed_samples(&state, &dir.path().join("vault"), 3);
            let query_title = "Rust and cargo for builds";
            let query = state.vault.lock().unwrap().write_clip(&clipperfeed_core::vault::WriteClipInput {
                title: query_title.into(), ..Default::default()
            }).unwrap();
            let selection = saved_selection(&state, &query.id);
            assert!(!manual_request(&state, &selection).unwrap().suggestion.abstain);
            if route == "reopen" {
                for path in &labels {
                    let fresh = std::fs::read_to_string(path).unwrap()
                        .replace("How the compiler uses Rust and Cargo", "Reading about plants and flowers");
                    std::fs::write(path, fresh).unwrap();
                }
                let reopened = build_state(dir.path().join("clipperfeed.db"), Some(dir.path().join("config.json"))).unwrap();
                assert!(manual_request(&reopened, &selection).unwrap().suggestion.abstain);
                continue;
            }
            if route == "manual" {
                let fresh = std::fs::read_to_string(&labels[0]).unwrap().replace("Engineering", "Unconfirmed");
                std::fs::write(&labels[0], fresh).unwrap();
                let mut stale = selection.clone();
                stale.revision.modified_ms += 1;
                assert_eq!(serde_json::to_value(manual_request(&state, &stale).unwrap_err()).unwrap()["code"], "revision_conflict");
                let mut foreign = selection.clone();
                foreign.clip_key = "5:other:whatever".into();
                assert_eq!(serde_json::to_value(manual_request(&state, &foreign).unwrap_err()).unwrap()["code"], "clip_unavailable");
                let mut missing = selection.clone();
                missing.clip_key.push_str("-missing");
                assert!(manual_request(&state, &missing).is_err());
                assert!(manual_request(&state, &selection).unwrap().suggestion.abstain);
            } else {
                std::fs::remove_file(&labels[0]).unwrap();
                let id = if route == "rss" {
                    local_rss_save(&state, rss_request(&state)).unwrap().clip_id
                } else {
                    let saved = hub_pipe::dispatch_local(&state, "clip.save", serde_json::json!({
                        "requestId":"reconcile-bridge","mode":"article","title":query_title,
                        "url":"https://example.test/query","capturedAt":"2026-12-17T00:00:00Z","markdown":"body",
                    })).unwrap();
                    saved["payload"]["itemId"].as_str().unwrap().to_owned()
                };
                let mut result = state.inference.pending.lock().unwrap().back().unwrap().1.clone();
                let worker = tauri::async_runtime::block_on(async {
                    result.wait_for(Option::is_some).await.unwrap().as_ref().unwrap().as_ref().unwrap().clone()
                });
                assert!(worker.selection.clip_key.ends_with(&id));
                assert!(worker.suggestion.abstain, "{route} worker scored a missing label");
            }
            let db = rusqlite::Connection::open(dir.path().join("clipperfeed.db")).unwrap();
            assert_eq!(db.query_row("SELECT count(*) FROM clip_labels", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        }
    }

    #[test]
    fn classifier_b1_b2_rejects_positional_arrays_at_the_v2_boundary() {
        // Envelope as a positional array: [2, {...}] must not deserialize
        // into ClassifierEnvelope.
        assert!(classifier_input::<EmptyInput>(Some(serde_json::json!([2, {}]))).is_err());
        // Empty input as an array: [] must not deserialize into EmptyInput.
        assert!(classifier_input::<EmptyInput>(Some(serde_json::json!({"version": 2, "input": []}))).is_err());
        // Selection as a positional array: ["<key>", {...}] must not
        // deserialize into ClassifierClipSelection.
        let revision = serde_json::json!({"size_bytes": 1, "modified_ms": 2, "content_hash": "a".repeat(64)});
        assert!(classifier_input::<SelectionInput>(Some(serde_json::json!({
            "version": 2, "input": {"selection": ["scope:clip", revision]},
        }))).is_err());
        // Revision as a positional array: [10, 20, "<digest>"] must not
        // deserialize into VaultRevision.
        assert!(classifier_input::<SelectionInput>(Some(serde_json::json!({
            "version": 2, "input": {"selection": {"clipKey": "scope:clip",
                "revision": [10, 20, "a".repeat(64)]}},
        }))).is_err());
        // The object form still works.
        assert!(classifier_input::<SelectionInput>(Some(serde_json::json!({
            "version": 2, "input": {"selection": {"clipKey": "scope:clip", "revision": revision}},
        }))).is_ok());
    }

    #[test]
    fn classifier_c1_reset_invalidates_completed_cache_with_same_clip_revision() {
        let (dir, state) = temp_state();
        select_test_vault(&dir, &state, "vault");
        managed_samples(&state, &dir.path().join("vault"), 3);
        let saved = local_rss_save(&state, rss_request(&state)).unwrap();
        let selection = saved_selection(&state, &saved.clip_id);
        let before = read_suggestion(&state, &saved.clip_id).unwrap();
        assert!(!before.suggestion.abstain);
        let category = state.classifier.lock().unwrap().list_categories().unwrap();
        state.classifier.lock().unwrap().reset_evidence().unwrap();
        assert_eq!(saved_selection(&state, &saved.clip_id), selection);
        assert!(read_suggestion(&state, &saved.clip_id).is_none());
        assert_eq!(state.inference.pending.lock().unwrap().len(), 1);
        assert_eq!(state.classifier.lock().unwrap().list_categories().unwrap(), category);
        let after = manual_request(&state, &selection).unwrap();
        assert!(after.suggestion.abstain);
        assert_ne!(before.evidence_revision, after.evidence_revision);
    }

    #[test]
    fn classifier_b2_and_b4_guard_utf8_bytes_and_bound_the_passive_wait() {
        let revision = serde_json::json!({"size_bytes": 1, "modified_ms": 2, "content_hash": "a".repeat(64)});
        for (key, valid) in [
            ("ع".repeat(768), true), (format!("{}x", "ع".repeat(768)), false),
            ("a".repeat(1536), true), ("a".repeat(1537), false), ("a\0b".into(), false),
        ] {
            let input: SelectionInput = classifier_input(Some(serde_json::json!({
                "version": 2, "input": {"selection": {"clipKey":key,"revision":revision}},
            }))).unwrap();
            assert_eq!(input.selection.validate().is_ok(), valid);
        }
        assert!(classifier_input::<SetTopicInput>(Some(serde_json::json!({
            "version":2,"input":{"subscriptionId":"bad","categoryId":"bad","expectedAssignmentId":null,"text":"article"}
        }))).is_err());
        let (dir, state) = temp_state();
        select_test_vault(&dir, &state, "vault");
        let saved = state.vault.lock().unwrap().write_clip(&clipperfeed_core::vault::WriteClipInput {
            title: "Rust and cargo for builds".into(), ..Default::default()
        }).unwrap();
        let selection = saved_selection(&state, &saved.id);
        let (_sender, receiver) = tokio::sync::watch::channel(None);
        state.inference.pending.lock().unwrap().push_back((selection.clip_key.clone(), receiver));
        let result = tauri::async_runtime::block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(2), state.inference.get(&selection)).await
        }).expect("passive wait exceeded independent hard deadline").unwrap_err();
        assert_eq!(serde_json::to_value(result).unwrap()["code"], "timeout");
    }

    #[test]
    fn classifier_v2_suppresses_ambiguous_unreadable_and_inactive_evidence() {
        let (dir, state) = temp_state();
        select_test_vault(&dir, &state, "vault");
        let root = dir.path().join("vault");
        let labels = managed_samples(&state, &root, 3);
        let query = state.vault.lock().unwrap().write_clip(&clipperfeed_core::vault::WriteClipInput {
            title: "Rust and cargo for builds".into(), ..Default::default()
        }).unwrap();
        let selection = saved_selection(&state, &query.id);
        assert!(!manual_request(&state, &selection).unwrap().suggestion.abstain);
        let duplicate = labels[0].with_file_name("duplicate.md");
        std::fs::copy(&labels[0], &duplicate).unwrap();
        assert!(manual_request(&state, &selection).unwrap().suggestion.abstain, "ambiguous evidence must not vote");
        std::fs::remove_file(duplicate).unwrap();
        let valid = std::fs::read(&labels[0]).unwrap();
        std::fs::write(&labels[0], [0xff, 0xff]).unwrap();
        assert!(manual_request(&state, &selection).unwrap().suggestion.abstain, "unreadable evidence must not vote");
        let db = rusqlite::Connection::open(dir.path().join("clipperfeed.db")).unwrap();
        assert_eq!(db.query_row("SELECT count(*) FROM clip_labels", [], |r| r.get::<_, i64>(0)).unwrap(), 3);
        std::fs::write(&labels[0], valid).unwrap();
        assert!(!manual_request(&state, &selection).unwrap().suggestion.abstain, "temporary uncertainty retains the confirmation");

        select_test_vault(&dir, &state, "other");
        for path in &labels {
            let other = dir.path().join("other").join(path.strip_prefix(&root).unwrap());
            std::fs::copy(path, other).unwrap();
        }
        let foreign_query = state.vault.lock().unwrap().write_clip(&clipperfeed_core::vault::WriteClipInput {
            title: "Rust and cargo for builds".into(), ..Default::default()
        }).unwrap();
        assert!(manual_request(&state, &saved_selection(&state, &foreign_query.id)).unwrap().suggestion.abstain,
            "inactive vault evidence must not vote even when paths and IDs match");
    }

    #[test]
    fn classifier_v3_edit_and_remove_report_publication_under_evidence_fault() {
        for action in ["property", "remove", "confirm"] {
            let (dir, state) = temp_state();
            select_test_vault(&dir, &state, "vault");
            let vault = state.vault.lock().unwrap();
            let classifier = state.classifier.lock().unwrap();
            let category = classifier.create_category("Engineering").unwrap();
            let saved = vault.write_clip(&clipperfeed_core::vault::WriteClipInput {
                title: "Rust and cargo for builds".into(), ..Default::default()
            }).unwrap();
            let finish = if action == "confirm" { "" } else { "category: 'Engineering' # separate comment\n" };
            let original = format!("---\nid: {}\n# persistent comment\ntitle: 'Original title'\n{finish}---\nOpaque body", saved.id);
            std::fs::write(&saved.path, original.as_bytes()).unwrap();
            let clip = services::read_clip(&vault, &saved.id).unwrap();
            let key = vault.classifier_scope().unwrap() + &saved.id;
            if action != "confirm" {
                classifier.set_clip_label(&key, category.id, "Original title").unwrap();
            }
            let db = rusqlite::Connection::open(dir.path().join("clipperfeed.db")).unwrap();
            db.execute_batch(
                "CREATE TRIGGER reject_insert BEFORE INSERT ON classifier_training_records
                  BEGIN SELECT RAISE(ABORT,'post publication'); END;
                 CREATE TRIGGER reject_delete BEFORE DELETE ON classifier_training_records
                  BEGIN SELECT RAISE(ABORT,'post publication'); END;",
            ).unwrap();
            let request = |revision: VaultRevision| serde_json::from_value(serde_json::json!({
                "id": saved.id, "classifier_key": key, "expected_revision": revision,
                "expected_relative_path": saved.relative_path, "body": "Opaque body",
                "properties": {"title":"Updated title"}
            })).unwrap();
            let mut stale = clip.revision.clone();
            stale.modified_ms += 1;
            assert!(services::edit_clip(&vault, request(stale), Some(&classifier)).is_err());
            assert_eq!(std::fs::read(&saved.path).unwrap(), original.as_bytes(), "pre-publication conflict leaves original bytes");
            let outcome = match action {
                "property" => services::edit_clip(&vault, request(clip.revision), Some(&classifier)).unwrap(),
                "remove" => services::change_clip_label(&vault, &classifier, &key, &clip.revision, None).unwrap().edit,
                _ => services::change_clip_label(&vault, &classifier, &key, &clip.revision, Some(category.id)).unwrap().edit,
            };
            assert!(matches!(outcome.evidence_sync, services::EvidenceSync::Pending { .. }), "{action}");
            let updated = services::open_clip(&vault, &classifier, &saved.id, false).unwrap();
            assert_eq!(updated.revision, outcome.revision);
            let committed = std::fs::read_to_string(&saved.path).unwrap();
            let expected = match action {
                "property" => original.replace("'Original title'", "\"Updated title\""),
                "remove" => original.replace("'Engineering'", "null"),
                _ => original.replacen("---\n", "---\ncategory: \"Engineering\"\n", 1),
            };
            assert_eq!(committed, expected, "{action} changed bytes outside the requested property");
            db.execute_batch("DROP TRIGGER reject_insert; DROP TRIGGER reject_delete;").unwrap();
            let current = services::open_clip(&vault, &classifier, &saved.id, false).unwrap();
            if action == "confirm" {
                assert!(classifier.get_clip_label(&key).unwrap().is_none(), "passive reconciliation cannot confirm failed edits");
                let retry = services::change_clip_label(&vault, &classifier, &key, &current.revision, Some(category.id)).unwrap();
                assert!(retry.label.is_some());
            } else if action == "remove" {
                assert!(classifier.get_clip_label(&key).unwrap().is_none());
            }
        }
    }

    #[test]
    fn classifier_c2_each_evidence_family_invalidates_the_old_saved_result() {
        for mutation in ["confirm", "edit", "remove", "assign", "replace", "remove-feed",
            "unsubscribe", "delete-category", "reconcile", "reset"] {
            let (dir, state) = temp_state();
            select_test_vault(&dir, &state, "vault");
            let paths = managed_samples(&state, &dir.path().join("vault"), 3);
            let request = rss_request(&state);
            let feed = uuid::Uuid::parse_str(&request.subscription_id).unwrap();
            let (a, b, assignment) = {
                let classifier = state.classifier.lock().unwrap();
                let a = classifier.list_categories().unwrap().remove(0).id;
                let b = classifier.create_category("Other").unwrap().id;
                let assignment = (mutation != "assign")
                    .then(|| classifier.set_feed_topic(feed, a, None).unwrap().id);
                (a, b, assignment)
            };
            let saved = local_rss_save(&state, request).unwrap();
            let prior = read_suggestion(&state, &saved.clip_id).unwrap();
            assert!(!prior.suggestion.abstain);
            let verified = saved_selection(&state, "rust-sample-0");
            {
                let vault = state.vault.lock().unwrap();
                let classifier = state.classifier.lock().unwrap();
                match mutation {
                    "confirm" => {
                        services::change_clip_label(&vault, &classifier, &prior.selection.clip_key,
                            &prior.selection.revision, Some(a)).unwrap().label.unwrap();
                    }
                    "edit" => {
                        let clip = services::read_clip(&vault, "rust-sample-0").unwrap();
                        let edit = serde_json::from_value(serde_json::json!({
                            "id":"rust-sample-0","expected_relative_path":clip.card.relative_path,
                            "expected_revision":clip.revision,"body":"BODY_SENTINEL\n",
                            "properties":{"title":"New words in the compiler"}
                        })).unwrap();
                        assert!(matches!(services::edit_clip(&vault, edit, Some(&classifier)).unwrap().evidence_sync,
                            services::EvidenceSync::Synced));
                    }
                    "remove" => {
                        services::change_clip_label(&vault, &classifier, &verified.clip_key, &verified.revision, None).unwrap();
                    }
                    "assign" => { classifier.set_feed_topic(feed, a, None).unwrap(); }
                    "replace" => { classifier.set_feed_topic(feed, b, assignment).unwrap(); }
                    "remove-feed" => classifier.remove_feed_topic(feed, assignment.unwrap()).unwrap(),
                    "unsubscribe" => state.subscriptions.lock().unwrap().remove(&feed.to_string()).unwrap(),
                    "delete-category" => classifier.delete_category(a).unwrap(),
                    "reconcile" => {
                        std::fs::remove_file(&paths[0]).unwrap();
                        services::read_clips(&vault, None, None, Some(&classifier)).unwrap();
                    }
                    "reset" => classifier.reset_evidence().unwrap(),
                    _ => unreachable!(),
                }
                assert!(classifier.evidence_revision().unwrap() > prior.evidence_revision.parse::<i64>().unwrap(), "{mutation} did not advance generation");
            }
            assert!(read_suggestion(&state, &saved.clip_id).is_none(), "{mutation} let old evidence through");
            assert_eq!(state.inference.pending.lock().unwrap().len(), 1);
        }
    }

    #[test]
    fn undoing_an_accepted_category_recomputes_the_suggestion() {
        use library::documents::hub::answer;
        let (dir, state) = temp_state();
        select_test_vault(&dir, &state, "vault");
        managed_samples(&state, &dir.path().join("vault"), 3);
        let request = rss_request(&state);
        let saved = answer(&state, "article_clip", &serde_json::json!({"vaultId":"test","id":request.entry_id})).unwrap();
        wait_newest_suggestion(&state);
        let waiting = || answer(&state, "clips_page", &serde_json::json!({"query":{"flag":"to_file"}})).unwrap();
        let category = waiting()["items"][0]["suggestedCategoryId"].clone();
        assert!(category.is_string());
        let change = |cat| answer(&state, "clips_set_category", &serde_json::json!({"ids":[saved["clipId"]],"categoryId":cat})).unwrap();
        change(category.clone());
        assert_eq!(waiting()["total"], 0);
        change(serde_json::Value::Null);
        assert_eq!(waiting()["items"][0]["suggestedCategoryId"], category);
    }

    #[test]
    fn classifier_e6_free_form_and_body_edits_do_not_train_the_unchanged_query() {
        let (dir, state) = temp_state();
        select_test_vault(&dir, &state, "vault");
        managed_samples(&state, &dir.path().join("vault"), 3);
        let query = local_rss_save(&state, rss_request(&state)).unwrap();
        assert!(read_suggestion(&state, &query.clip_id).is_some());
        let selection = saved_selection(&state, "rust-sample-0");
        let query = saved_selection(&state, &query.clip_id);
        let regular_edit = |category: serde_json::Value, body: &str| {
            let vault = state.vault.lock().unwrap();
            let classifier = state.classifier.lock().unwrap();
            let clip = services::read_clip(&vault, "rust-sample-0").unwrap();
            let request = serde_json::from_value(serde_json::json!({
                "id": "rust-sample-0", "expected_relative_path": clip.card.relative_path,
                "expected_revision": clip.revision, "body": body, "properties": category,
            })).unwrap();
            services::edit_clip(&vault, request, Some(&classifier)).unwrap();
        };
        regular_edit(serde_json::json!({"category":{"operation":"set","value":"Free form"}}), "Only the body changed here");
        assert!(manual_request(&state, &query).unwrap().suggestion.abstain);
        regular_edit(serde_json::json!({}), "Rust and Cargo in the body");
        assert!(manual_request(&state, &query).unwrap().suggestion.abstain);
        let change = |category_id| {
            let vault = state.vault.lock().unwrap();
            let classifier = state.classifier.lock().unwrap();
            let fresh = services::read_clip(&vault, "rust-sample-0").unwrap();
            services::change_clip_label(&vault, &classifier, &selection.clip_key, &fresh.revision, category_id).unwrap()
        };
        let engineering = state.classifier.lock().unwrap().list_categories().unwrap()[0].id;
        let confirmed = change(Some(engineering)).label.unwrap();
        assert_eq!(confirmed.category_id, engineering);
        assert_eq!(manual_request(&state, &query).unwrap().suggestion.category.unwrap().category_id, engineering.to_string());
        let other = state.classifier.lock().unwrap().create_category("Other").unwrap().id;
        assert_eq!(change(Some(other)).label.unwrap().category_id, other);
        assert!(manual_request(&state, &query).unwrap().suggestion.abstain);
        change(None);
        assert!(manual_request(&state, &query).unwrap().suggestion.abstain);
    }

    #[test]
    fn classifier_e3_feed_lookup_errors_keep_the_typed_storage_class() {
        let (dir, state) = temp_state();
        let feed = uuid::Uuid::parse_str(&rss_request(&state).subscription_id).unwrap();
        let classifier = state.classifier.lock().unwrap();
        let category = classifier.create_category("Engineering").unwrap();
        let assignment = classifier.set_feed_topic(feed, category.id, None).unwrap();
        let db = rusqlite::Connection::open(dir.path().join("clipperfeed.db")).unwrap();
        db.execute_batch("ALTER TABLE feed_topics RENAME COLUMN created_at TO broken").unwrap();
        let error = classifier_error(classifier.set_feed_topic(feed, category.id, Some(assignment.id)).unwrap_err());
        assert_eq!(serde_json::to_value(error).unwrap()["code"], "storage_failure");
    }

    #[test]
    fn classifier_wire_samples() {
        use serde_json::{json, to_value, Value};
        let (dir, state) = temp_state();
        select_test_vault(&dir, &state, "vault");
        managed_samples(&state, &dir.path().join("vault"), 3);
        let request = rss_request(&state);
        let saved = local_rss_save(&state, request.clone()).unwrap();
        let selection = saved_selection(&state, &saved.clip_id);
        assert!(read_suggestion(&state, &saved.clip_id).is_some());
        let suggested = manual_request(&state, &selection).unwrap();
        assert!(!suggested.suggestion.abstain);
        let classifier = state.classifier.lock().unwrap();
        let categories = classifier.list_categories().unwrap();
        let category = &categories[0];
        let subscription_id = uuid::Uuid::parse_str(&request.subscription_id).unwrap();
        let assignment = classifier.set_feed_topic(subscription_id, category.id, None).unwrap();
        let topics = classifier.list_feed_topics().unwrap();
        let label = classifier.get_clip_label(&(state.vault.lock().unwrap().classifier_scope().unwrap() + "rust-sample-0")).unwrap().unwrap();
        let synchronized = || ClipEditOutcome { revision: selection.revision.clone(), evidence_sync: services::EvidenceSync::Synced };
        let confirmed = ConfirmedClipEditView {
            edit: synchronized(),
            label: Some(label_view(&clipperfeed_core::ClassifierConfirmedLabel { clip_path: saved.relative_path.clone(), ..label })),
        };
        let pending = ConfirmedClipEditView {
            edit: ClipEditOutcome { revision: selection.revision.clone(), evidence_sync: services::EvidenceSync::Pending { warning: storage_error() } },
            label: None,
        };
        let error = classify_request(&state.vault.lock().unwrap(), &state.inference, Some(json!({
            "version": 1, "input": {"selection":selection}
        }))).unwrap_err();
        let mut examples: Vec<(String, Value)> = vec![
            ("rssSave".into(), to_value(request).unwrap()),
            ("rssSaved".into(), to_value(saved).unwrap()),
            ("editOutcome".into(), to_value(synchronized()).unwrap()),
            ("confirmedEdit".into(), to_value(pending).unwrap()),
            ("error".into(), to_value(error).unwrap()),
            ("evidenceChanged".into(), to_value(EvidenceRevisionView {
                evidence_revision: classifier.evidence_revision().unwrap().to_string(),
            }).unwrap()),
        ];
        macro_rules! sample {
            ($command:literal, $ty:ty, $input:expr, $result:expr) => {{
                let request = json!({"version": 2, "input": $input});
                assert!(classifier_input::<$ty>(Some(request.clone())).is_ok(), $command);
                let mut bad = request.clone();
                bad["input"]["unknown"] = json!(true);
                assert!(classifier_input::<$ty>(Some(bad)).is_err(), $command);
                examples.push((concat!("classifier_", $command, "_request").into(), request));
                examples.push((concat!("classifier_", $command, "_result").into(), to_value($result).unwrap()));
            }};
        }
        sample!("list_categories", EmptyInput, json!({}), categories.iter().map(category_view).collect::<Vec<_>>());
        sample!("create_category", NameInput, json!({"name":"Engineering"}), category_view(category));
        sample!("rename_category", RenameInput, json!({"id":category.id,"name":"Research"}), category_view(category));
        sample!("delete_category", IdInput, json!({"id":category.id}), ());
        sample!("set_clip_label", SetLabelInput, json!({"selection":selection,"categoryId":category.id}), confirmed);
        sample!("remove_clip_label", SelectionInput, json!({"selection":selection}), synchronized());
        sample!("list_feed_topics", EmptyInput, json!({}), topics.iter().map(feed_topic_view).collect::<Vec<_>>());
        sample!("set_feed_topic", SetTopicInput,
            json!({"subscriptionId":subscription_id,"categoryId":category.id,"expectedAssignmentId":null}), feed_topic_view(&assignment));
        sample!("remove_feed_topic", RemoveTopicInput,
            json!({"subscriptionId":subscription_id,"expectedAssignmentId":assignment.id}), ());
        sample!("classify_clip", SelectionInput, json!({"selection":selection}), suggested);
        sample!("get_suggestion", SelectionInput, json!({"selection":selection}), Option::<StampedSuggestion>::None);
        let settings = || ClassifierSettingsView { activity_retention: classifier.get_activity_retention().unwrap().activity_retention };
        sample!("get_settings", EmptyInput, json!({}), settings());
        sample!("set_activity_retention", RetentionInput, json!({"enabled":true}), settings());
        sample!("clear_activity", EmptyInput, json!({}), classifier.clear_activity().unwrap());
        sample!("reset", EmptyInput, json!({}), classifier.reset_evidence().unwrap());
        drop(classifier);
        let abstention = manual_request(&state, &selection).unwrap();
        assert!(abstention.suggestion.abstain);
        examples.push(("classifier_get_suggestion_result".into(), to_value(abstention).unwrap()));
        // Guarded feed-topic round-trips through the command input boundary:
        // Assign (no expected id), Replace (expected id must match), Remove
        // (expected id must match). A stale expected id is refused, so the
        // sample path cannot silently drift from the command bodies.
        let guard_classifier = state.classifier.lock().unwrap();
        let assign: SetTopicInput = classifier_input(Some(json!({"version": 2, "input": {
            "subscriptionId": subscription_id, "categoryId": category.id, "expectedAssignmentId": null,
        }}))).unwrap();
        let assigned = guard_classifier.set_feed_topic(assign.subscription_id.0, assign.category_id.0, assign.expected_assignment_id.map(|id| id.0)).unwrap();
        assert_eq!(assigned.subscription_id, subscription_id);
        assert_eq!(assigned.category_id, category.id);
        // A stale expected id with a *different* category is refused; the
        // same category is tolerated as an idempotent re-assign.
        let other_category = guard_classifier.create_category("Other").unwrap();
        let stale = classifier_input::<SetTopicInput>(Some(json!({"version": 2, "input": {
            "subscriptionId": subscription_id, "categoryId": other_category.id, "expectedAssignmentId": uuid::Uuid::new_v4(),
        }}))).unwrap();
        assert_eq!(serde_json::to_value(classifier_error(guard_classifier.set_feed_topic(stale.subscription_id.0, stale.category_id.0, stale.expected_assignment_id.map(|id| id.0)).unwrap_err())).unwrap()["code"], "stale_assignment");
        let replace: SetTopicInput = classifier_input(Some(json!({"version": 2, "input": {
            "subscriptionId": subscription_id, "categoryId": category.id, "expectedAssignmentId": assigned.id,
        }}))).unwrap();
        assert!(guard_classifier.set_feed_topic(replace.subscription_id.0, replace.category_id.0, replace.expected_assignment_id.map(|id| id.0)).is_ok());
        let remove: RemoveTopicInput = classifier_input(Some(json!({"version": 2, "input": {
            "subscriptionId": subscription_id, "expectedAssignmentId": assigned.id,
        }}))).unwrap();
        guard_classifier.remove_feed_topic(remove.subscription_id.0, remove.expected_assignment_id.0).unwrap();
        assert!(guard_classifier.list_feed_topics().unwrap().is_empty());
        drop(guard_classifier);
        if let Some(path) = std::env::var_os("CLIPPERFEED_CLASSIFIER_WIRE_SAMPLES") {
            std::fs::write(path, serde_json::to_vec(&examples).unwrap()).unwrap();
        }
    }

    #[test]
    fn classifier_t1_offline_production_routes() {
        classifier_v1_v2_v4_prepares_verified_sources_on_each_inference_trigger();
        let (dir, state) = temp_state();
        select_test_vault(&dir, &state, "vault");
        let request = rss_request(&state);
        let path = managed_samples(&state, &dir.path().join("vault"), 3).remove(0);
        let clip_id = path.file_stem().unwrap().to_str().unwrap();
        let selection = saved_selection(&state, clip_id);
        let vault = state.vault.lock().unwrap();
        let classifier = state.classifier.lock().unwrap();
        let category = classifier.list_categories().unwrap().remove(0);
        let feed = uuid::Uuid::parse_str(&request.subscription_id).unwrap();
        let assignment = classifier.set_feed_topic(feed, category.id, None).unwrap();
        classifier.remove_feed_topic(feed, assignment.id).unwrap();
        let result = services::change_clip_label(&vault, &classifier, &selection.clip_key, &selection.revision, None).unwrap();
        assert!(matches!(result.edit.evidence_sync, services::EvidenceSync::Synced));
    }

    #[test]
    fn classifier_t1_loopback_control() {
        if std::env::var_os("CLIPPERFEED_NETWORK_CONTROL").is_some() {
            loopback_control::attempt();
        }
    }

    mod loopback_control {
        pub(super) fn attempt() {
            let address = std::net::SocketAddr::from(([127, 0, 0, 1], 9));
            let _ = std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_millis(100));
        }
    }

    #[test]
    fn classifier_clip_selection_rejects_untrusted_fields_and_bad_bounds() {
        let raw = serde_json::json!({
            "clipKey": "7:vault-id:saved-id",
            "revision": { "size_bytes": 10, "modified_ms": 20, "content_hash": "a".repeat(64) },
        });
        serde_json::from_value::<ClassifierClipSelection>(raw.clone()).unwrap().validate().unwrap();
        let mut injected = raw.clone();
        injected["text"] = "untrusted".into();
        assert!(serde_json::from_value::<ClassifierClipSelection>(injected).is_err());
        let mut injected = raw.clone();
        injected["revision"]["extra"] = true.into();
        assert!(serde_json::from_value::<ClassifierClipSelection>(injected).is_err());
        let mut oversized = raw;
        oversized["clipKey"] = "أ".repeat(1000).into();
        assert!(serde_json::from_value::<ClassifierClipSelection>(oversized).unwrap().validate().is_err());
    }

    // F09-07: the classifier DTOs MUST serialize camelCase to match the shared
    // classifier/v1 schemas (Principle III), and the suggestion's inactive
    // branch fields MUST be absent (not null).

    #[test]
    fn classifier_suggestion_serializes_camelcase_suggest_branch() {
        let s = ClassifierSuggestionView {
            clip_path: "clips/x.md".into(),
            abstain: false,
            reason: None,
            category: Some(SuggestedCategoryView {
                category_id: "cat".into(),
                score: 0.8,
                evidence_basis: SuggestionEvidenceBasisView {
                    clip_label_count: 5,
                    feed_topic_count: 1,
                },
            }),
        };
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["clipPath"], "clips/x.md", "clipPath camelCase");
        assert_eq!(v["abstain"], false);
        assert!(v.get("reason").is_none(), "reason absent on suggest branch");
        assert_eq!(v["category"]["categoryId"], "cat");
        assert_eq!(v["category"]["evidenceBasis"]["clipLabelCount"], 5);
        assert_eq!(v["category"]["evidenceBasis"]["feedTopicCount"], 1);
    }

    #[test]
    fn classifier_suggestion_serializes_camelcase_abstain_branch() {
        let s = ClassifierSuggestionView {
            clip_path: "clips/x.md".into(),
            abstain: true,
            reason: Some("insufficient_evidence".into()),
            category: None,
        };
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["clipPath"], "clips/x.md");
        assert_eq!(v["abstain"], true);
        assert_eq!(v["reason"], "insufficient_evidence");
        assert!(v.get("category").is_none(), "category absent on abstain branch");
    }

    #[test]
    fn classifier_settings_and_category_serialize_camelcase() {
        let set = ClassifierSettingsView { activity_retention: true };
        let v = serde_json::to_value(&set).unwrap();
        assert_eq!(v["activityRetention"], true, "activityRetention camelCase");
        let cat = ClassifierCategoryView {
            id: "id".into(),
            name: "Programming".into(),
            created_at: 0,
        };
        let cv = serde_json::to_value(&cat).unwrap();
        assert_eq!(cv["createdAt"], 0, "createdAt camelCase");
    }

    #[test]
    fn subscription_add_list_update_remove_roundtrip() {
        let (_dir, state) = temp_state();
        let subs = state.subscriptions.lock().unwrap();
        let sub = subs
            .add(&AddSubscriptionInput {
                feed_url: "https://example.com/feed.xml".into(),
                title: Some("Example".into()),
                topic: None,
                poll_interval_minutes: None,
            })
            .unwrap();
        assert!(sub.enabled);
        assert_eq!(sub.poll_interval_minutes, 30);

        let listed = subs.list().unwrap();
        assert_eq!(listed.len(), 1);
        let view = subscription_view(&listed[0], &state.feeds.lock().unwrap()).unwrap();
        assert_eq!(view.id, sub.id);
        assert_eq!(view.feed_url, "https://example.com/feed.xml");
        assert_eq!(view.title.as_deref(), Some("Example"));
        // No gate yet → present and null (strategy #10: never absent).
        assert_eq!(view.retry_after, None);

        let paused = subs
            .update(
                &sub.id,
                &UpdateSubscription {
                    enabled: Some(false),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!paused.enabled);

        subs.remove(&sub.id).unwrap();
        assert!(subs.list().unwrap().is_empty());
    }

    #[test]
    fn duplicate_add_returns_existing() {
        let (_dir, state) = temp_state();
        let subs = state.subscriptions.lock().unwrap();
        let a = subs
            .add(&AddSubscriptionInput {
                feed_url: "https://dup.example/feed".into(),
                ..Default::default()
            })
            .unwrap();
        let b = subs
            .add(&AddSubscriptionInput {
                feed_url: "https://dup.example/feed".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(a.id, b.id);
    }

    #[test]
    fn invalid_url_rejected() {
        let (_dir, state) = temp_state();
        let subs = state.subscriptions.lock().unwrap();
        let err = subs
            .add(&AddSubscriptionInput {
                feed_url: "not-a-url".into(),
                ..Default::default()
            })
            .unwrap_err();
        assert!(err.to_string().contains("invalid feed url"));
    }

    #[test]
    fn command_error_serializes_as_string() {
        let err = CommandError::new("boom");
        let json = serde_json::to_string(&err).unwrap();
        assert_eq!(json, "\"boom\"");
    }

    #[test]
    fn core_error_converts_to_command_error() {
        let core_err = clipperfeed_core::Error::InvalidFeedUrl("x".into());
        let cmd = CommandError::from(core_err);
        assert_eq!(cmd.to_string(), "invalid feed url: x");
    }

    // --- M2 round-3 strategy #10: retry_after serialization + clearing ---

    /// Add a subscription and return its id.
    fn add_sub(state: &AppState, url: &str) -> String {
        let subs = state.subscriptions.lock().unwrap();
        subs.add(&AddSubscriptionInput {
            feed_url: url.into(),
            ..Default::default()
        })
        .unwrap()
        .id
    }

    #[test]
    fn retry_after_serializes_null_when_no_gate_is_present() {
        let (_dir, state) = temp_state();
        let id = add_sub(&state, "https://gate.example/null.xml");
        let subs = state.subscriptions.lock().unwrap();
        let feeds = state.feeds.lock().unwrap();
        let sub = subs.list().unwrap().into_iter().find(|s| s.id == id).unwrap();
        let view = subscription_view(&sub, &feeds).unwrap();
        let json = serde_json::to_value(&view).unwrap();
        // The field is PRESENT and null — never absent (strategy: "No gate
        // serializes as null (i.e. the field is present and null — not
        // absent)").
        assert_eq!(json["retry_after"], serde_json::Value::Null);
        assert!(json.as_object().unwrap().contains_key("retry_after"));
    }

    #[test]
    fn persisted_gate_survives_serialization_and_clears_on_304() {
        let (dir, state) = temp_state();
        let id = add_sub(&state, "https://gate.example/persist.xml");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        // A 503 outcome persists a gate at least 3600 s in the future
        // (Retry-After 3600 → absolute next_poll_after).
        state
            .feeds
            .lock()
            .unwrap()
            .save_fetch_state(
                &id,
                &clipperfeed_core::FetchOutcome::Error {
                    message: "503".into(),
                    retry_after_secs: Some(3600),
                },
            )
            .unwrap();
        // The subscription row also carries the error (as the engine writes).
        state
            .subscriptions
            .lock()
            .unwrap()
            .record_error(&id, "HTTP 503")
            .unwrap();

        // Drop both store connections and REOPEN them on the same file: the
        // acceptance is about the persisted gate surviving a reopen, and the
        // reopened mapping must read the same database as the subscription.
        drop(state.feeds);
        drop(state.subscriptions);
        let db_path = dir.path().join("clipperfeed.db");
        let feeds = FeedStore::open(&db_path).unwrap();
        let subs = SubscriptionService::open(&db_path).unwrap();

        // Mapping reads the persisted gate through the same database.
        let sub = subs.list().unwrap().into_iter().find(|s| s.id == id).unwrap();
        let view = subscription_view(&sub, &feeds).unwrap();
        let gate = view.retry_after.expect("persisted gate must be read");
        assert!(gate >= now + 3600, "gate {gate} not within the retry window");
        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["retry_after"].as_i64(), Some(gate));
        assert_eq!(json["error"].as_str(), Some("HTTP 503"));

        // A conditional 304 clears the gate (and the error row).
        feeds
            .save_fetch_state(&id, &clipperfeed_core::FetchOutcome::NotModified)
            .unwrap();
        let sub = subs.list().unwrap().into_iter().find(|s| s.id == id).unwrap();
        let view = subscription_view(&sub, &feeds).unwrap();
        assert_eq!(view.retry_after, None);
        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["retry_after"], serde_json::Value::Null);
    }

    #[test]
    fn subscription_view_propagates_feed_read_errors() {
        // Strategy: "Propagate read errors" — a gate read failure must not
        // be swallowed into a silent null. A FeedStore on a path whose
        // parent is a FILE cannot open, and the mapping of a subscription
        // read through a broken store propagates. Simulate the read-error
        // path by dropping the feed_fetch_state table from under a real
        // store: fetch_state then fails with a database error.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("clipperfeed.db");
        let state = build_state(db.clone(), Some(dir.path().join("config.json"))).unwrap();
        let id = add_sub(&state, "https://gate.example/broken.xml");
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch("DROP TABLE feed_fetch_state;").unwrap();
        }
        let subs = state.subscriptions.lock().unwrap();
        let feeds = state.feeds.lock().unwrap();
        let sub = subs.list().unwrap().into_iter().find(|s| s.id == id).unwrap();
        let err = subscription_view(&sub, &feeds).unwrap_err();
        assert!(err.to_string().contains("database error"), "{err}");
    }

    #[test]
    fn read_later_persists_updates_and_preserves_a_corrupt_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("read-later.json");
        assert!(read_bookmarks(&path).unwrap().is_empty());
        update_bookmark(&path, "one".into(), true).unwrap();
        update_bookmark(&path, "two".into(), true).unwrap();
        update_bookmark(&path, "one".into(), false).unwrap();
        assert_eq!(
            read_bookmarks(&path).unwrap(),
            BTreeSet::from(["two".into()])
        );
        std::fs::write(&path, "broken JSON").unwrap();
        assert!(update_bookmark(&path, "three".into(), true).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "broken JSON");
    }

    #[test]
    fn favorites_use_durable_independent_feed_and_article_ids() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("favorites.json");
        let empty: Favorites = read_json(&path).unwrap();
        assert!(empty.feeds.is_empty() && empty.articles.is_empty());
        let bookmarks = dir.path().join("read-later.json");
        update_bookmark(&bookmarks, "entry-2".into(), true).unwrap();
        update_favorite(&path, FavoriteKind::Feed, "feed-1".into(), true).unwrap();
        update_favorite(&path, FavoriteKind::Article, "feed-1".into(), true).unwrap();
        update_favorite(&path, FavoriteKind::Article, "entry-2".into(), true).unwrap();
        update_favorite(&path, FavoriteKind::Article, "entry-2".into(), true).unwrap();
        let favorites = update_favorite(&path, FavoriteKind::Article, "feed-1".into(), false).unwrap();
        assert!(favorites.feeds.contains("feed-1"));
        assert!(!favorites.articles.contains("feed-1"));
        let reloaded: Favorites = read_json(&path).unwrap();
        let entries = [("entry-1", "feed-1"), ("entry-2", "feed-1"), ("entry-3", "feed-2")];
        let joined: Vec<_> = entries.into_iter().filter(|(entry, feed)|
            reloaded.feeds.contains(*feed) || reloaded.articles.contains(*entry)
        ).map(|(entry, _)| entry).collect();
        assert_eq!(joined, ["entry-1", "entry-2"]);
        update_favorite(&path, FavoriteKind::Feed, "feed-1".into(), false).unwrap();
        update_favorite(&path, FavoriteKind::Article, "entry-2".into(), false).unwrap();
        assert!(read_bookmarks(&bookmarks).unwrap().contains("entry-2"));
        std::fs::write(&path, "broken JSON").unwrap();
        assert!(update_favorite(&path, FavoriteKind::Article, "entry-3".into(), true).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "broken JSON");
    }
}
