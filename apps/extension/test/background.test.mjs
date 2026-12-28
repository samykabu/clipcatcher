/**
 * Round-4 tests for the MV3 service worker (issue 10 r4 sender
 * identification, issue 11 r4 standardized operation replies + recovery,
 * issue 12 r4 byte budgets with ZERO native calls on oversized input).
 *
 * Loads the EMITTED dist/background.js (the manifest-loaded module) with a
 * recording Chrome mock — no Node workspace resolution involved.
 *
 * Run: node --test test/   (from apps/extension)
 */

import { test, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createHash } from "node:crypto";
import { pathToFileURL } from "node:url";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = dirname(fileURLToPath(import.meta.url));
const backgroundUrl = pathToFileURL(join(__dirname, "..", "dist", "background.js")).href;

const EXT_ID = "clipperfeedtest0000000000000000000"; // 32-char extension id shape

let chromeMock;
let listener;
let nativeCalls;
/** The worker asks which vault is open before each save. That question is
 *  answered here with this vault and is not counted in nativeCalls. */
let openVault;
/** The present app names its one vault by path. The extension keeps an id made from it, never the path. */
const idOf = (path) => "p-" + createHash("sha256").update(path.toLowerCase()).digest("hex").slice(0, 24);
const NOTES = idOf("D:/Notes"), SECOND = idOf("E:/Second");
const PATHS = { [NOTES]: "D:/Notes", [SECOND]: "E:/Second" };

function storageArea(store = {}) {
  return {
    store,
    get: async (keys) => structuredClone(keys === null ? store
      : Object.fromEntries([keys].flat().filter((key) => key in store).map((key) => [key, store[key]]))),
    set: async (values) => { Object.assign(store, JSON.parse(JSON.stringify(values))); },
    remove: async (keys) => { for (const key of [keys].flat()) delete store[key]; },
  };
}

const POPUP = { id: EXT_ID, origin: `chrome-extension://${EXT_ID}`, url: `chrome-extension://${EXT_ID}/popup.html` };

/** A complete clip message from the popup. */
const clipOp = (opId, extra = {}) => ({ kind: "clip", opId, payload: {
  tabId: 7, url: "https://example.com/page", mode: "page", title: "Page", markdown: "Body",
  capturedAt: "2026-12-11T14:30:00+03:00", vault: NOTES, once: false, ...extra,
} });

function freshMock() {
  nativeCalls = [];
  openVault = undefined;
  let send;
  chromeMock = {
    storage: { local: storageArea(), session: storageArea() },
    runtime: {
      id: EXT_ID,
      lastError: undefined,
      onMessage: {
        addListener: (fn) => {
          listener = fn;
        },
      },
      get sendNativeMessage() {
        return (appName, message, callback) => message.type === "status" && openVault
          ? callback({ protocolVersion: 1, type: "hub.status", payload: {
            requestId: message.payload.requestId, connected: true, version: "0.1.0", vaultPath: openVault } })
          // The present app does not know vault messages. Not counted in nativeCalls either.
          : message.type === "listVaults" && !chromeMock.vaults
            ? callback({ protocolVersion: 1, type: "error", payload: {
              requestId: message.payload.requestId, error: { code: "invalid_request", message: "unknown message type" } } })
            : send(appName, message, callback);
      },
      set sendNativeMessage(next) { send = next; },
    },
  };
  chromeMock.runtime.sendNativeMessage = (appName, message, callback) => {
        nativeCalls.push({ appName, message });
        // Default: the host answers hub_unavailable (M1, no hub).
        callback({
          protocolVersion: 1,
          type: "error",
          payload: {
            requestId: message.payload.requestId,
            error: { code: "hub_unavailable", message: "hub is not running" },
          },
        });
  };
  globalThis.chrome = chromeMock;
}

/** Loads the emitted worker fresh (module registry bust) and returns the
 *  captured listener. */
async function loadWorker() {
  const url = `${backgroundUrl}?v=${Math.random()}`;
  await import(url);
  assert.equal(typeof listener, "function", "worker did not register onMessage listener");
}

/** Dispatch one message through the worker listener; resolves the reply. */
function sendMessage(message, sender = POPUP) {
  if (message?.kind === "clip") openVault = PATHS[message.payload?.vault] ?? message.payload?.vault;
  if (message?.kind === "status") openVault = undefined;
  return new Promise((resolve) => {
    listener(message, sender, resolve);
  });
}

/** A clip message that completes successfully. */
function successMock() {
  return (app, msg, cb) => {
    nativeCalls.push({ appName: app, message: msg });
    cb({
      protocolVersion: 1,
      type: "clip.result",
      payload: {
        requestId: msg.payload.requestId,
        ok: true,
        filePath: "clips/a.md",
        itemId: "i1",
      },
    });
  };
}

