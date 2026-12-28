// The mock keeps an unsaved edit as the hub does: whole, until it is acknowledged by its name, and it
// asks the window to write before a vault closes, for a short time only. No browser.
import assert from "node:assert/strict";
import test from "node:test";
import { call, listen } from "../src/api/client.ts";
import { installMock } from "../src/mock/index.ts";

const PASSPHRASE = "correct horse battery staple notes";
async function start(options = {}) {
  globalThis.window = {};
  const mock = installMock(globalThis.window, { switchMs: 0, ...options });
  const vaults = await call("vaults_list", {});
  const [personal, company] = vaults.map((v) => v.id);
  return { mock, personal, company };
}
const rejection = async (promise) => { try { await promise; } catch (error) { return error; } assert.fail("the call should have been rejected"); };

test("a draft is whole, is not used up by reading, and goes only by its name", async () => {
  const { personal: vaultId } = await start();
  const made = await call("clip_create", { vaultId, title: "Draft", markdown: "In the file.\n", folder: "Inbox" });
  const draft = async () => (await call("clip_get", { vaultId, id: made.id })).draft;
  assert.equal(await draft(), null);
  const text = "---\ntitle: New title\n---\nTyped.\n";
  await call("draft_keep", { vaultId, id: made.id, draft: "d1", text, markdown: "Typed.\n", baseRevision: made.revision });
  const kept = await draft();
  assert.deepEqual({ id: kept.id, text: kept.text, markdown: kept.markdown, baseRevision: kept.baseRevision }, { id: "d1", text, markdown: "Typed.\n", baseRevision: made.revision });
  assert.ok(kept.savedAt > 0);
  assert.equal((await draft()).id, "d1", "reading twice gives it twice");
  // Another name changes nothing: not by dropping, not by saving.
  await call("draft_drop", { vaultId, id: made.id, draft: "other" });
  const saved = await call("clip_save", { vaultId, id: made.id, expectedRevision: made.revision, markdown: "From another tab.\n", draft: "other" });
  assert.equal((await draft()).id, "d1");
  await call("clip_save", { vaultId, id: made.id, expectedRevision: saved.revision, markdown: "Without a name.\n" });
  assert.equal((await draft()).id, "d1", "a save that names no draft ends none");
  // A newer draft takes the place; the older name no longer removes anything.
  await call("draft_keep", { vaultId, id: made.id, draft: "d2", text: null, markdown: "Newer.\n" });
  await call("draft_drop", { vaultId, id: made.id, draft: "d1" });
  assert.deepEqual([(await draft()).id, (await draft()).text, (await draft()).baseRevision], ["d2", null, null]);
  const now = await call("clip_get", { vaultId, id: made.id });
  await call("clip_save", { vaultId, id: made.id, expectedRevision: now.revision, markdown: "Newer.\n", draft: "d2" });
  assert.equal(await draft(), null, "the save that names it ends it");
  // Without a name the clip's draft goes; a draft kept without a name gets one.
  await call("draft_keep", { vaultId, id: made.id, markdown: "Old window.\n" });
  assert.ok((await draft()).id);
  await call("draft_drop", { vaultId, id: made.id });
  assert.equal(await draft(), null);
  assert.equal((await rejection(call("draft_keep", { vaultId, id: "nowhere", draft: "d3", markdown: "x" }))).code, "not_found");
  await call("draft_drop", { vaultId, id: "nowhere", draft: "d3" });
  for (const bad of [{ draft: "d4" }, { draft: "", markdown: "x" }, { markdown: "x", text: 7 }, { markdown: "x", baseRevision: "r" }]) {
    assert.equal((await rejection(call("draft_keep", { vaultId, id: made.id, ...bad }))).code, "invalid_input", JSON.stringify(bad));
  }
});

test("a draft stays through a lock, and a plain vault keeps drafts too", async () => {
  const { personal, company } = await start();
  const made = await call("clip_create", { vaultId: personal, title: "Locked", markdown: "In the file.\n", folder: "Inbox" });
  await call("draft_keep", { vaultId: personal, id: made.id, draft: "d1", text: "kept", markdown: "kept" });
  await call("vault_lock", { vaultId: personal });
  assert.equal((await rejection(call("draft_keep", { vaultId: personal, id: made.id, draft: "d1", markdown: "late" }))).code, "vault_locked");
  await call("vault_unlock", { vaultId: personal, with: { kind: "passphrase", passphrase: PASSPHRASE } });
  assert.equal((await call("clip_get", { vaultId: personal, id: made.id })).draft.text, "kept");
  await call("vault_open", { vaultId: company });
  const plain = await call("clip_create", { vaultId: company, title: "Plain", markdown: "x\n" });
  await call("draft_keep", { vaultId: company, id: plain.id, draft: "p1", text: "plain draft", markdown: "plain draft" });
  assert.equal((await call("clip_get", { vaultId: company, id: plain.id })).draft.id, "p1");
});

