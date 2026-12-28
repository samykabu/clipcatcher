//! Plugin runtime wiring (F11, T040 keystone).
//!
//! `PluginRuntime` owns the instance store, the per-plugin sandbox registry and
//! the shared event bus, and makes the platform end-to-end functional at the
//! lifecycle level:
//!
//! - `enable` resolves the managed entry point, compiles the wasm, invokes
//!   `init`, and subscribes the plugin's `on_*` handlers for each granted
//!   `events.*` capability. Any load/init failure marks the instance failed
//!   (`mark_failed`: disabled + `last_error`) without panicking (FR-002).
//! - `disable` / `uninstall` unsubscribe from the bus and drop the sandbox in
//!   addition to the store's existing effects (FR-003).
//! - `reload_enabled` reconciles enabled instances at startup, isolating
//!   per-plugin failures (FR-004 / RS-5 FR-010 / SC-008).
//!
//! Every call hands its text over in the plugin's own memory (`call_export`):
//! `init` gets the host API version, a handler gets the event as JSON, a
//! command gets its payload.
//!
//! - `host_read_item` reads through the reader the hub gives (`set_clip_reader`),
//!   and during a job only that job's clips;
//! - `host_propose_write` writes the plugin's own data and never the vault;
//! - `host_log` throws the text away: the hub can't tell whether a plugin put
//!   article text in it.
//!
//! Constitution Principle IV: this module lives in `plugin-host`;
//! `clipperfeed-core` stays plugin-agnostic and the Tauri hub only wires it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use crate::broker::Broker;
use crate::event_bus::PluginBus;
use crate::jobs::{
    JobGrant, JobHost, JobLink, Jobs, CAP_FOLDER_ACTION, CAP_JOB_DOCUMENT, CAP_JOB_READ,
};
use crate::manifest::{validate_manifest_full, PluginManifest, HOST_API_VERSION};
use crate::sandbox::{
    invoke_handler, HostFunctionSet, Sandbox, INVOCATION_TIMEOUT_MS, JOB_STEP_TIMEOUT_MS,
};
use crate::state::StateStore;
use crate::store::{PluginInstance, PluginState, PluginStore, StoreError};
use crate::types::{HostError, PluginEvent, PluginEventType};

/// The hub's way to read a clip: its id, and whether the text is wanted. The
/// answer is the clip as JSON. The runtime checks the permissions first.
pub type ClipReader = Arc<dyn Fn(&str, bool) -> Result<String, HostError> + Send + Sync>;

/// A live, loaded plugin: its compiled sandbox plus the grants it was enabled
/// with (the handler subscriptions were derived from these at enable time).
#[allow(dead_code)] // sandbox/granted are the registry's held state; surfaced
                    // through is_loaded/loaded_count and the enable result.
struct LoadedPlugin {
    sandbox: Arc<Sandbox>,
    granted: Vec<String>,
    gate: Arc<Gate>,
}

/// Whether a loaded plugin may still run under the index in force. Every
/// command and every event asks first. The question costs nothing until an
/// index is put in force, by whichever runtime; then the plugin is looked up
/// in it once. So a revocation that a runtime of a closed session commits
/// still ends the plugin in the runtime of the open one.
struct Gate {
    /// The app's own database: the index and the digests are there.
    registry: PathBuf,
    manifest: PluginManifest,
    /// `catalog::generation` at the last look.
    looked: Mutex<u64>,
    revoked: std::sync::atomic::AtomicBool,
}

impl Gate {
    /// Whether the plugin may run now.
    fn open(&self) -> bool {
        self.revoked() == Some(false)
    }

    /// Whether the index in force revokes the plugin. Nothing when that can't
    /// be read right now: then it does not run, and is not called revoked.
    fn revoked(&self) -> Option<bool> {
        use std::sync::atomic::Ordering::SeqCst;
        // Held while looking, so nobody passes on the old answer meanwhile.
        let mut looked = lock(&self.looked);
        let now = crate::catalog::generation();
        if *looked != now {
            let revoked = clipperfeed_core::storage::open(&self.registry)
                .map_err(anyhow::Error::from)
                .and_then(|db| crate::catalog::revoked_in(&db, &self.manifest));
            match revoked {
                Ok(revoked) => {
                    self.revoked.fetch_or(revoked, SeqCst);
                    *looked = now;
                }
                // Not known this time: the next call looks again.
                Err(_) => return None,
            }
        }
        Some(self.revoked.load(SeqCst))
    }
}

