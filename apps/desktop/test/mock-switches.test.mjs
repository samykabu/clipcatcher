// The switches of the mock backend, and its plugins and catalog.
import assert from "node:assert/strict";
import test from "node:test";
import { call, listen } from "../src/api/client.ts";
import { installMock, manualClock, parseSwitches } from "../src/mock/index.ts";

const PASSPHRASE = "correct horse battery staple notes";

async function start(switches = {}) {
  const clock = manualClock();
  globalThis.window = {};
  const mock = installMock(globalThis.window, { clock, switches, switchMs: 0 });
  /** Waits for a promise while moving the mock's time on. */
  const settle = async (promise) => {
    let done = false;
    const mark = () => { done = true; };
    promise.then(mark, mark);
    for (let i = 0; i < 400 && !done; i++) await clock.advance(50);
    assert.ok(done, "the call should have ended");
    return promise;
  };
  return { mock, clock, settle };
}

const ids = async () => (await call("vaults_list", {})).map((v) => v.id);

async function rejection(promise) {
  try {
    await promise;
  } catch (error) {
    return error;
  }
  assert.fail("the call should have been rejected");
}

test("switches are read from the page address", () => {
  assert.deepEqual(parseSwitches("?mock=locked,slow"), { locked: true, slow: true });
  assert.deepEqual(parseSwitches("?x=1&mock=slow:300,errors:5,nonsense"), { slow: 300, errors: 5 });
  assert.deepEqual(parseSwitches("?other=1"), {});
  assert.deepEqual(parseSwitches(""), {});
});

test("locked: Personal starts locked and the switch can be turned off again", async () => {
  const { mock } = await start({ locked: true });
  const sessions = [];
  await listen("session-changed", (s) => sessions.push(s.state));
  const [personal] = await call("vaults_list", {});
  assert.equal(personal.locked, true);
  assert.equal(personal.waiting, 3);
  assert.equal((await call("session_get", {})).state, "locked");
  assert.equal((await rejection(call("home_overview", { vaultId: personal.id }))).code, "vault_locked");
  assert.deepEqual((await call("plugin_get", { vaultId: personal.id, pluginId: "diagrams" })).settingValues, null);

  assert.equal(mock.set({ locked: false }).locked, false);
  assert.equal(sessions.at(-1), "open");
  assert.equal((await call("home_overview", { vaultId: personal.id })).clips, 465);
  mock.set({ locked: true });
  assert.equal(sessions.at(-1), "locked");
});

test("offline: what needs the network says so, the rest works", async () => {
  const { mock } = await start({ offline: true });
  const [vaultId] = await ids();
  for (const [name, input] of [
    ["feeds_check", { vaultId }], ["feed_find", { vaultId, url: "fieldnotes.example" }],
    ["feed_follow", { vaultId, url: "https://new.example/feed.xml" }], ["clip_from_address", { vaultId, url: "https://new.example/a" }],
    ["catalog_refresh", {}], ["catalog_install", { pluginId: "highlighter" }], ["plugin_update_check", {}],
  ]) {
    assert.equal((await rejection(call(name, input))).code, "offline", name);
  }
  assert.equal((await call("feeds_counts", { vaultId })).paused, "offline");
  assert.equal((await call("catalog_status", {})).state, "offline");
  assert.ok((await call("catalog_page", {})).total > 0, "the last good copy can be browsed");
  assert.equal((await call("clips_page", { vaultId, query: {} })).total, 465);

  mock.set({ offline: false });
  assert.equal((await call("feeds_counts", { vaultId })).paused, null);
  assert.equal((await call("catalog_refresh", {})).state, "fresh");
  assert.equal((await call("feeds_check", { vaultId })).kind, "feeds_check");
});

test("slow: every answer waits", async () => {
  const { mock, clock } = await start({ slow: true });
  assert.equal(mock.switches().slow, 1200);
  let answer = null;
  call("vaults_list", {}).then((v) => { answer = v; });
  await clock.advance(1100);
  assert.equal(answer, null, "not yet");
  await clock.advance(200);
  assert.equal(answer.length, 3);

  mock.set({ slow: 300 });
  let failed = null;
  call("clip_get", { vaultId: answer[0].id, id: "nothing" }).catch((e) => { failed = e; });
  await clock.advance(250);
  assert.equal(failed, null);
  await clock.advance(100);
  assert.equal(failed.code, "not_found", "errors wait too");

  mock.set({ slow: false });
  assert.equal((await call("vaults_list", {})).length, 3);
});

