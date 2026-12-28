import assert from "node:assert/strict";
import test from "node:test";
import * as api from "../src/api/index.ts";
import { call, errorText, isCommandError, listen, pages } from "../src/api/client.ts";
import { COMMANDS, LEGACY_COMMANDS } from "../src/api/contract/commands.ts";
import { EVENTS } from "../src/api/contract/events.ts";

const AREAS = ["app", "vaults", "lock", "encryption", "folders", "clips", "links", "views", "canvas", "categories",
  "feeds", "articles", "home", "search", "settings", "plugins", "catalog", "pdf", "agents"];
const camel = (name) => name.replace(/_(\w)/g, (_, letter) => letter.toUpperCase());

async function withInvoke(invoke, run, more = {}) {
  globalThis.window = { __TAURI_INTERNALS__: { invoke, ...more } };
  try {
    return await run();
  } finally {
    delete globalThis.window;
  }
}

async function rejection(promise) {
  try {
    await promise;
  } catch (error) {
    return error;
  }
  assert.fail("the call should have been rejected");
}

test("the area modules are exactly the areas of the contract", () => {
  const used = [...new Set(Object.values(COMMANDS).map((meta) => meta.area))].sort();
  assert.deepEqual(used, [...AREAS].sort());
  for (const area of AREAS) assert.equal(typeof api[area], "object", `module ${area}`);
});

test("every command has one wrapper, in the module of its area, sending [name, { request }]", async () => {
  // Call every exported function of every area module and note which command it sends.
  const sent = new Map();
  let wrappers = 0;
  for (const area of AREAS) {
    for (const [exported, wrapper] of Object.entries(api[area])) {
      assert.equal(typeof wrapper, "function", `${area}.${exported}`);
      wrappers += 1;
      const input = { vaultId: "vault-1", path: "Inbox", parent: "Other", name: "Next", probe: `${area}.${exported}` };
      const calls = [];
      const reply = { folders: [], items: [], moved: [], id: "clip-1", folder: "Inbox" };
      const answer = await withInvoke(async (command, args) => { calls.push([command, args]); return reply; },
        () => (wrapper.length === 0 ? wrapper() : wrapper(input)));
      assert.equal(answer, reply);
      assert.equal(calls.length, 1, `${area}.${exported} sends one command`);
      const [command, args] = calls[0];
      assert.deepEqual(args, { request: wrapper.length === 0 ? {} : input }, `${area}.${exported}`);
      if (wrapper.length !== 0) assert.equal(args.request, input, "the input object goes out as it is");
      assert.ok(!sent.has(command), `${command} has two wrappers: ${sent.get(command)} and ${area}.${exported}`);
      sent.set(command, `${area}.${exported}`);
    }
  }
  for (const [name, meta] of Object.entries(COMMANDS)) {
    assert.equal(sent.get(name), `${meta.area}.${camel(name)}`, `wrapper of ${name}`);
  }
  assert.equal(sent.size, Object.keys(COMMANDS).length);
  assert.equal(wrappers, Object.keys(COMMANDS).length);
});

test("no new command or event uses a name of the earlier window", () => {
  const old = new Set(LEGACY_COMMANDS);
  for (const name of Object.keys(COMMANDS)) assert.ok(!old.has(name), `${name} is a legacy command`);
  assert.equal(new Set(LEGACY_COMMANDS).size, LEGACY_COMMANDS.length);
  for (const name of Object.keys(EVENTS)) assert.ok(!api.LEGACY_EVENTS.includes(name), `${name} is a legacy event`);
});

test("a well-formed error comes through as it is", async () => {
  const thrown = { code: "conflict", message: "This clip changed elsewhere.", detail: { kind: "conflict", revision: null } };
  const error = await rejection(withInvoke(async () => { throw thrown; },
    () => api.clips.clipGet({ vaultId: "vault-1", id: "clip-1" })));
  assert.deepEqual(error, thrown);
  assert.ok(isCommandError(error));
  assert.equal(errorText(error), "This clip changed elsewhere.");
});

