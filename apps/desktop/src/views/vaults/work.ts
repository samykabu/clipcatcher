// What the window knows of the open vault's file work (encrypt, decrypt, re-encrypt, export), for everything
// that shows it: the status bar, the cards over it, the vault list. Status.tsx fills it; the others read.
import { useSyncExternalStore } from "react";
import type { Features, Job, MigrationResult, VaultSummary } from "../../api/index";
import type { Operation } from "./Migration";

export interface VaultWork {
  /** The vault in view: open and unlocked. */
  vault: VaultSummary;
  features: Features;
  /** Its running or paused file work, if any. */
  job: Job | null;
  lockNow(): void;
  /** Opens Settings on "Encryption and lock". */
  settings(): void;
  /** Opens the window of a file step: "encrypt", "decrypt", "rekey", "export_plain", or "status" for the files of the last run. */
  launch(operation: Operation): void;
  pause(): void;
  resume(): void;
}

let held: VaultWork | null = null;
const listeners = new Set<() => void>();
const subscribe = (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn); }; };
export function publishWork(next: VaultWork | null) { held = next; listeners.forEach((fn) => fn()); }
export const workNow = () => held;
/** The open vault with its file work, or null while no vault is open and unlocked. */
export const useVaultWork = (): VaultWork | null => useSyncExternalStore(subscribe, workNow, workNow);

/* The window of a file step shows progress and the result itself. While one is open, no end message is
   needed beside it. */
let watchers = 0;
const watching = new Set<() => void>();
/** Call while a file step window is open; the answer ends it. */
export function watchWork(): () => void {
  watchers += 1;
  let over = false;
  // Told a moment later, and only if none has opened meanwhile: one window may give way to the next.
  return () => { if (over) return; over = true; watchers -= 1; setTimeout(() => { if (!watchers) watching.forEach((fn) => fn()); }, 0); };
}
export const workWatched = () => watchers > 0;
/** Tells when the last file step window has closed. */
export function onWatchEnd(fn: () => void): () => void { watching.add(fn); return () => { watching.delete(fn); }; }

/* Which result the person has already been told of, per vault: its time, kind and numbers, kept in the web
   view. Without it the same end message would come back at every start until the result is dismissed in
   File activity. */
const KEY = "vault.work.seen.";
type Told = Pick<MigrationResult, "finishedAt" | "kind" | "converted" | "skipped" | "failed">;
const stamp = (r: Told) => [r.finishedAt, r.kind, r.converted, r.skipped, r.failed].join(":");
export function seenResult(vaultId: string, result: Told): boolean {
  try { return localStorage.getItem(KEY + vaultId) === stamp(result); } catch { return false; }
}
export function markSeen(vaultId: string, result: Told) {
  try { localStorage.setItem(KEY + vaultId, stamp(result)); } catch { /* only costs a repeated message */ }
}