beforeEach(async () => {
  freshMock();
  await loadWorker();
});

afterEach(() => {
  delete globalThis.chrome;
  listener = undefined;
});

// ===========================================================================
// Issue 10 r4 — sender identification
// ===========================================================================

test("the popup document is accepted, with or without an origin or a query", async () => {
  for (const sender of [POPUP, { id: EXT_ID, url: POPUP.url }, { ...POPUP, url: POPUP.url + "?a=1#b" }]) {
    nativeCalls.length = 0;
    const reply = await sendMessage({ kind: "status" }, sender);
    assert.equal(reply.error.kind, "hub_unavailable"); // dispatched, not rejected
    assert.equal(nativeCalls.length, 1);
  }
});

test("every other context with this extension's ID is refused before any native call", async () => {
  for (const sender of [
    { id: EXT_ID },
    { id: EXT_ID, url: `chrome-extension://${EXT_ID}/dist/background.js` },
    { id: EXT_ID, url: `chrome-extension://${EXT_ID}/popup.html.evil` },
    { ...POPUP, tab: { id: 7 } },
    { ...POPUP, frameId: 0 },
    { ...POPUP, origin: "null" },
  ]) {
    const reply = await sendMessage({ kind: "status" }, sender);
    assert.match(reply.error.message, /untrusted sender/);
  }
  assert.equal(nativeCalls.length, 0);
});

test("foreign extension id is rejected", async () => {
  const reply = await sendMessage({ kind: "status" }, { ...POPUP, id: "otherextension0000000000000000000" });
  assert.equal(reply.ok, false);
  assert.match(reply.error.message, /untrusted sender/);
  assert.equal(nativeCalls.length, 0);
});

test("same-id tab/content-script sender is rejected for clip", async () => {
  const reply = await sendMessage(clipOp("op-s"), {
    id: EXT_ID,
    tab: { id: 7 },
    frameId: 0,
  });
  assert.equal(reply.ok, false);
  // Rejected before any real action (the untrusted-sender gate or the
  // popup/worker gate — either proves the tab sender cannot dispatch).
  assert.match(reply.error.message, /untrusted sender/);
  assert.equal(nativeCalls.length, 0, "tab sender must not dispatch a native clip.save");
});

test("same-id https page sender is rejected for clip (round-3 regression)", async () => {
  // Round 3: "a same-ID sender with only an HTTPS URL also dispatched".
  const reply = await sendMessage(clipOp("op-s"), {
    id: EXT_ID,
    url: "https://example.com/page.html",
    origin: "https://example.com",
  });
  assert.equal(reply.ok, false);
  assert.equal(nativeCalls.length, 0, "https sender must not dispatch a native clip.save");
});

test("same-id https sender with only a url is rejected for status too", async () => {
  // Positive identification: the https URL marks a web page, even though the
  // id matches. Absence of optional fields alone is NOT authorization.
  const reply = await sendMessage({ kind: "status" }, {
    id: EXT_ID,
    url: "https://example.com/",
  });
  assert.equal(reply.ok, false);
  assert.equal(nativeCalls.length, 0);
});

test("REAL popup sender shape (live Chrome diagnostic, F-1) is accepted", async () => {
  // M1 exit spike F-1: the live Chrome popup sender carries BOTH url and
  // origin as chrome-extension://<id>. The r4 gate rejected ANY origin, so
  // the real popup was rejected before any native call. This is the EXACT
  // shape captured from the worker console on 2026-12-13.
  const reply = await sendMessage({ kind: "status" }, {
    id: EXT_ID,
    url: `chrome-extension://${EXT_ID}/popup.html`,
    origin: `chrome-extension://${EXT_ID}`,
    tab: undefined,
    frameId: undefined,
  });
  assert.equal(reply.ok, false); // dispatched (hub_unavailable), not rejected
  assert.equal(reply.error.kind, "hub_unavailable");
  assert.equal(nativeCalls.length, 1, "real popup sender must be dispatched");
});

test("same-id sender with a FOREIGN extension origin is rejected", async () => {
  // Pinned F-1 rule: origin is trusted iff it equals exactly
  // chrome-extension://<runtime.id>. Any other origin stays rejected even
  // with a matching id.
  const reply = await sendMessage({ kind: "status" }, {
    id: EXT_ID,
    url: `chrome-extension://${EXT_ID}/popup.html`,
    origin: "chrome-extension://otherextension000000000000000",
  });
  assert.equal(reply.ok, false);
  assert.match(reply.error.message, /untrusted sender/);
  assert.equal(nativeCalls.length, 0);
});