test("an unknown code becomes internal and keeps its message", async () => {
  const error = await rejection(withInvoke(async () => { throw { code: "brand_new_code", message: "The disk is full." }; },
    () => api.app.appInfo()));
  assert.deepEqual(error, { code: "internal", message: "The disk is full." });
  assert.equal(isCommandError({ code: "brand_new_code", message: "The disk is full." }), false);
  assert.equal(isCommandError({ code: "toString", message: "Not a code." }), false);
});

test("anything else becomes a contract error", async () => {
  const garbage = ["plain text", null, undefined, 42, new Error("boom"), { code: "not_found" },
    { code: "not_found", message: "" }, { code: 7, message: "Seven." }, { message: "No code." }, ["not_found", "x"]];
  for (const thrown of garbage) {
    const error = await rejection(withInvoke(async () => { throw thrown; }, () => api.vaults.vaultsList()));
    assert.deepEqual(error, { code: "contract_error", message: "The app gave an answer the window did not understand." });
  }
  // No Tauri at all: still a CommandError, never a TypeError.
  const error = await rejection(api.vaults.vaultsList());
  assert.equal(error.code, "contract_error");
});

test("errorText gives the message, or a plain sentence", () => {
  assert.equal(errorText({ code: "offline", message: "You are offline." }), "You are offline.");
  assert.equal(errorText({ code: "brand_new_code", message: "Still readable." }), "Still readable.");
  for (const value of [null, undefined, "text", new Error("boom"), { code: "offline", message: "" }, {}]) {
    assert.equal(errorText(value), "Something went wrong. Try again.");
  }
});

test("a vault command without a vault id is refused before it is sent", async () => {
  const calls = [];
  const invoke = async (command, args) => { calls.push([command, args]); return null; };
  await withInvoke(invoke, async () => {
    for (const input of [{}, { vaultId: "" }, { vaultId: null }, { vaultId: 5 }, undefined, null]) {
      const vault = await rejection(api.clips.tagsList(input));       // scope "vault"
      const named = await rejection(api.vaults.vaultReveal(input));   // scope "named"
      for (const error of [vault, named]) {
        assert.equal(error.code, "invalid_input");
        assert.ok(isCommandError(error));
      }
    }
    assert.deepEqual(calls, []);
    // "either" and "app" commands go out without one.
    await api.plugins.pluginsList({});
    await api.encryption.jobCancel({ jobId: "job-1" });
    await call("tags_list", { vaultId: "vault-1" });
  });
  assert.deepEqual(calls, [
    ["plugins_list", { request: {} }],
    ["job_cancel", { request: { jobId: "job-1" } }],
    ["tags_list", { request: { vaultId: "vault-1" } }],
  ]);
  for (const [name, meta] of Object.entries(COMMANDS)) {
    if (meta.scope !== "vault" && meta.scope !== "named") continue;
    const error = await rejection(withInvoke(invoke, () => call(name, {})));
    assert.equal(error.code, "invalid_input", name);
  }
  assert.equal(calls.length, 3);
});

test("listen registers for the event by its name and hands over the payload", async () => {
  const calls = [];
  const callbacks = [];
  const unregistered = [];
  globalThis.window = {
    __TAURI_INTERNALS__: {
      invoke: async (command, args) => { calls.push([command, args]); return command === "plugin:event|listen" ? 42 : null; },
      transformCallback: (callback) => { callbacks.push(callback); return 7; },
    },
    __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener: (event, id) => unregistered.push([event, id]) },
  };
  try {
    const seen = [];
    const stop = await listen("job-changed", (payload) => seen.push(payload));
    assert.deepEqual(calls, [["plugin:event|listen", { event: "job-changed", target: { kind: "Any" }, handler: 7 }]]);
    const job = { id: "job-1", phase: "running" };
    callbacks[0]({ event: "job-changed", id: 42, payload: { job } });
    assert.deepEqual(seen, [{ job }]);
    assert.equal(typeof stop, "function");
    await stop();
    assert.deepEqual(unregistered, [["job-changed", 42]]);
    assert.deepEqual(calls[1], ["plugin:event|unlisten", { event: "job-changed", eventId: 42 }]);

    for (const name of Object.keys(EVENTS)) {
      calls.length = 0;
      await api.listen(name, () => {});
      assert.equal(calls[0][0], "plugin:event|listen");
      assert.equal(calls[0][1].event, name);
    }
  } finally {
    delete globalThis.window;
  }
});

