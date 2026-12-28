/**
 * Node-based tests for the bridge error mapping (runs after `npm run build`,
 * against dist/). Mocks chrome.runtime.lastError and sendNativeMessage to
 * verify each distinct failure kind: host_missing, timeout, invalid_response,
 * version_mismatch, hub_unavailable.
 *
 * Round-4 (issue 10 r4 / 11 r4 / 12 r4) regression tests reproduce each
 * round-3 finding against the OLD compiled client's accepted-bad table and
 * assert the new strictness:
 *   - error envelopes must correlate EXACTLY (no exemption);
 *   - disconnected status carrying vault data is rejected;
 *   - success-plus-error and invalid nested outcomes are rejected;
 *   - extra keys and malformed destination paths are rejected;
 *   - 128 vs 129 emoji operation ids use Unicode CODE POINTS;
 *   - byte budgets (1 MiB markdown, 2 MiB frame) reject before dispatch.
 *
 * Run: node --test test/   (from apps/extension)
 */

import { test, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = dirname(fileURLToPath(import.meta.url));
const bridgeUrl = pathToFileURL(join(__dirname, "..", "dist", "bridge.js")).href;

let chromeMock;

beforeEach(() => {
  chromeMock = {
    runtime: {
      lastError: undefined,
      sendNativeMessage: () => {},
    },
  };
  globalThis.chrome = chromeMock;
});

afterEach(() => {
  delete globalThis.chrome;
});

test("host_missing maps from chrome.runtime.lastError", async () => {
  const { send, BridgeErrorClass } = await import(bridgeUrl);
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => {
    chromeMock.runtime.lastError = { message: "Specified native messaging host not found." };
    cb(undefined);
  };
  await assert.rejects(
    send("status", { requestId: "r1" }, { timeoutMs: 100 }),
    (e) => e instanceof BridgeErrorClass && e.kind === "host_missing",
  );
});

test("timeout maps when no reply arrives", async () => {
  const { send, BridgeErrorClass } = await import(bridgeUrl);
  chromeMock.runtime.sendNativeMessage = () => {
    /* never calls back */
  };
  await assert.rejects(
    send("status", { requestId: "r2" }, { timeoutMs: 30 }),
    (e) => e instanceof BridgeErrorClass && e.kind === "timeout",
  );
});

test("invalid_response maps when reply is not an envelope", async () => {
  const { send, BridgeErrorClass } = await import(bridgeUrl);
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => cb("garbage");
  await assert.rejects(
    send("status", { requestId: "r3" }, { timeoutMs: 100 }),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

test("version_mismatch maps when protocolVersion differs", async () => {
  const { send, BridgeErrorClass } = await import(bridgeUrl);
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) =>
    cb({ protocolVersion: 99, type: "hub.status", payload: {} });
  await assert.rejects(
    send("status", { requestId: "r4" }, { timeoutMs: 100 }),
    (e) => e instanceof BridgeErrorClass && e.kind === "version_mismatch",
  );
});

test("hub_unavailable maps from host error envelope", async () => {
  const { send, BridgeErrorClass } = await import(bridgeUrl);
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) =>
    cb({
      protocolVersion: 1,
      type: "error",
      payload: {
        requestId: "r5",
        error: { code: "hub_unavailable", message: "hub is not running" },
      },
    });
  await assert.rejects(
    send("clip.save", { requestId: "r5", mode: "page", title: "t", url: "https://e.com", capturedAt: "2026-12-11T00:00:00Z", markdown: "x" }, { timeoutMs: 100 }),
    (e) =>
      e instanceof BridgeErrorClass &&
      e.kind === "hub_unavailable" &&
      e.bridgeCode === "hub_unavailable",
  );
});

// Issue 10: host-reported codes map to DISTINCT outcomes, never a shared
// "bridge_error" bucket.
test("invalid_request maps distinctly from host error envelope", async () => {
  const { send, BridgeErrorClass } = await import(bridgeUrl);
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) =>
    cb({
      protocolVersion: 1,
      type: "error",
      payload: {
        requestId: "r8",
        error: { code: "invalid_request", message: "clip.save mode must be page|article|selection" },
      },
    });
  await assert.rejects(
    send("clip.save", { requestId: "r8", mode: "page", title: "t", url: "https://e.com", capturedAt: "2026-12-11T00:00:00Z", markdown: "x" }, { timeoutMs: 100 }),
    (e) =>
      e instanceof BridgeErrorClass &&
      e.kind === "invalid_request" &&
      e.bridgeCode === "invalid_request" &&
      e.requestId === "r8",
  );
});

test("host version_mismatch error envelope maps to version_mismatch", async () => {
  const { send, BridgeErrorClass } = await import(bridgeUrl);
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) =>
    cb({
      protocolVersion: 1,
      type: "error",
      payload: {
        requestId: "r9",
        error: { code: "version_mismatch", message: "peer sent v2" },
      },
    });
  await assert.rejects(
    send("status", { requestId: "r9" }, { timeoutMs: 100 }),
    (e) => e instanceof BridgeErrorClass && e.kind === "version_mismatch" && e.bridgeCode === "version_mismatch",
  );
});

