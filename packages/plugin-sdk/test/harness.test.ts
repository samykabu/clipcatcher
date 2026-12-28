// Compatibility harness tests (RS-8 T021/T024, FR-008, SC-004/SC-005).
//
// - The harness passes against a fixture plugin implementing alloc/dealloc/
//   init/on_* with declared capabilities.
// - A plugin calling an undeclared capability fails with a typed error
//   naming the capability.
// - The docs exist and enumerate the enforced limits.
import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
  checkAbiContract,
  ABI_RESOURCE_LIMITS,
  createTestHarness,
} from "../src/test-harness.ts";
import {
  validateManifest,
  type ClipSavedPayload,
  type PluginManifest,
} from "../src/index.ts";

const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(here, "../../..");

const validManifest = {
  pluginId: "dev.example.fixture",
  publisher: "Test Publisher",
  version: "1.0.0",
  apiRange: ">=1.0.0 <2.0.0",
  entryPoint: "plugin.wasm",
  capabilities: ["events.clip.saved", "commands.item.read", "commands.write.propose"],
};

test("harness passes against a fixture plugin implementing the real ABI", async () => {
  const report = await checkAbiContract({
    manifest: validManifest,
    exports: ["alloc", "dealloc", "init", "on_clip_saved"],
    calledCapabilities: ["commands.item.read", "commands.write.propose"],
  });
  assert.equal(report.passed, true, JSON.stringify(report.checks, null, 2));
  const names = report.checks.map((c) => c.name);
  assert.deepEqual(names, [
    "manifest-valid",
    "api-range",
    "required-exports",
    "event-exports",
    "command-exports",
    "undeclared-capability",
    "limits-documented",
  ]);
});

test("a plugin missing a required ABI export fails the required-exports check", async () => {
  const report = await checkAbiContract({
    manifest: validManifest,
    exports: ["init", "on_clip_saved"], // no alloc/dealloc
    calledCapabilities: [],
  });
  assert.equal(report.passed, false);
  const check = report.checks.find((c) => c.name === "required-exports");
  assert.ok(check && !check.passed);
  assert.match(check.reason ?? "", /alloc/);
  assert.match(check.reason ?? "", /dealloc/);
});

test("a plugin missing an event export fails the event-exports check", async () => {
  const report = await checkAbiContract({
    manifest: validManifest,
    exports: ["alloc", "dealloc", "init"], // no on_clip_saved
    calledCapabilities: [],
  });
  assert.equal(report.passed, false);
  const check = report.checks.find((c) => c.name === "event-exports");
  assert.ok(check && !check.passed);
  assert.match(check.reason ?? "", /on_clip_saved/);
});

test("a plugin calling an undeclared capability fails with a typed error naming it", async () => {
  const report = await checkAbiContract({
    manifest: validManifest,
    exports: ["alloc", "dealloc", "init", "on_clip_saved"],
    // vault.read is NOT in the manifest's capabilities.
    calledCapabilities: ["commands.item.read", "vault.read"],
  });
  assert.equal(report.passed, false);
  const check = report.checks.find((c) => c.name === "undeclared-capability");
  assert.ok(check && !check.passed);
  assert.match(check.reason ?? "", /vault\.read/);
});

test("a declared command without its export fails the command-exports check", async () => {
  const report = await checkAbiContract({
    manifest: validManifest,
    exports: ["alloc", "dealloc", "init", "on_clip_saved"],
    calledCapabilities: [],
    commands: ["export-pdf"],
  });
  assert.equal(report.passed, false);
  const check = report.checks.find((c) => c.name === "command-exports");
  assert.ok(check && !check.passed);
  assert.match(check.reason ?? "", /on_export_pdf/);
});

test("the ABI resource limits are the hub's enforced values", () => {
  // Mirror the Rust constants (sandbox.rs / state.rs). The docs enumerate
  // these; the harness constant must agree.
  assert.equal(ABI_RESOURCE_LIMITS.fuelPerInvocation, 2_000_000_000);
  assert.equal(ABI_RESOURCE_LIMITS.memoryLimitBytes, 16 * 1024 * 1024);
  assert.equal(ABI_RESOURCE_LIMITS.maxTableElements, 10_000);
  assert.equal(ABI_RESOURCE_LIMITS.maxWasmBytes, 32 * 1024 * 1024);
  assert.equal(ABI_RESOURCE_LIMITS.maxKeyBytes, 64 * 1024);
  assert.equal(ABI_RESOURCE_LIMITS.maxKeyLen, 256);
  assert.equal(ABI_RESOURCE_LIMITS.maxPluginTotalBytes, 10 * 1024 * 1024);
});

test("the deprecation policy doc exists", () => {
  const path = resolve(repoRoot, "docs/plugin-deprecation-policy.md");
  assert.ok(existsSync(path), `missing ${path}`);
  const text = readFileSync(path, "utf8");
  assert.match(text, /deprecat/i);
  assert.match(text, /notice|timeline/i);
});