test("pages loads page after page until the end of the list", async () => {
  const cursors = [];
  const book = { first: { items: [1, 2], nextCursor: "c1", total: 5 }, c1: { items: [3, 4], nextCursor: "c2", total: 5 },
    c2: { items: [5], nextCursor: null, total: 5 } };
  const list = pages(async (cursor) => { cursors.push(cursor); return book[cursor ?? "first"]; });
  assert.deepEqual([list.items, list.total, list.done], [[], 0, false]);
  await list.more();
  assert.deepEqual([list.items, list.total, list.done], [[1, 2], 5, false]);
  const before = list.items;
  await Promise.all([list.more(), list.more()]);   // two clicks, one load
  assert.deepEqual(list.items, [1, 2, 3, 4]);
  assert.notEqual(list.items, before, "a new array, so a view sees the change");
  await list.more();
  assert.deepEqual([list.items, list.total, list.done], [[1, 2, 3, 4, 5], 5, true]);
  await list.more();
  assert.deepEqual(cursors, [null, "c1", "c2"]);

  list.reset();
  assert.deepEqual([list.items, list.total, list.done], [[], 0, false]);
  await list.more();
  assert.deepEqual(list.items, [1, 2]);
  assert.deepEqual(cursors, [null, "c1", "c2", null]);
});

test("pages starts again from the first page on a stale cursor, once", async () => {
  const stale = { code: "stale_cursor", message: "The list changed. Loading it again." };
  const cursors = [];
  let fresh = false;
  const list = pages(async (cursor) => {
    cursors.push(cursor);
    if (cursor === "old") { fresh = true; throw stale; }
    return fresh ? { items: ["x", "y", "z"], nextCursor: "new", total: 9 } : { items: ["a", "b"], nextCursor: "old", total: 8 };
  });
  await list.more();
  await list.more();
  assert.deepEqual(cursors, [null, "old", null]);
  assert.deepEqual([list.items, list.total, list.done], [["x", "y", "z"], 9, false]);

  // Stale again right after the restart: the error is passed on and the list keeps what it had.
  const stuck = pages(async (cursor) => {
    if (cursor === null && stuck.items.length === 0) return { items: ["a"], nextCursor: "old", total: 3 };
    throw stale;
  });
  await stuck.more();
  assert.deepEqual(await rejection(stuck.more()), stale);
  assert.deepEqual([stuck.items, stuck.total, stuck.done], [["a"], 3, false]);

  // Other errors, and a stale answer for the first page, are passed on at once.
  const offline = { code: "offline", message: "You are offline." };
  let tries = 0;
  const failing = pages(async () => { tries += 1; throw tries === 1 ? offline : stale; });
  assert.deepEqual(await rejection(failing.more()), offline);
  assert.deepEqual(await rejection(failing.more()), stale);
  assert.equal(tries, 2);
});

test("a reset while a page is on its way drops that page", async () => {
  let release;
  let first = true;
  const list = pages((cursor) => {
    if (first) { first = false; return new Promise((resolve) => { release = () => resolve({ items: ["late"], nextCursor: null, total: 1 }); }); }
    return Promise.resolve({ items: ["now"], nextCursor: null, total: 1 });
  });
  const slow = list.more();
  list.reset();
  await list.more();
  release();
  await slow;
  assert.deepEqual([list.items, list.done], [["now"], true]);
});
