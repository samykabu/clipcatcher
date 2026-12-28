// The mock backend answers the contract: every command, the scope rules and paging.
import assert from "node:assert/strict";
import test from "node:test";
import { call, listen } from "../src/api/client.ts";
import { COMMANDS } from "../src/api/contract/commands.ts";
import { HANDLERS, MOCK_MARKER, installMock, manualClock } from "../src/mock/index.ts";

/** A fresh mock on a fake window, with a clock that only moves when told to. */
function start(switches = {}) {
  const clock = manualClock();
  globalThis.window = {};
  const mock = installMock(globalThis.window, { clock, switches, switchMs: 0 });
  /** Waits for a promise while moving the mock's time on. */
  const settle = async (promise) => {
    let done = false;
    const mark = () => { done = true; };
    promise.then(mark, mark);
    for (let i = 0; i < 400 && !done; i++) await clock.advance(50);
    return promise;
  };
  return { mock, clock, settle };
}

async function rejection(promise) {
  try {
    await promise;
  } catch (error) {
    return error;
  }
  assert.fail("the call should have been rejected");
}

test("installing puts a fake Tauri on the window", async () => {
  const { mock } = start();
  assert.equal(typeof window.__TAURI_INTERNALS__.invoke, "function");
  assert.equal(typeof window.__TAURI_INTERNALS__.transformCallback, "function");
  assert.equal(typeof window.__TAURI_INTERNALS__.unregisterCallback, "function");
  assert.equal(typeof window.__TAURI_EVENT_PLUGIN_INTERNALS__.unregisterListener, "function");
  assert.equal(window.__CF_MOCK__, mock);
  assert.equal(mock.marker, MOCK_MARKER);
  assert.match(window.__TAURI_INTERNALS__.convertFileSrc("C:\\a b.png", "asset"), /^asset:\/\/localhost\//);
  assert.equal(mock.clock.pending(), 0, "nothing runs by itself after the start");
});

test("three vaults: Personal open with 465 clips, Company, Archive locked", async () => {
  start();
  const vaults = await call("vaults_list", {});
  assert.deepEqual(vaults.map((v) => v.name), ["Personal", "Company", "Archive"]);
  const [personal, company, archive] = vaults;
  assert.equal(personal.open, true);
  assert.equal(personal.locked, false);
  assert.equal(personal.encryption, "full");
  assert.equal(company.open, false);
  assert.equal(company.encryption, "none");
  assert.equal(archive.locked, true);
  assert.equal(archive.fileCount, 412);

  const session = await call("session_get", {});
  assert.equal(session.state, "open");
  assert.equal(session.vault.id, personal.id);

  const page = await call("clips_page", { vaultId: personal.id, query: {} });
  assert.equal(page.total, 465);
  assert.equal(page.items.length, 30, "30 a page by default");
  const home = await call("home_overview", { vaultId: personal.id });
  assert.equal(home.clips, 465);
});

test("the Archive folder comes in pages of 30 and reaches exactly 412 without a duplicate", async () => {
  start();
  const vaultId = (await call("session_get", {})).vault.id;
  const query = { folder: "Research/Archive" };
  const seen = new Set();
  let cursor = null;
  let rounds = 0;
  do {
    const page = await call("clips_page", { vaultId, query, cursor });
    assert.equal(page.total, 412);
    assert.ok(page.items.length <= 30);
    for (const clip of page.items) {
      assert.ok(!seen.has(clip.id), "no clip comes twice");
      seen.add(clip.id);
    }
    cursor = page.nextCursor;
    rounds += 1;
  } while (cursor !== null && rounds < 50);
  assert.equal(seen.size, 412);
  assert.equal(rounds, 14);

  const big = await call("clips_page", { vaultId, query, limit: 5000 });
  assert.equal(big.items.length, 200, "200 is the most one page holds");
  const first = await call("clips_page", { vaultId, query });
  const stale = await rejection(call("clips_page", { vaultId, query: { folder: "Inbox" }, cursor: first.nextCursor }));
  assert.equal(stale.code, "stale_cursor");
});

test("every command of the contract has a handler, and nothing else has one", () => {
  assert.deepEqual(Object.keys(HANDLERS).sort(), Object.keys(COMMANDS).sort());
  for (const name of Object.keys(COMMANDS)) assert.equal(typeof HANDLERS[name], "function", name);
});

test("an unknown command is refused", async () => {
  start();
  const error = await rejection(window.__TAURI_INTERNALS__.invoke("no_such_command", { request: {} }));
  assert.deepEqual(error, { code: "internal", message: "Unknown command" });
});

test("every vault command refuses another vault's id with vault_changed", async () => {
  start();
  const vaults = await call("vaults_list", {});
  const company = vaults[1];
  const names = Object.keys(COMMANDS).filter((name) => COMMANDS[name].scope === "vault");
  assert.ok(names.length > 80);
  for (const name of names) {
    const error = await rejection(call(name, { vaultId: company.id }));
    assert.equal(error.code, "vault_changed", name);
    assert.deepEqual(error.detail, { kind: "vault", openVaultId: vaults[0].id }, name);
  }
});

test("every vault command answers vault_locked while the vault is locked", async () => {
  start({ locked: true });
  const session = await call("session_get", {});
  assert.equal(session.state, "locked");
  for (const name of Object.keys(COMMANDS).filter((n) => COMMANDS[n].scope === "vault")) {
    const error = await rejection(call(name, { vaultId: session.vault.id }));
    assert.equal(error.code, "vault_locked", name);
    assert.equal(error.detail, undefined, name);
  }
});

test("a command that names a vault answers not_found for an unknown one", async () => {
  start();
  for (const name of Object.keys(COMMANDS).filter((n) => COMMANDS[n].scope === "named")) {
    const error = await rejection(call(name, { vaultId: "no-such-vault" }));
    assert.equal(error.code, "not_found", name);
  }
  const error = await rejection(call("plugins_list", { vaultId: "no-such-vault" }));
  assert.equal(error.code, "not_found");
});

test("listen() of the client gets the events, and stops when asked", async () => {
  const { mock } = start();
  const got = [];
  const stop = await listen("vaults-changed", (payload) => got.push(payload));
  const vaults = await call("vaults_list", {});
  await call("vault_rename", { vaultId: vaults[1].id, name: "Work" });
  assert.equal(got.length, 1);
  assert.equal(got[0].vaults[1].name, "Work");
  await stop();
  await call("vault_rename", { vaultId: vaults[1].id, name: "Company" });
  assert.equal(got.length, 1);
  mock.emit("lock-soon", { vaultId: vaults[0].id, seconds: 30 });
});

test("answers are copies: changing one does not change the mock", async () => {
  start();
  const vaults = await call("vaults_list", {});
  vaults[0].name = "Changed in the window";
  assert.equal((await call("vaults_list", {}))[0].name, "Personal");
});
