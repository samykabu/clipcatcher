//! Wasmtime sandbox: load, invoke, resource limits (F11, T022/T023).
//!
//! Each plugin invocation runs in a Wasmtime `Store` + `Linker` with:
//! - host functions exposed (read_item, propose_write, network_request, log,
//!   get_state, set_state) — a custom narrow API, NO WASI (deny-by-default);
//! - per-invocation resource limits: a deterministic fuel budget (CPU), a
//!   linear-memory cap, a table-element cap, and a wall-clock timeout
//!   (research R1/R3, review R1/R14);
//! - a plugin exceeding a limit is terminated; the hub stays responsive.

use std::path::Path;
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::jobs::JobLink;
use wasmtime::{Config, Engine, Extern, Instance, Linker, Module, Store, Trap, UpdateDeadline};

/// Per-invocation wall-clock timeout (research R3): 5000 ms of the plugin's
/// own time. Time the hub spends answering it is not counted, up to
/// [`HUB_TIME_FACTOR`] times as much.
pub const INVOCATION_TIMEOUT_MS: u64 = 5000;
/// The same for one step of a job. The user started it, sees it run, and a long
/// clip on a busy computer must not fail for the clock's sake; the fuel budget
/// is the same as for any call.
pub const JOB_STEP_TIMEOUT_MS: u64 = 30_000;
/// How much time the hub's answers may add to one call, as a multiple of the
/// timeout. For a normal call that is 30 seconds, the longest a single network
/// request may take.
pub const HUB_TIME_FACTOR: u32 = 6;
/// How often a running call looks at the clock.
const TICK: Duration = Duration::from_millis(50);
/// Linear-memory cap for a plugin instance (research R1): 16 MiB.
pub const MEMORY_LIMIT_BYTES: usize = 16 * 1024 * 1024;
/// Table-element cap for a plugin instance (review R14): 10,000 elements.
pub const MAX_TABLE_ELEMENTS: u32 = 10_000;
/// Maximum wasm module size (review R20): 32 MiB. A plugin binary larger than
/// this is rejected before compilation.
pub const MAX_WASM_BYTES: usize = 32 * 1024 * 1024;

/// Errors from the sandbox layer.
#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    #[error("wasm compile error: {0}")]
    Compile(String),
    #[error("wasm instantiation error: {0}")]
    Instantiate(String),
    #[error("plugin load failed: {0}")]
    Load(String),
    #[error("invocation error: {0}")]
    Invocation(String),
    /// The value is the time limit in ms. Running out of fuel counts too.
    #[error("the plugin took too long and was stopped")]
    Timeout(u64),
    #[error("resource limit exceeded: {0}")]
    ResourceLimit(String),
    #[error("export '{0}' not found")]
    MissingExport(String),
}

/// The sandbox runtime for a single plugin module.
#[derive(Clone)]
pub struct Sandbox {
    engine: Engine,
    module: Module,
}

impl Sandbox {
    /// Compile a plugin WASM module into a sandbox. Applies the memory limit
    /// and fuel-based CPU limiting to the engine (research R1, review R20).
    pub fn load(wasm_path: &Path) -> Result<Sandbox, SandboxError> {
        let wasm_bytes = std::fs::read(wasm_path).map_err(|e| {
            SandboxError::Load(format!("cannot read {}: {e}", wasm_path.display()))
        })?;

        // Reject oversized modules before compiling (review R20): a plugin
        // binary larger than MAX_WASM_BYTES is not a legitimate plugin.
        if wasm_bytes.len() > MAX_WASM_BYTES {
            return Err(SandboxError::Load(format!(
                "wasm module exceeds the {MAX_WASM_BYTES} byte limit ({} bytes)",
                wasm_bytes.len()
            )));
        }

        // Keep only immutable compiled code across sessions. Stores and host
        // functions (including grants) are created anew on every invocation.
        use sha2::{Digest, Sha256};
        static LAST: std::sync::Mutex<Option<([u8; 32], Sandbox)>> = std::sync::Mutex::new(None);
        let digest: [u8; 32] = Sha256::digest(&wasm_bytes).into();
        if let Some((_, cached)) = LAST.lock().unwrap().as_ref().filter(|(id, _)| *id == digest) {
            return Ok(cached.clone());
        }
        let mut config = Config::new();
        // Fuel-based CPU limiting (review R1): deterministic, single-threaded,
        // and portable — a plugin that runs out of fuel traps with
        // `Trap::OutOfFuel`, which the host maps to a timeout/limit error.
        config.consume_fuel(true);
        // Fuel does not run while the hub answers a call, so a plugin that
        // asks for ever needs a clock as well (see `call_guest`).
        config.epoch_interruption(true);
        let engine = Engine::new(&config)
            .map_err(|e| SandboxError::Compile(e.to_string()))?;
        // `from_binary` (not `new`) so WAT text is rejected — a plugin must be
        // a real compiled wasm binary (review R20).
        let module = Module::from_binary(&engine, &wasm_bytes)
            .map_err(|e| SandboxError::Compile(e.to_string()))?;

        let compiled = Sandbox { engine, module };
        *LAST.lock().unwrap() = Some((digest, compiled.clone()));
        Ok(compiled)
    }