/// Errors from the runtime layer.
#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    #[error("manifest error: {0}")]
    Manifest(#[from] crate::manifest::ManifestError),
    #[error("sandbox error: {0}")]
    Sandbox(#[from] crate::sandbox::SandboxError),
    #[error("plugin '{0}' failed to load: {1}")]
    Load(String, String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("capability drift: {0}")]
    CapabilityDrift(String),
    /// The job is closed, out of time or not this plugin's, or the hub refused
    /// something the plugin asked for during it.
    #[error("{0}")]
    Job(HostError),
    #[error("the plugin stopped with code {0}")]
    StepFailed(i32),
}

/// The plugin runtime: one instance per hub, shared by the plugin commands
/// (`PluginHostState`) and the event emitters (`AppState.plugin_bus`).
pub struct PluginRuntime {
    vault: OnceLock<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    store: Mutex<PluginStore>,
    bus: Arc<PluginBus>,
    /// Live sandboxes keyed by pluginId. A plugin present here is loaded and
    /// subscribed; absence means disabled, failed, or not yet enabled.
    sandboxes: Mutex<HashMap<String, LoadedPlugin>>,
    /// Shared broker for host functions (network requests). Plugins without
    /// the `network.request` grant never reach it.
    broker: Arc<Broker>,
    /// Path to the shared app-data DB, used to open a dedicated connection for
    /// each plugin's `host_get_state` / `host_set_state` closures (the
    /// `HostFunctionSet` closures are `'static` and cannot borrow the store's
    /// connection).
    db_path: PathBuf,
    stopped: Arc<std::sync::atomic::AtomicBool>,
    /// WASI-denial log (RS-8 / F11 T048): the runtime supplies the pluginId at
    /// instantiation time, so a denied unsandboxed-I/O attempt (a WASI import
    /// the sandbox refuses to link) is recorded HERE with the pluginId — the
    /// sandbox layer has no pluginId. Bounded (oldest dropped) like the broker
    /// log so a running hub does not grow it without limit.
    wasi_denials: Mutex<Vec<WasiDenialRecord>>,
    /// The jobs the user started that are still open.
    jobs: Jobs,
    clip_reader: Arc<OnceLock<ClipReader>>,
}

/// A recorded WASI-denial attempt (RS-8 / F11 T048): a plugin tried to import
/// an unsandboxed-I/O function (WASI) the sandbox refuses to link, and the
/// instantiation was denied. Recorded with the pluginId the runtime supplies.
#[derive(Debug, Clone)]
pub struct WasiDenialRecord {
    pub plugin_id: String,
    /// The instantiation error that denied the attempt (names the unresolved
    /// WASI import).
    pub reason: String,
    pub denied_at: i64,
}

/// Max WASI-denial records retained (bounded like the broker log).
pub const MAX_WASI_DENIALS: usize = 256;

impl PluginRuntime {
    /// Create a runtime over an existing store and bus. The bus Arc MUST be
    /// the same one the hub's emitters use (FR-005). `db_path` is the shared
    /// app-data SQLite file the store was opened against.
    pub fn new(
        store: PluginStore,
        bus: Arc<PluginBus>,
        broker: Arc<Broker>,
        db_path: PathBuf,
    ) -> Self {
        PluginRuntime {
            vault: OnceLock::new(),
            store: Mutex::new(store),
            bus,
            sandboxes: Mutex::new(HashMap::new()),
            broker,
            db_path,
            stopped: Arc::default(),
            wasi_denials: Mutex::new(Vec::new()),
            jobs: Jobs::default(),
            clip_reader: Arc::default(),
        }
    }

    pub fn cancel_session(&self) {
        self.stopped.store(true, std::sync::atomic::Ordering::Release);
    }

    /// The desktop binds this before startup reload. An unavailable vault denies calls.
    pub fn bind_vault(&self, read: Arc<dyn Fn() -> Option<String> + Send + Sync>) {
        let _ = self.vault.set(read);
    }

    pub(crate) fn current_vault(&self) -> Result<Option<String>, RuntimeError> {
        if self.stopped.load(std::sync::atomic::Ordering::Acquire) {
            return Err(RuntimeError::Job(HostError::VaultUnavailable));
        }
        self.vault
            .get()
            .map(|read| {
                read()
                    .filter(|id| !id.is_empty())
                    .ok_or(RuntimeError::Job(HostError::VaultUnavailable))
            })
            .transpose()
    }

    pub fn set_clip_reader(&self, reader: ClipReader) {
        let _ = self.clip_reader.set(reader);
    }

    /// Take the WASI-denial log (RS-8 / F11 T048; for testing/inspection).
    pub fn take_wasi_denials(&self) -> Vec<WasiDenialRecord> {
        std::mem::take(&mut *lock(&self.wasi_denials))
    }

    /// Record a WASI denial with the pluginId (T048). Bounded: the oldest
    /// record is dropped so a running hub does not grow the log without limit.
    fn record_wasi_denial(&self, plugin_id: &str, reason: String) {
        let mut log = lock(&self.wasi_denials);
        if log.len() >= MAX_WASI_DENIALS {
            log.remove(0);
        }
        log.push(WasiDenialRecord {
            plugin_id: plugin_id.to_string(),
            reason,
            denied_at: now_unix_millis(),
        });
    }

    /// The shared event bus (hand this Arc to the hub's emitters so a runtime
    /// subscription is observed by the clip-saved / feed-upsert handlers).
    pub fn bus(&self) -> Arc<PluginBus> {
        Arc::clone(&self.bus)
    }

    /// Access the underlying store (for list/view queries in the command
    /// layer). Locks are internal; callers must not hold both locks at once.
    pub fn store(&self) -> MutexGuard<'_, PluginStore> {
        lock(&self.store)
    }

    /// Number of live sandboxes (test/observability seam).
    pub fn loaded_count(&self) -> usize {
        lock(&self.sandboxes).len()
    }

    /// Whether a plugin currently has a live sandbox (test/observability seam).
    pub fn is_loaded(&self, plugin_id: &str) -> bool {
        lock(&self.sandboxes).contains_key(plugin_id)
    }

    /// Dispatch a command contribution (RS-8 T045). Verifies the plugin is
    /// loaded and exports `on_<command with underscores>` (fail-fast, like the
    /// event subscribe path), then invokes it with `payload` as `(ptr, len)`
    /// guest memory. The payload bytes are written into guest memory via the
    /// plugin's `alloc` export; the handler's i32 result is returned. A missing
    /// export, a not-loaded plugin, or a failed invocation is a typed error —
    /// never a silent no-op.
    pub fn dispatch_command(
        &self,
        plugin_id: &str,
        command: &str,
        payload: &[u8],
    ) -> Result<i32, RuntimeError> {
        self.run_command(plugin_id, command, payload, None, false, None)
            .map(|(code, _)| code)
    }

    /// Open a job the user started. The plugin must be on, be allowed to do
    /// jobs, and offer the command as a folder action.
    pub fn open_job(&self, grant: JobGrant, host: Arc<dyn JobHost>) -> Result<(), RuntimeError> {
        let denied = || RuntimeError::Job(HostError::PermissionDenied);
        {
            let registry = lock(&self.sandboxes);
            let loaded = registry.get(&grant.plugin_id).ok_or_else(denied)?;
            let allowed = [CAP_JOB_READ, CAP_JOB_DOCUMENT, CAP_FOLDER_ACTION]
                .iter()
                .all(|cap| loaded.granted.iter().any(|g| g == cap));
            if !allowed {
                return Err(denied());
            }
        }
        let manifest = self.manifest(&grant.plugin_id)?;
        if !manifest
            .folder_actions
            .iter()
            .any(|a| a.command == grant.command)
        {
            return Err(denied());
        }
        if self.jobs.open(grant, host) {
            Ok(())
        } else {
            Err(denied())
        }
    }

    /// Call the job's command once. Every call gets a fresh plugin instance,
    /// so its memory is given back when the call ends.
    pub fn run_job_step(
        &self,
        job_id: &str,
        plugin_id: &str,
        payload: &[u8],
    ) -> Result<(), RuntimeError> {
        let job = self
            .jobs
            .get(job_id, plugin_id)
            .map_err(RuntimeError::Job)?;
        job.check().map_err(RuntimeError::Job)?;
        let command = job.command().to_string();
        let granted = lock(&self.sandboxes)
            .get(plugin_id)
            .map(|loaded| loaded.granted.clone())
            .ok_or(RuntimeError::Job(HostError::PermissionDenied))?;
        let link = JobLink::new(Arc::clone(&job), &granted);
        let result = self
            .run_command(
                plugin_id,
                &command,
                payload,
                Some(link.clone()),
                false,
                None,
            )
            .map(|(code, _)| code);
        // Cancelled, closed or refused says more than the plugin's own code.
        job.check().map_err(RuntimeError::Job)?;
        if let Some(refusal) = link.refusal() {
            return Err(RuntimeError::Job(refusal));
        }
        match result? {
            0 => Ok(()),
            code => Err(RuntimeError::StepFailed(code)),
        }
    }

    /// End a job and its grant. Closing twice is fine.
    pub fn close_job(&self, job_id: &str) {
        self.jobs.close(job_id);
    }

    /// The manifest of an installed plugin.
    pub fn manifest(&self, plugin_id: &str) -> Result<PluginManifest, RuntimeError> {
        let instance = self
            .store()
            .get_instance(plugin_id)?
            .ok_or_else(|| StoreError::NotFound(plugin_id.to_string()))?;
        let json =
            std::fs::read_to_string(Path::new(&instance.managed_path).join("manifest.json"))?;
        Ok(validate_manifest_full(&json)?)
    }

    pub(crate) fn invoke_result(
        &self,
        vault: &str,
        id: &str,
        command: &str,
        payload: &[u8],
        preview: bool,
        cancelled: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<serde_json::Value, RuntimeError> {
        let (code, result) = self.run_command(
            id,
            command,
            payload,
            None,
            preview,
            Some((vault, cancelled)),
        )?;
        if code != 0 {
            return Err(RuntimeError::StepFailed(code));
        }
        let Some(raw) = result else {
            return Ok(serde_json::Value::Null);
        };
        if !preview && raw.len() > 1_048_576 {
            return Err(RuntimeError::Load(id.into(), "Result too large".into()));
        }
        Ok(serde_json::from_str(&raw)?)
    }

    fn run_command(
        &self,
        plugin_id: &str,
        command: &str,
        payload: &[u8],
        job: Option<JobLink>,
        preview: bool,
        invocation: Option<(&str, Arc<std::sync::atomic::AtomicBool>)>,
    ) -> Result<(i32, Option<String>), RuntimeError> {
        let scope = invocation.as_ref().map(|(v, _)| *v);
        let active = self.current_vault()?;
        if let Some(vault) = active.as_deref() {
            let manifest = self.manifest(plugin_id)?;
            if scope.is_some_and(|id| id != vault)
                || !self.store().allowed(vault, &manifest).unwrap_or(false)
            {
                return Err(RuntimeError::Job(HostError::PermissionDenied));
            }
        }
        let export = if preview {
            "on_preview".into()
        } else {
            crate::manifest::command_export_name(command)
        };
        // Fail fast if the command is not one this plugin contributes, and if
        // the plugin is not loaded. The sandbox is fetched under the lock, then
        // released before any wasm work (the lock must not be held across an
        // invocation).
        let (sandbox, grants, gate) = {
            let registry = lock(&self.sandboxes);
            let loaded = registry.get(plugin_id).ok_or_else(|| {
                RuntimeError::Load(
                    plugin_id.to_string(),
                    format!("plugin is not loaded (cannot dispatch command '{command}')"),
                )
            })?;
            // The command must be a declared contribution (fail-fast on an
            // undeclared command, mirroring the subscribe-time export check).
            if !preview {
                // Commands are not capabilities; the declared contributions live
                // in the managed manifest. Re-read it to confirm the command.
                let declared = self.declared_commands(plugin_id)?;
                if !declared.iter().any(|c| c == command) {
                    return Err(RuntimeError::Load(
                        plugin_id.to_string(),
                        format!("command '{command}' is not declared in the plugin manifest"),
                    ));
                }
            }
            (Arc::clone(&loaded.sandbox), loaded.granted.clone(), Arc::clone(&loaded.gate))
        };
        match gate.revoked() {
            Some(false) => {}
            Some(true) => {
                self.revoke(plugin_id);
                return Err(StoreError::Changed(plugin_id.to_string()).into());
            }
            // The registry can't be read: not now, and no verdict on the plugin.
            None => return Err(RuntimeError::Job(HostError::StateCorrupt)),
        }

        let state_id = scope
            .or(active.as_deref())
            .map(|v| format!("{plugin_id}/{v}"));
        let mut host = host_function_set(state_id.as_deref().unwrap_or(plugin_id), &self.broker,
            &self.db_path, &grants, &self.clip_reader, self.stopped.clone(),
            invocation.as_ref().map(|(_, flag)| flag.clone()));
        if let Some(link) = job.clone() {
            // During a job the plugin reads the job's clips and nothing else.
            host.read_item = Arc::new(move |clip_id: &str, scope: &str| {
                link.read_clip(clip_id, scope == "body")
                    .map_err(|error| format!("{error:?}"))
            });
        }
        if preview || scope.is_some() {
            host.read_item = Arc::new(|_, _| Err("Permission denied".into()));
        }
        let limit = if job.is_some() {
            JOB_STEP_TIMEOUT_MS
        } else {
            INVOCATION_TIMEOUT_MS
        };
        let mut ctx = self.guest_store(&sandbox, host, job)?;
        if let Some((_, flag)) = invocation {
            if flag.load(std::sync::atomic::Ordering::Acquire) {
                return Err(RuntimeError::Job(HostError::PermissionDenied));
            }
            ctx.store.data_mut().cancelled = Some(flag);
        }
        let instance = sandbox.instantiate(&mut ctx)?;

        // Fail fast if the plugin does not export the handler it is being
        // dispatched for (a missing export is a load failure, not a silent
        // no-op).
        use wasmtime::Extern;
        match instance.get_export(&mut ctx.store, &export) {
            Some(Extern::Func(_)) => {}
            Some(_) => {
                return Err(RuntimeError::Load(
                    plugin_id.to_string(),
                    format!("export '{export}' is not a function"),
                ));
            }
            None => {
                return Err(RuntimeError::Load(
                    plugin_id.to_string(),
                    format!("missing export '{export}'"),
                ));
            }
        }

        ctx.store.data_mut().result = None;
        let code = call_export(&mut ctx, &sandbox, &instance, &export, payload, limit)?;
        Ok((code, ctx.store.data_mut().result.take()))
    }

    /// The command names a plugin declares in its managed manifest (RS-8 T045).
    fn declared_commands(&self, plugin_id: &str) -> Result<Vec<String>, RuntimeError> {
        let manifest = self.manifest(plugin_id)?;
        Ok(manifest.commands.into_iter().map(|c| c.name).collect())
    }

    // ------------------------------------------------------------------
    // Lifecycle
    // ------------------------------------------------------------------

    /// Turn on a plugin the user has already allowed (else `ApprovalRequired`;
    /// see `enable_with_approval`): flip the row, compile the wasm, invoke
    /// `init`, and subscribe handlers for the granted `events.*`
    /// capabilities. Idempotent: enabling an already-live plugin is a no-op
    /// success (FR-006). A load/init failure marks the instance failed and
    /// returns the error; the hub keeps running (FR-002).
    pub fn enable(&self, plugin_id: &str) -> Result<PluginInstance, RuntimeError> {
        if let Some(vault) = self.current_vault()? {
            let m = self.manifest(plugin_id)?;
            if !self.store().allowed(&vault, &m).unwrap_or(false) {
                return Err(StoreError::ApprovalRequired(plugin_id.into()).into());
            }
            let changed = lock(&self.sandboxes)
                .get(plugin_id)
                .is_some_and(|loaded| !loaded.granted.contains(&format!("vault:{vault}")));
            if changed {
                self.teardown(plugin_id);
            }
        }
        // Idempotency: already live -> nothing to do (FR-006).
        if lock(&self.sandboxes).contains_key(plugin_id) {
            return self
                .store()
                .get_instance(plugin_id)?
                .ok_or_else(|| StoreError::NotFound(plugin_id.to_string()).into());
        }

        // Record grants + flip the row (existing store behaviour; fails closed
        // on a missing/invalid managed manifest).
        self.store().enable(plugin_id)?;

        // From here on, any failure is a LOAD failure: mark_failed + return.
        let load = || self.start(plugin_id);

        if let Err(e) = load() {
            // A partial subscribe could have registered some handlers before
            // the failure (verify_export runs per-capability inside the loop);
            // tear those down so a failed plugin holds no bus subscriptions.
            // mark_failed: state disabled + last_error (FR-002 / analyze A1).
            self.not_started(plugin_id, &e);
            return Err(e);
        }

        self.store()
            .get_instance(plugin_id)?
            .ok_or_else(|| StoreError::NotFound(plugin_id.to_string()).into())
    }

    /// Disable a plugin: unsubscribe from the bus, drop the sandbox, flip the
    /// row (store). Preserves namespaced state. Succeeds for a never-loaded
    /// (failed) plugin (FR-003 / US2 AS3).
    pub fn disable(&self, plugin_id: &str) -> Result<PluginInstance, RuntimeError> {
        self.teardown(plugin_id);
        self.store().disable(plugin_id)?;
        self.store()
            .get_instance(plugin_id)?
            .ok_or_else(|| StoreError::NotFound(plugin_id.to_string()).into())
    }
    /// Enable a plugin only when the APPROVED capability list equals the
    /// manifest's capabilities (set equality, RS-8 T044/FR-005). A mismatch
    /// is a typed `CapabilityDrift` and the plugin is NOT enabled (the drift
    /// guard runs BEFORE any grant/load, so a refused enable changes no
    /// state). On match, enables exactly like `enable`.
    pub fn enable_with_approval(
        &self,
        plugin_id: &str,
        approved: &[String],
    ) -> Result<PluginInstance, RuntimeError> {
        let active = self.current_vault()?;
        // Drift guard first (before the store enable flips the row): the store
        // refuses a mismatch, so nothing is granted or loaded on drift.
        match self.store().enable_with_approval(plugin_id, approved) {
            Ok(()) => {}
            Err(StoreError::CapabilityDrift(m)) => return Err(RuntimeError::CapabilityDrift(m)),
            Err(e) => return Err(e.into()),
        }

        if let Some(vault) = active {
            let m = self.manifest(plugin_id)?;
            self.store().grant(&vault, &m)
                .map_err(|_| RuntimeError::Job(HostError::StateCorrupt))?;
            self.teardown(plugin_id);
        }
        // Same load path as enable (teardown on failure, mark_failed).
        let load = || self.start(plugin_id);
        if let Err(e) = load() {
            self.not_started(plugin_id, &e);
            return Err(e);
        }
        self.store()
            .get_instance(plugin_id)?
            .ok_or_else(|| StoreError::NotFound(plugin_id.to_string()).into())
    }
    /// Uninstall a plugin: unsubscribe, drop the sandbox, then the store's
    /// uninstall (instance row + state namespace + managed snapshot) (FR-003).
    pub fn uninstall(&self, plugin_id: &str) -> Result<(), RuntimeError> {
        self.teardown(plugin_id);
        self.store().uninstall(plugin_id)?;
        Ok(())
    }

    /// Stop a plugin now and uninstall it at `expires_at` (unix seconds),
    /// unless `undo_removal` gets the token first. Its switch in each vault
    /// stays as it is, so Undo brings it back as it was.
    pub fn remove_later(&self, plugin_id: &str, token: &str, expires_at: i64) -> Result<(), RuntimeError> {
        // First out of the registry, so nothing can start it again; then stopped.
        self.store().remove_later(plugin_id, token, expires_at)?;
        self.teardown(plugin_id);
        Ok(())
    }

    /// `remove_later` with `seconds` for Undo, counted from the moment this
    /// returns: waiting for the store or stopping the plugin takes nothing off
    /// them. Until then the removal has no end, so nothing finishes it early;
    /// after a crash the next start does (`finish_removals(i64::MAX)`). The
    /// end (unix seconds) is given for the window to show. It is not what ends
    /// the removal: the caller's timer does, with `PluginStore::end_removal`,
    /// and the `RemovalTimer` given with it lives exactly as long as that timer.
    pub fn remove_with_undo(&self, plugin_id: &str, token: &str, seconds: u32) -> Result<(i64, crate::store::RemovalTimer), RuntimeError> {
        // The caller runs the timer that ends this removal (`PluginStore::end_removal`) and
        // keeps `timer` for as long as that timer lives. Until it goes, a vault that opens
        // leaves the removal alone, whatever the clock says. On every error below it goes
        // with this call: no timer will come, so the removal must not wait for one.
        let timer = crate::store::RemovalTimer::start(token);
        self.remove_later(plugin_id, token, i64::MAX)?;
        let store = self.store();
        // Rounded up: a started second is not taken from the user.
        let expires_at = now_unix_millis().div_euclid(1000) + 1 + i64::from(seconds);
        let ends = store.removal_ends(plugin_id, token, expires_at);
        drop(store);
        if let Err(e) = ends {
            // An error means the plugin was not removed.
            let _ = self.undo_removal(token);
            return Err(e.into());
        }
        Ok((expires_at, timer))
    }

    /// Undo `remove_later`: the plugin is back, and running if it is on in
    /// the open vault. Gives its id, or nothing when it is too late.
    pub fn undo_removal(&self, token: &str) -> Result<Option<String>, RuntimeError> {
        let Some(id) = self.store().keep_after_all(token)? else { return Ok(None) };
        let on = self.store().get_instance(&id)?.is_some_and(|i| i.state == PluginState::Enabled);
        if on {
            // A plugin that can't start again is marked as any other that failed.
            let _ = self.enable(&id);
        }
        Ok(Some(id))
    }

    /// What a vault that opens does about removals: it uninstalls the plugins
    /// whose removal no timer of this running app will end (left by an earlier
    /// run), and those a timer ended but could not uninstall. It never goes by
    /// the clock: a removal made with `remove_with_undo` in this run keeps its
    /// Undo until its own timer ends it. Gives the ids that are gone.
    pub fn finish_left_over_removals(&self) -> Result<Vec<String>, RuntimeError> {
        let ended = self.store().left_over_removals()?;
        Ok(self.uninstall_ended(ended))
    }

    /// Uninstall the plugins whose wait ended by `now` (unix seconds). Any
    /// runtime of the app can do this, with or without an open vault. Gives
    /// the ids that are gone.
    pub fn finish_removals(&self, now: i64) -> Result<Vec<String>, RuntimeError> {
        let due = self.store().due_removals(now)?;
        Ok(self.uninstall_ended(due))
    }

    fn uninstall_ended(&self, ended: Vec<String>) -> Vec<String> {
        let mut gone = Vec::new();
        for id in ended {
            self.teardown(&id);
            match self.store().uninstall(&id) {
                // Another runtime was quicker.
                Ok(()) | Err(StoreError::NotFound(_)) => gone.push(id),
                Err(_) => {}
            }
        }
        gone
    }

    /// The index in force revokes this plugin: it stops, is turned off in the
    /// open vault and says so in its details.
    pub(crate) fn revoke(&self, plugin_id: &str) {
        self.teardown(plugin_id);
        let store = self.store();
        let _ = store.disable(plugin_id);
        let _ = store.conn().execute(
            "UPDATE plugin_instances SET trust_state='revoked',last_error='revoked' WHERE plugin_id=?",
            [plugin_id],
        );
    }

    /// Load a plugin. A release that came while the plugin was off is on
    /// trial: when it can't start, the last release that did is put back and
    /// started instead; when it starts, that one is let go.
    fn start(&self, plugin_id: &str) -> Result<(), RuntimeError> {
        let read = || {
            self.store().get_instance(plugin_id)?.ok_or_else(|| RuntimeError::from(StoreError::NotFound(plugin_id.to_string())))
        };
        let instance = read()?;
        let failed = match self.load_instance(&instance) {
            Ok(()) => {
                if let Ok(Some(kept)) = self.store().settle_previous(plugin_id, &instance.managed_path) {
                    let _ = std::fs::remove_dir_all(kept);
                }
                return Ok(());
            }
            Err(failed) => failed,
        };
        // Not the release's doing: no vault, no permission here, gone meanwhile.
        let its_own = !matches!(
            failed,
            RuntimeError::Job(_) | RuntimeError::Store(StoreError::ApprovalRequired(_) | StoreError::NotFound(_))
        );
        if !its_own
            || self.stopped.load(std::sync::atomic::Ordering::Acquire)
            || !self.store().restore_previous(plugin_id, &instance.managed_path).unwrap_or(false)
        {
            return Err(failed);
        }
        self.teardown(plugin_id);
        let _ = std::fs::remove_dir_all(&instance.managed_path);
        self.load_instance(&read()?)
    }

    /// Remove bus subscriptions + the live sandbox for a plugin. Never fails;
    /// a missing sandbox (never loaded / already disabled) is fine.
    fn teardown(&self, plugin_id: &str) {
        self.jobs.close_all_of(plugin_id);
        self.bus.unsubscribe_plugin(plugin_id);
        lock(&self.sandboxes).remove(plugin_id);
    }

    /// Reload every enabled instance at startup (FR-004). Per-plugin failures
    /// are isolated via `mark_failed` and counted; only store-level errors
    /// propagate (the hub start fails loudly). Returns the number of plugins
    /// successfully reloaded.
    pub fn reload_enabled(&self) -> Result<usize, RuntimeError> {
        let instances = self.store().list_instances()?;
        let mut reloaded = 0;
        for instance in instances {
            if instance.state != PluginState::Enabled {
                continue;
            }
            // Grants are already persisted; run the load pipeline without
            // re-granting. A failure marks the instance failed and is isolated.
            match self.start(&instance.plugin_id) {
                Ok(()) => reloaded += 1,
                // Tear down any partial subscriptions before marking failed
                // (a partial subscribe could have registered some handlers).
                Err(e) => self.not_started(&instance.plugin_id, &e),
            }
        }
        Ok(reloaded)
    }

    // ------------------------------------------------------------------
    // Internals
    // ------------------------------------------------------------------

    /// Keep the old snapshot until the reviewed replacement has loaded. The
    /// caller holds `catalog::in_force`, so the index it checked is still the
    /// one in force when the new release starts.
    pub(crate) fn install_verified(
        &self,
        path: &Path,
        m: &PluginManifest,
        digest: &str,
        review: Option<&str>,
    ) -> anyhow::Result<()> {
        use crate::store::{PluginSource, TrustState};
        use anyhow::Context;
        let id = &m.plugin_id;
        let prior = self.store().get_instance(id)?;
        if let Some(ref old) = prior {
            let previous = self.manifest(id)?;
            anyhow::ensure!(
                old.source == PluginSource::Catalog
                    && previous.publisher == m.publisher
                    && semver::Version::parse(&m.version)?
                        > semver::Version::parse(&previous.version)?,
                "Invalid update"
            );
            let running = old.state == PluginState::Enabled;
            // Off here, and asking for nothing new: only the files change. No
            // code of the plugin runs and no vault is asked to allow anything,
            // so this also works while every vault is locked. Turning the
            // plugin on makes the usual checks.
            let quiet = !running && review.is_none();
            let active = if quiet { None } else { self.current_vault()? };
            let vault = active.as_deref().or(review);
            anyhow::ensure!(review.is_none() || review == vault, "Vault changed");
            let allowed = if quiet {
                crate::bundled::covers(&previous.approval(), m)
            } else if let Some(vault) = vault {
                self.store().allowed(vault, &previous)?
                    && crate::bundled::covers(&previous.approval(), m)
            } else {
                crate::bundled::covers(&old.granted_capabilities, m)
            };
            anyhow::ensure!(allowed || review.is_some(), "Update needs your permission");
            let sandbox = Arc::new(Sandbox::load(&path.join(&m.entry_point))?);
            if !quiet {
                let mut grants = m.approval();
                if let Some(vault) = vault {
                    grants.push(format!("vault:{vault}"))
                }
                self.run_init(id, &sandbox, &grants)?;
            }
            let prior_approval = review
                .map(|v| self.store().preferences(v, id, "approval"))
                .transpose()?;
            let before = self.store().release(id)?.context("Missing plugin")?;
            let new = self
                .store()
                .managed_root()
                .join(format!("{}~{}", id, uuid::Uuid::new_v4()));
            crate::store::copy_dir_recursive(path, &new)?;
            // Verified by the caller, so it is trusted whatever the release
            // before it was.
            let candidate = crate::store::Release {
                folder: new.to_string_lossy().into_owned(),
                program: Some(crate::bundled::bundle_hash(&new)?),
                package: Some(digest.to_owned()),
                trust: TrustState::Verified.as_str().to_owned(),
            };
            self.teardown(id);
            let swap = |to: &crate::store::Release, rights: &[String], approving: Option<&str>| -> anyhow::Result<()> {
                let store = self.store();
                store.point_to(id, to)?;
                if let Some(vault) = approving { store.grant(vault, m)?; }
                if running { store.enable_with_approval(id, rights)?; }
                drop(store);
                if running {
                    self.enable(id)?;
                }
                Ok(())
            };
            if let Err(err) = swap(&candidate, &m.approval(), review) {
                self.teardown(id);
                if let (Some(vault), Some(approval)) = (review, prior_approval) {
                    self.store().save(vault, id, "approval", &approval)?;
                }
                // Unless a start that failed has put the last working release back already.
                if self.store().release(id)?.is_some_and(|now| now.folder == candidate.folder) {
                    swap(&before, &old.granted_capabilities, None)?;
                }
                let _ = std::fs::remove_dir_all(new);
                return Err(err);
            }
            let trial = quiet && before.trust != TrustState::Revoked.as_str();
            if trial && self.store().keep_previous(id, &before)? {
                // Not started yet. The release it replaces stays on disk until
                // this one has started once (`start`).
            } else {
                // It has started (`init` ran above), or the release it replaces
                // never did or is revoked: that one goes.
                let _ = std::fs::remove_dir_all(&old.managed_path);
                if !trial {
                    // And with it an older one kept for the release replaced here.
                    if let Some(kept) = self.store().settle_previous(id, &candidate.folder)? {
                        let _ = std::fs::remove_dir_all(kept);
                    }
                }
            }
        } else {
            self.store()
                .install_from_staged(path, TrustState::Verified)?;
            let store = self.store();
            store.verified(id, &crate::bundled::bundle_hash(path)?)?;
            store.conn().execute(
                "INSERT OR REPLACE INTO installed_hash VALUES(?,?)",
                [id.as_str(), digest],
            )?;
        }
        Ok(())
    }

    fn load_instance(&self, instance: &PluginInstance) -> Result<(), RuntimeError> {
        let plugin_id = instance.plugin_id.clone();
        if lock(&self.sandboxes).contains_key(&plugin_id) {
            return Ok(());
        }
        let managed = Path::new(&instance.managed_path).to_path_buf();
        let manifest_json = std::fs::read_to_string(managed.join("manifest.json"))?;
        let manifest = validate_manifest_full(&manifest_json)?;
        if manifest.plugin_id != plugin_id { return Err(StoreError::Changed(plugin_id).into()); }
        // Read before the check: an index put in force after it is looked at again.
        let generation = crate::catalog::generation();
        // The files may have changed since the user allowed the plugin.
        crate::catalog::check(&self.store(), &manifest)
            .map_err(|_| StoreError::Changed(plugin_id.clone()))?;
        let gate = Arc::new(Gate {
            registry: self.store().conn().path().map(PathBuf::from).unwrap_or_default(),
            manifest: manifest.clone(),
            looked: Mutex::new(generation),
            revoked: Default::default(),
        });
        if !crate::bundled::covers(&instance.granted_capabilities, &manifest) {
            return Err(StoreError::ApprovalRequired(plugin_id).into());
        }
        let wasm_path = managed.join(&manifest.entry_point);
        if !wasm_path.is_file() {
            return Err(RuntimeError::Load(
                plugin_id.clone(),
                format!("entry point '{}' not found", manifest.entry_point),
            ));
        }
        let sandbox = Arc::new(Sandbox::load(&wasm_path)?);
        let mut grants = manifest.approval();
        if let Some(vault) = self.current_vault()? {
            if !self.store().allowed(&vault, &manifest).unwrap_or(false) {
                return Err(StoreError::ApprovalRequired(plugin_id).into());
            }
            grants.push(format!("vault:{vault}"));
        }
        self.run_init(&plugin_id, &sandbox, &grants)?;
        self.subscribe(&plugin_id, &grants, Arc::clone(&sandbox), Arc::clone(&gate))?;
        // Locked, removed or replaced by another release while it started: it
        // is not registered, and the caller takes its handlers off the bus again.
        self.current_vault()?;
        let still = self.store().get_instance(&plugin_id)?;
        if still.is_none_or(|now| now.managed_path != instance.managed_path) {
            return Err(StoreError::NotFound(plugin_id).into());
        }
        lock(&self.sandboxes).insert(
            plugin_id,
            LoadedPlugin {
                sandbox,
                granted: grants,
                gate,
            },
        );
        Ok(())
    }

    /// `init` invocation: fresh store + instantiate + check the exports every
    /// plugin needs + call `init` with the host API version. A missing export,
    /// a nonzero result, or a trap is a load failure.
    fn run_init(
        &self,
        plugin_id: &str,
        sandbox: &Arc<Sandbox>,
        grants: &[String],
    ) -> Result<(), RuntimeError> {
        let host = self.host_functions(plugin_id, grants);
        let mut ctx = self.guest_store(sandbox, host, None)?;
        // T048 (RS-8): a WASI-importing plugin fails instantiation because the
        // sandbox refuses to link WASI (deny-by-default). The runtime supplies
        // the pluginId here, so the denial is recorded with it (the sandbox
        // layer has no pluginId). Any instantiation failure is logged; a WASI
        // import names the unresolved import in the error.
        let instance = match sandbox.instantiate(&mut ctx) {
            Ok(instance) => instance,
            Err(e) => {
                self.record_wasi_denial(plugin_id, format!("{e:?}"));
                return Err(e.into());
            }
        };
        crate::abi::verify_abi_exports(&mut ctx.store, &instance)
            .map_err(|e| RuntimeError::Load(plugin_id.to_string(), e.to_string()))?;
        let rc = call_export(
            &mut ctx,
            sandbox,
            &instance,
            "init",
            HOST_API_VERSION.as_bytes(),
            INVOCATION_TIMEOUT_MS,
        )?;
        if rc != 0 {
            return Err(RuntimeError::Load(
                plugin_id.to_string(),
                format!("init returned {rc}"),
            ));
        }
        Ok(())
    }

    /// Subscribe the plugin's `on_*` handlers for each granted `events.*`
    /// capability. The wire-name maps to the export convention
    /// `on_<wire_name_with_underscores>` (`events.clip.saved` ->
    /// `on_clip_saved`). Unknown/ungranted capabilities subscribe nothing.
    fn subscribe(
        &self,
        plugin_id: &str,
        grants: &[String],
        sandbox: Arc<Sandbox>,
        gate: Arc<Gate>,
    ) -> Result<(), RuntimeError> {
        for grant in grants {
            let Some(event_type) = event_type_for_capability(grant) else {
                continue;
            };
            let export = handler_export_name(event_type);
            // Fail fast if the plugin does not export the handler it is being
            // subscribed for (a missing export is a load failure, FR-002).
            self.verify_export(plugin_id, &sandbox, &export, grants)?;

            let pid = plugin_id.to_string();
            let pid_for_handler = pid.clone();
            let broker = Arc::clone(&self.broker);
            let db_path = self.db_path.clone();
            let grants_for_handler: Vec<String> = grants.to_vec();
            let sandbox_for_handler = Arc::clone(&sandbox);
            let clip_reader = Arc::clone(&self.clip_reader);
            let active = self.vault.get().cloned();
            let stopped = self.stopped.clone();
            let gate = Arc::clone(&gate);
            let handler = move |event: &PluginEvent| -> Result<(), String> {
                if stopped.load(std::sync::atomic::Ordering::Acquire) { return Ok(()); }
                // Revoked since it was loaded: it gets no more events. The
                // runtime takes it down at its next command, or when the app
                // reconciles after the refresh (`catalog::reconcile`).
                if !gate.open() { return Ok(()); }
                if let Some(read) = &active {
                    let Some(vault) = read() else { return Ok(()) };
                    if !grants_for_handler.contains(&format!("vault:{vault}"))
                        || event.payload.get("vaultId").is_some_and(|id| id != &vault)
                    {
                        return Ok(());
                    }
                }
                // Per-delivery store + instance (the shipped sandbox design is
                // per-invocation stores; the compiled module is reused).
                let host = host_function_set(
                    &pid_for_handler,
                    &broker,
                    &db_path,
                    &grants_for_handler,
                    &clip_reader, stopped.clone(), None,
                );
                let mut ctx = sandbox_for_handler
                    .create_store(host)
                    .map_err(|e| format!("store: {e}"))?;
                ctx.store.data_mut().cancelled = Some(stopped.clone());
                let inst = sandbox_for_handler
                    .instantiate(&mut ctx)
                    .map_err(|e| format!("instantiate: {e}"))?;
                let payload = event.payload.to_string();
                let limit = INVOCATION_TIMEOUT_MS;
                match call_export(
                    &mut ctx,
                    &sandbox_for_handler,
                    &inst,
                    &export,
                    payload.as_bytes(),
                    limit,
                ) {
                    Ok(0) => Ok(()),
                    Ok(code) => Err(format!("the plugin answered {code}")),
                    Err(e) => Err(e.to_string()),
                }
            };
            self.bus.subscribe(&pid, event_type, Arc::new(handler));
        }
        Ok(())
    }

    /// Verify the plugin exports `export_name` (a missing export at subscribe
    /// time is a load failure, not a silent no-subscription).
    fn verify_export(
        &self,
        plugin_id: &str,
        sandbox: &Arc<Sandbox>,
        export_name: &str,
        grants: &[String],
    ) -> Result<(), RuntimeError> {
        let host = self.host_functions(plugin_id, grants);
        let mut ctx = self.guest_store(sandbox, host, None)?;
        let instance = sandbox.instantiate(&mut ctx)?;
        use wasmtime::Extern;
        match instance.get_export(&mut ctx.store, export_name) {
            Some(Extern::Func(_)) => Ok(()),
            Some(_) => Err(RuntimeError::Load(
                plugin_id.to_string(),
                format!("export '{export_name}' is not a function"),
            )),
            None => Err(RuntimeError::Load(
                plugin_id.to_string(),
                format!("missing export '{export_name}'"),
            )),
        }
    }

    /// The store for one call into a plugin. The session's stop flag is on it
    /// before any of the plugin's code can run, so locking ends `init` as it
    /// ends a command.
    fn guest_store(
        &self,
        sandbox: &Sandbox,
        host: HostFunctionSet,
        job: Option<JobLink>,
    ) -> Result<crate::sandbox::StoreContext, RuntimeError> {
        let mut ctx = sandbox.create_store_for_job(host, job)?;
        ctx.store.data_mut().session = Some(self.stopped.clone());
        Ok(ctx)
    }

    /// A plugin that did not start: nothing of it stays loaded, and the reason
    /// is kept. When the session ended meanwhile the plugin did not fail, the
    /// vault was locked, so its switch stays as the user left it.
    fn not_started(&self, plugin_id: &str, error: &RuntimeError) {
        self.teardown(plugin_id);
        if !self.stopped.load(std::sync::atomic::Ordering::Acquire) {
            let _ = self.store().mark_failed(plugin_id, &error.to_string());
        }
    }

    /// Build the host-function set for one plugin, bound to its grants (T041).
    fn host_functions(&self, plugin_id: &str, grants: &[String]) -> HostFunctionSet {
        host_function_set(
            plugin_id,
            &self.broker,
            &self.db_path,
            grants,
            &self.clip_reader, self.stopped.clone(), None,
        )
    }
}

/// Map a granted capability to its event type. Only `events.*` capabilities
/// map; everything else (vault.read, network.request, commands.*) subscribes
/// nothing here.
fn event_type_for_capability(cap: &str) -> Option<PluginEventType> {
    match cap {
        "events.clip.saved" => Some(PluginEventType::ClipSaved),
        "events.clip.classified" => Some(PluginEventType::ClipClassified),
        "events.feed.item.upserted" => Some(PluginEventType::FeedItemUpserted),
        _ => None,
    }
}

/// The export name a plugin must provide for an event type:
/// `on_<wire_name_with_underscores>` (`events.clip.saved` -> `on_clip_saved`).
fn handler_export_name(event_type: PluginEventType) -> String {
    format!("on_{}", event_type.as_str().replace('.', "_"))
}

/// Build a `HostFunctionSet` for one plugin, bound to its capability grants
/// (T041). Each result-returning closure constructs a per-call `HostApi`
/// (grants captured as an owned set, a dedicated per-call DB connection for
/// state, the shared broker Arc) so the capability check and the typed
/// `HostError` mapping are enforced on every call. The closures are `'static`,
/// hence the per-call connection / captured Arcs rather than borrowing.
///
/// - `host_read_item` goes to the hub's clip reader.
/// - `host_propose_write` (state target), `host_get_state` / `host_set_state`
///   work against the plugin's own namespaced state (quota-enforced). There is
///   no vault target: only the user changes clips.
/// - `host_network_request` delegates to the broker (public https addresses
///   only, size/timeout caps).
fn host_function_set(
    plugin_id: &str,
    broker: &Arc<Broker>,
    db_path: &Path,
    granted: &[String],
    clip_reader: &Arc<OnceLock<ClipReader>>,
    stopped: Arc<std::sync::atomic::AtomicBool>,
    cancelled: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> HostFunctionSet {
    use std::collections::HashSet;

    let db = db_path.to_path_buf();
    let broker = Arc::clone(broker);
    let grants: Arc<HashSet<String>> = Arc::new(granted.iter().cloned().collect());
    let pid = if plugin_id.contains('/') {
        plugin_id.to_string()
    } else {
        granted
            .iter()
            .find_map(|g| g.strip_prefix("vault:"))
            .map(|id| format!("{plugin_id}/{id}"))
            .unwrap_or_else(|| plugin_id.to_string())
    };

    // read_item: grant-checked here; the hub's reader does the reading.
    let grants_read = Arc::clone(&grants);
    let reader = Arc::clone(clip_reader);
    let read_item = Arc::new(
        move |item_id: &str, scope: &str| -> Result<String, String> {
            if !grants_read.contains(crate::host_api::CAP_ITEM_READ) {
                return Err(format!("{:?}", HostError::PermissionDenied));
            }
            let want_body = scope == "body";
            if want_body && !grants_read.contains(crate::host_api::CAP_VAULT_READ) {
                return Err(format!("{:?}", HostError::PermissionDenied));
            }
            reader
                .get()
                .ok_or(HostError::VaultUnavailable)
                .and_then(|read| read(item_id, want_body))
                .map_err(|e| format!("{e:?}"))
        },
    );

    // propose_write: the plugin's own state only. A manifest that asks for
    // vault.write is refused, so a vault target is always a denial.
    let grants_write = Arc::clone(&grants);
    let db_write = db.clone();
    let pid_write = pid.clone();
    let propose_write = Arc::new(
        move |target: &str, path: &str, content: &str, _x: &str| -> Result<String, String> {
            if !grants_write.contains(crate::host_api::CAP_WRITE_PROPOSE) {
                return Err(format!("{:?}", HostError::PermissionDenied));
            }
            match target {
                "state" => {
                    let conn = clipperfeed_core::storage::open(&db_write).map_err(|e| format!("{e:?}"))?;
                    let store = StateStore::new(&conn);
                    store
                        .set(&pid_write, path, content.as_bytes())
                        .map_err(|e| format!("{e:?}"))?;
                    Ok(
                        serde_json::json!({ "applied": true, "outcome": "state_updated" })
                            .to_string(),
                    )
                }
                "vault" => Err(format!("{:?}", HostError::PermissionDenied)),
                _ => Err(format!("{:?}", HostError::InvalidTarget)),
            }
        },
    );

    // network_request: delegate to the broker (grant-checked).
    let grants_net = Arc::clone(&grants);
    let broker_net = Arc::clone(&broker);
    let network_request = Arc::new(
        move |url: &str, method: &str, headers: &str, body: &str| -> Result<String, String> {
            let site = url::Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(|h| format!("site:{h}")));
            if !grants_net.contains(crate::host_api::CAP_NETWORK)
                || (grants_net.iter().any(|g| g.starts_with("site:"))
                    && !site.is_some_and(|s| grants_net.contains(&s)))
            {
                return Err(format!("{:?}", HostError::PermissionDenied));
            }
            let headers: std::collections::BTreeMap<String, String> = if headers.is_empty() {
                Default::default()
            } else {
                serde_json::from_str(headers).map_err(|_| {
                    format!(
                        "{:?}",
                        HostError::PluginError(
                            "the headers are not a JSON object of strings".into()
                        )
                    )
                })?
            };
            let req = crate::broker::BrokerRequest {
                url: url.to_string(),
                method: method.to_string(),
                headers: headers.into_iter().collect(),
                body: if body.is_empty() {
                    None
                } else {
                    Some(body.to_string())
                },
            };
            broker_net
                .request_until(req, &|| stopped.load(std::sync::atomic::Ordering::Acquire)
                    || cancelled.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)))
                .map(|resp| {
                    // One entry per name, as in the contract; repeats are joined.
                    let mut headers = std::collections::BTreeMap::<String, String>::new();
                    for (name, value) in resp.headers {
                        headers
                            .entry(name)
                            .and_modify(|all| *all = format!("{all}, {value}"))
                            .or_insert(value);
                    }
                    serde_json::json!({
                        "status": resp.status,
                        "headers": headers,
                        "body": resp.body,
                    })
                    .to_string()
                })
                .map_err(|e| format!("{:?}", HostError::from(e)))
        },
    );

    // Thrown away on purpose: a log must not hold article text, and the hub
    // can't tell whether this does.
    let log = Arc::new(|_level: &str, _msg: &str| {});

    let grants_get = Arc::clone(&grants);
    let db_get = db.clone();
    let pid_get = pid.clone();
    let get_state = Arc::new(move |_pid: &str, key: &str| -> Result<Vec<u8>, String> {
        let _ = &grants_get;
        let conn = clipperfeed_core::storage::open(&db_get).map_err(|e| e.to_string())?;
        let store = StateStore::new(&conn);
        store.get(&pid_get, key).map_err(|e| format!("{e:?}"))
    });

    let db_set = db.clone();
    let pid_set = pid.clone();
    let set_state = Arc::new(
        move |_pid: &str, key: &str, value: &[u8]| -> Result<(), String> {
            let conn = clipperfeed_core::storage::open(&db_set).map_err(|e| e.to_string())?;
            let store = StateStore::new(&conn);
            store
                .set(&pid_set, key, value)
                .map_err(|e| format!("{e:?}"))
        },
    );

    HostFunctionSet {
        read_item,
        propose_write,
        network_request,
        log,
        get_state,
        set_state,
    }
}

