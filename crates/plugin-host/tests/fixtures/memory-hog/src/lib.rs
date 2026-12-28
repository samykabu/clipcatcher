//! Memory hog — F11 test fixture (SC-004).
//!
//! Allocates linear memory well past the sandbox's per-plugin memory cap
//! (16 MiB, research R1). The sandbox's ResourceLimiter denies the growth, so
//! the allocation fails / the invocation is contained — the hub stays
//! responsive.
//!
//! Build:
//!   cargo build --release --target wasm32-unknown-unknown

/// Allocate ~32 MiB (double the 16 MiB cap). The ResourceLimiter should deny
/// the growth past the cap, causing an allocation failure or a trap that the
/// hub contains.
#[no_mangle]
pub extern "C" fn on_clip_saved(_payload_ptr: i32, _payload_len: i32) -> i32 {
    // 32 MiB in bytes; grows linear memory in 64 KiB pages.
    let cap = 32 * 1024 * 1024;
    let mut buf: Vec<u8> = Vec::with_capacity(cap);
    // Touch the memory so the allocator must actually grow it.
    for i in 0..cap {
        buf.push((i & 0xff) as u8);
    }
    // Return a sentinel so the caller can observe completion (if it got here).
    buf.len() as i32
}