    /// Create a fresh Store + Linker for one invocation, with the memory limit
    /// and host functions wired. The caller supplies the host-function
    /// implementations (so the sandbox stays independent of the broker/state).
    pub fn create_store(&self, host: HostFunctionSet) -> Result<StoreContext, SandboxError> {
        self.create_store_for_job(host, None)
    }

    /// As `create_store`, for a call made for a job the user started.
    pub(crate) fn create_store_for_job(
        &self,
        host: HostFunctionSet,
        job: Option<JobLink>,
    ) -> Result<StoreContext, SandboxError> {
        // The store data carries the memory limiter (research R1).
        let data = HostData {
            result: None,
            cancelled: None,
            session: None,
            memory_limit: MEMORY_LIMIT_BYTES,
            deadline: None,
            hub_time_left: Duration::ZERO,
        };
        let mut store = Store::new(&self.engine, data);
        // Linear-memory cap (research R1): deny growth past the limit.
        store.limiter(|data| data);
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(|store| match store.data().deadline {
            _ if store.data().cancelled.iter().chain(&store.data().session).any(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) => Err(TimeUp.into()),
            Some(deadline) if Instant::now() >= deadline => Err(TimeUp.into()),
            _ => Ok(UpdateDeadline::Continue(1)),
        });
        // Table-element cap (research R1, review R14): deny growth past the cap.
        // (table_growing in HostData enforces this.)

        let mut linker: Linker<HostData> = Linker::new(&self.engine);
        // Register host functions (custom narrow API; no WASI).
        register_host_functions(&mut linker, host)?;
        register_job_functions(&mut linker, job)?;

        Ok(StoreContext { store, linker })
    }

    /// Instantiate the plugin module in the given context and return the
    /// Instance.
    pub fn instantiate(&self, ctx: &mut StoreContext) -> Result<Instance, SandboxError> {
        let instance = ctx
            .linker
            .instantiate(&mut ctx.store, &self.module)
            .map_err(|e| SandboxError::Instantiate(e.to_string()))?;
        Ok(instance)
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }
    pub fn module(&self) -> &Module {
        &self.module
    }
}

/// A Store + Linker pair for one invocation.
pub struct StoreContext {
    pub store: Store<HostData>,
    pub linker: Linker<HostData>,
}

/// Host data carried by the store: the memory limiter state plus (in the full
/// hub wiring) the broker/state/grant context captured by the host-function
/// closures registered in `register_host_functions`.
pub struct HostData {
    pub(crate) session: Option<Arc<std::sync::atomic::AtomicBool>>,
    pub(crate) cancelled: Option<Arc<std::sync::atomic::AtomicBool>>,
    pub(crate) result: Option<String>,
    pub memory_limit: usize,
    /// When the running call must be over.
    deadline: Option<Instant>,
    /// How much the hub's answers may still move the deadline.
    hub_time_left: Duration,
}