/// Lock a mutex, recovering from poisoning (a panicking plugin handler must
/// not wedge the hub; the runtime's own operations never panic by design).
/// Current unix time in milliseconds (T048 WASI-denial log timestamps).
fn now_unix_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Call an export that takes a text: `payload` goes into the plugin's memory
/// and the export gets its place and length, or (0, 0) when it is empty.
fn call_export(
    ctx: &mut crate::sandbox::StoreContext,
    sandbox: &Sandbox,
    instance: &wasmtime::Instance,
    export: &str,
    payload: &[u8],
    limit_ms: u64,
) -> Result<i32, RuntimeError> {
    let limit = Duration::from_millis(limit_ms);
    let (ptr, len) = if payload.is_empty() {
        (0, 0)
    } else {
        (
            write_payload_to_guest(ctx, instance, payload, limit)?,
            payload.len() as i32,
        )
    };
    Ok(invoke_handler(
        ctx,
        sandbox.engine(),
        instance,
        export,
        &[ptr, len],
        limit,
    )?)
}

/// Write a payload into guest memory via the plugin's `alloc` export and return
/// the guest pointer (RS-8 T045 dispatch_command). Mirrors `abi::write_guest_buffer`
/// but operates on a `StoreContext` + `Instance` (the dispatch path invokes guest
/// exports directly, not through a host-function `Caller`). A plugin without an
/// `alloc` export cannot carry a payload; the error is typed, never a panic.
fn write_payload_to_guest(
    ctx: &mut crate::sandbox::StoreContext,
    instance: &wasmtime::Instance,
    bytes: &[u8],
    limit: Duration,
) -> Result<i32, RuntimeError> {
    use wasmtime::{Extern, Val};
    let alloc = match instance.get_export(&mut ctx.store, "alloc") {
        Some(Extern::Func(f)) => f,
        Some(_) => {
            return Err(RuntimeError::Sandbox(
                crate::sandbox::SandboxError::MissingExport("alloc".into()),
            ));
        }
        None => {
            return Err(RuntimeError::Sandbox(
                crate::sandbox::SandboxError::MissingExport("alloc".into()),
            ));
        }
    };
    let memory = match instance.get_export(&mut ctx.store, "memory") {
        Some(Extern::Memory(m)) => m,
        _ => {
            return Err(RuntimeError::Sandbox(
                crate::sandbox::SandboxError::MissingExport("memory".into()),
            ));
        }
    };
    // Allocate len bytes in the guest.
    let mut results = [Val::I32(0)];
    crate::sandbox::call_guest(
        ctx,
        &alloc,
        &[Val::I32(bytes.len() as i32)],
        &mut results,
        limit,
    )?;
    let ptr = match results[0] {
        Val::I32(v) => v,
        _ => {
            return Err(RuntimeError::Sandbox(
                crate::sandbox::SandboxError::Invocation("guest alloc did not return i32".into()),
            ));
        }
    };
    if ptr < 0 {
        return Err(RuntimeError::Sandbox(
            crate::sandbox::SandboxError::Invocation(format!(
                "guest alloc returned a negative pointer ({ptr})"
            )),
        ));
    }
    memory
        .write(&mut ctx.store, ptr as usize, bytes)
        .map_err(|e| {
            RuntimeError::Sandbox(crate::sandbox::SandboxError::Invocation(format!(
                "alloc returned an out-of-bounds pointer ({ptr}, len={}): {e}",
                bytes.len()
            )))
        })?;
    Ok(ptr)
}

/// Convenience re-export so callers (and tests) can build a managed wasm path
/// the same way the runtime resolves it.
pub fn managed_entry_point(managed_path: &str, entry_point: &str) -> PathBuf {
    Path::new(managed_path).join(entry_point)
}
