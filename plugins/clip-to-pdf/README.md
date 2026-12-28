# Clip to PDF

Combines the clips of a folder, or the ones you select, in one PDF. It comes
with ClipCatcher and is turned off until you allow it.

It is also the example to copy when you make a plugin of your own: see
[Write your first plugin](#write-your-first-plugin).

## How it works

A plugin is a small WebAssembly program with a manifest. ClipCatcher runs it in
a sandbox: it has no files, no network and no clock. It can only call the
functions ClipCatcher gives it. Reading clips and handing over a document need
the user's permission.

1. The user picks clips and options and presses **Save as PDF**.
2. ClipCatcher opens a job for this plugin and exactly those clips.
3. It calls the plugin's command once per step, each time with empty memory:

   | Step | What the plugin does |
   |------|----------------------|
   | `start` | Hands over the styling |
   | `clip`, once per clip | Reads that clip, hands over its HTML |
   | `finish` | Hands over the cover and the contents, for the clips that worked |

4. ClipCatcher closes the job, cleans the HTML, fills in the pictures from the
   vault, prints the page and saves the file.

One call per clip keeps memory small, so a folder of several hundred clips fits
in the normal limits. A clip that fails is left out and the user is told why. The numbers
are in [docs/plugin-resource-limits.md](../../docs/plugin-resource-limits.md).

## The files

| File | What is in it |
|------|---------------|
| `manifest.json` | Name, version, what the plugin asks for, and its folder action |
| `src/host.rs` | The functions ClipCatcher offers and the ones it calls |
| `src/lib.rs` | The three steps |
| `src/markdown.rs` | Markdown to HTML, with a reading direction for every block |
| `src/style.rs` | How the pages look |
| `src/tests.rs` | Tests with a pretend ClipCatcher, no app needed |
| `dist/` | The built plugin that ships with the app, and its hash |

## The manifest

```json
"apiRange": ">=1.1.0 <2.0.0",
"capabilities": ["jobs.clips.read", "jobs.document.write", "ui.folder.action"],
"commands": [{ "name": "save-pdf" }],
"folderActions": [{ "command": "save-pdf", "label": "Save as PDF", "output": "pdf" }]
```

ClipCatcher writes the permission text from `capabilities`, so ask only for what
you use. When a new ClipCatcher brings a version of this plugin that asks for
more, the plugin is turned off until the user agrees.

`apiRange` is compared with the full version of the host API, now 1.2.0. Folder
actions need `>=1.1.0`. An exact `1.0.0` is refused.

The command `save-pdf` calls the export `on_save_pdf`.

## What crosses the line

Text goes over as a pointer and a length. The program exports `memory`,
`alloc(len)`, `dealloc(ptr, len)`, `init(ptr, len)` and one `on_…` per command.
Without the first four it does not load. `init` is called when the plugin is turned
on and at every start of the app, with the version of the host API as text. Return
`0`, or the plugin does not load.

It imports two functions from the module `host`:

- `host_read_item(id, id_len, scope, scope_len, out_ptr, out_len) -> i32` puts
  the clip as JSON in memory it asks `alloc` for.
- `host_document_write(section, section_len, html, html_len) -> i32` takes a
  piece for `style`, `cover`, `contents` or `body`.

`0` means it worked. `1` not allowed, `2` not found, `4` too much, `12` the user
stopped the job. Return the number from your command. Any number other than `0`
makes the step fail, and so does a call that runs longer than 30 seconds. This plugin adds two of its own: `100` for a payload it cannot
read and `101` for a clip it cannot read.

The payloads are described in `packages/plugin-sdk/src/types.ts` (`JobStep`).

## What the document may contain

- Every piece is cleaned by itself, so open and close your tags in one piece.
- Simple text, lists, tables, `class`, `dir` and `lang`. No scripts, no `style`
  attributes, no forms.
- Links to `http` and `https`, and to `#clip-<number>` inside the document.
- Pictures as `picture:<reference>`, with the reference percent-encoded exactly
  as it stands in the clip. ClipCatcher finds the file next to the clip, or
  shows the description when there is none. Pictures are never downloaded.
  A clip from the browser extension holds links to its pictures, so the PDF shows
  links there.
- Styling without `url()`, `@import`, `@font-face`, comments or backslashes.
- Give the start of each clip the id `clip-<number>` and one `h1`. That makes
  the links and the PDF's outline.

## Build and test

```powershell
rustup target add wasm32-unknown-unknown
cargo test --manifest-path plugins/clip-to-pdf/Cargo.toml
node scripts/build-plugin.mjs clip-to-pdf
```

The build writes `dist/`. Commit it: the app is built with that hash and refuses
a plugin that doesn't match. `node scripts/build-plugin.mjs --check` tells you
if you forgot.

## Write your first plugin

This makes a folder action of your own from a copy of this one. Do it inside this
repository, because the build script looks in `plugins/`. The commands use the name
`my-plugin`.

1. Copy `plugins/clip-to-pdf` to `plugins/my-plugin`. Leave out `target` and
   `dist`.
2. In `Cargo.toml`, set `name = "my-plugin"`.
3. In `manifest.json`, change:
   - `pluginId`, for example `dev.example.my-plugin`. Lowercase letters, digits,
     dots and hyphens, and not one that is already installed
   - `publisher`, `displayName` and `description`
   - `entryPoint` to `my_plugin.wasm`: the Cargo name, with `_` for `-`
   - the `label` of the folder action, at most 40 characters
4. Change something you can see, for example a colour in `src/style.rs`.
5. Test and build. Run the test first: it also puts the new name in `Cargo.lock`,
   which the build needs.

   ```powershell
   rustup target add wasm32-unknown-unknown
   cargo test --manifest-path plugins/my-plugin/Cargo.toml
   node scripts/build-plugin.mjs my-plugin
   ```

6. In ClipCatcher, open Settings, then **Plugins** in the side menu. Choose
   **Install from folder** and pick `plugins/my-plugin/dist`.
7. Choose **Review**, read the permissions, then **Approve & Enable**.

To install a changed version, uninstall the old one first. ClipCatcher refuses a
second plugin with the same `pluginId`. Uninstalling also deletes what the plugin
stored.

To change what the plugin does, start in `src/lib.rs`. If you rename the command,
rename its export too: `save-pdf` calls `on_save_pdf`. The types and a test harness
for TypeScript are in [packages/plugin-sdk](../../packages/plugin-sdk/README.md).
