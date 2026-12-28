//! Wasm payload ABI (RS-8 / F11 T041).
//!
//! Defines how a plugin (guest) and the hub (host) exchange strings and
//! structured payloads across the Wasmtime boundary (contracts/wasm-abi.md).
//! This formalises the raw i32 ptr/len placeholders the shipped runtime passed
//! today into a real, bounded contract:
//!
//! - Guest exports `alloc(len) -> ptr`, `dealloc(ptr, len)`, `init(api_ptr,
//!   api_len) -> i32`, and event/command handlers `on_*(ptr, len) -> i32`.
//! - Strings and structured payloads cross as `(ptr: i32, len: i32)` pairs
//!   pointing into guest linear memory.
//! - The host reads/writes guest memory through the guest's exported `memory`
//!   with explicit bounds checks (`Memory::read`/`Memory::write` return a
//!   typed `MemoryAccessError` on an out-of-range access); an out-of-range
//!   pointer is a typed `AbiError::Memory`, never a panic (Principle III: no
//!   crash, typed outcome).
//!
//! `ABI_REVISION` is published in the contract; a plugin built against a
//! different revision (detected by a mismatched export set or a bad `init`
//! handshake) is refused with typed `AbiError::AbiMismatch`, not a crash.

use wasmtime::{Caller, Extern, Instance};

use crate::types::HostError;

/// The ABI revision this host implements (contracts/wasm-abi.md).
pub const ABI_REVISION: &str = "1.0.0";

/// Errors from the ABI marshalling layer.
#[derive(Debug, thiserror::Error)]
pub enum AbiError {
    #[error("abi mismatch: {0}")]
    AbiMismatch(String),
    #[error("guest memory error: {0}")]
    Memory(String),
    #[error("missing guest export: {0}")]
    MissingExport(String),
    #[error("guest trap: {0}")]
    Trap(String),
}

/// Read a `(ptr: i32, len: i32)` string from guest linear memory with an
/// explicit bounds check. A negative pointer/length or an out-of-range access
/// is a typed `AbiError::Memory`, never a panic.
///
/// `caller` supplies the guest context (it implements `AsContext`); the memory
/// export is fetched per call via `Caller::get_export` (the shipped design
/// instantiates a fresh store per invocation).
pub fn read_guest_string<S>(
    caller: &mut Caller<'_, S>,
    ptr: i32,
    len: i32,
) -> Result<String, AbiError> {
    if ptr < 0 || len < 0 {
        return Err(AbiError::Memory(format!(
            "negative pointer/length (ptr={ptr}, len={len})"
        )));
    }
    let memory = guest_memory(caller)?;
    let mem_size = memory.data_size(&mut *caller);
    // Check before allocating: the guest chooses `len`, and it must not make
    // the hub reserve 2 GB for a string that can't exist.
    if (ptr as usize).saturating_add(len as usize) > mem_size {
        return Err(AbiError::Memory(format!(
            "out-of-bounds read (ptr={ptr}, len={len}, memory={mem_size} bytes)"
        )));
    }
    let mut buf = vec![0u8; len as usize];
    memory
        .read(&mut *caller, ptr as usize, &mut buf)
        .map_err(|e| {
            AbiError::Memory(format!(
                "out-of-bounds read (ptr={ptr}, len={len}, memory={mem_size} bytes): {e}"
            ))
        })?;
    String::from_utf8(buf).map_err(|e| {
        AbiError::Memory(format!("guest string is not valid UTF-8: {e}"))
    })
}

/// Write a byte slice into guest memory by calling the guest's `alloc(len)`,
/// copying the bytes in, and returning the allocated pointer. The guest is
/// responsible for eventually `dealloc`ing the buffer (the ABI contract asks
/// the guest to free host-written buffers; the host does not call dealloc on
/// the guest's behalf — that would re-enter the guest mid-call).
pub fn write_guest_buffer<S>(
    caller: &mut Caller<'_, S>,
    bytes: &[u8],
) -> Result<i32, AbiError> {
    let alloc = guest_func(caller, "alloc")?;
    // Fetch the memory handle BEFORE the alloc call (Memory is Copy and does
    // not borrow the caller, so it stays valid across the call).
    let memory = guest_memory(caller)?;
    // Allocate len bytes in the guest.
    let mut results = [wasmtime::Val::I32(0)];
    alloc
        .call(&mut *caller, &[wasmtime::Val::I32(bytes.len() as i32)], &mut results)
        .map_err(|e| AbiError::Trap(format!("guest alloc trap: {e}")))?;
    let ptr = match results[0] {
        wasmtime::Val::I32(v) => v,
        _ => return Err(AbiError::AbiMismatch("alloc did not return i32".into())),
    };
    if ptr < 0 {
        return Err(AbiError::Memory(format!(
            "guest alloc returned a negative pointer ({ptr})"
        )));
    }
    // Copy the bytes into the guest buffer (bounds-checked via Memory::write).
    memory
        .write(&mut *caller, ptr as usize, bytes)
        .map_err(|e| {
            AbiError::Memory(format!(
                "alloc returned an out-of-bounds pointer ({ptr}, len={}): {e}",
                bytes.len()
            ))
        })?;
    Ok(ptr)
}