// ===========================================================================
// Issue 11 r4 — standardized operation replies
// ===========================================================================

const doneReply = (opId, extra = {}) => ({
  protocolVersion: 1,
  type: "operationStatus.result",
  payload: {
    requestId: "QUERY-ID",
    opId,
    state: "done",
    result: { type: "clip.result", requestId: opId, ok: true, filePath: "clips/a.md", itemId: "i1", ...extra },
  },
});

test("clip success is ONE standardized done shape", async () => {
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => {
    nativeCalls.push({ appName: app, message: msg });
    cb({
      protocolVersion: 1,
      type: "clip.result",
      payload: { requestId: msg.payload.requestId, ok: true, filePath: "clips/a.md", itemId: "i1" },
    });
  };
  const reply = await sendMessage(clipOp("first-op"));
  assert.equal(reply.ok, true);
  assert.ok(typeof reply.opId === "string" && reply.opId.length > 0);
  assert.equal(reply.state, "done");
  // The done result is the TYPED payload with its OWN ok.
  assert.equal(reply.result.ok, true);
  assert.equal(reply.result.filePath, "clips/a.md");
  assert.equal(reply.result.itemId, "i1");
  assert.equal(nativeCalls.length, 1);
});

test("clip hub failure returns {ok:false, opId, error} and is NOT cached", async () => {
  // First attempt: hub_unavailable (retryable) — the opId is preserved.
  const first = await sendMessage(clipOp("first-op"));
  assert.equal(first.ok, false);
  assert.ok(typeof first.opId === "string");
  assert.equal(first.error.kind, "hub_unavailable");
  assert.equal(nativeCalls.length, 1);

  // Recovery: switch the mock to success and RETRY with the SAME opId —
  // round 3 cached every failure, so the retry replayed the outage with only
  // one native call. Now the retry dispatches a SECOND native call.
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => {
    nativeCalls.push({ appName: app, message: msg });
    cb({
      protocolVersion: 1,
      type: "clip.result",
      payload: { requestId: msg.payload.requestId, ok: true, filePath: "clips/a.md", itemId: "i1" },
    });
  };
  const second = await sendMessage(clipOp(first.opId));
  assert.equal(second.ok, true);
  assert.equal(second.opId, first.opId, "retry must return the SAME opId");
  assert.equal(second.state, "done");
  assert.equal(nativeCalls.length, 2, "outage -> recovery needs a SECOND native call");
});

test("two simultaneous identical calls yield ONE dispatch (coalescing)", async () => {
  let resolveNative;
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => {
    nativeCalls.push({ appName: app, message: msg });
    resolveNative = cb;
  };
  const opId = "sim-op-1";
  // Let the worker's bridge timeout elapse; the dispatch still happens once
  // and both callers receive the SAME settled outcome (coalescing proves the
  // single dispatch, not the reply timing).
  const [a, b] = await Promise.all([
    sendMessage(clipOp(opId)),
    sendMessage(clipOp(opId)),
  ]);
  assert.equal(nativeCalls.length, 1, "two simultaneous calls must produce ONE native dispatch");
  // Both replies are deep-equal (one dispatch, one outcome shape).
  assert.deepEqual(a, b);
  assert.equal(a.ok, false); // bridge timeout (mock never answered in time)
  assert.equal(a.opId, opId);
});

test("completed outcome is cached and replayed with the same opId", async () => {
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => {
    nativeCalls.push({ appName: app, message: msg });
    cb({
      protocolVersion: 1,
      type: "clip.result",
      payload: { requestId: msg.payload.requestId, ok: true, filePath: "clips/a.md", itemId: "i1" },
    });
  };
  const first = await sendMessage(clipOp("cache-op"));
  assert.equal(first.ok, true);
  const before = nativeCalls.length;
  const second = await sendMessage(clipOp("cache-op"));
  assert.equal(nativeCalls.length, before, "completed outcome replays from cache, no native call");
  assert.deepEqual(second, first);
});

test("conflicting reuse of an opId with different input is rejected", async () => {
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => {
    nativeCalls.push({ appName: app, message: msg });
    cb({
      protocolVersion: 1,
      type: "clip.result",
      payload: { requestId: msg.payload.requestId, ok: true, filePath: "clips/a.md", itemId: "i1" },
    });
  };
  await sendMessage(clipOp("conflict-op", { title: "A" }));
  const reply = await sendMessage(clipOp("conflict-op", { title: "B" }));
  assert.equal(reply.ok, false);
  assert.match(reply.error.message, /different input/);
});