test("before a vault closes the window is asked to write, and waited for a short time only", async () => {
  const { mock, personal, company } = await start();
  const made = await call("clip_create", { vaultId: personal, title: "Flushed", markdown: "In the file.\n", folder: "Inbox" });
  // Nobody listens: a lock does not wait at all.
  let started = Date.now();
  await call("vault_lock", { vaultId: personal });
  assert.ok(Date.now() - started < 500, "no wait without a window");
  await call("vault_unlock", { vaultId: personal, with: { kind: "passphrase", passphrase: PASSPHRASE } });
  // A window that listens writes its last words while the vault is still open, then answers.
  const asked = [];
  let answer = true;
  await listen("flush-now", async ({ token }) => {
    asked.push(token);
    if (!answer) return;
    // The clip is Personal's: only while that vault is the open one is there something to write.
    if ((await call("session_get", {})).vault.id === personal) await call("draft_keep", { vaultId: personal, id: made.id, draft: "d1", text: "last words " + asked.length, markdown: "x" });
    await call("flush_done", { token });
  });
  await call("flush_done", {});
  await call("vault_lock", { vaultId: personal });
  assert.equal(asked.length, 1);
  await call("vault_unlock", { vaultId: personal, with: { kind: "passphrase", passphrase: PASSPHRASE } });
  assert.equal((await call("clip_get", { vaultId: personal, id: made.id })).draft.text, "last words 1", "written before the lock");
  // The lock that comes by itself, and a switch, ask the same way.
  await mock.lockByItself();
  await call("vault_unlock", { vaultId: personal, with: { kind: "passphrase", passphrase: PASSPHRASE } });
  assert.equal((await call("clip_get", { vaultId: personal, id: made.id })).draft.text, "last words 2");
  await call("vault_open", { vaultId: company });
  assert.equal(asked.length, 3);
  await call("vault_open", { vaultId: personal });
  assert.equal(asked.length, 4, "leaving Company asks too");
  assert.equal((await call("clip_get", { vaultId: personal, id: made.id })).draft.text, "last words 3");
  // A window that hangs holds nothing back: the lock happens at the bound.
  answer = false;
  started = Date.now();
  await call("vault_lock", { vaultId: personal });
  const waited = Date.now() - started;
  assert.ok(waited >= 1400 && waited < 4000, `waited ${waited} ms`);
  assert.equal((await call("session_get", {})).state, "locked");
});

test("the window's answer says whether something is unwritten: a lock, switch or Quit by hand then stays open; one that comes by itself goes on", async () => {
  const { mock, personal, company } = await start();
  const seen = [];
  let unsaved = true, ended = [];
  await listen("flush-now", async ({ token, reason }) => { seen.push(reason); await call("flush_done", { token, unsaved }); });
  await listen("flush-end", ({ token }) => { ended.push(token); });
  await call("flush_done", {});
  // Lock by hand: refused with the blocker "unsaved", the vault stays open, and the closing is said to have ended.
  const held = await rejection(call("vault_lock", { vaultId: personal }));
  assert.deepEqual([held.code, held.detail], ["vault_busy", { kind: "busy", blockers: ["unsaved"] }]);
  assert.equal((await call("session_get", {})).state, "open");
  assert.equal(ended.length, 1);
  // Switch by hand: the same.
  assert.deepEqual((await rejection(call("vault_open", { vaultId: company }))).detail, { kind: "busy", blockers: ["unsaved"] });
  assert.equal((await call("session_get", {})).vault.id, personal);
  // Quit: the app stays.
  await call("app_quit", {});
  assert.equal(mock.world.quitted, false);
  assert.equal(await mock.quitFromTray(), false);
  assert.deepEqual(seen, ["lock", "switch", "quit", "quit"]);
  assert.equal(ended.length, 4, "every closing that did not happen is said to have ended");
  // "Close anyway" always works.
  await call("app_quit", { unsaved: "close" });
  assert.equal(mock.world.quitted, true);
  await call("vault_open", { vaultId: company, unsaved: "close" });
  assert.equal((await call("session_get", {})).vault.id, company);
  await call("vault_open", { vaultId: personal, unsaved: "close" });
  // Win+L, sleep, idle: the vault locks whatever the answer.
  await mock.lockByItself();
  assert.equal((await call("session_get", {})).state, "locked");
  assert.equal(seen.at(-1), "auto");
  // Everything written: nothing is held.
  await call("vault_unlock", { vaultId: personal, with: { kind: "passphrase", passphrase: PASSPHRASE } });
  unsaved = false;
  await call("vault_lock", { vaultId: personal });
  assert.equal((await call("session_get", {})).state, "locked");
});

