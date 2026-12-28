/**
 * Issue 9 r2 — tsc-level negative probe for the contracts mapped unions.
 *
 * This file MUST NOT compile. Two mechanisms prove the unions reject
 * mismatched pairs (verified against TS 5.9):
 *
 * 1. GUARDED pairs (bad1..bad12): each mismatched pair carries a
 *    @ts-expect-error. When the union works, tsc reports the mismatch on the
 *    const line and the directive consumes it (0 diagnostics from that line).
 *    When the union is broken (payload widens to any-of), the pair compiles
 *    and tsc reports "Unused '@ts-expect-error' directive" — a nonzero exit.
 *
 * 2. UNGUARDED must-reject pairs (mustReject*): deliberately NOT guarded.
 *    When the union works, each line is a real compile error → nonzero exit.
 *    When the union is broken, every line compiles → the file exits 0 and
 *    verify-ts-bindings flags the failure. These are the pairs that make the
 *    probe fail LOUDLY instead of silently passing.
 *
 * The companion positive probe (ts-binding.positive.ts) must compile.
 *
 * Run via scripts/verify-ts-bindings.mjs (wired into contracts:validate).
 */
import type { BridgeMessage, DomainEvent, OperationStatusResultPayload, ClipResultPayload, FeedResultPayload,
  FeedCountResultPayload, HubStatusPayload, PageLookupReplyPayload, ListFoldersResultPayload,
  VaultListResultPayload, WaitingListResultPayload, BridgeError } from "../src/index.js";

// --- BridgeMessage: mismatched default-union pairs (guarded) ---------------

// @ts-expect-error status envelope cannot carry a clip.save payload
const bad1: BridgeMessage = { protocolVersion: 1, type: "status", payload: { requestId: "r", mode: "page", title: "t", url: "https://e.com", capturedAt: "2026-12-11T00:00:00Z", markdown: "x" } };

// Sanity control: this line is CORRECT and must compile (no directive).
const good0: BridgeMessage = { protocolVersion: 1, type: "status", payload: { requestId: "r" } };
void good0;

// @ts-expect-error clip.save envelope cannot carry a hub.status payload
const bad2: BridgeMessage = { protocolVersion: 1, type: "clip.save", payload: { connected: true, version: "0.1.0", vaultPath: "C:\\v" } };

// @ts-expect-error hub.status envelope cannot carry a clip.result payload
const bad3: BridgeMessage = { protocolVersion: 1, type: "hub.status", payload: { requestId: "r", ok: true, filePath: "/a.md", itemId: "i" } };

// @ts-expect-error error envelope cannot carry a hub.status payload
const bad4: BridgeMessage = { protocolVersion: 1, type: "error", payload: { connected: false } };

// @ts-expect-error listDestinations.result cannot carry a status payload
const bad5: BridgeMessage = { protocolVersion: 1, type: "listDestinations.result", payload: { requestId: "r", client: "extension" } };

// @ts-expect-error feed.subscribe cannot carry a clip.save payload
const bad6: BridgeMessage = { protocolVersion: 1, type: "feed.subscribe", payload: { requestId: "r", mode: "page", title: "t", url: "https://e.com", capturedAt: "2026-12-11T00:00:00Z", markdown: "x" } };

// @ts-expect-error unknown type is not in the union
const bad7: BridgeMessage = { protocolVersion: 1, type: "launch_rocket", payload: { requestId: "r" } };

// @ts-expect-error clip.save requires markdown
const bad8: BridgeMessage<"clip.save"> = { protocolVersion: 1, type: "clip.save", payload: { requestId: "r", mode: "page", title: "t", url: "https://e.com", capturedAt: "2026-12-11T00:00:00Z" } };

// --- DomainEvent: mismatched default-union pairs (guarded) -----------------

// @ts-expect-error clip.saved envelope cannot carry a classification payload
const bad9: DomainEvent = { eventId: "e1", type: "clip.saved", occurredAt: "2026-12-11T00:00:00Z", payload: { vaultId: "v", itemId: "i", classification: { source: "user" } } };

// @ts-expect-error clip.classified envelope cannot carry a feed payload
const bad10: DomainEvent = { eventId: "e2", type: "clip.classified", occurredAt: "2026-12-11T00:00:00Z", payload: { vaultId: "v", feedId: "f", subscriptionId: "s", itemId: "i" } };

