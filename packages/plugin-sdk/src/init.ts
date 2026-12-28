#!/usr/bin/env node
/**
 * Plugin scaffolding CLI (F11, T033).
 *
 * Usage: npx @clipperfeed/plugin-sdk/init <name>
 * Generates a plugin folder with a valid manifest.json, a small Rust source that
 * works as it is, a build script, a contract-harness test and a README. The generated
 * project is a starting point for an external plugin repository; nothing is
 * shipped inside the ClipCatcher repo (FR-012).
 */

import { mkdirSync, writeFileSync, existsSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const name = process.argv[2];
if (!name) {
  console.error("usage: clipperfeed-plugin-init <name>");
  process.exit(1);
}

// Validate the name as a pluginId-ish slug.
if (!/^[a-z0-9][a-z0-9.-]{1,63}$/.test(name)) {
  console.error(
    `invalid plugin name "${name}": must match ^[a-z0-9][a-z0-9.-]{1,63}$ ` +
      `(lowercase letters, digits, dots, hyphens; 2..64 chars)`
  );
  process.exit(1);
}

const targetDir = resolve(process.cwd(), name);
if (existsSync(targetDir)) {
  console.error(`directory "${name}" already exists; refusing to overwrite`);
  process.exit(1);
}

mkdirSync(targetDir, { recursive: true });
mkdirSync(resolve(targetDir, "src"), { recursive: true });
mkdirSync(resolve(targetDir, "test"), { recursive: true });

// Cargo turns dots away, wants a letter first, and names the file with "_".
const crate = name.replace(/[.-]/g, "_").replace(/^(?=\d)/, "plugin_");
// The SDK is not on npm, so the scaffold points at the one that made it.
const sdk = resolve(dirname(fileURLToPath(import.meta.url)), "..").replaceAll("\\", "/");

// manifest.json — a valid plugin-manifest v1 (data-model.md §PluginManifest).
const manifest = {
  pluginId: name,
  publisher: "Your Name",
  version: "0.1.0",
  apiRange: ">=1.0.0 <2.0.0",
  entryPoint: `${crate}.wasm`,
  capabilities: ["events.clip.saved"],
  displayName: name,
  description: `A ClipCatcher plugin scaffolded by @clipperfeed/plugin-sdk.`,
};
writeFileSync(
  resolve(targetDir, "manifest.json"),
  JSON.stringify(manifest, null, 2) + "\n",
  "utf8"
);

// Cargo.toml for the WASM entry.
writeFileSync(
  resolve(targetDir, "Cargo.toml"),
  `[package]
name = "${crate}"
version = "0.1.0"
edition = "2021"

[workspace]

[lib]
crate-type = ["cdylib"]

[profile.release]
opt-level = "z"
lto = true
panic = "abort"
`,
  "utf8"
);

// A small plugin that does something: it keeps the last saved clip.
writeFileSync(
  resolve(targetDir, "src", "lib.rs"),
  `//! ${name} — a ClipCatcher plugin. It keeps the last event it got.
//!
//! Text crosses between ClipCatcher and the plugin as a pointer and a length in
//! the plugin's own memory.

use std::alloc::{alloc as take, dealloc as give, Layout};

#[link(wasm_import_module = "host")]
extern "C" {
    /// Keep a value of the plugin's own. 0 means it worked.
    fn host_set_state(key: *const u8, key_len: usize, value: *const u8, value_len: usize) -> i32;
}

/// ClipCatcher calls this to get room for the text it passes in.
#[no_mangle]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    match Layout::array::<u8>(len) {
        Ok(layout) if len > 0 => unsafe { take(layout) },
        _ => std::ptr::null_mut(),
    }
}

/// Give back room that came from \`alloc\`.
#[no_mangle]
pub unsafe extern "C" fn dealloc(at: *mut u8, len: usize) {
    if let Ok(layout) = Layout::array::<u8>(len) {
        if !at.is_null() && len > 0 {
            give(at, layout);
        }
    }
}

/// Own the text ClipCatcher put in memory from \`alloc\`.
unsafe fn text(at: *mut u8, len: usize) -> Vec<u8> {
    if at.is_null() || len == 0 {
        return Vec::new();
    }
    Vec::from_raw_parts(at, len, len)
}

/// Called when the plugin is turned on and at every start of the app, with the
/// version of the host API. 0 means ready.
#[no_mangle]
pub unsafe extern "C" fn init(version: *mut u8, version_len: usize) -> i32 {
    drop(text(version, version_len));
    0
}

/// Called when a clip is saved. The payload is JSON: see ClipSavedPayload in the
/// SDK. Any answer but 0 counts as a failure, and the event comes again.
#[no_mangle]
pub unsafe extern "C" fn on_clip_saved(payload: *mut u8, payload_len: usize) -> i32 {
    let payload = text(payload, payload_len);
    let key = "last-clip";
    host_set_state(key.as_ptr(), key.len(), payload.as_ptr(), payload.len())
}
`,
  "utf8"
);

// npm scripts: build the program and put what ClipCatcher installs in dist/.
writeFileSync(
  resolve(targetDir, "package.json"),
  JSON.stringify(
    {
      name: crate,
      version: "0.1.0",
      private: true,
      type: "module",
      scripts: { build: "node build.mjs", test: "node --test test/harness.test.mjs" },
      devDependencies: { "@clipperfeed/plugin-sdk": `file:${sdk}` },
    },
    null,
    2
  ) + "\n",
  "utf8"
);
writeFileSync(
  resolve(targetDir, "build.mjs"),
  `// Build the plugin and put the folder to install in dist/.
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

const here = import.meta.dirname;
const target = "wasm32-unknown-unknown";
const built = join(here, "target");
execFileSync("cargo", ["build", "--release", "--target", target, "--target-dir", built], { cwd: here, stdio: "inherit" });
const { entryPoint } = JSON.parse(readFileSync(join(here, "manifest.json"), "utf8"));
mkdirSync(join(here, "dist"), { recursive: true });
copyFileSync(join(here, "manifest.json"), join(here, "dist", "manifest.json"));
copyFileSync(join(built, target, "release", entryPoint), join(here, "dist", entryPoint));
console.log("Install this folder in ClipCatcher: " + join(here, "dist"));
`,
  "utf8"
);

// Contract-harness test using the SDK.
writeFileSync(
  resolve(targetDir, "test", "harness.test.mjs"),
  `import { test } from "node:test";
import assert from "node:assert/strict";
import { createTestHarness, validateManifest } from "@clipperfeed/plugin-sdk";
import { readFileSync } from "node:fs";

test("manifest validates", async () => {
  const manifest = JSON.parse(readFileSync(new URL("../manifest.json", import.meta.url), "utf8"));
  const result = await validateManifest(manifest);
  assert.equal(result.valid, true, result.errors.join("; "));
});

test("harness dispatches a clip.saved event", async () => {
  const harness = createTestHarness();
  const handled = await harness.dispatchEvent("clip.saved", { itemId: "c1", vaultId: "v1", title: "T", url: "https://example.com", savedAt: 1 }, () => {});
  assert.equal(handled, true);
});
`,
  "utf8"
);

// Build note.
writeFileSync(
  resolve(targetDir, "README.md"),
  `# ${name}

A ClipCatcher plugin scaffolded by \`@clipperfeed/plugin-sdk\`.

## Build

\`\`\`powershell
rustup target add wasm32-unknown-unknown
npm run build
\`\`\`

Then install the folder \`dist\` in ClipCatcher: Settings, **Plugins**, **Install from folder**.

## Test

\`\`\`powershell
npm install
npm test
\`\`\`

Uses the SDK contract test harness (mock host; no running hub needed). The SDK must
be built first: \`npm run build -w @clipperfeed/plugin-sdk\` in the ClipCatcher folder.
`,
  "utf8"
);

console.log(`scaffolded plugin "${name}" at ${targetDir}`);
console.log("next: cd " + name + " && npm run build");