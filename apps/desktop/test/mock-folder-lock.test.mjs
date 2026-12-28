// Exercise the window's session listener as well as the mock hub.
import assert from "node:assert/strict";
import test from "node:test";
import { call, expired, listen } from "../src/api/client.ts";
import { acceptSession, getSession } from "../src/api/session.ts";
import { installMock, manualClock } from "../src/mock/index.ts";

test("folder lock reports unsaved drafts, then survives its own reset while late reads expire", async () => {
  globalThis.window = {};
  installMock(window, { clock: manualClock() });
  const before = await call("session_get", {});
  acceptSession(before);
  await listen("session-changed", acceptSession);
  const target = { vaultId: before.vault.id, path: "Private" };
  await call("folder_unlock", { ...target, with: { kind: "passphrase", passphrase: "seven quiet lamps guard this drawer" } });

  await call("flush_done", {});
  let unsaved = true;
  await listen("flush-now", ({ token }) => call("flush_done", { token, unsaved }));
  await assert.rejects(call("folder_lock", target), { code: "vault_busy", detail: { kind: "busy", blockers: ["unsaved"] } });
  assert.equal(getSession().generation, before.generation);

  unsaved = false;
  const invoke = window.__TAURI_INTERNALS__.invoke;
  const held = Promise.withResolvers();
  window.__TAURI_INTERNALS__.invoke = (name, args) => name === "folders_tree" ? held.promise : invoke(name, args);
  const late = assert.rejects(call("folders_tree", { vaultId: target.vaultId }), error => error === expired);
  const locked = await call("folder_lock", target);
  held.resolve({ folders: [] });
  await late;
  assert.equal(locked.generation, before.generation + 1);
  assert.deepEqual(getSession(), locked);

  // An unrelated generation change must not turn an old lock reply into success.
  const delayed = Promise.withResolvers();
  window.__TAURI_INTERNALS__.invoke = () => delayed.promise;
  const stale = call("folder_lock", target);
  acceptSession({ ...locked, generation: locked.generation + 1 });
  delayed.resolve(locked);
  await assert.rejects(stale, error => error === expired);
});
