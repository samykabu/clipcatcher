/**
 * Issue 9 r2 — tsc-level positive probe: every matched pair MUST compile.
 * Paired with ts-binding.probe.ts (must NOT compile); both are run by
 * scripts/verify-ts-bindings.mjs.
 */
import type { BridgeMessage, DomainEvent } from "../src/index.js";

const ok1: BridgeMessage = { protocolVersion: 1, type: "status", payload: { requestId: "r" } };
const ok2: BridgeMessage = { protocolVersion: 1, type: "listDestinations", payload: { requestId: "r" } };
const ok3: BridgeMessage<"clip.save"> = { protocolVersion: 1, type: "clip.save", payload: { requestId: "r", mode: "page", title: "t", url: "https://e.com", capturedAt: "2026-12-11T00:00:00Z", markdown: "x" } };
const ok4: BridgeMessage<"clip.result"> = { protocolVersion: 1, type: "clip.result", payload: { type: "clip.result", requestId: "r", ok: true, filePath: "/a.md", itemId: "i" } };
const ok5: BridgeMessage<"hub.status"> = { protocolVersion: 1, type: "hub.status", payload: { connected: false } };
const ok6: BridgeMessage<"hub.status"> = { protocolVersion: 1, type: "hub.status", payload: { requestId: "r", connected: true, version: "0.1.0", vaultPath: "C:\\v" } };
const ok7: BridgeMessage<"error"> = { protocolVersion: 1, type: "error", payload: { requestId: null, error: { code: "internal", message: "boom" } } };
const ok8: BridgeMessage<"listDestinations.result"> = { protocolVersion: 1, type: "listDestinations.result", payload: { requestId: "r", destinations: ["AI"] } };
const ok9: BridgeMessage<"operationStatus"> = { protocolVersion: 1, type: "operationStatus", payload: { requestId: "r", opId: "o" } };
const ok10: BridgeMessage<"operationStatus.result"> = { protocolVersion: 1, type: "operationStatus.result", payload: { requestId: "r", opId: "o", state: "done", result: { type: "clip.result", requestId: "o", ok: true, filePath: "/a.md", itemId: "i" } } };
const ok11: BridgeMessage<"operationStatus.result"> = { protocolVersion: 1, type: "operationStatus.result", payload: { requestId: "r", opId: "o", state: "pending" } };

const ok12: BridgeMessage<"listFolders.result"> = { protocolVersion: 1, type: "listFolders.result", payload: { requestId: "r", folders: [{ path: "AI", clips: 1 }], clips: 1, truncated: false } };
const ok13: BridgeMessage<"page.lookup"> = { protocolVersion: 1, type: "page.lookup", payload: { requestId: "r", url: "https://e.com" } };
const ok14: BridgeMessage<"clip.undo.result"> = { protocolVersion: 1, type: "clip.undo.result", payload: { requestId: "r", opId: "o", state: "removed" } };
const ok15: BridgeMessage<"app.open"> = { protocolVersion: 1, type: "app.open", payload: { requestId: "r", view: "clip", itemId: "i" } };
// @ts-expect-error opening a clip requires its item id
const badOpen: BridgeMessage<"app.open"> = { protocolVersion: 1, type: "app.open", payload: { requestId: "r", view: "clip" } };
// @ts-expect-error undo names a save, never a path
const badUndo: BridgeMessage<"clip.undo"> = { protocolVersion: 1, type: "clip.undo", payload: { requestId: "r", opId: "o", filePath: "clips/x.md" } };