// @ts-expect-error unknown event type is not in the union
const bad11: DomainEvent = { eventId: "e3", type: "clip.destructed", occurredAt: "2026-12-11T00:00:00Z", payload: { vaultId: "v", itemId: "i" } };

// @ts-expect-error feed.item.upserted requires itemId — missing it must fail
const bad12: DomainEvent = { eventId: "e4", type: "feed.item.upserted", occurredAt: "2026-12-11T00:00:00Z", payload: { vaultId: "v", feedId: "f", subscriptionId: "s" } };

// --- UNGUARDED must-reject pairs --------------------------------------------
// These lines have NO directive. With working mapped unions each is a real
// compile error (nonzero tsc exit); with a broken union they all compile and
// the probe would wrongly pass. They are the loud failure signal.

// Mismatched payload: status envelope carrying a clip.save payload.
const mustReject1: BridgeMessage = { protocolVersion: 1, type: "status", payload: { requestId: "r", mode: "page", title: "t", url: "https://e.com", capturedAt: "2026-12-11T00:00:00Z", markdown: "x" } };

// Mismatched payload: clip.save envelope carrying a hub.status payload.
const mustReject2: BridgeMessage = { protocolVersion: 1, type: "clip.save", payload: { connected: true, version: "0.1.0", vaultPath: "C:\\v" } };

// Unknown envelope type.
const mustReject3: BridgeMessage = { protocolVersion: 1, type: "launch_rocket", payload: { requestId: "r" } };

// Explicitly parameterized member missing a required field.
const mustReject4: BridgeMessage<"clip.save"> = { protocolVersion: 1, type: "clip.save", payload: { requestId: "r", mode: "page", title: "t", url: "https://e.com", capturedAt: "2026-12-11T00:00:00Z" } };

// DomainEvent mismatched payload.
const mustReject5: DomainEvent = { eventId: "e5", type: "clip.saved", occurredAt: "2026-12-11T00:00:00Z", payload: { vaultId: "v", itemId: "i", classification: { source: "user" } } };

// DomainEvent unknown type.
const mustReject6: DomainEvent = { eventId: "e6", type: "clip.destructed", occurredAt: "2026-12-11T00:00:00Z", payload: { vaultId: "v", itemId: "i" } };

// --- Round-3: OperationStatusResultPayload discriminated on `state --------
// done REQUIRES result; pending/unknown FORBID it. Unguarded must-reject
// pairs (a real compile error with the discriminated union; with the old
// undiscriminated `result?` they all compiled and passed silently).

// done WITHOUT result must fail.
const mustReject7: OperationStatusResultPayload = { requestId: "r", opId: "o", state: "done" };

// pending WITH result must fail.
const mustReject8: OperationStatusResultPayload = { requestId: "r", opId: "o", state: "pending", result: { type: "clip.result", requestId: "o", ok: true, filePath: "a.md", itemId: "i" } };

// unknown WITH result must fail.
const mustReject9: OperationStatusResultPayload = { requestId: "r", opId: "o", state: "unknown", result: { type: "feed.result", requestId: "o", ok: false, error: { code: "internal", message: "x" } } };

// --- Round-4: the nested done result REQUIRES the `type` discriminator ----
// (issue 11 r4: the standalone unions keep `type` optional; nesting is where
// it identifies the payload — a done clip WITHOUT nested type must fail.)

// done clip result without nested `type` must fail.
const mustReject10: OperationStatusResultPayload = { requestId: "r", opId: "o", state: "done", result: { requestId: "o", ok: true, filePath: "a.md", itemId: "i" } };

// done feed result without nested `type` must fail.
const mustReject11: OperationStatusResultPayload = { requestId: "r", opId: "o", state: "done", result: { requestId: "o", ok: true, subscriptionId: "s" } };

// --- Additive v1: several vaults, waiting clips, feed counts ---------------
// (BRIDGE-VAULTS.md.) Guarded pairs first, then unguarded must-reject lines.

// @ts-expect-error vault.list cannot carry a clip.save payload
const badV1: BridgeMessage = { protocolVersion: 1, type: "vault.list", payload: { requestId: "r", mode: "page", title: "t", url: "https://e.com", capturedAt: "2026-12-11T00:00:00Z", markdown: "x" } };