test("operation.status cache hit and remote lookup return DEEP-EQUAL shapes", async () => {
  // Seed a completed operation through a clip.
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => {
    nativeCalls.push({ appName: app, message: msg });
    cb({
      protocolVersion: 1,
      type: "clip.result",
      payload: { requestId: msg.payload.requestId, ok: true, filePath: "clips/a.md", itemId: "i1" },
    });
  };
  const clip = await sendMessage(clipOp("shape-op"));
  assert.equal(clip.ok, true, "seeding the clip must complete");
  const cached = await sendMessage({ kind: "operation.status", payload: { opId: "shape-op" } });
  // Now force a REMOTE lookup for a different opId with the same done shape.
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => {
    nativeCalls.push({ appName: app, message: msg });
    // The query wrapper generates its own fresh requestId; echo it back.
    cb({
      protocolVersion: 1,
      type: "operationStatus.result",
      payload: {
        requestId: msg.payload.requestId,
        opId: "remote-op",
        state: "done",
        result: { type: "clip.result", requestId: "remote-op", ok: true, filePath: "clips/a.md", itemId: "i1" },
      },
    });
  };
  const remote = await sendMessage({ kind: "operation.status", payload: { opId: "remote-op" } });
  assert.equal(remote.ok, true);
  assert.equal(remote.state, "done");
  assert.equal(remote.opId, "remote-op");
  // ONE shape: the done result is the typed payload directly (no nesting
  // under result.payload.result — the round-3 two-shape bug).
  assert.equal(remote.result.type, "clip.result");
  assert.equal(remote.result.requestId, "remote-op");
  assert.equal(remote.result.ok, true);
  // The cached reply carries the SAME standardized fields.
  assert.equal(cached.ok, true);
  assert.equal(cached.state, "done");
  assert.equal(cached.opId, "shape-op");
  assert.equal(cached.result.ok, true);
  assert.equal(cached.result.filePath, "clips/a.md");
});

test("operation.status rejects a reply whose opId differs from the queried one (round-3 regression)", async () => {
  // Round 3: querying "asked" succeeded with returned opId="other".
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => {
    nativeCalls.push({ appName: app, message: msg });
    cb({
      protocolVersion: 1,
      type: "operationStatus.result",
      payload: {
        requestId: msg.payload.requestId,
        opId: "other",
        state: "done",
        result: { type: "clip.result", requestId: "other", ok: true, filePath: "a.md", itemId: "i" },
      },
    });
  };
  const reply = await sendMessage({ kind: "operation.status", payload: { opId: "asked" } });
  assert.equal(reply.ok, false);
  assert.match(reply.error.message, /does not match queried/);
});

test("operation.status rejects a nested result whose requestId differs from opId (round-3 regression)", async () => {
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => {
    nativeCalls.push({ appName: app, message: msg });
    cb({
      protocolVersion: 1,
      type: "operationStatus.result",
      payload: {
        requestId: msg.payload.requestId,
        opId: "op-x",
        state: "done",
        // Nested requestId is the QUERY id, not the opId — must be rejected.
        result: { type: "clip.result", requestId: msg.payload.requestId, ok: true, filePath: "a.md", itemId: "i" },
      },
    });
  };
  const reply = await sendMessage({ kind: "operation.status", payload: { opId: "op-x" } });
  assert.equal(reply.ok, false);
  assert.match(reply.error.message, /nested result requestId/);
});

test("operation.status passes through pending receipts with no saved request", async () => {
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => {
    nativeCalls.push({ appName: app, message: msg });
    cb({
      protocolVersion: 1,
      type: "operationStatus.result",
      payload: { requestId: msg.payload.requestId, opId: "p-op", state: "pending" },
    });
  };
  const pending = await sendMessage({ kind: "operation.status", payload: { opId: "p-op" } });
  assert.equal(pending.ok, true);
  assert.equal(pending.state, "pending");
  assert.equal(pending.result, undefined);
});

// ===========================================================================
// Issue 12 r4 — byte budgets with ZERO native calls on oversized input
// ===========================================================================

test("oversized markdown makes ZERO native calls (1 MiB boundary)", async () => {
  // Exactly 1 MiB of emoji passes the worker validation; the frame check in
  // the bridge still applies (the envelope stays under 2 MiB here), so the
  // native call happens. One byte over makes ZERO native calls.
  const exact = "\u{1F600}".repeat(262144); // 1,048,576 bytes
  const replyExact = await sendMessage(clipOp("size-1", { markdown: exact }));
  assert.equal(nativeCalls.length, 1, "exactly 1 MiB markdown dispatches");
  assert.equal(replyExact.ok, false); // hub_unavailable in the default mock

  nativeCalls.length = 0;
  const over = "\u{1F600}".repeat(262144) + "x"; // 1,048,577 bytes
  const replyOver = await sendMessage(clipOp("size-2", { markdown: over }));
  assert.equal(replyOver.ok, false);
  assert.match(replyOver.error.message, /too large/);
  assert.equal(nativeCalls.length, 0, "one byte over must make ZERO native calls");
});

