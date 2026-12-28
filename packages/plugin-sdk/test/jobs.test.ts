/** Folder actions and jobs: the mock host answers as the hub does. */
import { test } from "node:test";
import assert from "node:assert/strict";
import { createTestHarness, validateManifest } from "../src/index.ts";
import type { Capability, HarnessJob, HostErrorCode, ItemData } from "../src/index.ts";

const clip: ItemData = { itemId: "a", title: "A", url: "https://example.com", savedAt: 0, body: "Text" };
const caps: Capability[] = ["jobs.clips.read", "jobs.document.write", "ui.folder.action"];
const refused = (promise: Promise<unknown>, code: HostErrorCode) =>
  assert.rejects(promise, (err: { code?: string }) => err.code === code);

test("a job reads its own clips and hands over a document", async () => {
  const h = createTestHarness({ grantedCapabilities: caps, job: { clips: [clip] } });
  assert.equal((await h.host.readItem("a", "body")).body, "Text");
  assert.equal((await h.host.readItem("a", "metadata")).body, undefined);
  await refused(h.host.readItem("b", "body"), "PermissionDenied");
  await h.host.writeDocument("body", "<p>one</p>");
  await h.host.writeDocument("body", "<p>two</p>");
  await h.host.writeDocument("cover", "<h1>T</h1>");
  await refused(h.host.writeDocument("footer" as never, "x"), "InvalidTarget");
  await h.host.reportProgress(1, 2);
  assert.equal(h.document.body, "<p>one</p><p>two</p>");
  assert.equal(h.document.cover, "<h1>T</h1>");
});

test("without a job or a permission nothing works", async () => {
  const none = createTestHarness({ grantedCapabilities: caps });
  await refused(none.host.readItem("a", "body"), "PermissionDenied");
  await refused(none.host.writeDocument("body", "x"), "PermissionDenied");
  await refused(none.host.reportProgress(1, 2), "PermissionDenied");
  const few = createTestHarness({ grantedCapabilities: ["ui.folder.action"], job: { clips: [clip] } });
  await refused(few.host.readItem("a", "body"), "PermissionDenied");
  await refused(few.host.writeDocument("body", "x"), "PermissionDenied");
});

test("cancel and the size limit stop the plugin", async () => {
  const job: HarnessJob = { clips: [clip] };
  const h = createTestHarness({ grantedCapabilities: caps, job });
  await refused(h.host.writeDocument("body", "x".repeat(97 * 1024 * 1024)), "QuotaExceeded");
  job.cancelled = true;
  await refused(h.host.readItem("a", "body"), "Cancelled");
});

test("folder actions in the manifest", async () => {
  const manifest = {
    pluginId: "dev.example.x", publisher: "X", version: "1.0.0", apiRange: ">=1.1.0 <2.0.0",
    entryPoint: "plugin.wasm", capabilities: caps, commands: [{ name: "save" }],
    folderActions: [{ command: "save", label: "Save as PDF", output: "pdf" }],
  };
  assert.deepEqual(await validateManifest(manifest), { valid: true, errors: [] });
  const [action] = manifest.folderActions;
  for (const change of [
    { folderActions: [{ ...action, command: "other" }] },
    { folderActions: [action, { ...action, label: "Again" }] },
    { folderActions: [{ ...action, label: " padded" }] },
    { folderActions: [{ ...action, label: "two\nlines" }] },
    { folderActions: [{ ...action, output: "exe" }] },
    { capabilities: ["jobs.clips.read"] },
  ]) {
    assert.equal((await validateManifest({ ...manifest, ...change })).valid, false, JSON.stringify(change));
  }
});