/// Why a call that ran past its deadline stopped.
#[derive(Debug, thiserror::Error)]
#[error("time is up")]
struct TimeUp;

/// Let the hub answer the plugin. The plugin does not pay for that time, but
/// the total is limited, so asking for ever ends too.
fn in_hub<T>(caller: &mut wasmtime::Caller<'_, HostData>, answer: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = answer();
    let data = caller.data_mut();
    let free = start.elapsed().min(data.hub_time_left);
    data.hub_time_left -= free;
    data.deadline = data.deadline.map(|deadline| deadline + free);
    result
}

impl wasmtime::ResourceLimiter for HostData {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> anyhow::Result<bool> {
        // Deny growth past the per-plugin memory cap (research R1).
        Ok(desired <= self.memory_limit)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> anyhow::Result<bool> {
        // Cap table elements (review R14): a plugin must not grow a table past
        // MAX_TABLE_ELEMENTS (each element costs a pointer's worth of host
        // memory, well outside the linear-memory cap).
        Ok(desired <= MAX_TABLE_ELEMENTS as usize)
    }

    fn instances(&self) -> usize {
        1
    }
    fn tables(&self) -> usize {
        10
    }
    fn memories(&self) -> usize {
        1
    }
}

/// Host function implementations supplied by the caller. Each is an `Arc`'d
/// closure so it can be cloned into the `'static` closures the Wasmtime linker
/// requires. The closures must be `Send + Sync`.
#[derive(Clone)]
pub struct HostFunctionSet {
    pub read_item: Arc<dyn Fn(&str, &str) -> Result<String, String> + Send + Sync>,
    pub propose_write:
        Arc<dyn Fn(&str, &str, &str, &str) -> Result<String, String> + Send + Sync>,
    pub network_request:
        Arc<dyn Fn(&str, &str, &str, &str) -> Result<String, String> + Send + Sync>,
    pub log: Arc<dyn Fn(&str, &str) + Send + Sync>,
    pub get_state: Arc<dyn Fn(&str, &str) -> Result<Vec<u8>, String> + Send + Sync>,
    pub set_state: Arc<dyn Fn(&str, &str, &[u8]) -> Result<(), String> + Send + Sync>,
}

/// Register the host functions with REAL guest-memory marshalling (T041).
///
/// Each result-returning host function reads its `(ptr, len)` string arguments
/// from guest linear memory (bounds-checked via the abi layer), invokes the
/// supplied `HostFunctionSet` closure, and writes the result back into a
/// guest-allocated buffer (via the guest's `alloc`) through the out-params,
/// returning an i32 status (0 = ok, nonzero = error — abi::host_error_status).
/// An out-of-range guest pointer is a typed abi error surfaced as a nonzero
/// status, never a panic (Principle III).
///
/// Signatures (contracts/wasm-abi.md):
/// - `host_read_item(item_ptr, item_len, scope_ptr, scope_len, out_ptr_ptr, out_len_ptr) -> i32`
/// - `host_propose_write(target_ptr, target_len, path_ptr, path_len, content_ptr, content_len, out_ptr_ptr, out_len_ptr) -> i32`
/// - `host_network_request(url_ptr, url_len, method_ptr, method_len, body_ptr, body_len, out_ptr_ptr, out_len_ptr) -> i32`
/// - `host_network_request_with_headers(url_ptr, url_len, method_ptr, method_len, headers_ptr, headers_len, body_ptr, body_len, out_ptr_ptr, out_len_ptr) -> i32`
///   (host API 1.2.0; the headers are a JSON object of strings)
/// - `host_log(level_ptr, level_len, msg_ptr, msg_len)`
/// - `host_get_state(key_ptr, key_len, out_ptr_ptr, out_len_ptr) -> i32`
/// - `host_set_state(key_ptr, key_len, val_ptr, val_len) -> i32`
fn register_host_functions(
    linker: &mut Linker<HostData>,
    host: HostFunctionSet,
) -> Result<(), SandboxError> {
    use crate::abi::{read_guest_string, write_guest_buffer, AbiError};

    // Helper: write an out-param pair (ptr, len) into guest memory at the
    // given out-pointer addresses. Bounds-checked via Memory::write.
    fn write_out_params(
        caller: &mut wasmtime::Caller<'_, HostData>,
        out_ptr_ptr: i32,
        out_len_ptr: i32,
        ptr: i32,
        len: i32,
    ) -> Result<(), AbiError> {
        let memory = caller
            .get_export("memory")
            .and_then(|e| match e {
                wasmtime::Extern::Memory(m) => Some(m),
                _ => None,
            })
            .ok_or(AbiError::MissingExport("memory".into()))?;
        memory
            .write(&mut *caller, out_ptr_ptr as usize, &ptr.to_le_bytes())
            .map_err(|e| AbiError::Memory(format!("out_ptr_ptr write: {e}")))?;
        memory
            .write(&mut *caller, out_len_ptr as usize, &len.to_le_bytes())
            .map_err(|e| AbiError::Memory(format!("out_len_ptr write: {e}")))?;
        Ok(())
    }

    // host_log(level_ptr, level_len, msg_ptr, msg_len) — fire-and-forget.
    linker.func_wrap("host", "host_result", |mut caller:wasmtime::Caller<'_,HostData>,ptr:i32,len:i32|->anyhow::Result<i32>{
        anyhow::ensure!(caller.data().result.is_none() && (1..=2_097_152).contains(&len),"Invalid or duplicate result");
        let value=read_guest_string(&mut caller,ptr,len).map_err(|_|anyhow::anyhow!("Invalid result buffer"))?;
        caller.data_mut().result=Some(value);
        Ok(0)
    }).map_err(|e| SandboxError::Load(e.to_string()))?;
    let log = host.log.clone();
    linker
        .func_wrap(
            "host",
            "host_log",
            move |mut caller: wasmtime::Caller<'_, HostData>,
                  level_ptr: i32,
                  level_len: i32,
                  msg_ptr: i32,
                  msg_len: i32| {
                let level = read_guest_string(&mut caller, level_ptr, level_len).unwrap_or_default();
                let msg = read_guest_string(&mut caller, msg_ptr, msg_len).unwrap_or_default();
                log(&level, &msg);
            },
        )
        .map_err(|e| SandboxError::Load(e.to_string()))?;

