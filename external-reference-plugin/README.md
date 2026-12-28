# ClipCatcher Reference Plugin (RS-8 exit gate)

An external reference plugin built OUTSIDE the ClipCatcher Rust workspace
against the published SDK/ABI (`contracts/wasm-abi.md`). It exists to prove
the platform works for a third party targeting only the contract
(FR-018 / research R10). It is NOT a product plugin (F11 FR-012).

## Build

```powershell
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown
```

Output: `target/wasm32-unknown-unknown/release/reference_plugin.wasm` — the
validation harness (`crates/plugin-host/tests/external_reference_tests.rs`)
uses the committed `reference_plugin.wasm` at the top of this folder and
rebuilds it from `target/` if the committed file is absent.

## Validate

```powershell
cargo test -p clipperfeed-plugin-host --test external_reference_tests
```

The harness installs the plugin from this directory, enables it, triggers an
event, dispatches the `ping` command, makes a host call, and uninstalls it —
with trust verification (sign + publish to a local catalog).