// @ts-expect-error a listed vault never carries a path
const badV2: VaultListResultPayload = { requestId: "r", vaults: [{ vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", name: "Work", path: "C:\\v", open: true, encrypted: false, locked: false, available: true, waiting: 0 }] };

// @ts-expect-error a waiting item never carries a title
const badV3: WaitingListResultPayload = { requestId: "r", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", waiting: 1, items: [{ opId: "o", savedAt: "2026-12-11T00:00:00Z", state: "waiting", title: "t" }] };

// @ts-expect-error unknown feature name
const badV4: HubStatusPayload = { connected: true, version: "0.2.0", vaultPath: "C:\\v", features: ["teleport"] };

// @ts-expect-error vault_gone is not an error code
const badV5: BridgeError = { code: "vault_gone", message: "x" };

// @ts-expect-error feed.count.result cannot carry a waiting.list.result payload
const badV6: BridgeMessage = { protocolVersion: 1, type: "feed.count.result", payload: { requestId: "r", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", waiting: 1, items: [] } };

// hub.status: the vault fields are FORBIDDEN when not connected.
const mustReject12: HubStatusPayload = { connected: false, vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6" };
const mustReject13: HubStatusPayload = { connected: false, features: ["vaults"] };

// clip.result: waiting is only ever true, and only on success.
const mustReject14: ClipResultPayload = { requestId: "r", ok: true, filePath: "r.md.age", itemId: "r", waiting: false };
const mustReject15: ClipResultPayload = { requestId: "r", ok: false, error: { code: "vault_locked", message: "x" }, waiting: true };

// feed.result: waiting only on success, and never with alreadySubscribed.
const mustReject16: FeedResultPayload = { requestId: "r", ok: false, error: { code: "vault_unknown", message: "x" }, waiting: true };
const mustReject17: FeedResultPayload = { requestId: "r", ok: true, subscriptionId: "r", waiting: true, alreadySubscribed: true };

// page.lookup.result locked: no clip, no count, no feed, no category.
const mustReject18: PageLookupReplyPayload = { requestId: "r", locked: true, clipCount: 1, complete: true, following: [], categories: [] };
const mustReject19: PageLookupReplyPayload = { requestId: "r", locked: true, clipCount: 0, complete: true, following: [], categories: ["AI"] };
const mustReject20: PageLookupReplyPayload = { requestId: "r", locked: true, clipCount: 0, complete: true, following: [], categories: [], suggestedCategory: "AI" };
const mustReject21: PageLookupReplyPayload = { requestId: "r", locked: false, clipCount: 0, complete: true, following: [], categories: [] };

// listFolders.result locked: names only, every count 0.
const mustReject22: ListFoldersResultPayload = { requestId: "r", locked: true, folders: [{ path: "AI", clips: 3 }], clips: 0, truncated: false };
const mustReject23: ListFoldersResultPayload = { requestId: "r", locked: true, folders: [], clips: 3, truncated: false };

// feed.count.result: locked FORBIDS the numbers and rows; unlocked REQUIRES feeds and unread.
const mustReject24: FeedCountResultPayload = { requestId: "r", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", locked: true, feeds: 2, unread: 5 };
const mustReject25: FeedCountResultPayload = { requestId: "r", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", locked: true, items: [] };
const mustReject26: FeedCountResultPayload = { requestId: "r", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", locked: false, feeds: 2 };

// vault.list.result: only an encrypted vault can be locked.
const mustReject27: VaultListResultPayload = { requestId: "r", vaults: [{ vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", name: "Work", open: true, encrypted: false, locked: true, available: true, waiting: 0 }] };

export {};
void [badV1, badV2, badV3, badV4, badV5, badV6, mustReject12, mustReject13, mustReject14, mustReject15, mustReject16,
  mustReject17, mustReject18, mustReject19, mustReject20, mustReject21, mustReject22, mustReject23, mustReject24,
  mustReject25, mustReject26, mustReject27];
void [bad1, bad2, bad3, bad4, bad5, bad6, bad7, bad8, bad9, bad10, bad11, bad12, good0,
  mustReject1, mustReject2, mustReject3, mustReject4, mustReject5, mustReject6,
  mustReject7, mustReject8, mustReject9, mustReject10, mustReject11];