    // host_read_item(item_ptr, item_len, scope_ptr, scope_len, out_ptr_ptr, out_len_ptr) -> i32
    let read_item = host.read_item.clone();
    linker
        .func_wrap(
            "host",
            "host_read_item",
            move |mut caller: wasmtime::Caller<'_, HostData>,
                  item_ptr: i32,
                  item_len: i32,
                  scope_ptr: i32,
                  scope_len: i32,
                  out_ptr_ptr: i32,
                  out_len_ptr: i32|
                  -> i32 {
                let item = match read_guest_string(&mut caller, item_ptr, item_len) {
                    Ok(s) => s,
                    Err(_) => return 1, // memory error -> generic status
                };
                let scope = read_guest_string(&mut caller, scope_ptr, scope_len).unwrap_or_default();
                match in_hub(&mut caller, || (read_item)(&item, &scope)) {
                    Ok(json) => {
                        match write_guest_buffer(&mut caller, json.as_bytes()) {
                            Ok(ptr) => {
                                let _ = write_out_params(
                                    &mut caller, out_ptr_ptr, out_len_ptr, ptr, json.len() as i32,
                                );
                                0
                            }
                            Err(_) => 1,
                        }
                    }
                    Err(error) => crate::abi::error_text_status(&error),
                }
            },
        )
        .map_err(|e| SandboxError::Load(e.to_string()))?;