test("unknown host error code stays bridge_error", async () => {
  const { send, BridgeErrorClass } = await import(bridgeUrl);
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) =>
    cb({
      protocolVersion: 1,
      type: "error",
      payload: {
        requestId: "r10",
        error: { code: "feed_unreachable", message: "timeout fetching feed" },
      },
    });
  await assert.rejects(
    send("feed.subscribe", { requestId: "r10", feedUrl: "https://e.com/feed.xml" }, { timeoutMs: 100 }),
    (e) => e instanceof BridgeErrorClass && e.kind === "bridge_error" && e.bridgeCode === "feed_unreachable",
  );
});

// Issue 10: Chrome transport failures are distinct, not all host_missing.
test("non-registration lastError maps to host_transport, not host_missing", async () => {
  const { send, BridgeErrorClass } = await import(bridgeUrl);
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => {
    chromeMock.runtime.lastError = { message: "Access to the specified native messaging host is denied." };
    cb(undefined);
  };
  await assert.rejects(
    send("status", { requestId: "r11" }, { timeoutMs: 100 }),
    (e) => e instanceof BridgeErrorClass && e.kind === "host_transport",
  );
});

test("connect-drop lastError maps to host_disconnected", async () => {
  const { send, BridgeErrorClass } = await import(bridgeUrl);
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => {
    chromeMock.runtime.lastError = { message: "The connection to the native messaging host disappeared." };
    cb(undefined);
  };
  await assert.rejects(
    send("status", { requestId: "r12" }, { timeoutMs: 100 }),
    (e) => e instanceof BridgeErrorClass && e.kind === "host_disconnected",
  );
});

// Issue 11: request ids are opaque (UUID-shaped), not timestamp strings.
test("newRequestId produces opaque uuid-shaped ids", async () => {
  const { newRequestId } = await import(bridgeUrl);
  const id = newRequestId();
  assert.match(id, /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i);
  assert.notEqual(newRequestId(), id);
});

test("valid hub.status reply resolves typed", async () => {
  const { send } = await import(bridgeUrl);
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) =>
    cb({
      protocolVersion: 1,
      type: "hub.status",
      payload: { requestId: "r6", connected: true, version: "0.1.0", vaultPath: "C:\\vault" },
    });
  const reply = await send("status", { requestId: "r6" }, { timeoutMs: 100 });
  assert.equal(reply.type, "hub.status");
  assert.equal(reply.payload.connected, true);
  assert.equal(reply.payload.requestId, "r6");
});

// Issue 8: the explicit unavailable state (connected:false, no vault metadata)
// resolves typed and carries the correlated requestId.
test("unavailable hub.status reply resolves typed with requestId", async () => {
  const { send } = await import(bridgeUrl);
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) =>
    cb({
      protocolVersion: 1,
      type: "hub.status",
      payload: { requestId: "r8a", connected: false },
    });
  const reply = await send("status", { requestId: "r8a" }, { timeoutMs: 100 });
  assert.equal(reply.type, "hub.status");
  assert.equal(reply.payload.connected, false);
  assert.equal(reply.payload.requestId, "r8a");
  assert.equal(reply.payload.version, undefined);
  assert.equal(reply.payload.vaultPath, undefined);
});