/// Write a result JSON string into guest memory via `alloc` and return the
/// `(ptr, len)` pair to store through an out-param.
pub fn write_guest_result<S>(
    caller: &mut Caller<'_, S>,
    json: &str,
) -> Result<(i32, i32), AbiError> {
    let bytes = json.as_bytes();
    let ptr = write_guest_buffer(caller, bytes)?;
    Ok((ptr, bytes.len() as i32))
}

/// Fetch the guest's exported `memory` (linear memory) via
/// `Caller::get_export`. A missing memory export is a typed
/// `AbiError::MissingExport`.
fn guest_memory<S>(caller: &mut Caller<'_, S>) -> Result<wasmtime::Memory, AbiError> {
    match caller.get_export("memory") {
        Some(Extern::Memory(m)) => Ok(m),
        Some(_) => Err(AbiError::MissingExport(
            "'memory' export is not a linear memory".into(),
        )),
        None => Err(AbiError::MissingExport("memory".into())),
    }
}

/// Fetch a guest-exported function by name via `Caller::get_export`. A
/// missing/non-function export is a typed `AbiError::MissingExport`.
fn guest_func<S>(caller: &mut Caller<'_, S>, name: &str) -> Result<wasmtime::Func, AbiError> {
    match caller.get_export(name) {
        Some(Extern::Func(f)) => Ok(f),
        Some(_) => Err(AbiError::MissingExport(format!(
            "'{name}' export is not a function"
        ))),
        None => Err(AbiError::MissingExport(name.into())),
    }
}

/// Map a `HostError` to the i32 status code the host function returns to the
/// guest (contracts/wasm-abi.md: 0 = ok, nonzero = error). The guest reads the
/// result buffer for the typed error detail; the status code is the fast path.
pub fn host_error_status(err: &HostError) -> i32 {
    match err {
        HostError::PermissionDenied => 1,
        HostError::NotFound => 2,
        HostError::VaultUnavailable => 3,
        HostError::QuotaExceeded => 4,
        HostError::UrlNotAllowed => 5,
        HostError::Timeout => 6,
        HostError::ResponseTooLarge => 7,
        HostError::NetworkError => 8,
        HostError::StateCorrupt => 9,
        HostError::PluginError(_) => 10,
        HostError::InvalidTarget => 11,
        HostError::Cancelled => 12,
    }
}

/// The status for a host-function closure's error text, which is the `Debug`
/// form of a `HostError`. Anything else keeps the old generic status 1.
pub(crate) fn error_text_status(text: &str) -> i32 {
    if text.starts_with("PluginError") {
        return host_error_status(&HostError::PluginError(String::new()));
    }
    [
        HostError::NotFound,
        HostError::VaultUnavailable,
        HostError::QuotaExceeded,
        HostError::UrlNotAllowed,
        HostError::Timeout,
        HostError::ResponseTooLarge,
        HostError::NetworkError,
        HostError::StateCorrupt,
        HostError::InvalidTarget,
        HostError::Cancelled,
    ]
    .iter()
    .find(|error| format!("{error:?}") == text)
    .map_or(1, host_error_status)
}

/// Verify the guest exports the ABI-required functions (`alloc`, `dealloc`).
/// A missing allocator is a LOAD failure (the ABI contract requires it). Used
/// at instantiate time by the runtime (`Instance::get_export` takes the store
/// context + name; `Instance` has no generic parameters in wasmtime 36).
pub fn verify_abi_exports(store: &mut impl wasmtime::AsContextMut, instance: &Instance) -> Result<(), AbiError> {
    for name in ["alloc", "dealloc"] {
        // `instance.get_export` takes the context by value (it caches lazily),
        // so reborrow `store` per iteration instead of moving it.
        match instance.get_export(&mut *store, name) {
            Some(Extern::Func(_)) => {}
            Some(_) => {
                return Err(AbiError::MissingExport(format!(
                    "'{name}' export is not a function"
                )));
            }
            None => return Err(AbiError::MissingExport(name.into())),
        }
    }
    Ok(())
}