    // host_propose_write(target_ptr, target_len, path_ptr, path_len, content_ptr, content_len, out_ptr_ptr, out_len_ptr) -> i32
    let propose_write = host.propose_write.clone();
    linker
        .func_wrap(
            "host",
            "host_propose_write",
            move |mut caller: wasmtime::Caller<'_, HostData>,
                  target_ptr: i32,
                  target_len: i32,
                  path_ptr: i32,
                  path_len: i32,
                  content_ptr: i32,
                  content_len: i32,
                  out_ptr_ptr: i32,
                  out_len_ptr: i32|
                  -> i32 {
                let target = read_guest_string(&mut caller, target_ptr, target_len).unwrap_or_default();
                let path = read_guest_string(&mut caller, path_ptr, path_len).unwrap_or_default();
                let content = read_guest_string(&mut caller, content_ptr, content_len).unwrap_or_default();
                match in_hub(&mut caller, || (propose_write)(&target, &path, &content, "")) {
                    Ok(json) => {
                        match write_guest_buffer(&mut caller, json.as_bytes()) {
                            Ok(ptr) => {
                                let _ = write_out_params(
                                    &mut caller, out_ptr_ptr, out_len_ptr, ptr, json.len() as i32,
                                );
                                0
                            }
                            Err(_) => 1,
                        }
                    }
                    Err(error) => crate::abi::error_text_status(&error),
                }
            },
        )
        .map_err(|e| SandboxError::Load(e.to_string()))?;

    // host_network_request(url_ptr, url_len, method_ptr, method_len, body_ptr, body_len, out_ptr_ptr, out_len_ptr) -> i32
    // host_network_request_with_headers: the same, with a JSON object of
    // request headers before the body. Added in host API 1.2.0.
    fn answer_network(
        caller: &mut wasmtime::Caller<'_, HostData>,
        network_request: &dyn Fn(&str, &str, &str, &str) -> Result<String, String>,
        [url, method, headers, body]: [(i32, i32); 4],
        (out_ptr_ptr, out_len_ptr): (i32, i32),
    ) -> i32 {
        let mut text = |(ptr, len)| read_guest_string(caller, ptr, len);
        let (Ok(url), Ok(method), Ok(headers), Ok(body)) =
            (text(url), text(method), text(headers), text(body))
        else {
            return 1;
        };
        let json = match in_hub(caller, || network_request(&url, &method, &headers, &body)) {
            Ok(json) => json,
            Err(error) => return crate::abi::error_text_status(&error),
        };
        match write_guest_buffer(caller, json.as_bytes()) {
            Ok(ptr) => {
                let _ = write_out_params(caller, out_ptr_ptr, out_len_ptr, ptr, json.len() as i32);
                0
            }
            Err(_) => 1,
        }
    }
    let network_request = host.network_request.clone();
    linker
        .func_wrap(
            "host",
            "host_network_request",
            move |mut caller: wasmtime::Caller<'_, HostData>,
                  url: i32, url_len: i32, method: i32, method_len: i32, body: i32, body_len: i32,
                  out: i32, out_len: i32|
                  -> i32 {
                let texts = [(url, url_len), (method, method_len), (0, 0), (body, body_len)];
                answer_network(&mut caller, &*network_request, texts, (out, out_len))
            },
        )
        .map_err(|e| SandboxError::Load(e.to_string()))?;
    let network_request = host.network_request.clone();
    linker
        .func_wrap(
            "host",
            "host_network_request_with_headers",
            move |mut caller: wasmtime::Caller<'_, HostData>,
                  url: i32, url_len: i32, method: i32, method_len: i32,
                  headers: i32, headers_len: i32, body: i32, body_len: i32,
                  out: i32, out_len: i32|
                  -> i32 {
                let texts = [(url, url_len), (method, method_len), (headers, headers_len), (body, body_len)];
                answer_network(&mut caller, &*network_request, texts, (out, out_len))
            },
        )
        .map_err(|e| SandboxError::Load(e.to_string()))?;

    // host_get_state(key_ptr, key_len, out_ptr_ptr, out_len_ptr) -> i32
    let get_state = host.get_state.clone();
    linker
        .func_wrap(
            "host",
            "host_get_state",
            move |mut caller: wasmtime::Caller<'_, HostData>,
                  key_ptr: i32,
                  key_len: i32,
                  out_ptr_ptr: i32,
                  out_len_ptr: i32|
                  -> i32 {
                let key = read_guest_string(&mut caller, key_ptr, key_len).unwrap_or_default();
                match in_hub(&mut caller, || (get_state)("", &key)) {
                    Ok(bytes) => {
                        match write_guest_buffer(&mut caller, &bytes) {
                            Ok(ptr) => {
                                let _ = write_out_params(
                                    &mut caller, out_ptr_ptr, out_len_ptr, ptr, bytes.len() as i32,
                                );
                                0
                            }
                            Err(_) => 1,
                        }
                    }
                    Err(error) => crate::abi::error_text_status(&error),
                }
            },
        )
        .map_err(|e| SandboxError::Load(e.to_string()))?;