// --- Additive v1: several vaults, waiting clips, feed counts (BRIDGE-VAULTS.md)
const okV1: BridgeMessage<"hub.status"> = { protocolVersion: 1, type: "hub.status", payload: { connected: true, version: "0.2.0", vaultPath: "C:\\v", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", vaultName: "Work", locked: false, features: ["vaults", "waiting", "feedCount"] } };
const okV2: BridgeMessage = { protocolVersion: 1, type: "vault.list", payload: { requestId: "r" } };
const okV3: BridgeMessage<"vault.list.result"> = { protocolVersion: 1, type: "vault.list.result", payload: { requestId: "r", openVaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", vaults: [
  { vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", name: "Work", open: true, encrypted: true, locked: true, available: true, waiting: 2 },
  { vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", name: "Home", open: false, encrypted: false, locked: false, available: true, waiting: 0 },
] } };
const okV4: BridgeMessage<"clip.save"> = { protocolVersion: 1, type: "clip.save", payload: { requestId: "r", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", mode: "page", title: "t", url: "https://e.com", capturedAt: "2026-12-11T00:00:00Z", markdown: "x" } };
const okV5: BridgeMessage<"clip.result"> = { protocolVersion: 1, type: "clip.result", payload: { requestId: "r", ok: true, filePath: "r.md.age", itemId: "r", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", waiting: true } };
const okV6: BridgeMessage<"feed.result"> = { protocolVersion: 1, type: "feed.result", payload: { requestId: "r", ok: true, subscriptionId: "r", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", waiting: true } };
const okV7: BridgeMessage<"feed.result"> = { protocolVersion: 1, type: "feed.result", payload: { requestId: "r", ok: true, subscriptionId: "s", alreadySubscribed: true, vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6" } };
const okV8: BridgeMessage<"page.lookup.result"> = { protocolVersion: 1, type: "page.lookup.result", payload: { requestId: "r", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", locked: true, clipCount: 0, complete: true, following: [], categories: [] } };
const okV9: BridgeMessage<"listFolders.result"> = { protocolVersion: 1, type: "listFolders.result", payload: { requestId: "r", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", locked: true, folders: [{ path: "AI", clips: 0 }], clips: 0, truncated: false } };
const okV10: BridgeMessage<"error"> = { protocolVersion: 1, type: "error", payload: { requestId: "r", error: { code: "vault_changed", message: "Another vault is open.", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6" } } };
const okV11: BridgeMessage = { protocolVersion: 1, type: "waiting.list", payload: { requestId: "r", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6" } };
const okV12: BridgeMessage<"waiting.list.result"> = { protocolVersion: 1, type: "waiting.list.result", payload: { requestId: "r", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", waiting: 1, items: [{ opId: "o", savedAt: "2026-12-11T00:00:00Z", state: "unknown_origin" }] } };
const okV13: BridgeMessage = { protocolVersion: 1, type: "feed.count", payload: { requestId: "r" } };
const okV14: BridgeMessage<"feed.count.result"> = { protocolVersion: 1, type: "feed.count.result", payload: { requestId: "r", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", locked: false, feeds: 2, unread: 5, failing: 0, items: [{ subscriptionId: "s", title: "Blog", category: "AI", unread: 5, moved: true }] } };
const okV15: BridgeMessage<"feed.count.result"> = { protocolVersion: 1, type: "feed.count.result", payload: { requestId: "r", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", locked: true } };
const okV16: BridgeMessage<"operationStatus.result"> = { protocolVersion: 1, type: "operationStatus.result", payload: { requestId: "q", opId: "r", state: "done", result: { type: "feed.result", requestId: "r", ok: true, subscriptionId: "r", waiting: true } } };
const okV17: BridgeMessage<"app.open"> = { protocolVersion: 1, type: "app.open", payload: { requestId: "r", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6" } };
const okV18: BridgeMessage<"operationStatus"> = { protocolVersion: 1, type: "operationStatus", payload: { requestId: "r", opId: "o", vaultId: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6" } };
const okE1: DomainEvent = { eventId: "e1", type: "clip.saved", occurredAt: "2026-12-11T00:00:00Z", payload: { vaultId: "v", itemId: "i", title: "t", url: "https://e.com" } };
const okE2: DomainEvent = { eventId: "e2", type: "clip.classified", occurredAt: "2026-12-11T00:00:00Z", payload: { vaultId: "v", itemId: "i", classification: { source: "user", categoryId: "c" } } };
const okE3: DomainEvent<"feed.item.upserted"> = { eventId: "e3", type: "feed.item.upserted", occurredAt: "2026-12-11T00:00:00Z", payload: { vaultId: "v", feedId: "f", subscriptionId: "s", itemId: "i", isNew: true } };

export {};
void [ok1, ok2, ok3, ok4, ok5, ok6, ok7, ok8, ok9, ok10, ok11, ok12, ok13, ok14, ok15, badOpen, badUndo,
  okV1, okV2, okV3, okV4, okV5, okV6, okV7, okV8, okV9, okV10, okV11, okV12, okV13, okV14, okV15, okV16, okV17, okV18, okE1, okE2, okE3];