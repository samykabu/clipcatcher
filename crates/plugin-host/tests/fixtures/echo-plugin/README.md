# Echo Plugin — F11 test fixture

Minimal fixture plugin used to validate the ClipCatcher plugin platform
contract (T008). **NOT shipped as a product plugin** (FR-012) — it lives under
`crates/plugin-host/tests/fixtures/` purely for testing.

## Build

Requires the `wasm32-unknown-unknown` Rust target:

```powershell
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown
```

Output: `target/wasm32-unknown-unknown/release/echo_plugin.wasm` (referenced by
`manifest.json` as `entryPoint`).

The `target/` directory is git-ignored; the `.wasm` is a build artifact.