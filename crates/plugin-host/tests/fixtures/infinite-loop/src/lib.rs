//! Infinite loop — F11 test fixture (review R1 / SC-004).
/// An unconditional infinite loop. Without a CPU/fuel limit this would run
/// forever; with the fuel budget it traps with `Trap::OutOfFuel`.
#[no_mangle]
pub extern "C" fn on_clip_saved(_payload_ptr: i32, _payload_len: i32) -> i32 {
    loop {}
}