test("envelope sent on the wire has protocolVersion and payload shape", async () => {
  const { send } = await import(bridgeUrl);
  let sentMessage;
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => {
    sentMessage = { app, msg };
    cb({ protocolVersion: 1, type: "hub.status", payload: { requestId: "r7", connected: false } });
  };
  await send("status", { requestId: "r7", client: "extension" }, { timeoutMs: 100 });
  assert.equal(sentMessage.app, "com.clipperfeed.host");
  assert.equal(sentMessage.msg.protocolVersion, 1);
  assert.equal(sentMessage.msg.type, "status");
  assert.equal(sentMessage.msg.payload.requestId, "r7");
});

// Issue 11: operationStatus retrieval — the wrapper sends a FRESH requestId
// for the query but reuses the SAME opId, and the reply is typed.
test("operationStatus wrapper reuses opId with a fresh requestId", async () => {
  const { operationStatus } = await import(bridgeUrl);
  let sentMessage;
  chromeMock.runtime.sendNativeMessage = (app, msg, cb) => {
    sentMessage = msg;
    cb({
      protocolVersion: 1,
      type: "operationStatus.result",
      payload: {
        requestId: msg.payload.requestId,
        opId: "op-123",
        state: "done",
        result: { type: "clip.result", requestId: "op-123", ok: true, filePath: "clips/a.md", itemId: "i1" },
      },
    });
  };
  const reply = await operationStatus("op-123", { timeoutMs: 100 });
  assert.equal(sentMessage.type, "operationStatus");
  assert.equal(sentMessage.payload.opId, "op-123");
  assert.notEqual(sentMessage.payload.requestId, "op-123"); // fresh id for the query
  assert.equal(reply.type, "operationStatus.result");
  assert.equal(reply.payload.state, "done");
  assert.equal(reply.payload.result.type, "clip.result");
  assert.equal(reply.payload.result.requestId, "op-123");
});

// ===========================================================================
// Issue 10 r4 / 11 r4 / 12 r4 regression tests — each reproduces a case the
// round-3 review showed the OLD compiled client ACCEPTING, and asserts the
// new strictness.
// ===========================================================================

const env = (type, payload) => ({ protocolVersion: 1, type, payload });

// --- parseReply strictness (review: "accepted wrong-type, wrong-ID,
// missing-ID, obsolete-shape and empty replies") ----------------------------