    // host_set_state(key_ptr, key_len, val_ptr, val_len) -> i32
    let set_state = host.set_state.clone();
    linker
        .func_wrap(
            "host",
            "host_set_state",
            move |mut caller: wasmtime::Caller<'_, HostData>,
                  key_ptr: i32,
                  key_len: i32,
                  val_ptr: i32,
                  val_len: i32|
                  -> i32 {
                let key = read_guest_string(&mut caller, key_ptr, key_len).unwrap_or_default();
                // Read the value bytes from guest memory (bounds-checked).
                let memory = match caller.get_export("memory") {
                    Some(wasmtime::Extern::Memory(m)) => m,
                    _ => return 1,
                };
                if val_len.max(0) as usize > memory.data_size(&mut caller) {
                    return 1; // checked before the hub allocates the buffer
                }
                let mut buf = vec![0u8; val_len.max(0) as usize];
                if val_len > 0 {
                    if memory
                        .read(&mut caller, val_ptr as usize, &mut buf)
                        .is_err()
                    {
                        return 1;
                    }
                }
                match in_hub(&mut caller, || (set_state)("", &key, &buf)) {
                    Ok(()) => 0,
                    Err(error) => crate::abi::error_text_status(&error),
                }
            },
        )
        .map_err(|e| SandboxError::Load(e.to_string()))?;

    Ok(())
}

/// The two functions that only do something during a job. They are always
/// linked, so a plugin that offers a folder action loads like any other;
/// outside a job they answer "permission denied".
///
/// - `host_document_write(section_ptr, section_len, html_ptr, html_len) -> i32`
/// - `host_report_progress(done, total) -> i32`
fn register_job_functions(
    linker: &mut Linker<HostData>,
    job: Option<JobLink>,
) -> Result<(), SandboxError> {
    use crate::abi::{host_error_status, read_guest_string};
    use crate::types::HostError;

    fn status(result: Result<(), HostError>) -> i32 {
        result.map_or_else(|error| host_error_status(&error), |()| 0)
    }

    let writer = job.clone();
    linker
        .func_wrap(
            "host",
            "host_document_write",
            move |mut caller: wasmtime::Caller<'_, HostData>,
                  section_ptr: i32,
                  section_len: i32,
                  html_ptr: i32,
                  html_len: i32|
                  -> i32 {
                let Some(job) = &writer else {
                    return host_error_status(&HostError::PermissionDenied);
                };
                let section = read_guest_string(&mut caller, section_ptr, section_len);
                let html = read_guest_string(&mut caller, html_ptr, html_len);
                match (section, html) {
                    (Ok(section), Ok(html)) => status(in_hub(&mut caller, || job.write_document(&section, &html))),
                    _ => {
                        job.refuse(HostError::PluginError("unreadable document piece".into()));
                        1
                    }
                }
            },
        )
        .map_err(|e| SandboxError::Load(e.to_string()))?;

    linker
        .func_wrap(
            "host",
            "host_report_progress",
            move |mut caller: wasmtime::Caller<'_, HostData>, done: i32, total: i32| -> i32 {
                match &job {
                    Some(job) => {
                        let (done, total) = (done.max(0) as u32, total.max(0) as u32);
                        status(in_hub(&mut caller, || job.report_progress(done, total)))
                    }
                    None => host_error_status(&HostError::PermissionDenied),
                }
            },
        )
        .map_err(|e| SandboxError::Load(e.to_string()))?;
    Ok(())
}

