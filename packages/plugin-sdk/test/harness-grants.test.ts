/**
 * Test-harness grant-enforcement self-tests (F11, review R19).
 *
 * Verifies the mock host models the hub's capability grants: a call whose
 * required capability is not granted throws PermissionDenied (mirroring the
 * hub), handler errors are surfaced (not swallowed), and the vault proposal
 * mirrors the hub's VaultUnavailable rather than faking a queued success.
 * Run via `npm test -w @clipperfeed/plugin-sdk`.
 */

import { test } from "node:test";
import assert from "node:assert/strict";

import { createTestHarness } from "../src/index.ts";
import type { HostError } from "../src/index.ts";

test("readItem denied without commands.item.read grant", async () => {
  const h = createTestHarness({ grantedCapabilities: [] });
  await assert.rejects(
    () => h.host.readItem("c1", "metadata"),
    (err: HostError) => err.code === "PermissionDenied",
    "readItem without commands.item.read must be PermissionDenied"
  );
});

test("readItem body denied without vault.read grant", async () => {
  const h = createTestHarness({ grantedCapabilities: ["commands.item.read"] });
  await assert.rejects(
    () => h.host.readItem("c1", "body"),
    (err: HostError) => err.code === "PermissionDenied",
    "readItem(scope=body) without vault.read must be PermissionDenied"
  );
});

test("readItem metadata allowed with commands.item.read", async () => {
  const h = createTestHarness({ grantedCapabilities: ["commands.item.read"] });
  const item = await h.host.readItem("c1", "metadata");
  assert.equal(item.itemId, "c1");
  assert.equal(item.body, undefined, "metadata scope must not include body");
});

test("readItem body allowed with vault.read", async () => {
  const h = createTestHarness({
    grantedCapabilities: ["commands.item.read", "vault.read"],
  });
  const item = await h.host.readItem("c1", "body");
  assert.ok(item.body, "body scope with vault.read must include body");
});

test("networkRequest denied without network.request grant", async () => {
  const h = createTestHarness({ grantedCapabilities: ["commands.item.read"] });
  await assert.rejects(
    () => h.host.networkRequest("https://example.com/x", "GET"),
    (err: HostError) => err.code === "PermissionDenied",
    "networkRequest without network.request must be PermissionDenied"
  );
});

test("networkRequest allowed with network.request grant", async () => {
  const h = createTestHarness({ grantedCapabilities: ["network.request"] });
  const resp = await h.host.networkRequest("https://example.com/x", "GET");
  assert.equal(resp.status, 200);
});

test("proposeWrite state denied without commands.write.propose", async () => {
  const h = createTestHarness({ grantedCapabilities: [] });
  await assert.rejects(
    () => h.host.proposeWrite("state", "k", "v"),
    (err: HostError) => err.code === "PermissionDenied"
  );
});

test("proposeWrite to the vault is denied, as in the hub", async () => {
  const h = createTestHarness({ grantedCapabilities: ["commands.write.propose"] });
  await assert.rejects(
    () => h.host.proposeWrite("vault" as never, "note.md", "content"),
    (err: HostError) => err.code === "PermissionDenied",
  );
});

test("proposeWrite state allowed with grant", async () => {
  const h = createTestHarness({ grantedCapabilities: ["commands.write.propose"] });
  const outcome = await h.host.proposeWrite("state", "k", "v");
  assert.equal(outcome.applied, true);
  assert.equal(outcome.outcome, "state_updated");
});

test("dispatchEvent surfaces handler errors (does not swallow)", async () => {
  const h = createTestHarness({});
  await assert.rejects(
    () =>
      h.dispatchEvent("clip.saved", { clipId: "c1" }, () => {
        throw new Error("handler bug");
      }),
    /handler bug/,
    "a throwing event handler must surface, not return false silently"
  );
});

test("invokeCommand surfaces handler errors (does not swallow)", async () => {
  const h = createTestHarness({});
  await assert.rejects(
    () =>
      h.invokeCommand("doThing", {}, () => {
        throw new Error("command bug");
      }),
    /command bug/,
    "a throwing command handler must surface, not return false silently"
  );
});

test("no grant enforcement when grantedCapabilities omitted (legacy)", async () => {
  // Backwards compatibility: omitting grantedCapabilities keeps the permissive
  // legacy behaviour (no denial).
  const h = createTestHarness({});
  const item = await h.host.readItem("c1", "metadata");
  assert.equal(item.itemId, "c1");
  const resp = await h.host.networkRequest("https://example.com/x", "GET");
  assert.equal(resp.status, 200);
});