test("a window that says it heard is waited for while it writes; a write that does not come in time counts as unwritten", async () => {
  // The hub's waits, shortened: 200 ms to say "heard", 1500 ms to write for what the person asked for, 700 ms for what happens anyway.
  const { mock, personal } = await start({ flushMs: { heard: 200, write: 1500, anyway: 700 } });
  const pause = (ms) => new Promise((done) => setTimeout(done, ms));
  let takes = 600, unsaved = false;
  const ended = [];
  await listen("flush-now", async ({ token }) => {
    await call("flush_done", { token, writing: true });
    await pause(takes);
    await call("flush_done", { token, unsaved });
  });
  await listen("flush-end", ({ token }) => { ended.push(token); });
  await call("flush_done", {});
  const unlock = () => call("vault_unlock", { vaultId: personal, with: { kind: "passphrase", passphrase: PASSPHRASE } });
  // The write takes longer than a silent window is waited for: the lock happens after it, not at the short bound.
  let started = Date.now();
  await call("vault_lock", { vaultId: personal });
  assert.ok(Date.now() - started >= 550, `the lock waited ${Date.now() - started} ms`);
  await unlock();
  // The same write, failing late: Quit, lock and switch stay open.
  unsaved = true;
  started = Date.now();
  assert.equal(await mock.quitFromTray(), false);
  assert.ok(Date.now() - started >= 550);
  assert.equal(mock.world.quitted, false);
  assert.deepEqual((await rejection(call("vault_lock", { vaultId: personal }))).detail, { kind: "busy", blockers: ["unsaved"] });
  // A write that is still going at the end of the long wait: nothing says it is in the vault, so the app stays.
  takes = 4000;
  unsaved = false;
  started = Date.now();
  assert.equal(await mock.quitFromTray(), false);
  let waited = Date.now() - started;
  assert.ok(waited >= 1400 && waited < 3500, `waited ${waited} ms`);
  assert.equal(mock.world.quitted, false);
  // The window is told that this closing ended, although its write goes on.
  assert.equal(ended.length, 4);
  // A lock that comes by itself waits a shorter, bounded time, and then locks whatever the window does.
  started = Date.now();
  await mock.lockByItself();
  waited = Date.now() - started;
  assert.ok(waited >= 600 && waited < 1400, `waited ${waited} ms`);
  assert.equal((await call("session_get", {})).state, "locked");
});

test("the app says whether a closing still runs, for a window that heard nothing more of it", async () => {
  const { mock, personal, company } = await start({ switchMs: 400 });
  const tokens = [];
  await listen("flush-now", async ({ token }) => { tokens.push(token); await call("flush_done", { token }); });
  await call("flush_done", {});
  assert.deepEqual(await call("flush_state", { token: 99 }), { closing: false });
  // A switch that takes its time: the window has answered, and the closing still runs.
  const switched = call("vault_open", { vaultId: company });
  await new Promise((done) => setTimeout(done, 150));
  assert.equal(tokens.length, 1);
  assert.deepEqual(await call("flush_state", { token: tokens[0] }), { closing: true });
  await switched;
  assert.deepEqual(await call("flush_state", { token: tokens[0] }), { closing: false });
  assert.equal(mock.world.openVaultId, company);
  assert.ok(personal);
});

test("a migration step that restarts the app does not go on over unwritten work", async () => {
  const { personal, company } = await start();
  let unsaved = true;
  const seen = [], ended = [];
  await listen("flush-now", async ({ token, reason }) => { seen.push(reason); await call("flush_done", { token, writing: true }); await call("flush_done", { token, unsaved }); });
  await listen("flush-end", ({ token }) => { ended.push(token); });
  await call("flush_done", {});
  // Encryption of a plain vault: refused before anything changes, and the window is told that nothing closed.
  await call("vault_open", { vaultId: company, unsaved: "close" });
  await call("encryption_setup", { vaultId: company, passphrase: PASSPHRASE });
  const refused = await rejection(call("encrypt_start", { vaultId: company, include: [] }));
  assert.deepEqual([refused.code, refused.detail], ["vault_busy", { kind: "busy", blockers: ["unsaved"] }]);
  assert.match(refused.message, /could not be saved/);
  assert.equal(seen.at(-1), "restart");
  assert.equal(ended.length, seen.length);
  assert.equal((await call("session_get", {})).vault.encryptedPercent, 0, "no file was touched");
  assert.deepEqual(await call("jobs_list", { vaultId: company }), []);
  // Written: the same step starts.
  unsaved = false;
  assert.equal((await call("encrypt_start", { vaultId: company, include: [] })).kind, "encrypt");
  assert.ok(personal);
});
