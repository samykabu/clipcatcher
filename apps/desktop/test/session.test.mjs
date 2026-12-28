import assert from "node:assert/strict";
import test from "node:test";
import { acceptSession, getSession, sessionMap, subscribeSession } from "../src/api/session.ts";
import { call, expired } from "../src/api/client.ts";

test("a switch, a new generation of the same vault and a lock retire caches and pending replies before subscribers run", async () => {
  const cache = sessionMap();
  const a = { state: "open", vault: { id: "a" }, generation: 1 };
  acceptSession(a);
  for (const next of [{ ...a, vault: { id: "b" } }, { ...a, generation: 2, vault: { id: "b" } }, { ...a, generation: 3, state: "locked" }]) {
    const old = getSession();
    let release;
    globalThis.window = { __TAURI_INTERNALS__: { invoke: (_, { request }) => {
      assert.equal(request.generation, old.generation);
      return new Promise(resolve => { release = resolve; });
    } } };
    cache.set("private", true);
    const pending = call("views_list", { vaultId: old.vault.id });
    acceptSession({ ...old });
    assert.equal(cache.size, 1);
    const off = subscribeSession(() => assert.equal(cache.size, 0));
    acceptSession(next);
    await assert.rejects(pending, e => e === expired);
    release(["late"]);
    off();
    acceptSession({ ...old, generation: 0 });
    assert.equal(getSession(), next);
  }
});

test("an answer of 'switching' is no news for a window that shows a session; an event of it is", async () => {
  const { acceptAnswer } = await import("../src/api/session.ts");
  const open = { state: "open", vault: { id: "a" }, generation: 10 };
  acceptSession(open);
  let heard = 0;
  const off = subscribeSession(() => { heard += 1; });
  assert.equal(acceptAnswer({ ...open, state: "switching" }), false);
  assert.equal(getSession(), open);
  assert.equal(heard, 0);
  // Any other answer is taken as if the app had said it.
  const locked = { ...open, state: "locked", generation: 11 };
  assert.equal(acceptAnswer(locked), true);
  assert.equal(getSession(), locked);
  // The app's own word that a switch runs is shown; between two vaults an answer of it is nothing wrong.
  const switching = { ...open, state: "switching", generation: 12, next: "b" };
  acceptSession(switching);
  assert.equal(getSession(), switching);
  assert.equal(acceptAnswer({ ...switching }), true);
  off();
});

test("locking one folder retires only its subtree, including old locations and renamed clips", async () => {
  const { announceLock, noteOpenFolders, noteLocation, repath, sealedNow, locationOf } = await import("../src/api/session.ts");
  const session = { state: "open", vault: { id: "folders" }, generation: 30 };
  acceptSession(session);
  noteLocation("old-tab", "Private/Taxes");
  noteLocation("ordinary", "Privateer");
  noteOpenFolders(["Private", "Family"]);
  noteLocation("other-tab", "Family");
  repath("Private", "Personal");
  noteOpenFolders(["Personal", "Family"]);
  for (let i = 0; i < 5100; i++) noteLocation(String(i), "Personal");
  assert.ok(sealedNow().clip("old-tab"));
  assert.ok(!sealedNow().clip("ordinary"));
  announceLock(["Personal"]);
  acceptSession({ ...session, generation: 31 });
  assert.equal(locationOf("old-tab"), undefined);
  assert.equal(locationOf("other-tab"), "Family");
  assert.equal(locationOf("ordinary"), "Privateer");
  acceptSession({ ...session, generation: 32 });
  assert.equal(locationOf("other-tab"), undefined);
  assert.equal(locationOf("ordinary"), "Privateer");
});