test("errors: changes fail, reading goes on", async () => {
  const { mock } = await start({ errors: true });
  const [vaultId, company] = await ids();
  const tree = await call("folders_tree", { vaultId });
  for (const [name, input] of [
    ["folder_add", { vaultId, path: "New folder" }], ["clip_create", { vaultId, title: "A note", markdown: "Text" }],
    ["vault_rename", { vaultId: company, name: "Work" }], ["app_settings_set", { change: { theme: "dark" } }],
  ]) {
    const error = await rejection(call(name, input));
    assert.equal(error.code, "storage_failure", name);
    assert.ok(error.message.length > 0);
  }
  assert.deepEqual(await call("folders_tree", { vaultId }), tree, "nothing changed");
  assert.equal((await call("app_settings_get", {})).theme, "system");
  assert.equal((await call("vault_open", { vaultId: company })).vault.id, company, "switching still works");

  mock.reset({ errors: 3 });
  const outcomes = [];
  for (let i = 1; i <= 6; i++) {
    outcomes.push(await call("folder_add", { vaultId, path: `Folder ${i}` }).then(() => "ok", (e) => e.code));
  }
  assert.deepEqual(outcomes, ["ok", "ok", "storage_failure", "ok", "ok", "storage_failure"]);
});

test("partial: Personal is 62 % encrypted with a paused job that can go on", async () => {
  const { clock } = await start({ partial: true });
  const [personal] = await call("vaults_list", {});
  assert.equal(personal.encryption, "partial");
  assert.equal(personal.encryptedPercent, 62);
  const status = await call("encryption_status", { vaultId: personal.id });
  assert.equal(status.state, "partial");
  assert.equal(status.encryptedPercent, 62);
  assert.equal(status.job.kind, "encrypt");
  assert.equal(status.job.phase, "paused");
  assert.equal(Math.round((status.job.done / status.job.total) * 100), 62);
  assert.equal(clock.pending(), 0, "a paused job has no timer");
  assert.deepEqual((await call("jobs_list", {})).map((j) => j.id), [status.job.id]);

  const percents = [];
  await listen("vaults-changed", (p) => percents.push(p.vaults[0].encryptedPercent));
  const going = await call("encrypt_start", { vaultId: personal.id, include: [] });
  assert.equal(going.id, status.job.id);
  assert.equal(going.phase, "running");
  await clock.advance(120_000);
  const done = await call("encryption_status", { vaultId: personal.id });
  assert.equal(done.state, "partial");
  assert.equal(done.encryptedPercent, 99);
  assert.equal(done.job, null);
  assert.equal(done.lastResult.kind, "encrypt");
  assert.equal(done.lastResult.converted + done.lastResult.skipped + done.lastResult.failed, 465);
  assert.ok(percents.some((p) => p > 62 && p < 100));
  const failed = await call("migration_files", { vaultId: personal.id, outcome: "failed" });
  assert.equal(failed.total, done.lastResult.failed);
  assert.equal(failed.total, 1);
  await call("migration_retry", { vaultId: personal.id, paths: failed.items.map((file) => file.path) });
  await clock.advance(120_000);
  const retried = await call("encryption_status", { vaultId: personal.id });
  assert.equal(retried.lastResult.failed, 0);
  assert.equal(retried.state, "full");
  assert.equal(retried.encryptedPercent, null);
});

test("firstRun: no vault yet, and setup ends with the first vault", async () => {
  await start({ firstRun: true });
  assert.deepEqual(await call("vaults_list", {}), []);
  const session = await call("session_get", {});
  assert.equal(session.state, "none");
  assert.equal(session.vault, null);
  assert.equal((await call("app_info", {})).setupDone, false);
  assert.equal((await call("app_settings_get", {})).setupDone, false);
  assert.deepEqual((await call("agents_get", {})).keys, []);

  assert.equal((await rejection(call("vault_create", { name: "Notes", path: "D:\\Notes", passphrase: "short" }))).code, "weak_passphrase");
  const made = await call("vault_create", { name: "Notes", path: "D:\\Notes", passphrase: "seven green kettles on a quiet shelf" });
  assert.equal(made.vault.encryption, "full");
  assert.match(made.recoveryKey, /^[A-Z2-9]{4}(-[A-Z2-9]{4}){5}$/);
  assert.equal((await call("app_info", {})).setupDone, true);
  const opened = await call("vault_open", { vaultId: made.vault.id });
  assert.equal(opened.state, "open");
  assert.equal((await call("clips_page", { vaultId: made.vault.id, query: {} })).total, 0);
});

