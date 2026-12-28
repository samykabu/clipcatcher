# ClipCatcher plugin SDK

Types, a manifest check and a test harness for plugin authors.

A plugin is a WebAssembly module with a `manifest.json`. The hub installs it from
a local folder, runs it in a sandbox (Wasmtime) and does all input and output for
it. ClipCatcher comes with one plugin, Clip to PDF, which is off until the user
allows it.

**New here?** Follow
[Write your first plugin](../../plugins/clip-to-pdf/README.md#write-your-first-plugin).
It copies Clip to PDF, the worked example of a folder action, and needs only Rust
and Node.

## What works today

The host API is version 1.3.0.

| Part | Today |
|------|-------|
| Events | Work, with their payload |
| `host.readItem` | Works for clips. Feed articles cannot be read |
| `host.networkRequest` | Works, with request and response headers |
| `host.getState`, `host.setState` | Work |
| `host.proposeWrite` | Writes to the plugin's own state. No plugin can change the vault |
| Folder actions and jobs | Work. The window shows one button, for the first folder action whose output is `pdf` |
| `host.reportProgress` | Accepted, not shown |
| `host.log` | Accepted and thrown away, so that no log can hold article text |
| Commands that are not folder actions | The window cannot start them |

## Get the SDK

The package is not published on npm, and it reads the manifest schema from
`packages/contracts`. Use it inside this repository:

```powershell
npm install
npm run build -w @clipperfeed/plugin-sdk
```

## Scaffold a plugin

```powershell
node packages/plugin-sdk/dist/init.js dev.example.my-plugin
```

This makes a folder `dev.example.my-plugin` with a manifest, a small Rust source, a
build script, a test and a README. The plugin works as it is: it keeps the last
saved clip's details in its own state. In its folder:

```powershell
rustup target add wasm32-unknown-unknown
npm run build
npm install
npm test
```

`npm run build` makes the folder `dist`. Install that one, not the folder with the
source. `npm test` uses the SDK from this repository, so build the SDK first.

The program must export `memory`, `alloc`, `dealloc` and `init`. The hub does not
turn on a plugin without them. `init` gets the version of the host API as text.

## The manifest

A plugin declares its identity, compatibility, and requested capabilities in
`manifest.json` (validated against `packages/contracts/schemas/plugin-manifest/v1.json`):

```json
{
  "pluginId": "dev.example.my-plugin",
  "publisher": "Your Name",
  "version": "0.1.0",
  "apiRange": ">=1.0.0 <2.0.0",
  "entryPoint": "dev_example_my_plugin.wasm",
  "capabilities": ["events.clip.saved"]
}
```

Optional fields: `displayName`, `description`, `homepage`, `commands` and
`folderActions`. The hub refuses a manifest with any other field.

`apiRange` must include the full version of the host API, now `1.3.0`.
`>=1.0.0 <2.0.0` fits. An exact `1.0.0` or `~1.0.0` does not. Folder actions and
jobs need `>=1.1.0`, request headers `>=1.2.0`.

## Capabilities

| Capability | Grants |
|------------|--------|
| `events.clip.saved` | Receive `clip.saved` events |
| `events.clip.classified` | Receive `clip.classified` events |
| `events.feed.item.upserted` | Receive `feed.item.upserted` events |
| `commands.item.read` | Read a clip's title and address via `host.readItem` |
| `commands.write.propose` | Write to the plugin's own state via `host.proposeWrite` |
| `network.request` | Network via the hub credential broker (`host.networkRequest`) |
| `vault.read` | Read a clip's text via `host.readItem(scope="body")`. Needs `commands.item.read` too |
| `ui.folder.action` | Add an action to folders (`folderActions` in the manifest) |
| `jobs.clips.read` | Read the clips of a job the user started |
| `jobs.document.write` | Hand ClipCatcher a document during a job |

The manifest schema also knows `vault.write` and `ui.contribution`. The hub refuses
to install a plugin that asks for one of them: only the user changes clips, and the
window has no place for a plugin's own controls.

The hub shows the requested capabilities before the user turns the plugin on. The
user allows all of them or none. A call that needs a capability the plugin does
not have is answered with `PermissionDenied`. The log and the plugin's own state
need no capability.

## Folder actions and jobs (host API 1.1.0)

A folder action is a button on a folder. The user picks the clips and options,
and ClipCatcher opens a **job**: one plugin, exactly those clips, for a short
time. These capabilities give no right to read clips outside it. During a job even a
plugin with `vault.read` reads only the job's clips.

```json
"apiRange": ">=1.1.0 <2.0.0",
"capabilities": ["jobs.clips.read", "jobs.document.write", "ui.folder.action"],
"commands": [{ "name": "save-pdf" }],
"folderActions": [{ "command": "save-pdf", "label": "Save as PDF", "output": "pdf" }]
```

ClipCatcher calls the command once per step, each time in a fresh sandbox, with
a JSON payload (`JobStep` in `src/types.ts`): `start`, one `clip` per clip, then
`finish` with the clips that worked. Each step reads with
`readItem(id, "body")` and hands over HTML with `writeDocument(section, html)`.
ClipCatcher cleans the HTML, prints it and saves the file. The plugin never sees
a path, a file or the network.

Test it with a pretend job:

```typescript
const harness = createTestHarness({
  grantedCapabilities: ["jobs.clips.read", "jobs.document.write"],
  job: { clips: [{ itemId: "c1", title: "T", url: "https://example.com", savedAt: 0, body: "Hi" }] },
});
```

## How events map to system interactions

A handler gets its payload as JSON text: a pointer and a length in memory from the
plugin's `alloc`. The types are in `src/types.ts`.

| Event | Fired when | Payload |
|-------|-----------|---------|
| `clip.saved` | A clip is saved, from the browser, the window or an agent | `{ itemId, vaultId, title, url, category?, feedSource?, tags?, captureMode?, savedAt }` |
| `clip.classified` | A clip gets a confirmed label | `{ itemId, vaultId, classification, classifiedAt }` |
| `feed.item.upserted` | A feed item is new or changed | `{ entryId, feedId, title, url, publishedAt? }` |

Times are Unix milliseconds. `itemId` is what `host.readItem` takes.

Payloads carry identity and metadata only, never article text. An event is tried
three times if the handler fails or answers anything but 0. If a plugin is slow, up to 64 events wait for it.

An event or command calls the export `on_<name>`, with `_` for every dot and
hyphen: `clip.saved` calls `on_clip_saved`.

## Host API

The TypeScript harness gives your handler a `HostApi` (`src/types.ts`). The real
sandbox gives a WebAssembly module functions with the same job, such as
`host_read_item`.

- `host.readItem(itemId, scope)` reads a clip, during a job only one of that job's.
  It answers `NotFound` for an unknown id and for a note outside the Clips folder, and `VaultUnavailable` when the vault cannot
  be read.
- `host.writeDocument(section, html)` hands over HTML during a job.
- `host.proposeWrite("state", key, content)` writes to the plugin's own state, like
  `setState`. Any other target is refused.
- `host.networkRequest(url, method, headers?, body?)` makes a request through the
  hub: https only, no redirects, at most 1 MiB and 30 seconds. Only public addresses
  are reached: `localhost`, private addresses and host names that lead to one are
  refused. In WebAssembly, a request with headers is
  `host_network_request_with_headers`; the headers are a JSON object. The hub sets
  `Host` and the length itself and refuses a request that tries to.
- `host.getState(key)` and `host.setState(key, value)` keep the plugin's own data:
  at most 64 KiB per value and 10 MiB per plugin.
- `host.log(level, message)`. The hub throws it away; the harness records it.

The sandbox gives each call 16 MiB of memory and a fixed amount of work (fuel).
A call may also take 5 seconds, and a step of a job 30. A plugin has no files, no network of its own and
no shell. All numbers are in
[docs/plugin-resource-limits.md](../../docs/plugin-resource-limits.md).

## Test without the hub

The harness runs a TypeScript handler against a pretend host. It does not load your
`.wasm` file, so test the Rust code with `cargo test` as well.

```typescript
import { createTestHarness } from "@clipperfeed/plugin-sdk";

const harness = createTestHarness();
await harness.dispatchEvent("clip.saved", { itemId: "c1", vaultId: "v1", title: "T", url: "https://example.com", savedAt: 1 }, handler);
harness.assertCalled("dispatch:clip.saved");
```

The harness records host calls and gives prepared answers.

## Install into the hub

1. Open Settings, then **Plugins** in the side menu.
2. Choose **Install from folder** and pick the folder that holds `manifest.json` and
   the `.wasm` file.
3. Choose **Review**, read the permissions, then **Approve & Enable**.

**Disable** stops the plugin and keeps its data. **Uninstall** also deletes its data.
To install a changed version, uninstall the old one first.

## Commands and previews in 1.3

See [Diagrams](../../plugins/diagrams/manifest.json) for all eight places. Build it with
`node scripts/build-plugin.mjs diagrams` and install the dist folder. Select
`Start -> مراجعة -> End` and run Make a diagram. The preview uses SVG and the
edit replaces the selection with a fenced diagram block. This example accepts lines
or arrows, limits labels to 18 characters and never calls the network.

Commands export `on_<command>` with hyphens replaced by underscores. A preview exports
`on_preview`. Read the UTF-8 JSON request from the two arguments. It contains
`api`, `requestId`, `command`, `input`, `selection.text`, `selection.direction`,
`settings`, `options`, `preview`, `locale` and `theme`. Return zero after calling
`host.host_result(ptr,len)` once with a UTF-8 PluginResult. Never return document
offsets. Keep the result below 1 MiB, or 2 MiB for a preview. A preview needs a
title and either HTML or SVG. Use local SVG paint references only.

Settings default to vault scope. App scope accepts toggle, choice, number and colour.
Remembered options need both a manifest flag and user consent. Hosts are exact
lowercase DNS names. Network access together with reading access can disclose data.

## Invited publisher checks

Run `cargo run -p clipperfeed-plugin-host --example catalog -- check DIR`.
The same tool accepts `build DIR OUT` to create a content-addressed ZIP and print
an entry, or `sign FILE` to sign exact JSON bytes. For tests, pass a newly generated
Ed25519 PKCS#8 key as binary standard input. Never put keys in arguments or logs.
The example test generates the key in memory. Signatures are arrays of Base64 strings.
Root rotations require both old and new signatures in that array. Include numbered
intermediate roots as root.N.json and root.N.sig.

Submit source at a fixed tag, licence, description, change notes, package, publisher
signature and sample inputs. Reviewers check the name for collisions, permissions,
light and dark output and Arabic. A separate reviewer must reproduce the build
and inspect source before marking that exact version checked. Report unsafe versions
to the operator for signed revocation. No production catalog is configured.
