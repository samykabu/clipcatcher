#!/usr/bin/env node
/**
 * Build a plugin that comes with ClipCatcher and put it in its dist folder:
 * the program, the manifest and the hash that the app checks at startup.
 *
 *   node scripts/build-plugin.mjs [clip-to-pdf]     build
 *   node scripts/build-plugin.mjs --check           only check the hash
 */
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const args = process.argv.slice(2);
const check = args.includes("--check");
const name = args.find((arg) => !arg.startsWith("-")) ?? "clip-to-pdf";
const plugin = join(dirname(fileURLToPath(import.meta.url)), "..", "plugins", name);
const dist = join(plugin, "dist");

/** Must match `bundle_hash` in crates/plugin-host/src/bundled.rs. */
function hash() {
  const manifest = readFileSync(join(dist, "manifest.json"), "utf8").replaceAll("\r\n", "\n");
  return createHash("sha256")
    .update(manifest)
    .update(Buffer.from([0]))
    .update(readFileSync(join(dist, JSON.parse(manifest).entryPoint)))
    .digest("hex");
}

if (check) {
  const same = (file) => readFileSync(file, "utf8").replaceAll("\r\n", "\n");
  if (same(join(plugin, "manifest.json")) !== same(join(dist, "manifest.json"))) {
    console.error(`${name}: the manifest changed. Run node scripts/build-plugin.mjs ${name}`);
    process.exit(1);
  }
  if (hash() !== same(join(dist, "bundle.sha256")).trim()) {
    console.error(`${name}: the built files don't match their hash. Build the plugin again.`);
    process.exit(1);
  }
  console.log(`${name}: the built files match their hash.`);
} else {
  const target = "wasm32-unknown-unknown";
  // Paths on this computer would otherwise end up inside the program.
  const home = (process.env.CARGO_HOME ?? join(process.env.USERPROFILE ?? process.env.HOME ?? "", ".cargo"));
  const flags = [`--remap-path-prefix=${home}=cargo`, `--remap-path-prefix=${plugin}=plugin`];
  execFileSync("cargo", ["build", "--release", "--locked", "-j", "4", "--target", target, "--target-dir", join(plugin, "target")], {
    cwd: plugin,
    stdio: "inherit",
    env: { ...process.env, CARGO_ENCODED_RUSTFLAGS: flags.join("\x1f") },
  });
  const manifest = readFileSync(join(plugin, "manifest.json"), "utf8").replaceAll("\r\n", "\n");
  const { entryPoint } = JSON.parse(manifest);
  mkdirSync(dist, { recursive: true });
  writeFileSync(join(dist, "manifest.json"), manifest);
  copyFileSync(join(plugin, "target", target, "release", entryPoint), join(dist, entryPoint));
  writeFileSync(join(dist, "bundle.sha256"), `${hash()}\n`);
  console.log(`${name}: ${readFileSync(join(dist, entryPoint)).length} bytes, ${hash()}`);
}
