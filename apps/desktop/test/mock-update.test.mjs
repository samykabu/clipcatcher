// The mock's side of updates and "What's new": the same answers the hub gives (update.rs, whats_new.rs).
import assert from "node:assert/strict";
import test from "node:test";
import { call, listen } from "../src/api/client.ts";
import { installMock, manualClock } from "../src/mock/index.ts";

async function start(switches = {}) {
  const clock = manualClock();
  globalThis.window = {};
  const mock = installMock(globalThis.window, { clock, switches, switchMs: 0, flushMs: { heard: 50, write: 200, anyway: 100 } });
  const events = [];
  await listen("update-changed", (state) => events.push(state));
  return { mock, clock, events };
}
const rejection = (promise) => promise.then(() => assert.fail("the call should have been rejected"), (error) => error);

test("nothing starts by itself, and without a newer version a check says the app is up to date", async () => {
  const { mock, events } = await start();
  assert.equal(mock.clock.pending(), 0);
  assert.deepEqual(await call("update_state", {}), { phase: "idle", current: "0.1.0", version: null, notes: null, received: 0, total: null, problem: null, checkedAt: null, later: false, mode: "on" });
  const checked = await call("update_check", {});
  assert.equal(checked.phase, "current");
  assert.equal(typeof checked.checkedAt, "number");
  assert.deepEqual(events.at(-1), checked);
  // Nothing to download, nothing to install.
  assert.equal((await call("update_download", {})).phase, "current");
  assert.equal((await rejection(call("update_install", {}))).code, "conflict");
  assert.equal((await call("app_settings_get", {})).updateCheck, true);
  assert.equal((await call("app_settings_set", { change: { updateCheck: false } })).updateCheck, false);
});

test("a newer version: offered, downloaded step by step only when asked, cancelled, put off", async () => {
  const { mock, clock, events } = await start({ update: true });
  const offered = await call("update_state", {});
  assert.deepEqual([offered.phase, offered.version, offered.later], ["available", "9.9.9", false]);
  assert.match(offered.notes, /^- .+\n- /);
  assert.equal(mock.clock.pending(), 0, "nothing downloads before the person asks");
  assert.equal((await call("update_later", {})).later, true);
  assert.equal((await call("update_check", {})).later, true);
  // Update now.
  assert.equal((await call("update_download", {})).phase, "downloading");
  await clock.advance(400);
  const moving = await call("update_state", {});
  assert.ok(moving.received > 0 && moving.received < moving.total);
  // Cancel: the offer stays, the rest never arrives.
  const stopped = await call("update_cancel", {});
  assert.deepEqual([stopped.phase, stopped.received, stopped.total], ["available", 0, null]);
  await clock.advance(5000);
  assert.equal((await call("update_state", {})).phase, "available");
  // Again, to the end.
  await call("update_download", {});
  await clock.advance(400 * 5);
  const ready = await call("update_state", {});
  assert.deepEqual([ready.phase, ready.received, ready.total], ["ready", 12_400_000, 12_400_000]);
  assert.ok(events.some((state) => state.phase === "downloading" && state.received > 0));
  // A check does not throw the file away.
  assert.equal((await call("update_check", {})).phase, "ready");
});

test("restart to update: refused while work runs or something is unwritten, and then the app closes", async () => {
  const { mock, clock } = await start({ update: true });
  await call("update_download", {});
  await clock.advance(400 * 5);
  mock.world.update.busy = ["migration", "pdf"];
  const busy = await rejection(call("update_install", {}));
  assert.deepEqual([busy.code, busy.message, busy.detail], ["vault_busy", "A vault's files are being converted. A PDF is being prepared. Update when that is done.", { kind: "busy", blockers: ["migration", "pdf"] }]);
  mock.world.update.busy = [];
  // The window says that something could not be written.
  await call("flush_done", {});
  const stop = await listen("flush-now", (e) => {
    assert.equal(e.reason, "restart");
    void call("flush_done", { token: e.token, writing: true }).then(() => call("flush_done", { token: e.token, unsaved: true }));
  });
  const unsaved = await rejection(call("update_install", {}));
  assert.deepEqual([unsaved.code, unsaved.detail], ["vault_busy", { kind: "busy", blockers: ["unsaved"] }]);
  assert.equal(mock.world.quitted, false);
  assert.equal((await call("update_state", {})).phase, "ready");
  // "Close anyway".
  assert.equal(await call("update_install", { unsaved: "close" }), null);
  assert.equal(mock.world.quitted, true);
  assert.equal((await call("update_state", {})).phase, "installing");
  stop();
});

test("offline: a check answers with what went wrong and keeps what it knew; a separate copy does not install", async () => {
  const { mock } = await start({ update: true, offline: true });
  const answer = await call("update_check", {});
  assert.deepEqual([answer.phase, answer.version, answer.problem.code], ["available", "9.9.9", "offline"]);
  mock.set({ offline: false });
  assert.equal((await call("update_check", {})).problem, null);
  mock.world.update.state.mode = "separate";
  assert.equal((await rejection(call("update_download", {}))).code, "unsupported");
  mock.world.update.state.mode = "unavailable";
  assert.equal((await call("update_check", {})).problem.code, "unsupported");
});

test("what's new: nothing by default, told once with the switch, and the errors switch does not touch updates", async () => {
  assert.deepEqual(await (await start(), call("whats_new", {})), { current: "0.1.0", since: null });
  await start({ whatsNew: true, errors: true });
  assert.deepEqual(await call("whats_new", {}), { current: "99.0.0", since: "0.0.0" });
  assert.equal(await call("whats_new_seen", {}), null);
  assert.equal((await call("whats_new", {})).since, null);
  assert.equal((await call("update_check", {})).phase, "current");
});