test("readOnly: the open vault can be read and not changed", async () => {
  const { mock } = await start({ readOnly: true });
  const [personal] = await call("vaults_list", {});
  const vaultId = personal.id;
  assert.equal(personal.readOnly, true);
  assert.equal((await call("session_get", {})).vault.readOnly, true);
  const clip = (await call("clips_page", { vaultId, query: {} })).items[0];
  const doc = await call("clip_get", { vaultId, id: clip.id });
  assert.equal(doc.readOnly, true);
  for (const [name, input] of [
    ["clip_save", { vaultId, id: clip.id, expectedRevision: doc.revision, markdown: "Changed" }],
    ["clip_create", { vaultId, title: "A note", markdown: "" }], ["folder_add", { vaultId, path: "New" }],
    ["clips_remove", { vaultId, ids: [clip.id] }], ["clips_move_to", { vaultId, ids: [clip.id], folder: "Inbox" }],
  ]) {
    assert.equal((await rejection(call(name, input))).code, "vault_read_only", name);
  }
  mock.set({ readOnly: false });
  assert.equal((await call("clip_get", { vaultId, id: clip.id })).readOnly, false);
  assert.equal((await call("folder_add", { vaultId, path: "New" })).folders.some((f) => f.path === "New"), true);
});

test("noCatalog: the build has no catalog", async () => {
  const { mock } = await start({ noCatalog: true });
  assert.equal((await call("app_info", {})).features.catalog, false);
  assert.deepEqual(await call("catalog_status", {}), { state: "not_configured", lastCheckedAt: null, plugins: 0, categories: [] });
  for (const [name, input] of [
    ["catalog_page", {}], ["catalog_refresh", {}], ["catalog_entry", { pluginId: "highlighter" }],
    ["catalog_install", { pluginId: "highlighter" }], ["plugin_update_check", {}],
  ]) {
    assert.equal((await rejection(call(name, input))).code, "catalog_unavailable", name);
  }
  assert.equal((await call("plugins_list", {})).length, 6, "installed plugins still show");
  mock.set({ noCatalog: false });
  assert.equal((await call("catalog_status", {})).state, "fresh");
});

test("reset brings the sample data back", async () => {
  const { mock } = await start();
  const [vaultId] = await ids();
  await call("folder_add", { vaultId, path: "Scratch" });
  await call("vault_rename", { vaultId, name: "Mine" });
  const generation = (await call("session_get", {})).generation;
  mock.reset();
  const session = await call("session_get", {});
  assert.equal(session.vault.name, "Personal");
  assert.ok(session.generation > generation, "what the window held is stale");
  assert.ok(!(await call("folders_tree", { vaultId })).folders.some((f) => f.path === "Scratch"));
});

