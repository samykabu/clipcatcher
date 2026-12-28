//! WASI probe — F11 test fixture (SC-005, review R22).
//!
//! Imports several WASI functions across the file and socket categories
//! (`proc_exit`, `path_open`, `sock_shutdown`) so the compiled module carries
//! unresolved WASI imports. The plugin sandbox does NOT link WASI
//! (deny-by-default, research R1), so instantiating this module in the sandbox
//! must FAIL — that failure is the denial of unsandboxed file and network I/O.
//! Review R22 asked for more than just `proc_exit`: file-open and
//! network-connect attempts are represented here.
//!
//! Note: a *logged* violation (US3 AS6) requires the runtime to know the
//! pluginId at instantiation time; that logging belongs to the runtime wiring
//! (R3, deferred). This fixture proves the denial itself.
//!
//! Build:
//!   cargo build --release --target wasm32-unknown-unknown

// Declare WASI imports across categories. These are real wasi_snapshot_preview1
// symbols; because the sandbox provides no WASI, resolution fails at
// instantiation (denying unsandboxed file + socket I/O).
#[link(wasm_import_module = "wasi_snapshot_preview1")]
extern "C" {
    fn proc_exit(code: i32) -> !;
    fn path_open(
        fd: i32,
        dirflags: i32,
        path: i32,
        path_len: i32,
        oflags: i32,
        fs_rights_base: i64,
        fs_rights_inheriting: i64,
        fdflags: i32,
        opened_fd: i32,
    ) -> i32;
    fn sock_shutdown(sd: i32, how: i32) -> i32;
}

/// A handler that would call the WASI imports if they could resolve. The
/// sandbox prevents instantiation before this ever runs.
#[no_mangle]
pub extern "C" fn on_clip_saved(_payload_ptr: i32, _payload_len: i32) -> i32 {
    unsafe {
        // Attempt a file open and a socket shutdown; both are denied because
        // WASI is not linked.
        let _ = path_open(3, 0, 0, 0, 0, 0, 0, 0, 0);
        let _ = sock_shutdown(0, 0);
        proc_exit(0)
    }
}