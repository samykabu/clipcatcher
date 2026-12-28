// Reading and changing the world: session, summaries, events, undo.
import type { Undo, VaultId } from "../../api/contract/common";
import type { ChangeKind } from "../../api/contract/events";
import type { FeedCounts } from "../../api/contract/feeds";
import type { Session, VaultSummary } from "../../api/contract/vaults";
import type { VaultData, VaultRec, World } from "./types";
import { fail } from "./util.ts";

export function nowS(w: World): number {
  return Math.floor(w.clock.now() / 1000);
}

export function newId(w: World, prefix: string): string {
  w.seq += 1;
  return `${prefix}-${w.seq.toString(36).padStart(4, "0")}`;
}

export function findVault(w: World, id: unknown): VaultRec | undefined {
  return w.vaults.find((v) => v.id === id);
}

/** The data of a vault, built the first time it is needed. */
export function dataOf(w: World, v: VaultRec): VaultData {
  if (!v.data) v.data = v.build(nowS(w));
  return v.data;
}

export function summaryOf(w: World, v: VaultRec): VaultSummary {
  const waiting = v.locked ? v.pendingWaiting : (v.data?.waiting.filter((x) => x.state !== "filed").length ?? 0) + v.pendingWaiting;
  return {
    id: v.id,
    name: v.name,
    path: v.path,
    open: v.id === w.openVaultId,
    encryption: v.encryption,
    encryptedPercent: v.encryption === "partial" ? v.encryptedPercent : null,
    locked: v.encryption !== "none" && v.locked,
    hello: v.hello, deviceUnlock: v.deviceUnlock,
    missing: v.missing,
    readOnly: v.readOnly || (w.sw.current.readOnly && v.id === w.openVaultId),
    lastOpenedAt: v.lastOpenedAt,
    fileCount: v.data ? v.data.clips.length + v.data.notes.length : v.files,
    waiting,
  };
}

/** What the hub says while a lock is owed. */
export const LOCKING = "This vault is locking. A file is still being written, and it locks as soon as that is done.";
export function sessionOf(w: World): Session {
  const v = findVault(w, w.openVaultId);
  // As in the hub: "locked" is said only when the keys are gone. A lock that is owed hides the vault as
  // "unavailable" with the reason; a closing that still runs is "switching".
  const owed = w.owed && !!v && !v.locked;
  const state = w.switchingTo || (w.closing && v && !v.locked) ? "switching" : !v ? "none" : v.missing || owed ? "unavailable" : v.locked ? "locked" : "open";
  return {
    state,
    vault: v ? summaryOf(w, v) : null,
    generation: w.generation,
    next: w.switchingTo,
    problem: state !== "unavailable" ? null : owed && !v.missing ? { code: "vault_busy", message: LOCKING } : { code: "vault_unavailable", message: "This vault's folder cannot be found." },
  };
}

export function emitSession(w: World): void {
  w.bus.emit("session-changed", sessionOf(w));
}

export function emitVaults(w: World): void {
  w.bus.emit("vaults-changed", { vaults: w.vaults.map((v) => summaryOf(w, v)) });
}

/** The open, unlocked vault of a vault-scoped command. The dispatcher has checked it already. */
export function open(w: World): { v: VaultRec; d: VaultData } {
  const v = findVault(w, w.openVaultId);
  if (!v) return fail("vault_changed", "No vault is open.", { kind: "vault", openVaultId: null });
  return { v, d: dataOf(w, v) };
}

/** Says that lists inside the open vault changed. */
export function changed(w: World, kinds: ChangeKind[], extra: { clipIds?: string[]; folder?: string } = {}): void {
  if (!w.openVaultId) return;
  w.bus.emit("vault-data-changed", { vaultId: w.openVaultId, generation: w.generation, kinds, ...extra });
}

export function feedCounts(w: World, v: VaultRec): FeedCounts {
  const d = dataOf(w, v);
  let checking = false;
  for (const rec of w.jobs.values()) {
    if (rec.job.kind === "feeds_check" && rec.job.vaultId === v.id && (rec.job.phase === "running" || rec.job.phase === "checking")) checking = true;
  }
  return {
    unread: d.articles.filter((a) => !a.read).length,
    later: d.articles.filter((a) => a.later).length,
    starred: d.articles.filter((a) => a.starred).length,
    failing: d.feeds.filter((f) => f.problem).length,
    lastCheckedAt: d.lastCheckedAt,
    checking,
    paused: w.sw.current.offline ? "offline" : null,
  };
}

export function emitFeedCounts(w: World): void {
  const v = findVault(w, w.openVaultId);
  if (v && !v.locked) w.bus.emit("feeds-counts", { vaultId: v.id, counts: feedCounts(w, v) });
}

/** Keeps an undo for a while. The token works once. */
export function keepUndo(w: World, kind: string, vaultId: VaultId | null, run: () => unknown, seconds = 30): Undo {
  const token = `${newId(w, "undo")}-${kind}`;
  const expiresAt = nowS(w) + seconds;
  w.undo.set(token, { kind, vaultId, expiresAt, run });
  return { token, expiresAt };
}

export function takeUndo<T>(w: World, token: unknown, kind: string, vaultId: VaultId | null): T {
  const rec = typeof token === "string" ? w.undo.get(token) : undefined;
  if (!rec || rec.kind !== kind || rec.vaultId !== vaultId || rec.expiresAt < nowS(w)) {
    return fail("not_found", "That can no longer be undone.");
  }
  w.undo.delete(token as string);
  return rec.run() as T;
}

/** Remembers what was opened, for the quick switcher. */
export function remember(d: VaultData, kind: VaultData["recent"][number]["kind"], id: string): void {
  d.recent = [{ kind, id }, ...d.recent.filter((r) => !(r.kind === kind && r.id === id))].slice(0, 40);
}

export function touchFolder(d: VaultData, folder: string): void {
  if (!folder) return;
  d.recentFolders = [folder, ...d.recentFolders.filter((f) => f !== folder)].slice(0, 8);
}
