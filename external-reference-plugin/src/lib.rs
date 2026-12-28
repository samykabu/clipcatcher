//! ClipCatcher Reference Plugin — RS-8 exit gate (FR-018).
//!
//! An EXTERNAL reference plugin: built outside the ClipCatcher Rust workspace
//! against the published SDK/ABI (contracts/wasm-abi.md), so the platform is
//! proven for a third party targeting only the contract. NOT a product plugin
//! (F11 FR-012) — only its source and the validation harness are committed.
//!
//! Build:
//!   cd external-reference-plugin
//!   cargo build --release --target wasm32-unknown-unknown
//! Output: target/wasm32-unknown-unknown/release/reference_plugin.wasm
//! (committed at external-reference-plugin/reference_plugin.wasm)

// --- Guest ABI allocator (contracts/wasm-abi.md: alloc (len: i32) -> ptr,
// dealloc (ptr, len)). The host writes event/command payloads into guest
// memory via alloc; the plugin reads them and calls host functions back. ---

use std::alloc::{alloc as heap_alloc, dealloc as heap_dealloc, Layout};

/// Allocate `len` bytes on the wasm heap; return the pointer (wasm-abi
/// `alloc`). Returns -1 on failure (the host treats a negative pointer as a
/// typed error).
#[no_mangle]
pub extern "C" fn alloc(len: i32) -> i32 {
    let len = len as usize;
    if len == 0 {
        return 0;
    }
    let layout = match Layout::from_size_align(len, 1) {
        Ok(l) => l,
        Err(_) => return -1,
    };
    unsafe { heap_alloc(layout) as i32 }
}

/// Free a buffer returned by `alloc` (wasm-abi `dealloc`).
#[no_mangle]
pub extern "C" fn dealloc(ptr: i32, len: i32) {
    let ptr = ptr as usize;
    let len = len as usize;
    if ptr == 0 || len == 0 {
        return;
    }
    let layout = match Layout::from_size_align(len, 1) {
        Ok(l) => l,
        Err(_) => return,
    };
    unsafe { heap_dealloc(ptr as *mut u8, layout) }
}

/// Called once when the plugin is loaded. Returns 0 on success.
#[no_mangle]
pub extern "C" fn init(_host_api_version_ptr: i32, _host_api_version_len: i32) -> i32 {
    0
}

/// Called when a clip is saved. Payload is JSON (ptr+len). The reference
/// plugin acknowledges with 0.
#[no_mangle]
pub extern "C" fn on_clip_saved(_payload_ptr: i32, _payload_len: i32) -> i32 {
    0
}

/// Command contribution handler (RS-8 T045): the manifest command "ping" wires
/// to this export via `on_<name with underscores>`. Returns 0 on success.
#[no_mangle]
pub extern "C" fn on_ping(_payload_ptr: i32, _payload_len: i32) -> i32 {
    0
}
