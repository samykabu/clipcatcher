/**
 * What the scaffold makes is true: the names fit, the manifest is accepted, and
 * its own `npm test` passes. That it builds and gets an event in the real hub is
 * tested in crates/plugin-host/tests/scaffold_tests.rs.
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { checkAbiContract, validateManifest } from "../src/index.ts";

const sdk = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const shell = process.platform === "win32";

test("a scaffolded plugin has names that fit and tests that run", async () => {
  const work = mkdtempSync(join(tmpdir(), "clipperfeed-scaffold-"));
  try {
    execFileSync("npm", ["run", "build"], { cwd: sdk, stdio: "pipe", shell });
    for (const [name, crate] of [["dev.example.my-plugin", "dev_example_my_plugin"], ["9.lives", "plugin_9_lives"]] as const) {
      execFileSync(process.execPath, [join(sdk, "dist", "init.js"), name], { cwd: work, stdio: "pipe" });
      const read = (file: string) => readFileSync(join(work, name, file), "utf8");
      const manifest = JSON.parse(read("manifest.json"));
      assert.deepEqual(await validateManifest(manifest), { valid: true, errors: [] });
      assert.equal(manifest.entryPoint, `${crate}.wasm`);
      assert.match(read("Cargo.toml"), new RegExp(`^name = "${crate}"$`, "m"));
      const exports = [...read("src/lib.rs").matchAll(/extern "C" fn (\w+)/g)].map((m) => m[1] ?? "");
      const report = await checkAbiContract({ manifest, exports, calledCapabilities: [] });
      assert.equal(report.passed, true, JSON.stringify(report.checks));
    }
    const plugin = join(work, "dev.example.my-plugin");
    execFileSync("npm", ["install", "--no-audit", "--no-fund"], { cwd: plugin, stdio: "pipe", shell });
    const { NODE_TEST_CONTEXT: _, ...env } = process.env;
    const out = execFileSync("npm", ["test"], { cwd: plugin, stdio: "pipe", shell, env }).toString();
    assert.match(out, /pass 2/);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test("a permission no plugin gets is refused, as in the hub", async () => {
  const manifest = {
    pluginId: "dev.example.x", publisher: "X", version: "1.0.0", apiRange: ">=1.0.0 <2.0.0", entryPoint: "x.wasm",
  };
  for (const capability of ["vault.write", "ui.contribution"]) {
    const { valid, errors } = await validateManifest({ ...manifest, capabilities: [capability] });
    assert.equal(valid, false);
    assert.match(errors.join(), new RegExp(capability));
  }
});