test("plugins: the list and a plugin's page", async () => {
  await start();
  const [personal, company] = await ids();
  const list = await call("plugins_list", { vaultId: personal });
  assert.deepEqual(list.map((p) => p.id), ["clip-to-pdf", "diagrams", "related-clips", "word-goals", "citations", "note-templates"]);
  const state = Object.fromEntries(list.map((p) => [p.id, p.state]));
  assert.deepEqual(state, {
    "clip-to-pdf": "on", diagrams: "update_needs_permission", "related-clips": "on", "word-goals": "problem",
    citations: "on", "note-templates": "needs_permission",
  });
  assert.equal(list[0].bundled, true);
  assert.deepEqual(list[1].update, { version: "1.0.0", wantsMore: true });
  assert.equal(list[3].problem, "failed_to_start");
  assert.ok((await call("plugins_list", {})).every((p) => p.allowedHere === false), "no vault named, nothing allowed");
  const there = await call("plugins_list", { vaultId: company });
  assert.deepEqual(there.filter((p) => p.allowedHere).map((p) => p.id), ["clip-to-pdf"]);

  const page = await call("plugin_get", { vaultId: personal, pluginId: "diagrams" });
  assert.equal(page.name, "Diagrams");
  assert.deepEqual(page.permissions.hosts, ["diagrams.example"]);
  assert.equal(page.permissions.canSendOut, true);
  assert.deepEqual(Object.keys(page.places).sort(), ["clipToolbar", "codeBlocks", "commandPalette", "editorToolbar", "export", "folderMenu", "sidebarPanel", "slashMenu"]);
  assert.equal(page.places.editorToolbar[0].pinned, true);
  assert.deepEqual(page.places.export, []);
  assert.equal(page.allowances.length, 3);
  assert.deepEqual(page.allowances.map((a) => a.locked), [false, false, true]);
  assert.equal(page.allowances[1].allowedAt, null);
  assert.equal(page.settingValues.maxNodes, 40);
  assert.equal(page.settingValues.caption, "");
  assert.deepEqual(page.pendingUpdate.more.map((m) => m.capability), ["network"]);
  assert.equal((await rejection(call("plugin_get", { pluginId: "nothing" }))).code, "not_found");

  const places = await call("contributions", { vaultId: personal });
  assert.ok(places.editorToolbar.some((c) => c.pluginId === "diagrams" && c.ready));
  assert.ok(places.slashMenu.some((c) => c.pluginId === "note-templates" && !c.ready), "not allowed here yet");
  assert.ok(!places.sidebarPanel.some((c) => c.pluginId === "word-goals"), "a plugin that is off offers nothing");
});

test("plugins: allowed per vault", async () => {
  await start();
  const [personal, company] = await ids();
  const told = [];
  await listen("plugins-changed", (p) => told.push(p.pluginId));
  await call("vault_open", { vaultId: company });
  const run = { vaultId: company, pluginId: "diagrams", command: "make-diagram", runId: "r1", input: { kind: "selection", text: "A\nB", block: "", direction: "ltr" }, options: {}, theme: "light" };
  const refused = await rejection(call("plugin_run", run));
  assert.equal(refused.code, "not_allowed");
  assert.deepEqual(refused.detail, { kind: "plugin", pluginId: "diagrams", reason: "needs_permission" });

  const stale = await rejection(call("plugin_allow", { vaultId: company, pluginId: "diagrams", capabilities: ["clips.read"], hosts: [], keep: "always" }));
  assert.equal(stale.code, "conflict", "what the owner saw must be what the plugin asks");
  const allow = { vaultId: company, pluginId: "diagrams", capabilities: ["clips.read", "clips.write", "network"], hosts: ["diagrams.example"], keep: "once" };
  const allowed = await call("plugin_allow", allow);
  assert.equal(allowed.allowedHere, true);
  assert.equal(typeof allowed.allowances.find((a) => a.vaultId === company).allowedAt, "number");
  assert.deepEqual(told, ["diagrams"]);

  // "once" lasts until the vault closes.
  await call("vault_open", { vaultId: personal });
  await call("vault_open", { vaultId: company });
  assert.equal((await call("plugin_get", { vaultId: company, pluginId: "diagrams" })).allowedHere, false);
  await call("plugin_allow", { ...allow, keep: "always" });
  await call("vault_open", { vaultId: personal });
  await call("vault_open", { vaultId: company });
  assert.equal((await call("plugin_get", { vaultId: company, pluginId: "diagrams" })).allowedHere, true);
  assert.equal((await call("plugin_take_back", { vaultId: company, pluginId: "diagrams" })).state, "needs_permission");
  assert.equal((await call("plugin_get", { vaultId: personal, pluginId: "diagrams" })).allowedHere, true, "the other vault keeps its own answer");
});