test("oversized quote-heavy frame makes ZERO native calls (2 MiB boundary)", async () => {
  // The round-3 case: ~1 MiB of quotes escapes past the 2 MiB frame budget.
  // The worker's markdown bound is 1 MiB, so quotes are rejected at the
  // markdown stage BEFORE dispatch — still ZERO native calls.
  const quotes = '"'.repeat(1024 * 1024); // 1 MiB of quotes (over the 1 MiB md budget? no — exactly at it)
  // Exactly 1 MiB of quotes passes the markdown bound; the serialized frame
  // then exceeds 2 MiB after escaping — the bridge rejects with ZERO calls.
  nativeCalls.length = 0;
  const reply = await sendMessage(clipOp("size-3", { markdown: quotes }));
  assert.equal(reply.ok, false);
  assert.equal(nativeCalls.length, 0, "quote-heavy frame over the budget must make ZERO native calls");
});

test("real clip captures only for preview, persists its request, and coalesces in-flight retries", async () => {
  const url = "https://example.com/page";
  let captureCalls = 0;
  const capturedAt = "2026-12-11T14:30:00+03:00";
  chromeMock.tabs = { get: async () => ({ id: 7, url }) };
  chromeMock.scripting = {
    executeScript: async ({ target, files, args }) => {
      assert.equal(target.tabId, 7);
      if (files) return [{ documentId: "document" }];
      assert.deepEqual(target.documentIds, ["document"]);
      assert.deepEqual(args, ["selection"]);
      captureCalls++;
      return [{ result: { ok: true, mode: "selection", url, title: "Page", markdown: "Selected", capturedAt } }];
    },
  };

  const preview = await sendMessage({ kind: "preview", payload: { tabId: 7, url, mode: "selection" } });
  assert.equal(preview.ok, true);
  const payload = { tabId: 7, url, mode: "selection", title: "Edited", tags: ["tag"], category: "Topic",
    targetFolder: "Reading", markdown: preview.result.markdown, capturedAt: preview.result.capturedAt,
    vault: NOTES, once: false };
  const op = { kind: "clip", opId: "real-clip", payload };
  let finish;
  const nativeStarted = new Promise((resolve) => {
    chromeMock.runtime.sendNativeMessage = (app, message, callback) => {
      nativeCalls.push({ appName: app, message });
      finish = callback;
      resolve();
    };
  });
  const first = sendMessage(op);
  const repeat = sendMessage(op);
  await nativeStarted;
  assert.deepEqual(chromeMock.storage.session.store["operation:" + op.opId], op);
  const lookup = { kind: "operation.status", payload: { opId: op.opId } };
  assert.deepEqual(await sendMessage(lookup), { ok: true, state: "pending", opId: op.opId });
  assert.equal(captureCalls, 1);
  assert.equal(nativeCalls.length, 1);
  assert.deepEqual(nativeCalls[0].message, {
    protocolVersion: 1,
    type: "clip.save",
    payload: {
      requestId: op.opId, mode: "selection", url, capturedAt, markdown: "Selected",
      title: "Edited", tags: ["tag"], category: "Topic", targetFolder: "Reading",
    },
  });
  finish({ protocolVersion: 1, type: "clip.result",
    payload: { requestId: op.opId, ok: true, filePath: "clips/Reading/a.md", itemId: "item" } });
  const result = await first;
  assert.equal(result.state, "done");
  assert.deepEqual(await repeat, result);
  assert.deepEqual(await sendMessage(lookup), result);
  assert.equal(nativeCalls.length, 1);
});