/// Fuel budget per invocation (review R1).
///
/// Wasmtime fuel is a deterministic instruction-cost unit, not a clock. The
/// budget is generous, so a normal handler finishes far under it while a
/// runaway loop exhausts it and traps with `Trap::OutOfFuel`.
pub const FUEL_PER_INVOCATION: u64 = 2_000_000_000;

/// Call into the plugin with a fresh fuel budget and `timeout` on the clock.
/// Running out of either stops the plugin and is a `SandboxError::Timeout`.
/// Every call the hub makes into a plugin goes through here.
pub(crate) fn call_guest(
    ctx: &mut StoreContext,
    func: &wasmtime::Func,
    params: &[wasmtime::Val],
    results: &mut [wasmtime::Val],
    timeout: Duration,
) -> Result<(), SandboxError> {
    ctx.store
        .set_fuel(FUEL_PER_INVOCATION)
        .map_err(|e| SandboxError::Invocation(e.to_string()))?;
    let data = ctx.store.data_mut();
    data.deadline = Some(Instant::now() + timeout);
    data.hub_time_left = timeout * HUB_TIME_FACTOR;
    ctx.store.set_epoch_deadline(1);

    // The ticker makes the running code look at its own deadline, so calls
    // that share the engine don't stop each other. Dropping `done` ends it.
    let engine = ctx.store.engine().clone();
    let (done, stopped) = channel::<()>();
    std::thread::Builder::new()
        .name("plugin-clock".into())
        .spawn(move || {
            while stopped.recv_timeout(TICK) == Err(RecvTimeoutError::Timeout) {
                engine.increment_epoch();
            }
        })
        .map_err(|e| SandboxError::Invocation(e.to_string()))?;
    let result = func.call(&mut ctx.store, params, results);
    drop(done);

    // The top-level `to_string()` only shows the backtrace wrapper, so look at
    // the cause itself (review R1).
    result.map_err(|e| match e.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel) => SandboxError::Timeout(timeout.as_millis() as u64),
        Some(trap) => SandboxError::Invocation(format!("{trap:?}")),
        None if e.is::<TimeUp>() => SandboxError::Timeout(timeout.as_millis() as u64),
        None => SandboxError::Invocation(e.to_string()),
    })
}

/// Invoke an exported function with i32 args within the limits of
/// [`call_guest`]. Returns the first i32 result, or 0 when there is none.
pub fn invoke_handler(
    ctx: &mut StoreContext,
    _engine: &wasmtime::Engine,
    instance: &Instance,
    func_name: &str,
    args: &[i32],
    timeout: Duration,
) -> Result<i32, SandboxError> {
    let extern_ = instance
        .get_export(&mut ctx.store, func_name)
        .ok_or_else(|| SandboxError::MissingExport(func_name.to_string()))?;
    let func = match extern_ {
        Extern::Func(f) => f,
        _ => return Err(SandboxError::MissingExport(func_name.to_string())),
    };

    // Build the param/result buffers from the function's actual signature
    // (review R20): a fixed one-element result buffer fails for a handler that
    // returns nothing ("expected 0 results, got 1"). The fixture handlers take
    // (ptr, len) i32 pairs; we pass the supplied i32 args as i32 params and
    // allocate one result slot per declared i32 result.
    let func_ty = func.ty(&ctx.store);
    let param_count = func_ty.params().len();
    if args.len() != param_count {
        return Err(SandboxError::Invocation(format!(
            "handler '{func_name}' expects {param_count} args, got {}",
            args.len()
        )));
    }
    let params: Vec<wasmtime::Val> = args
        .iter()
        .map(|a| wasmtime::Val::I32(*a))
        .collect();
    // One result slot per declared result; a handler with no results gets an
    // empty buffer (review R20).
    let result_count = func_ty.results().len();
    let mut results: Vec<wasmtime::Val> = Vec::with_capacity(result_count);
    for _ in 0..result_count {
        results.push(wasmtime::Val::I32(0));
    }

    call_guest(ctx, &func, &params, &mut results, timeout)?;

    // Return the first i32 result if the handler produced one, else 0.
    match results.first() {
        Some(wasmtime::Val::I32(v)) => Ok(*v),
        _ => Ok(0),
    }
}