test("plugins: Diagrams draws a diagram, shows a preview, and can be stopped", async () => {
  const { settle } = await start();
  const [vaultId] = await ids();
  const input = { kind: "selection", text: "- Clip the page\n- Read it\n- File it", block: "", direction: "ltr" };
  const run = { vaultId, pluginId: "diagrams", command: "make-diagram", input, options: { kind: "flow" }, theme: "light" };
  const result = await settle(call("plugin_run", { ...run, runId: "run-1" }));
  assert.equal(result.kind, "edit");
  assert.match(result.replace, /^```diagram\nflow\n/);
  assert.match(result.replace, /Clip the page --> Read it/);
  assert.match(result.replace, /```$/);

  const empty = await settle(call("plugin_run", { ...run, runId: "run-2", input: { ...input, text: "  " } }));
  assert.equal(empty.kind, "nothing");
  assert.equal((await rejection(settle(call("plugin_run", { ...run, runId: "run-3", command: "nothing" })))).code, "not_found");

  const pending = call("plugin_run", { ...run, runId: "run-4" });
  await call("plugin_run_cancel", { runId: "run-4" });
  assert.equal((await rejection(settle(pending))).code, "cancelled");

  const preview = await call("plugin_preview", { vaultId, pluginId: "diagrams", previewId: "diagram", input, options: {}, theme: "dark" });
  assert.equal(preview.kind, "drawn");
  assert.equal(preview.format, "svg");
  assert.equal(preview.shape, "wide");
  assert.match(preview.body, /^<svg[\s\S]*Clip the page[\s\S]*<\/svg>$/);
  assert.doesNotMatch(preview.body, /<script/i);
  const blank = await call("plugin_preview", { vaultId, pluginId: "diagrams", previewId: "diagram", input: { kind: "none" }, options: {}, theme: "light" });
  assert.deepEqual(blank, { kind: "nothing", text: "Select a few lines to draw." });

  const off = await rejection(settle(call("plugin_run", { vaultId, pluginId: "word-goals", command: "show-goal", runId: "run-5", input: { kind: "document", text: "x", block: "", direction: "ltr" }, options: {}, theme: "light" })));
  assert.equal(off.code, "plugin_failed");
  assert.equal(off.detail.reason, "off");

  const file = await settle(call("plugin_run", { vaultId, pluginId: "citations", command: "export-list", runId: "run-6", input: { kind: "clips", ids: [] }, options: {}, theme: "light" }));
  assert.equal(file.kind, "file");
  assert.deepEqual(await call("plugin_file_save", { fileId: file.fileId, path: "D:\\Exports\\Reading list.txt" }), { path: "D:\\Exports\\Reading list.txt" });
  assert.equal((await rejection(call("plugin_file_save", { fileId: file.fileId, path: "D:\\x.txt" }))).code, "not_found");
});

test("plugins: settings, pins, updates, delete and undo", async () => {
  await start();
  const [vaultId] = await ids();
  const values = await call("plugin_settings_set", { vaultId, pluginId: "diagrams", values: { style: "hand", caption: "Drawn by hand" } });
  assert.equal(values.style, "hand");
  assert.equal(values.caption, "Drawn by hand");
  const bad = await rejection(call("plugin_settings_set", { vaultId, pluginId: "diagrams", values: { maxNodes: 9000 } }));
  assert.equal(bad.code, "invalid_input");
  assert.deepEqual(bad.detail, { kind: "field", field: "maxNodes" });
  assert.equal((await rejection(call("plugin_settings_set", { pluginId: "diagrams", values: { caption: "x" } }))).code, "invalid_input");

  await call("plugin_options_remember", { vaultId, pluginId: "diagrams", values: { kind: "tree" } });
  assert.deepEqual((await call("plugin_get", { vaultId, pluginId: "diagrams" })).rememberedOptions, { kind: "tree" });
  await call("contribution_pin", { place: "slashMenu", pluginId: "diagrams", command: "make-diagram", pinned: true });
  assert.equal((await call("contributions", { vaultId })).slashMenu.find((c) => c.pluginId === "diagrams").pinned, true);

  // Citations has a small update; Diagrams wants more and must be allowed again.
  const found = await call("plugin_update_check", {});
  assert.deepEqual(found.map((p) => p.id).sort(), ["citations", "diagrams"]);
  assert.equal((await call("plugin_update", { pluginId: "citations" })).version, "1.2.0");
  assert.equal((await rejection(call("plugin_update", { pluginId: "diagrams", vaultId }))).code, "not_allowed");
  const allowMore = { vaultId, pluginId: "diagrams", capabilities: ["clips.read", "clips.write", "network"], hosts: ["fonts.diagrams.example"], keep: "always" };
  const updated = await call("plugin_update", { pluginId: "diagrams", vaultId, allowMore });
  assert.equal(updated.version, "1.0.0");
  assert.equal(updated.state, "on");
  assert.equal(updated.pendingUpdate, null);
  assert.deepEqual(updated.permissions.hosts, ["diagrams.example", "fonts.diagrams.example"]);

  assert.equal((await rejection(call("plugin_delete", { pluginId: "clip-to-pdf" }))).code, "not_allowed");
  const gone = await call("plugin_delete", { pluginId: "citations" });
  assert.equal((await call("plugins_list", {})).length, 5);
  assert.equal((await call("plugin_delete_undo", { token: gone.undo.token })).id, "citations");
  assert.equal((await call("plugins_list", { vaultId })).find((p) => p.id === "citations").allowedHere, true);

  assert.equal((await call("plugin_set_enabled", { pluginId: "diagrams", enabled: false })).state, "off");
  assert.equal((await rejection(call("plugin_set_enabled", { pluginId: "word-goals", enabled: true }))).code, "plugin_failed");
  const added = await call("plugin_add_folder", { folder: "D:\\Plugins\\my-helper" });
  assert.equal(added.source, "folder");
  assert.equal(added.enabled, false);
  assert.equal(added.review, null);
  assert.equal((await rejection(call("plugin_add_folder", { folder: "D:\\Plugins\\my-helper" }))).code, "already_exists");
});