test("subscribe uses only a feed advertised by the current page and keeps the chosen category", async () => {
  const url = "https://example.com/page";
  const feedUrl = "https://example.com/feed";
  chromeMock.tabs = { get: async () => ({ id: 7, url }) };
  chromeMock.scripting = { executeScript: async () => [{ result: { ok: true, feeds: [{ url: feedUrl }] } }] };
  chromeMock.runtime.sendNativeMessage = (app, message, callback) => {
    nativeCalls.push({ appName: app, message });
    const { requestId } = message.payload;
    callback({ protocolVersion: 1, type: "feed.result",
      payload: { requestId, ok: true, subscriptionId: "feed-id", alreadySubscribed: true } });
  };

  const payload = { tabId: 7, url, feedUrl, title: "Example", category: "Technology" };
  const rejected = await sendMessage({ kind: "subscribe", opId: "unadvertised",
    payload: { ...payload, feedUrl: "https://other.example/feed" } });
  assert.equal(rejected.error.kind, "feed_unavailable");
  assert.match(rejected.error.message, /no longer offers that feed\. Reload the page/);
  const restricted = await sendMessage({ kind: "subscribe", opId: "restricted",
    payload: { ...payload, url: "chrome://settings" } });
  assert.equal(restricted.error.kind, "restricted_tab");
  assert.match(restricted.error.message, /Can't run on this page/);
  assert.equal(nativeCalls.length, 0);

  const opId = "subscribe-1";
  const reply = await sendMessage({ kind: "subscribe", opId, payload });
  assert.deepEqual(nativeCalls[0].message, {
    protocolVersion: 1, type: "feed.subscribe", payload: { requestId: opId, feedUrl, title: "Example", category: "Technology" },
  });
  assert.deepEqual(reply, { ok: true, state: "done", opId,
    result: { type: "feed.result", requestId: opId, ok: true, subscriptionId: "feed-id", alreadySubscribed: true } });
  assert.deepEqual(await sendMessage({ kind: "operation.status", payload: { opId } }), reply);
  assert.equal(nativeCalls.length, 1);
});

test("subscribe replays the admitted request after restart even if the feed disappears", async () => {
  const url = "https://example.com/page";
  const feedUrl = "https://example.com/current-feed";
  const opId = "subscribe-restart";
  const stored = chromeMock.storage.session.store;
  chromeMock.tabs = { get: async () => ({ id: 7, url }) };
  let detections = 0;
  chromeMock.scripting = { executeScript: async () => {
    detections++;
    return [{ result: { ok: true, feeds: detections === 1 ? [{ url: feedUrl }] : [] } }];
  } };

  const action = { kind: "subscribe", opId, payload: { tabId: 7, url, feedUrl } };
  assert.equal((await sendMessage(action)).error.kind, "hub_unavailable");
  assert.deepEqual(stored["operation:" + opId], action);
  const admitted = nativeCalls[0].message;
  assert.equal(admitted.type, "feed.subscribe");

  await loadWorker();
  chromeMock.runtime.sendNativeMessage = (appName, message, callback) => {
    nativeCalls.push({ appName, message });
    const { requestId } = message.payload;
    if (message.type === "operationStatus") {
      callback({ protocolVersion: 1, type: "operationStatus.result",
        payload: { requestId, opId, state: "pending" } });
    } else {
      callback({ protocolVersion: 1, type: "feed.result",
        payload: { requestId, ok: true, subscriptionId: "feed-id", alreadySubscribed: false } });
    }
  };
  const reply = await sendMessage({ kind: "operation.status", payload: { opId } });
  assert.deepEqual(nativeCalls.map(({ message }) => message.type), [
    "feed.subscribe", "operationStatus", "feed.subscribe",
  ]);
  assert.deepEqual(nativeCalls[2].message, admitted);
  assert.equal(detections, 1);
  assert.deepEqual(reply, { ok: true, state: "done", opId,
    result: { type: "feed.result", requestId: opId, ok: true, subscriptionId: "feed-id", alreadySubscribed: false } });
});

test("clip rejects missing preview data and over-budget Markdown before dispatch", async () => {
  const payload = { tabId: 7, url: "https://example.com/page", mode: "page",
    title: "Page", capturedAt: "2026-12-11T14:30:00+03:00" };
  const op = { kind: "clip", opId: "clip-input" };
  const missing = await sendMessage({ ...op, payload });
  assert.equal(missing.error.kind, "invalid_request");
  const over = await sendMessage({ ...op, payload: { ...payload, markdown: "é".repeat(524289) } });
  assert.equal(over.error.kind, "content_too_large");
  assert.equal(nativeCalls.length, 0);
});

test("status and folder requests share the hub's single native connection", async () => {
  const waiting = [];
  chromeMock.runtime.sendNativeMessage = (_app, message, callback) => {
    waiting.push({ message, callback });
  };
  const status = sendMessage({ kind: "status" });
  const folders = sendMessage({ kind: "folders" });
  await Promise.resolve();
  assert.equal(waiting.length, 1);
  assert.equal(waiting[0].message.type, "status");
  waiting[0].callback({ protocolVersion: 1, type: "error", payload: {
    requestId: waiting[0].message.payload.requestId,
    error: { code: "hub_unavailable", message: "Hub is offline." },
  } });
  assert.equal((await status).error.kind, "hub_unavailable");
  assert.equal(waiting.length, 2);
  assert.equal(waiting[1].message.type, "listFolders");
  waiting[1].callback({ protocolVersion: 1, type: "listFolders.result", payload: {
    requestId: waiting[1].message.payload.requestId,
    folders: [], clips: 0, truncated: false,
  } });
  assert.deepEqual((await folders).result, { folders: [], clips: 0, truncated: false });
});

// ===========================================================================
// Folders, lookup, undo and open
// ===========================================================================

/** Answers by message type and records every request. */
function hub(replies) {
  chromeMock.runtime.sendNativeMessage = (appName, message, callback) => {
    nativeCalls.push({ appName, message });
    const reply = replies[message.type];
    callback(reply
      ? { protocolVersion: 1, type: reply[0], payload: { requestId: message.payload.requestId, ...reply[1] } }
      : { protocolVersion: 1, type: "error", payload: { requestId: message.payload.requestId,
        error: { code: "invalid_request", message: "unknown message type" } } });
  };
}
const saved = { "clip.save": ["clip.result", { ok: true, itemId: "i1", filePath: "clips/a.md" }] };
const memory = () => chromeMock.storage.local.store.vaults[NOTES];

test("the default folder follows a confirmed save, never a failed one or a one-off", async () => {
  await sendMessage(clipOp("a", { targetFolder: "Work" }));
  assert.equal(chromeMock.storage.local.store.vaults, undefined, "a failed save changes nothing");

  hub(saved);
  chromeMock.storage.session.store["draft:https://example.com/page"] = { title: "Draft" };
  await sendMessage(clipOp("b", { targetFolder: "Work/Design" }));
  assert.equal(memory().folder, "Work/Design");
  assert.equal(chromeMock.storage.session.store["draft:https://example.com/page"], undefined);

  await sendMessage(clipOp("c", { targetFolder: "Reading", once: true }));
  assert.equal(memory().folder, "Work/Design");
  assert.deepEqual(memory().recents, ["Reading", "Work/Design"]);

  await sendMessage(clipOp("d", { targetFolder: "Other", vault: SECOND }));
  assert.equal(memory().folder, "Work/Design", "each vault keeps its own default");
});

test("undo restores the default only when the clip is gone", async () => {
  hub({ ...saved, "clip.undo": ["clip.undo.result", { opId: "b", state: "changed" }] });
  await sendMessage(clipOp("a", { targetFolder: "First" }));
  await sendMessage(clipOp("b", { targetFolder: "Second" }));
  const undo = { kind: "undo", payload: { opId: "b", vault: NOTES } };
  assert.equal((await sendMessage(undo)).result, "changed");
  assert.equal(memory().folder, "Second");

  hub({ "clip.undo": ["clip.undo.result", { opId: "other", state: "removed" }] });
  assert.equal((await sendMessage(undo)).ok, false, "a reply about another clip is refused");
  assert.equal(memory().folder, "Second");

  hub({ "clip.undo": ["clip.undo.result", { opId: "b", state: "removed" }] });
  assert.equal((await sendMessage(undo)).result, "removed");
  assert.equal(memory().folder, "First");
  await sendMessage(undo);
  assert.equal(memory().folder, "First", "a repeated undo changes nothing more");
});

test("an older app still lists folders, saves, and explains what it cannot do", async () => {
  hub({ listDestinations: ["listDestinations.result", { destinations: ["AI"] }] });
  assert.deepEqual((await sendMessage({ kind: "folders" })).result, { folders: [{ path: "AI" }], truncated: true });
  assert.deepEqual(await sendMessage({ kind: "lookup", payload: { url: "https://example.com/page", feedUrls: [] } }), { ok: true });
  assert.equal((await sendMessage({ kind: "undo", payload: { opId: "a", vault: NOTES } })).error.kind, "unsupported");
  assert.equal((await sendMessage({ kind: "open", payload: { view: "feeds" } })).error.kind, "unsupported");
});

test("malformed lookup, undo and open input never reaches the host", async () => {
  for (const message of [
    { kind: "lookup", payload: { url: "chrome://settings", feedUrls: [] } },
    { kind: "lookup", payload: { url: "https://example.com/", feedUrls: "x" } },
    { kind: "undo", payload: { opId: "a" } },
    { kind: "undo", payload: { vault: NOTES } },
    { kind: "open", payload: { view: "clip" } },
    { kind: "open", payload: { view: "settings" } },
    { kind: "open", payload: { view: "feeds", itemId: "a" } },
    { kind: "__proto__" },
    null,
  ]) assert.equal((await sendMessage(message)).ok, false);
  assert.equal(nativeCalls.length, 0);
});

const refuse = (code, message) => (msg, cb) => cb({ protocolVersion: 1, type: "error",
  payload: { requestId: msg.payload.requestId, error: { code, message } } });
const lose = (message) => (_msg, cb) => {
  chromeMock.runtime.lastError = { message };
  cb(undefined);
  chromeMock.runtime.lastError = undefined;
};
const shown = (msg, cb) => cb({ protocolVersion: 1, type: "app.open.result", payload: { requestId: msg.payload.requestId, state: "shown" } });

/** Answers each native call with the next step. The last one repeats. */
function answers(...steps) {
  nativeCalls.length = 0;
  chromeMock.runtime.sendNativeMessage = (appName, message, callback) => {
    nativeCalls.push({ appName, message });
    steps[Math.min(nativeCalls.length, steps.length) - 1](message, callback);
  };
}

test("open asks once more after a lost answer", async () => {
  for (const step of [lose("Native host has exited."), lose("Failed to start native messaging host."),
    refuse("hub_unavailable", "hub pipe exchange failed"), refuse("hub_unavailable", "hub reply timed out")]) {
    answers(step, shown);
    assert.deepEqual(await sendMessage({ kind: "open", payload: { view: "feeds" } }), { ok: true, result: "shown" });
    assert.equal(nativeCalls.length, 2);
  }
});

test("open says why it failed, and names the Start menu only when the app is not running", async () => {
  for (const [step, calls, kind, text] of [
    [refuse("hub_unavailable", "hub is not running"), 1, "not_running", /Start menu/],
    [refuse("invalid_request", "unknown message type"), 1, "unsupported", /Update the ClipCatcher app/],
    [refuse("version_mismatch", "The hub speaks bridge protocol v1."), 1, "version_mismatch", /different versions/],
    [refuse("internal", "The hub could not complete the request."), 1, "bridge_error", /could not complete the request/],
    [lose("Specified native messaging host not found."), 1, "host_missing", /Install/],
    [refuse("hub_unavailable", "hub reply timed out"), 2, "hub_unavailable", /hub reply timed out/],
    [lose("Native host has exited."), 2, "host_disconnected", /Native host has exited/],
  ]) {
    answers(step);
    const { ok, error } = await sendMessage({ kind: "open", payload: { view: "feeds" } });
    assert.equal(ok, false);
    assert.equal(error.kind, kind);
    assert.match(error.message, text);
    if (kind !== "not_running") assert.doesNotMatch(error.message, /Start menu/);
    assert.equal(nativeCalls.length, calls, kind);
  }
});

test("open waits longer than the host does, so a late answer from the host still arrives", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let late;
  answers((msg, cb) => { late = () => shown(msg, cb); });
  const reply = sendMessage({ kind: "open", payload: { view: "feeds" } });
  await new Promise((done) => setImmediate(done));
  t.mock.timers.tick(5_500);
  late();
  assert.deepEqual(await reply, { ok: true, result: "shown" });
  assert.equal(nativeCalls.length, 1);
});