test("the resource-limits doc enumerates every enforced limit", () => {
  const path = resolve(repoRoot, "docs/plugin-resource-limits.md");
  assert.ok(existsSync(path), `missing ${path}`);
  const text = readFileSync(path, "utf8");
  for (const token of [
    "FUEL_PER_INVOCATION",
    "MEMORY_LIMIT_BYTES",
    "MAX_TABLE_ELEMENTS",
    "MAX_WASM_BYTES",
    "MAX_KEY_BYTES",
    "MAX_PLUGIN_TOTAL_BYTES",
    "MAX_KEY_LEN",
  ]) {
    assert.ok(text.includes(token), `limits doc must enumerate ${token}`);
  }
});

// --- F11 harness self-tests (restored by T029 self-review: the original
// file was replaced by the RS-8 ABI checks, dropping these). ---

test("validateManifest accepts the fixture manifest", async () => {
  const fixturePath = resolve(here, "../../../crates/plugin-host/tests/fixtures/echo-plugin/manifest.json");
  const manifest = JSON.parse(readFileSync(fixturePath, "utf8"));
  const result = await validateManifest(manifest);
  assert.equal(result.valid, true, `expected valid, errors: ${result.errors.join("; ")}`);
  assert.deepEqual(result.errors, []);
});

test("validateManifest rejects a manifest with a bad pluginId", async () => {
  const fixturePath = resolve(here, "../../../crates/plugin-host/tests/fixtures/echo-plugin/manifest.json");
  const manifest = JSON.parse(readFileSync(fixturePath, "utf8"));
  manifest.pluginId = "INVALID_ID";
  const result = await validateManifest(manifest);
  assert.equal(result.valid, false);
  assert.ok(
    result.errors.some((e) => e.includes("pluginId")),
    `expected pluginId error, got: ${result.errors.join("; ")}`,
  );
});

test("validateManifest rejects a manifest missing a required field", async () => {
  const fixturePath = resolve(here, "../../../crates/plugin-host/tests/fixtures/echo-plugin/manifest.json");
  const manifest = JSON.parse(readFileSync(fixturePath, "utf8"));
  delete manifest.publisher;
  const result = await validateManifest(manifest);
  assert.equal(result.valid, false);
  assert.ok(
    result.errors.some((e) => e.includes("publisher")),
    `expected publisher error, got: ${result.errors.join("; ")}`,
  );
});

test("harness records a mock event dispatch", async () => {
  const harness = createTestHarness();
  const box: { received: ClipSavedPayload | null } = { received: null };
  const handled = await harness.dispatchEvent(
    "clip.saved",
    { itemId: "c1", vaultId: "v1", title: "T", url: "https://example.com", savedAt: 123 },
    (payload) => {
      box.received = payload as ClipSavedPayload;
    },
  );
  assert.equal(handled, true);
  assert.ok(box.received, "handler should have received the payload");
  assert.equal((box.received as ClipSavedPayload).itemId, "c1");
  harness.assertCalled("dispatch:clip.saved");
});

test("harness records a mock command invocation", async () => {
  const harness = createTestHarness();
  let invoked = false;
  const handled = await harness.invokeCommand(
    "export_pdf",
    { clipId: "c1" },
    () => {
      invoked = true;
    },
  );
  assert.equal(handled, true);
  assert.ok(invoked, "command handler should have run");
  harness.assertCalled("invoke:export_pdf");
});

test("harness mock host records readItem and returns canned data", async () => {
  const harness = createTestHarness({
    item: { itemId: "c1", title: "Canned", url: "https://example.com/x", savedAt: 5 },
  });
  const item = await harness.host.readItem("c1", "metadata");
  assert.equal(item.title, "Canned");
  harness.assertCalled("readItem");
});

test("harness mock host records setState/getState", async () => {
  const harness = createTestHarness();
  const value = new TextEncoder().encode("hello");
  await harness.host.setState("k", value);
  const readBack = await harness.host.getState("k");
  assert.equal(new TextDecoder().decode(readBack), "hello");
  harness.assertCalled("setState");
  harness.assertCalled("getState");
});

test("harness assertNotCalled fails when a call was made", () => {
  const harness = createTestHarness();
  harness.host.log("info", "hi");
  assert.throws(() => harness.assertNotCalled("log"), /was made but should not have been/);
});

test("manifest type is structurally usable", () => {
  const m: PluginManifest = {
    pluginId: "dev.example.x",
    publisher: "P",
    version: "1.0.0",
    apiRange: ">=1.0.0 <2.0.0",
    entryPoint: "plugin.wasm",
    capabilities: ["events.clip.saved"],
  };
  assert.equal(m.pluginId, "dev.example.x");
});