test("catalog: a page, an entry, and an install that starts off", async () => {
  const { clock } = await start();
  const status = await call("catalog_status", {});
  assert.equal(status.state, "fresh");
  assert.equal(status.plugins, 13);
  assert.equal(status.categories.reduce((n, c) => n + c.plugins, 0), 13);

  const first = await call("catalog_page", { limit: 5 });
  assert.equal(first.total, 13);
  assert.equal(first.items.length, 5);
  const rest = await call("catalog_page", { limit: 200, cursor: first.nextCursor });
  assert.equal(new Set([...first.items, ...rest.items].map((e) => e.id)).size, 13);
  assert.equal((await rejection(call("catalog_page", { text: "epub", cursor: first.nextCursor }))).code, "stale_cursor");
  assert.deepEqual((await call("catalog_page", { text: "epub" })).items.map((e) => e.id), ["clip-to-epub"]);
  const exports = await call("catalog_page", { category: "Export" });
  assert.ok(exports.total > 0 && exports.items.every((e) => e.category === "Export"));
  assert.ok((await call("catalog_page", { checkedOnly: true })).items.every((e) => e.review.level === "checked"));
  assert.equal(rest.items.find((e) => e.id === "diagrams").installed, "0.9.2");

  const entry = await call("catalog_entry", { pluginId: "highlighter" });
  assert.equal(entry.installed, null);
  assert.equal(entry.installing, false);
  assert.ok(entry.writeUp.length > 0);
  assert.equal((await rejection(call("catalog_entry", { pluginId: "nothing" }))).code, "not_found");
  assert.equal((await rejection(call("catalog_install", { pluginId: "diagrams" }))).code, "already_exists");

  const told = [];
  const jobs = [];
  await listen("plugins-changed", (p) => told.push(p.pluginId));
  await listen("job-changed", (p) => jobs.push(p.job));
  const job = await call("catalog_install", { pluginId: "highlighter" });
  assert.equal(job.kind, "catalog_install");
  assert.equal(job.vaultId, null);
  assert.equal((await call("catalog_entry", { pluginId: "highlighter" })).installing, true);
  assert.equal((await rejection(call("catalog_install", { pluginId: "highlighter" }))).code, "already_exists");
  await clock.advance(5000);
  assert.equal(jobs.at(-1).phase, "done");
  assert.deepEqual(told, ["highlighter"]);
  const installed = (await call("plugins_list", {})).find((p) => p.id === "highlighter");
  assert.equal(installed.enabled, false, "a new plugin starts off");
  assert.equal(installed.source, "catalog");
  const after = await call("catalog_entry", { pluginId: "highlighter" });
  assert.equal(after.installed, after.version);
  assert.equal(after.installing, false);
  assert.equal(clock.pending(), 0);
});
