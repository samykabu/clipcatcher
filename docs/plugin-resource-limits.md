# Plugin resource limits

These are the limits for plugins running in the ClipCatcher hub sandbox. The
values are in `crates/plugin-host/src/sandbox.rs`, `state.rs` and `broker.rs`.
The hub enforces them unless the table says otherwise: a plugin that exceeds a
limit gets an error or is stopped, and the hub keeps running. The SDK's harness
has the sandbox values in `ABI_RESOURCE_LIMITS`
(`packages/plugin-sdk/src/test-harness.ts`).

## Per-invocation limits (sandbox)

| Limit | Constant | Value | Enforcement |
| --- | --- | --- | --- |
| Fuel budget (CPU) | `FUEL_PER_INVOCATION` | 2,000,000,000 fuel units | Deterministic fuel budget set before every guest call. Exhaustion traps with `Trap::OutOfFuel`, mapped to a typed timeout (`SandboxError::Timeout`). |
| Wall-clock timeout | `INVOCATION_TIMEOUT_MS` | 5,000 ms | A running call looks at the clock every 50 ms and is stopped when its time is up (`SandboxError::Timeout`). Time the hub needs to answer the plugin is not counted, up to `HUB_TIME_FACTOR` (6) times the timeout per call. |
| Wall-clock timeout of a job step | `JOB_STEP_TIMEOUT_MS` | 30,000 ms | As above, for a step of a job the user started. The fuel budget is the same. |
| Linear-memory cap | `MEMORY_LIMIT_BYTES` | 16 MiB (16,777,216 bytes) | A `ResourceLimiter` denies `memory.grow` past the cap; an allocation that would exceed it fails/traps inside the guest. |
| Table-element cap | `MAX_TABLE_ELEMENTS` | 10,000 elements | A `ResourceLimiter` denies `table.grow` past the cap. |
| WASM size cap | `MAX_WASM_BYTES` | 32 MiB (33,554,432 bytes) | A module larger than this is rejected before compilation (`SandboxError::Load`). |

## State quotas (namespaced per plugin)

| Limit | Constant | Value | Enforcement |
| --- | --- | --- | --- |
| Per-key length | `MAX_KEY_LEN` | 256 bytes | `StateStore::set` rejects a key longer than this (`HostError::QuotaExceeded`). |
| Per-value bytes | `MAX_KEY_BYTES` | 64 KiB (65,536 bytes) | `StateStore::set` rejects a value larger than this. |
| Per-plugin total | `MAX_PLUGIN_TOTAL_BYTES` | 10 MiB (10,485,760 bytes) | Counts `LENGTH(key) + LENGTH(value)` per entry, so many small keys cannot bypass the total. Checked and written in one transaction (no partial write on refusal). |

## Network and log limits

| Limit | Source | Value | Enforcement |
| --- | --- | --- | --- |
| Request timeout | Broker (T047) | 30 s | Typed `Timeout`. |
| Response size | Broker (T047) | 1 MiB (1,048,576 bytes) | Streaming read aborts past the cap with a typed `ResponseTooLarge`. |
| Redirects | Broker (T047) | none followed | `redirect::Policy::none()`. The plugin gets the redirect as the answer. |
| Addresses | Broker, `crates/core/src/net.rs` | public ones only, over https | A private, loopback, link-local or similar address is `UrlNotAllowed`, in the URL in any spelling and as the answer to a host name. The hub connects to exactly the addresses it checked, and uses no proxy. |
| Request headers | Broker | `Host`, `Connection`, `Content-Length`, `Transfer-Encoding`, `Proxy-*` and the like are the hub's | The request is refused and nothing is sent. |

`host_log` accepts messages and the hub throws them away. A log must not hold
article text, and the hub cannot tell whether a message does.

## Installation limits

| Limit | Constant | Value | Enforcement |
| --- | --- | --- | --- |
| Files in the plugin folder | `MAX_COPY_FILES` | 4,096 | Installation is refused. |
| Size of the plugin folder | `MAX_COPY_BYTES` | 64 MiB | Installation is refused. |

Install the `dist` folder and not the source folder. A Rust `target` folder
easily passes these limits.

## Job limits (folder actions, host API 1.1.0)

| Limit | Constant | Value | Enforcement |
|-------|----------|-------|-------------|
| Document text per call | `MAX_STEP_DOCUMENT_BYTES` | 16 MiB | `host_document_write` returns `QuotaExceeded` and the step fails. |
| Document text per job | `MAX_JOB_DOCUMENT_BYTES` | 96 MiB | As above. |
| Clips per PDF | set in the desktop app | 2,000 | The job does not start. |
| Time for all steps | set in the desktop app | 60 s, plus 5 s per clip | The job stops. |

A job calls the plugin once per clip, and every call starts with fresh memory
and a fresh fuel budget, so the limits above bound one clip and not the folder.

## I/O denial (deny-by-default)

Plugins have **no WASI** (no filesystem, socket, or process access). The only
I/O is the nine host functions: `host_log`, `host_read_item`,
`host_propose_write`, `host_network_request`,
`host_network_request_with_headers`, `host_get_state`, `host_set_state`, `host_document_write` and `host_report_progress`. The last two
work only during a job. Reading, writing, network and documents need a
capability. The log and the plugin's own state do not. No plugin can write to the
vault: a manifest with `vault.write` is refused. A WASI import fails
instantiation and is logged with the pluginId (RS-8 T048).

## Designing against the limits

- Keep per-invocation work bounded. The fuel budget is deterministic: a loop
  uses the same fuel on every computer. The clock is not, so stay well under
  it: a busy computer can be many times slower than yours.
- Do not grow linear memory speculatively; the 16 MiB cap is a hard ceiling.
- Split large state into multiple keys only if the total still fits the
  10 MiB per-plugin quota (the total counts key bytes too).
- Keep plugin binaries under 32 MiB.