test("the words for an app that is not running are the ones the host uses", async () => {
  const protocol = await readFile(new URL("../../../crates/native-host/src/protocol.rs", import.meta.url), "utf8");
  assert.match(protocol, /Err\(HubError::Unavailable\) => "hub is not running"/);
});

test("abandoned captures cannot crowd out the next save or remove offline pages", async () => {
  const session = chromeMock.storage.session;
  session.store.waiting = [{ opId: "offline" }];
  const set = session.set;
  session.set = async values => {
    if (JSON.stringify({ ...session.store, ...values }).length > 1400000) throw Error("quota");
    await set(values);
  };
  for (let n = 0; n < 5; n++) {
    const result = await sendMessage(clipOp("lost-" + n, { tabId: n, markdown: "x".repeat(700000) }));
    assert.equal(result.error.kind, "hub_unavailable");
  }
  chromeMock.runtime.sendNativeMessage = successMock();
  const result = await sendMessage(clipOp("latest", { markdown: "x".repeat(700000) }));
  assert.equal(result.result.ok, true);
  assert.equal(nativeCalls.length, 6);
  assert.deepEqual(session.store.waiting, [{ opId: "offline" }]);
  assert.ok(JSON.stringify(session.store).length < 10000);
  await loadWorker();
  assert.deepEqual(await sendMessage({kind:"operation.status", payload:{opId:"latest"}}), result);
  assert.equal(nativeCalls.length, 6);
});