test("parseReply rejects a wrong-type reply (destinations answer to status)", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  assert.throws(
    () => parseReply("hub.status", env("listDestinations.result", { requestId: "r1", destinations: ["AI"] }), "r1", "hub.status"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

test("parseReply rejects a different requestId (correlation)", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  assert.throws(
    () => parseReply("hub.status", env("hub.status", { requestId: "OTHER", connected: false }), "r2", "hub.status"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

test("parseReply rejects a missing requestId", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  assert.throws(
    () => parseReply("hub.status", env("hub.status", { connected: false }), "r3", "hub.status"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

test("parseReply rejects an obsolete-shape reply type", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  assert.throws(
    () => parseReply("hub.status", env("hub.status.v0", { requestId: "r4", connected: false }), "r4", "hub.status"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

test("parseReply rejects an empty payload reply", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  assert.throws(
    () => parseReply("hub.status", env("hub.status", { requestId: "r5" }), "r5", "hub.status"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

test("parseReply rejects a schema-invalid status payload (connected non-boolean)", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  assert.throws(
    () => parseReply("hub.status", env("hub.status", { requestId: "r6", connected: "yes" }), "r6", "hub.status"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

test("parseReply rejects an error envelope with an unrecognized code", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  assert.throws(
    () => parseReply(env("error", { requestId: "r7", error: { code: "launch_rocket", message: "x" } }), "r7", "hub.status"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

test("parseReply still maps recognized error codes distinctly", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  assert.throws(
    () => parseReply(env("error", { requestId: "r8", error: { code: "hub_unavailable", message: "down" } }), "r8", "hub.status"),
    (e) => e instanceof BridgeErrorClass && e.kind === "hub_unavailable" && e.bridgeCode === "hub_unavailable",
  );
});

// Round-4 regression: the round-3 client EXEMPTED error envelopes from
// correlation, so an error for "R" when expecting "r" (or one with no id at
// all) became an ordinary hub_unavailable. Now: exact correlation INCLUDING
// errors — a missing, null or different id can never resolve a correlated
// request as a host error.
test("parseReply rejects a non-correlating error envelope (round-3 regression)", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  // Error for a DIFFERENT id than the one sent.
  assert.throws(
    () => parseReply(env("error", { requestId: "R", error: { code: "hub_unavailable", message: "down" } }), "r", "hub.status"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
  // Error with a NULL id against a correlated request.
  assert.throws(
    () => parseReply(env("error", { requestId: null, error: { code: "hub_unavailable", message: "down" } }), "r", "hub.status"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
  // Error with NO id at all against a correlated request.
  assert.throws(
    () => parseReply(env("error", { error: { code: "hub_unavailable", message: "down" } }), "r", "hub.status"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
  // An error correlated with null id is still parseable when NO expected id
  // was sent (unsolicited): it maps to its code.
  assert.throws(
    () => parseReply(env("error", { requestId: null, error: { code: "internal", message: "boom" } })),
    (e) => e instanceof BridgeErrorClass && e.kind === "bridge_error" && e.bridgeCode === "internal",
  );
});

test("parseReply accepts a matching correlated reply", async () => {
  const { parseReply } = await import(bridgeUrl);
  const ok = parseReply(env("hub.status", { requestId: "r10", connected: false }), "r10", "hub.status");
  assert.equal(ok.type, "hub.status");
});

// --- Round-4: disconnected status carrying vault data (review: accepted) ---

test("parseReply rejects disconnected hub.status carrying vault data (round-3 regression)", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  assert.throws(
    () => parseReply("hub.status", env("hub.status", { requestId: "d1", connected: false, version: "0.1.0", vaultPath: "C:\\vault" }), "d1", "hub.status"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
  // Connected without vault data is also rejected.
  assert.throws(
    () => parseReply("hub.status", env("hub.status", { requestId: "d2", connected: true }), "d2", "hub.status"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

// --- Round-4: success plus error, extra keys, malformed paths --------------

test("parseReply rejects clip.result success carrying an error (round-3 regression)", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  assert.throws(
    () => parseReply("clip.result", env("clip.result", { requestId: "s1", ok: true, filePath: "a.md", itemId: "i", error: { code: "internal", message: "x" } }), "s1", "clip.result"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

test("parseReply rejects extra keys in a reply payload (round-3 regression)", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  assert.throws(
    () => parseReply("hub.status", env("hub.status", { requestId: "x1", connected: false, extra: 1 }), "x1", "hub.status"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
  assert.throws(
    () => parseReply("clip.result", env("clip.result", { requestId: "x2", ok: true, filePath: "a.md", itemId: "i", junk: true }), "x2", "clip.result"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

test("parseReply rejects listDestinations.result with malformed paths (round-3 regression)", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  for (const bad of ["../a", "a/./b", "C:/x", "/abs", "clips/AI", "Clips/AI", "clips/clips/AI", "a//b", "trailing/", "back\\slash", "dots/./x", "é".repeat(129), "📚".repeat(65), "AI\u001fNotes", "AI\u007fNotes",
    // Round-17 D2: trimmed-first-segment clips and trimmed dot/blank segments.
    " clips/AI", " CLiPS", " clips ", " .drafts", "AI/ .drafts", "AI/   /notes", "AI/notes. "]) {
    assert.throws(
      () => parseReply(env("listDestinations.result", { requestId: "p1", destinations: [bad] }), "p1", "listDestinations.result"),
      (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
      `accepted malformed destination: ${bad}`,
    );
  }
  assert.throws(
    () => parseReply(env("listDestinations.result", { requestId: "p-del", destinations: ["AI\u007fNotes"] }), "p-del", "listDestinations.result"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
  assert.throws(
    () => parseReply(env("listDestinations.result", { requestId: "p-byte", destinations: ["é".repeat(129)] }), "p-byte", "listDestinations.result"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
  const ok128 = parseReply(env("listDestinations.result", { requestId: "p-byte-ok", destinations: ["é".repeat(128)] }), "p-byte-ok", "listDestinations.result");
  assert.equal(ok128.payload.destinations.length, 1);
  // The ONE accepted convention: clips-relative segments ("Reading List" and
  // "AI" both map once to clips/<segment>).
  const ok = parseReply(env("listDestinations.result", { requestId: "p2", destinations: ["AI", "Reading List"] }), "p2", "listDestinations.result");
  assert.deepEqual(ok.payload.destinations, ["AI", "Reading List"]);
});

// --- Round-4: operationStatus nested result shape ---------------------------

test("parseReply rejects a done operationStatus result without nested type (round-3 regression)", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  assert.throws(
    () => parseReply("operationStatus.result", env("operationStatus.result", { requestId: "q1", opId: "o1", state: "done", result: { requestId: "o1", ok: true, filePath: "a.md", itemId: "i" } }), "q1", "operationStatus.result"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

test("parseReply rejects pending WITH a result (round-3 regression)", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  assert.throws(
    () => parseReply("operationStatus.result", env("operationStatus.result", { requestId: "q2", opId: "o2", state: "pending", result: { type: "clip.result", requestId: "o2", ok: true, filePath: "a.md", itemId: "i" } }), "q2", "operationStatus.result"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

test("parseReply rejects an EMPTY done result (round-3 regression)", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  assert.throws(
    () => parseReply("operationStatus.result", env("operationStatus.result", { requestId: "q3", opId: "o3", state: "done", result: {} }), "q3", "operationStatus.result"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

test("parseReply rejects an invalid nested outcome (round-3 regression)", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  // Nested result with a type that is not clip.result/feed.result.
  assert.throws(
    () => parseReply("operationStatus.result", env("operationStatus.result", { requestId: "q4", opId: "o4", state: "done", result: { type: "hub.status", requestId: "o4", connected: false } }), "q4", "operationStatus.result"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
  // Nested clip.result success carrying an error.
  assert.throws(
    () => parseReply("operationStatus.result", env("operationStatus.result", { requestId: "q5", opId: "o5", state: "done", result: { type: "clip.result", requestId: "o5", ok: true, filePath: "a.md", itemId: "i", error: { code: "internal", message: "x" } } }), "q5", "operationStatus.result"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

// --- Round-4: 128 vs 129 emoji ids measured in CODE POINTS ------------------

test("operationStatus accepts a 128-code-point emoji id and rejects 129 (round-3 regression)", async () => {
  const { parseReply, BridgeErrorClass } = await import(bridgeUrl);
  const id128 = "\u{1F600}".repeat(128); // 128 code points, 256 UTF-16 units
  const id129 = "\u{1F600}".repeat(129);
  assert.equal(Array.from(id128).length, 128);
  assert.equal(id128.length, 256); // UTF-16 units — the old check used these
  // 128 code points pass.
  const ok = parseReply(env("operationStatus.result", { requestId: "q6", opId: id128, state: "unknown" }), "q6", "operationStatus.result");
  assert.equal(ok.payload.opId, id128);
  // 129 code points fail.
  assert.throws(
    () => parseReply(env("operationStatus.result", { requestId: "q7", opId: id129, state: "unknown" }), "q7", "operationStatus.result"),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
  );
});

// --- Issue 12: UTF-8 byte budgets (review: dispatched 1,048,577 Markdown
// bytes and a 2,097,387-byte serialized envelope with NO checks) -------------

test("clip.save markdown over 1 MiB UTF-8 bytes is rejected before dispatch", async () => {
  const { send, BridgeErrorClass } = await import(bridgeUrl);
  let dispatched = false;
  chromeMock.runtime.sendNativeMessage = () => { dispatched = true; };
  // 262,144 emoji = 1,048,576 bytes exactly (PASSES), plus one ASCII byte
  // (1,048,577 bytes — a code-unit check would pass both; the byte check
  // must reject only the second).
  const base = { requestId: "md1", mode: "page", title: "t", url: "https://e.com", capturedAt: "2026-12-11T00:00:00Z" };
  await assert.rejects(
    send("clip.save", { ...base, markdown: "\u{1F600}".repeat(262144) + "x" }, { timeoutMs: 50 }),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_request",
  );
  assert.equal(dispatched, false, "over-budget markdown must never reach chrome.runtime.sendNativeMessage");
});

test("clip.save targetFolder rejects prefix, 129-é, and DEL before dispatch", async () => {
  const { send, BridgeErrorClass } = await import(bridgeUrl);
  const base = { requestId: "tf-bytes", mode: "page", title: "t", url: "https://e.com", capturedAt: "2026-12-11T00:00:00Z", markdown: "x" };
  for (const targetFolder of ["clips/AI", "cLiPs/AI", "clips/clips/AI", "é".repeat(129), "📚".repeat(65), "界".repeat(85) + "AB", `AI\u001fNotes`, `AI\u007fNotes`]) {
    let dispatched = false;
    chromeMock.runtime.sendNativeMessage = () => { dispatched = true; };
    await assert.rejects(
      send("clip.save", { ...base, targetFolder }, { timeoutMs: 50 }),
      (e) => e instanceof BridgeErrorClass && e.kind === "invalid_request",
    );
    assert.equal(dispatched, false, `invalid targetFolder dispatched: ${JSON.stringify(targetFolder)}`);
  }
});

test("clip.save targetFolder accepts 128-é at exactly 256 UTF-8 bytes", async () => {
  const { isValidDestinationPath } = await import(bridgeUrl);
  assert.equal(isValidDestinationPath("é".repeat(128)), true);
});

// --- Round-17 D2/D3: destination parity across consumers --------------------
// The shared table from plan/reviews/m1-rereview16.md #11 and the r17
// strategy D2/D3. The client must reject exactly what core/host/schemas now
// reject: trimmed-first-segment clips in any case (with blanks), dot/blank
// segments on the trimmed form, and the 1..256 UTF-8 byte bound measured on
// the complete supplied string before any trim/split.

test("isValidDestinationPath rejects the round-17 D2 table before dispatch", async () => {
  const { isValidDestinationPath } = await import(bridgeUrl);
  // Trimmed first segment equals "clips" ignoring ASCII case (blanks too).
  for (const bad of [" clips/AI", " CLiPS", " clips ", " clips", "Clips/AI", "cLiPs/AI"]) {
    assert.equal(isValidDestinationPath(bad), false, `accepted clips-prefixed destination: ${JSON.stringify(bad)}`);
  }
  // Dot/blank segments on the TRIMMED form.
  for (const bad of [" .drafts", "AI/ .drafts", "AI/   /notes", "AI/notes. ", ".drafts", "my-backup-notes/.drafts", "AI//notes", "clips/AI", "../a", "a/./b", "C:/x"]) {
    assert.equal(isValidDestinationPath(bad), false, `accepted malformed destination: ${JSON.stringify(bad)}`);
  }
  // Accepts the D2 table's positive cases.
  for (const good of ["AI", "Reading List/AI", "AI/clips", "My List", "x.y", "a..b"]) {
    assert.equal(isValidDestinationPath(good), true, `rejected valid destination: ${JSON.stringify(good)}`);
  }
  // Omission selects the root (empty/undefined are handled by callers); an
  // explicit empty string is invalid.
  assert.equal(isValidDestinationPath(""), false);
});

test("isValidDestinationPath enforces the round-19 shared whitespace endpoint rule", async () => {
  const { isValidDestinationPath } = await import(bridgeUrl);
  const NEL = "\u0085", BOM = "\uFEFF", NBSP = "\u00A0", OGHAM = "\u1680";
  // The review-18 G2 table: EVERY row is rejected under the shared rule.
  // (Previously: NEL accepted by schemas+extension but rejected by host; BOM
  // rejected by schemas but accepted by host; space endpoints written under
  // a trimmed name by core.)
  for (const bad of [
    `A/${NEL}/B`, NEL, `${NEL}clips/AI`, // NEL endpoints
    `A/${BOM}/B`, BOM, `${BOM}clips/AI`, // BOM endpoints
    " AI", "AI ", "AI/ Notes", // ASCII-space endpoints
    `A${NBSP}`, `${NBSP}A`, `A${OGHAM}`, `${OGHAM}A`, // other shared-set whitespace
  ]) {
    assert.equal(isValidDestinationPath(bad), false, `accepted whitespace-endpoint destination: ${JSON.stringify(bad)}`);
  }
  // Interior whitespace of any shared-set char stays ALLOWED (only endpoints
  // are constrained): "AI<NEL>Notes", "AI<BOM>Notes", "AI<NBSP> List".
  for (const good of [
    `AI${NEL}Notes`, `AI${BOM}Notes`, `A${NEL}B`, `AI ${NBSP} List`,
    "My List", "x.y", "a..b", "AI", "Reading List/AI", "AI/clips", "A/B",
    "\u{1F4DA}", // lone emoji
    "\u200B", // ZWSP: in NEITHER runtime's whitespace set, stays allowed
  ]) {
    assert.equal(isValidDestinationPath(good), true, `rejected valid destination: ${JSON.stringify(good)}`);
  }
});

test("round-19 whitespace endpoints are consistent across send and reply parsing", async () => {
  const { send, parseReply, BridgeErrorClass } = await import(bridgeUrl);
  const NEL = "\u0085", BOM = "\uFEFF";
  const bads = [`A/${NEL}/B`, NEL, `${NEL}clips/AI`, `A/${BOM}/B`, BOM, `${BOM}clips/AI`, " AI", "AI ", "AI/ Notes"];
  // SEND side: clip.save targetFolder rejects before any native dispatch.
  const base = { requestId: "tf-r19", mode: "page", title: "t", url: "https://e.com", capturedAt: "2026-12-11T00:00:00Z", markdown: "x" };
  for (const targetFolder of bads) {
    let dispatched = false;
    chromeMock.runtime.sendNativeMessage = () => { dispatched = true; };
    await assert.rejects(
      send("clip.save", { ...base, targetFolder }, { timeoutMs: 50 }),
      (e) => e instanceof BridgeErrorClass && e.kind === "invalid_request",
    );
    assert.equal(dispatched, false, `invalid targetFolder dispatched: ${JSON.stringify(targetFolder)}`);
  }
  // REPLY side: listDestinations.result carrying the same strings is rejected.
  for (const bad of bads) {
    assert.throws(
      () => parseReply(
        env("listDestinations.result", { requestId: "p-r19", destinations: [bad] }),
        "p-r19", "listDestinations.result",
      ),
      (e) => e instanceof BridgeErrorClass && e.kind === "invalid_response",
      `accepted whitespace-endpoint destination in reply: ${JSON.stringify(bad)}`,
    );
  }
});

test("isValidDestinationPath enforces the 1..256 UTF-8 byte bound (D3)", async () => {
  const { isValidDestinationPath, utf8ByteLength } = await import(bridgeUrl);
  // 128 é = 256 bytes (accept); 64 📚 = 256 bytes (accept).
  assert.equal(utf8ByteLength("é".repeat(128)), 256);
  assert.equal(utf8ByteLength("📚".repeat(64)), 256);
  assert.equal(isValidDestinationPath("é".repeat(128)), true);
  assert.equal(isValidDestinationPath("📚".repeat(64)), true);
  // One ASCII byte appended = 257 bytes (reject) for BOTH scripts.
  assert.equal(utf8ByteLength("é".repeat(128) + "A"), 257);
  assert.equal(utf8ByteLength("📚".repeat(64) + "A"), 257);
  assert.equal(isValidDestinationPath("é".repeat(128) + "A"), false);
  assert.equal(isValidDestinationPath("📚".repeat(64) + "A"), false);
  // The bound is measured on the COMPLETE supplied string BEFORE any
  // trim/normalization/splitting: leading blanks still count toward 256.
  assert.equal(isValidDestinationPath(" " + "é".repeat(128)), false); // 257 bytes
});

test("clip.save targetFolder rejects the round-17 D2 table before dispatch", async () => {
  const { send, BridgeErrorClass } = await import(bridgeUrl);
  const base = { requestId: "tf-r17", mode: "page", title: "t", url: "https://e.com", capturedAt: "2026-12-11T00:00:00Z", markdown: "x" };
  for (const targetFolder of [" clips/AI", " CLiPS", " clips ", " .drafts", "AI/ .drafts", "AI/   /notes", "AI/notes. ", "📚".repeat(64) + "A", "é".repeat(128) + "A"]) {
    let dispatched = false;
    chromeMock.runtime.sendNativeMessage = () => { dispatched = true; };
    await assert.rejects(
      send("clip.save", { ...base, targetFolder }, { timeoutMs: 50 }),
      (e) => e instanceof BridgeErrorClass && e.kind === "invalid_request",
    );
    assert.equal(dispatched, false, `invalid targetFolder dispatched: ${JSON.stringify(targetFolder)}`);
  }
});

test("serialized frame over the 2 MiB budget is rejected before dispatch", async () => {
  const { send, BridgeErrorClass, utf8ByteLength } = await import(bridgeUrl);
  let dispatched = false;
  chromeMock.runtime.sendNativeMessage = () => { dispatched = true; };
  // The review's case: a 2,097,387-byte serialized envelope. Build a payload
  // whose JSON.stringify exceeds 2 MiB (the host's inbound cap) while the
  // markdown itself stays under 1 MiB — quotes escape to \" so ~1 MiB of
  // quotes exceeds the frame cap after JSON escaping.
  const big = '"'.repeat(1024 * 1024); // 1 MiB of quotes
  await assert.rejects(
    send("status", { requestId: "fr1", client: big }, { timeoutMs: 50 }),
    (e) => e instanceof BridgeErrorClass && e.kind === "invalid_request" && /frame budget/.test(e.message),
  );
  assert.equal(dispatched, false, "over-budget frame must never reach chrome.runtime.sendNativeMessage");
  // Sanity: the measurement is bytes, not code units — a multibyte string of
  // the same code-unit count measures larger.
  assert.ok(utf8ByteLength("\u{1F600}") === 4);
});

test("protected folders omit counts and only waiting successes may name the folder inbox", async () => {
  const { listFolders, listDestinations, operationStatus } = await import(bridgeUrl);
  const folder = { path: "Private", protected: true };
  const options = { protectedFolders: true };
  let reply = { folders: [folder], clips: 0, truncated: false };
  chromeMock.runtime.sendNativeMessage = (_, msg, cb) => {
    assert.equal(msg.payload.protectedFolders, true);
    cb({ protocolVersion: 1, type: msg.type + ".result", payload: { requestId: msg.payload.requestId, ...reply } });
  };
  assert.deepEqual((await listFolders(options)).payload.folders, [folder]);
  reply.folders = [{ ...folder, clips: 0 }];
  await assert.rejects(listFolders(options), e => e.kind === "invalid_response");
  reply = { destinations: ["General", folder] };
  assert.deepEqual((await listDestinations(options)).payload.destinations, reply.destinations);
  reply = { opId: "r", state: "done", result: { type: "clip.result", requestId: "r", ok: true,
    itemId: "r", filePath: ".clipperfeed/inbox/r.age", waiting: true, waitingIn: "folder" } };
  assert.equal((await operationStatus("r", options)).payload.result.waitingIn, "folder");
  delete reply.result.waiting;
  await assert.rejects(operationStatus("r", options), e => e.kind === "invalid_response");
});
