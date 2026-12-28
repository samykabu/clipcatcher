//! Echo Plugin — F11 test fixture (T008).
//!
//! A minimal plugin used to validate the plugin platform contract. It exports
//! the standard lifecycle/event handlers the hub invokes. This fixture is NOT
//! shipped as a product plugin (FR-012); it lives under tests/fixtures and is
//! built separately to `wasm32-unknown-unknown`.
//!
//! Build:
//!   cd crates/plugin-host/tests/fixtures/echo-plugin
//!   cargo build --release --target wasm32-unknown-unknown
//!   (output: target/wasm32-unknown-unknown/release/echo_plugin.wasm)

/// Called once when the plugin is loaded. Receives the host API version string
/// (as a raw pointer + length into the host's memory in the real ABI; the
/// fixture simply acknowledges). Returns 0 on success.
#[no_mangle]
pub extern "C" fn init(_host_api_version_ptr: i32, _host_api_version_len: i32) -> i32 {
    0
}

/// Called when a clip is saved. Payload is JSON (ptr+len). Fixture returns 0.
#[no_mangle]
pub extern "C" fn on_clip_saved(_payload_ptr: i32, _payload_len: i32) -> i32 {
    0
}

/// Called when a clip is classified. Fixture returns 0.
#[no_mangle]
pub extern "C" fn on_clip_classified(_payload_ptr: i32, _payload_len: i32) -> i32 {
    0
}

/// Called when a feed item is upserted. Fixture returns 0.
#[no_mangle]
pub extern "C" fn on_feed_item_upserted(_payload_ptr: i32, _payload_len: i32) -> i32 {
    0
}

/// Command contribution handler (RS-8 T045). Wires to the manifest command
/// "echo" via the export convention `on_<name with underscores>`
/// (`command_export_name("echo")` -> `on_echo`). The payload is JSON (ptr+len);
/// the fixture acknowledges with 0.
#[no_mangle]
pub extern "C" fn on_echo(_payload_ptr: i32, _payload_len: i32) -> i32 {
    0
}

// --- Guest ABI allocator (RS-8 T009 / wasm-abi contract) --------------------
//
// The host writes a command/event payload into guest memory by calling `alloc`
// (contracts/wasm-abi.md: `alloc (len: i32) -> ptr`, `dealloc (ptr, len)`).
// This fixture allocates from the wasm heap (the same allocator the other
// fixtures rely on for `Vec`), so the host's `Memory::write(ptr, bytes)` lands
// in real linear memory. A production plugin would use its own allocator; a
// test fixture only needs the exports to exist and round-trip.

use std::alloc::{alloc as heap_alloc, dealloc as heap_dealloc, Layout};

/// Allocate `len` bytes on the wasm heap; return the pointer (wasm-abi
/// `alloc`). Returns -1 on allocation failure (the host treats a negative
/// pointer as a typed error).
#[no_mangle]
pub extern "C" fn alloc(len: i32) -> i32 {
    let len = len as usize;
    if len == 0 {
        return 0;
    }
    // Layout with align 1 is sufficient for a byte payload.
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
