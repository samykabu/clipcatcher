//! Real-ABI integration tests (RS-8 T009).
//!
//! Exercises the wasm payload ABI (contracts/wasm-abi.md) against the committed
//! echo fixture so the ABI is tested by real tests, not skipped (review R2):
//! the fixture exports alloc/dealloc, verify_abi_exports accepts it, and a
//! payload written into guest memory via alloc round-trips through
//! Memory::write / Memory::read.

mod common;

use std::sync::Arc;

use clipperfeed_plugin_host::abi::{verify_abi_exports, ABI_REVISION};
use clipperfeed_plugin_host::sandbox::{HostFunctionSet, Sandbox};

use common::TestEnv;

/// Build a no-op HostFunctionSet (mirrors sandbox_tests).
fn test_host_functions() -> HostFunctionSet {
    HostFunctionSet {
        read_item: Arc::new(|_id, _scope| Ok("{}".to_string())),
        propose_write: Arc::new(|_t, _p, _c, _x| Ok("{}".to_string())),
        network_request: Arc::new(|_u, _m, _h, _b| Ok("{}".to_string())),
        log: Arc::new(|_level, _msg| {}),
        get_state: Arc::new(|_pid, _key| Ok(Vec::new())),
        set_state: Arc::new(|_pid, _key, _val| Ok(())),
    }
}

/// Resolve a fixture's committed .wasm (review R2: committed, never skip).
fn fixture_wasm(name: &str) -> std::path::PathBuf {
    let file = format!("{}.wasm", name.replace('-', "_"));
    let committed = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
        .join(&file);
    assert!(
        committed.exists(),
        "fixture wasm '{name}' is missing at {}; it must be committed",
        committed.display()
    );
    committed
}

#[test]
fn abi_revision_is_1x() {
    // The ABI revision is 1.0.0 for the whole v1 platform.
    assert!(ABI_REVISION.starts_with("1."));
}

#[test]
fn echo_fixture_exports_alloc_dealloc() {
    // The echo fixture is rebuilt against the real ABI: it exports alloc and
    // dealloc, so verify_abi_exports accepts it (contracts/wasm-abi.md: a guest
    // without alloc/dealloc is a load failure).
    let wasm = fixture_wasm("echo-plugin");
    let sandbox = Sandbox::load(&wasm).expect("echo-plugin compiles");
    let mut ctx = sandbox.create_store(test_host_functions()).expect("store");
    let instance = sandbox.instantiate(&mut ctx).expect("echo instantiates");
    verify_abi_exports(&mut ctx.store, &instance)
        .expect("echo fixture exports alloc/dealloc");
}

#[test]
fn payload_roundtrips_through_guest_alloc() {
    // A payload written into guest memory via the guest alloc export round-trips
    // through Memory::write / Memory::read (the real-ABI marshalling the host
    // uses to hand a payload to a plugin).
    let wasm = fixture_wasm("echo-plugin");
    let sandbox = Sandbox::load(&wasm).expect("echo-plugin compiles");
    let mut ctx = sandbox.create_store(test_host_functions()).expect("store");
    let instance = sandbox.instantiate(&mut ctx).expect("echo instantiates");

    // The engine consumes fuel; a fresh store has no fuel, so set a budget
    // before any guest call (the same requirement dispatch_command handles).
    ctx.store
        .set_fuel(clipperfeed_plugin_host::sandbox::FUEL_PER_INVOCATION)
        .expect("set fuel");

    // Fetch the guest alloc export and call it to allocate a buffer.
    use wasmtime::{Extern, Val};
    let alloc = match instance.get_export(&mut ctx.store, "alloc") {
        Some(Extern::Func(f)) => f,
        _ => panic!("echo fixture must export alloc"),
    };
    let payload = b"{\"hello\":\"world\",\"n\":42}";
    let mut results = [Val::I32(0)];
    alloc
        .call(&mut ctx.store, &[Val::I32(payload.len() as i32)], &mut results)
        .expect("guest alloc call");
    let ptr = match results[0] {
        Val::I32(v) => v,
        _ => panic!("alloc did not return i32"),
    };
    assert!(ptr > 0, "alloc returned a non-positive pointer ({ptr})");

    // Write the payload into guest memory at the allocated pointer, then read
    // it back and compare (the round-trip the host relies on).
    let memory = match instance.get_export(&mut ctx.store, "memory") {
        Some(Extern::Memory(m)) => m,
        _ => panic!("echo fixture must export memory"),
    };
    memory
        .write(&mut ctx.store, ptr as usize, payload)
        .expect("write payload into guest memory");
    let mut readback = vec![0u8; payload.len()];
    memory
        .read(&mut ctx.store, ptr as usize, &mut readback)
        .expect("read payload back from guest memory");
    assert_eq!(readback, payload, "payload round-trip mismatch");
}
