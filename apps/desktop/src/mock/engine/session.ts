// Opening, switching, locking and unlocking vaults, and the migrations that change how a vault is kept.
import type { Blocker, FlushReason, JobKind, WhenUnsaved } from "../../api/contract/common";
import type { MigrationFile, MigrationResult, SwitchWhenBusy, Unlock } from "../../api/contract/vaults";
import { personalWaiting, PERSONAL_ID } from "../data/personal.ts";
import { makeClip } from "../data/make.ts";
import { activeJobs, cancelJob, finishNow, pauseJob, startJob } from "./jobs.ts";
import { hideFolder } from "./protect.ts";
import { relPath } from "./query.ts";
import type { JobRec, VaultRec, World } from "./types";
import { fail, hex64 } from "./util.ts";
import { changed, dataOf, emitFeedCounts, emitSession, emitVaults, findVault, nowS } from "./world.ts";

const MIGRATIONS: JobKind[] = ["encrypt", "decrypt", "rekey", "export_plain"];

export function sleep(w: World, ms: number): Promise<void> {
  return ms > 0 ? new Promise((done) => { w.clock.setTimeout(done, ms); }) : Promise.resolve();
}

/** True when the secret opens this vault. */
export function secretFits(v: VaultRec, unlock: Unlock | undefined): boolean {
  if (!unlock || typeof unlock !== "object") return false;
  if (unlock.kind === "passphrase") return v.passphrase !== null && unlock.passphrase === v.passphrase;
  if (unlock.kind === "recovery") return v.recoveryKey !== null && String(unlock.recoveryKey).trim().toUpperCase() === v.recoveryKey;
  if (unlock.kind === "hello") return v.hello;
  return false;
}

export function needSecret(v: VaultRec, unlock: Unlock | undefined): void {
  if (unlock && unlock.kind === "hello" && !v.hello) fail("unsupported", "Windows Hello is not set up for this vault.");
  if (!secretFits(v, unlock)) fail("wrong_secret", "That did not match. Try again.");
}

export function newRecoveryKey(w: World, v: { id: string }): string {
  const letters = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
  const h = hex64(`${v.id}/recovery/${w.seq += 1}`);
  let out = "";
  for (let i = 0; i < 24; i++) {
    if (i > 0 && i % 4 === 0) out += "-";
    out += letters[parseInt(h.slice(i * 2, i * 2 + 2), 16) % letters.length];
  }
  return out;
}

/** This computer can do Windows Hello. */
export const HELLO_AVAILABLE = true;

/** What a refused passphrase or folder password is told. */
export const WEAK = "Use at least five different words and 20 characters.";
/**
 * THE rule for a passphrase or a folder password that is good enough, as the hub's `strong` (privacy.rs):
 * five different words, 20 characters, at most 1024 bytes. `passphrase_check` answers `ok` from it, and
 * `rekey_start`, `folder_protect_setup` and `folder_password_change` refuse with it. Nowhere else.
 */
export function strongEnough(passphrase: unknown): boolean {
  if (typeof passphrase !== "string") return false;
  return new Set(passphrase.trim().split(/\s+/).filter(Boolean)).size >= 5 && [...passphrase].length >= 20
    && new TextEncoder().encode(passphrase).length <= 1024;
}

/** 0 to 4. */
export function strengthOf(passphrase: string): number {
  const p = String(passphrase ?? "");
  const words = p.trim().split(/\s+/).filter(Boolean).length;
  if (p.length < 8) return 0;
  if (/^(.)\1+$/.test(p) || /^(password|12345678|qwertyui)/i.test(p)) return 0;
  if (p.length < 12) return 1;
  if (p.length < 16 && words < 3) return 2;
  if (p.length < 24 && words < 4) return 3;
  return 4;
}

/** "Wait, then lock" and "wait, then switch": the PDF takes its time, and the vault stays in use meanwhile. */
export async function waitForWork(w: World, v: VaultRec | undefined, whenBusy: SwitchWhenBusy | undefined): Promise<void> {
  if (v && whenBusy === "wait" && w.busyGate && activeJobs(w, v.id, ["pdf"]).length) await w.busyGate;
}

/** What stops a switch or a lock of this vault, handled as the caller asked. */
export function settleBusy(w: World, v: VaultRec | undefined, whenBusy: SwitchWhenBusy | undefined): void {
  if (!v) return;
  const pdf = activeJobs(w, v.id, ["pdf"]);
  const moving = activeJobs(w, v.id, MIGRATIONS).filter((r) => r.job.phase !== "paused");
  if (!pdf.length && !moving.length) return;
  if (whenBusy === "wait") {
    for (const rec of pdf) finishNow(w, rec);
  } else if (whenBusy === "stop") {
    for (const rec of pdf) cancelJob(w, rec);
  } else {
    const blockers: Blocker[] = [...(pdf.length ? ["pdf" as const] : []), ...(moving.length ? ["migration" as const] : [])];
    fail("vault_busy", "This vault is busy. Wait, or stop the work first.", { kind: "busy", blockers });
  }
  // A migration stops between two files and continues later.
  for (const rec of moving) pauseJob(w, rec);
}

function dropOnce(v: VaultRec | undefined): void {
  if (!v) return;
  for (const [id, a] of Object.entries(v.allow)) if (a.keep === "once") delete v.allow[id];
}

function pauseWork(w: World, v: VaultRec): void {
  for (const rec of activeJobs(w, v.id)) {
    if (rec.job.kind === "feeds_check") cancelJob(w, rec);
    else if (rec.job.canPause && rec.job.phase !== "paused") pauseJob(w, rec);
  }
}

/**
 * How long a closing vault waits for the window, as in the hub (flush.rs): for its word that it heard, for
 * the writing before a closing the person asked for, and for the writing before one that happens anyway.
 */
export const FLUSH_MS = { heard: 1500, write: 30_000, anyway: 5000 };
/**
 * Before the open vault closes, the window is asked to write what is unsaved. A window that does not say
 * "heard" in a short time is gone and holds nothing ("silent"); one that heard is waited for while it
 * writes, and when the result does not come in time its work counts as unwritten ("writing"). A window
 * that never said it listens is not asked: nothing can be unsaved there.
 */
export type Flushed = "written" | "unsaved" | "writing" | "silent";
/** The closing does not happen: something is unwritten, or still being written, and nobody said "close anyway". */
export const flushHeld = (answer: Flushed, anyway: boolean): boolean => (answer === "unsaved" || answer === "writing") && !anyway;
/** `end` tells the window that the closing is over; call it when the session has changed or stays. */
export function flushWindow(w: World, reason: FlushReason, anyway = false): Promise<{ answer: Flushed; end(): void }> {
  if (!w.flush.listening) return Promise.resolve({ answer: "silent", end() {} });
  const token = (w.flush.next += 1);
  const { heard, write, anyway: short } = w.flush.ms;
  const limit = anyway ? short : write;
  w.flush.open.add(token);
  const end = () => { w.flush.open.delete(token); w.bus.emit("flush-end", { token }); };
  return new Promise((resolve) => {
    const asked = Date.now();
    const settle = (answer: Flushed) => { clearTimeout(timer); w.flush.waiting.delete(token); resolve({ answer, end }); };
    let timer = setTimeout(() => settle("silent"), Math.min(heard, limit));
    w.flush.waiting.set(token, (word) => {
      if (word !== "heard") return settle(word);
      // Alive and writing: the whole wait counts from the question.
      clearTimeout(timer);
      timer = setTimeout(() => settle("writing"), Math.max(0, limit - (Date.now() - asked)));
    });
    w.bus.emit("flush-now", { token, reason, anyway });
  });
}
/**
 * The last flush before the open vault closes, for something the person asked for. When the window says
 * that something could not be written, the vault stays open (blocker "unsaved") unless told to close anyway.
 */
export async function lastFlush(w: World, reason: FlushReason, unsaved: WhenUnsaved | undefined): Promise<() => void> {
  const { answer, end } = await flushWindow(w, reason, unsaved === "close");
  if (flushHeld(answer, unsaved === "close")) {
    end();
    fail("vault_busy", reason === "restart" ? "Some changes could not be saved. Save or discard them, then try again." : "Some changes could not be saved.", { kind: "busy", blockers: ["unsaved"] });
  }
  return end;
}
/** What the app does at Win+L, sleep or the end of the idle time: the window writes, then the vault locks, whatever the answer. */
export async function lockByItself(w: World, v: VaultRec): Promise<void> {
  if (v.locked || v.encryption === "none") return;
  const flushed = v.id === w.openVaultId ? await flushWindow(w, "auto", true) : null;
  lockVault(w, v);
  flushed?.end();
}
/**
 * A lock that comes by itself while a file is still being written: the window writes, the vault is taken
 * off the screen as "unavailable" (`vault_busy`), and the window is told again every second until
 * `payLock`. Nothing of the vault can be read meanwhile.
 */
export async function oweLock(w: World, v: VaultRec): Promise<void> {
  if (v.locked || v.encryption === "none" || w.owed) return;
  const flushed = v.id === w.openVaultId ? await flushWindow(w, "auto", true) : null;
  w.owed = true;
  pauseWork(w, v);
  emitSession(w);
  flushed?.end();
  const again = () => { if (!w.owed) return; emitSession(w); w.clock.setTimeout(again, 1000); };
  w.clock.setTimeout(again, 1000);
}
/** The file is written: the owed lock happens. `silent`: the window does not hear of it (a lost event). */
export function payLock(w: World, v: VaultRec, silent = false): void {
  if (!w.owed) return;
  w.owed = false;
  if (!silent) return lockVault(w, v);
  v.locked = true;
  if (v.id === w.openVaultId) w.generation += 1;
}
/** Quit from the tray or from the window. True when the app has quit. */
export async function quit(w: World, unsaved: WhenUnsaved | undefined): Promise<boolean> {
  const { answer, end } = await flushWindow(w, "quit", unsaved === "close");
  if (flushHeld(answer, unsaved === "close")) { end(); return false; }
  w.quitted = true;
  return true;
}

export function lockVault(w: World, v: VaultRec): void {
  if (v.locked) return;
  pauseWork(w, v);
  // Protected folders lock with their vault, and stay locked when it is unlocked again.
  if (v.data) for (const p of v.data.protected) hideFolder(w, v, v.data, p);
  v.locked = true;
  v.pendingWaiting += v.waitingSeed;
  v.waitingSeed = 0;
  dropOnce(v);
  if (v.id === w.openVaultId) {
    w.generation += 1;
    emitSession(w);
  }
  emitVaults(w);
}

export function unlockVault(w: World, v: VaultRec): void {
  if (!v.locked) return;
  v.locked = false;
  const d = dataOf(w, v);
  const arrived = v.pendingWaiting;
  v.pendingWaiting = 0;
  const clipIds: string[] = [];
  if (arrived > 0) {
    const round = Math.floor(d.waiting.length / 3) + 1;
    const fresh = v.id === PERSONAL_ID ? personalWaiting(nowS(w), round).slice(0, arrived) : [];
    for (const item of fresh) {
      if (item.state === "filed") {
        const clip = makeClip({
          vault: v.id, title: item.title ?? "Saved while locked", folder: "Inbox", markdown: item.markdown,
          savedAt: item.arrivedAt, site: "longreads.example", read: false, picture: false,
        });
        d.clips.push(clip);
        item.clipId = clip.id;
        clipIds.push(clip.id);
      }
      d.waiting.push(item);
    }
  }
  if (v.id === w.openVaultId) {
    w.generation += 1;
    emitSession(w);
  }
  emitVaults(w);
  if (v.id === w.openVaultId) {
    if (arrived > 0) {
      w.bus.emit("waiting-clips", {
        vaultId: v.id, waiting: d.waiting.filter((x) => x.state !== "filed").length,
        unknownOrigin: d.waiting.filter((x) => x.state === "unknown_origin").length,
      });
      if (clipIds.length) changed(w, ["clips", "folders", "home"], { clipIds });
    }
    emitFeedCounts(w);
  }
}

/** Switches the window to another vault. */
export async function openVault(w: World, target: VaultRec, whenBusy: SwitchWhenBusy | undefined, unsaved?: WhenUnsaved): Promise<void> {
  if (target.id === w.openVaultId) return;
  const old = findVault(w, w.openVaultId);
  await waitForWork(w, old, whenBusy);
  settleBusy(w, old, whenBusy);
  // The vault that is left is still open: the window writes its drafts into it first.
  const end = old && !old.locked && !old.missing ? await lastFlush(w, "switch", unsaved) : () => {};
  if (old) for (const rec of activeJobs(w, old.id, ["feeds_check"])) cancelJob(w, rec);
  w.switchingTo = target.id;
  emitSession(w);
  await sleep(w, w.switchMs);
  dropOnce(old);
  w.switchingTo = null;
  w.openVaultId = target.id;
  w.generation += 1;
  target.lastOpenedAt = nowS(w);
  if (target.deviceUnlock && target.locked && !target.missing) {
    unlockVault(w, target);
    end();
    return;
  }
  emitSession(w);
  emitVaults(w);
  end();
  if (!target.locked && !target.missing) emitFeedCounts(w);
}

// --- Migrations ---------------------------------------------------------------

export interface MigrationSpec {
  kind: "encrypt" | "decrypt" | "rekey" | "export_plain";
  total?: number;
  done?: number;
  paused?: boolean;
  next?: string;
  /** For export_plain. */
  folder?: string;
  /** Paths tried again; they all work this time. */
  retry?: string[];
}

export function runningMigration(w: World, v: VaultRec): JobRec | undefined {
  return activeJobs(w, v.id, MIGRATIONS)[0];
}

export function startMigration(w: World, v: VaultRec, spec: MigrationSpec): JobRec {
  const d = dataOf(w, v);
  const paths = spec.retry ?? d.clips.map(relPath);
  const total = spec.total ?? paths.length;
  const previous = spec.retry && [...w.jobs.values()].reverse().find(r => r.job.vaultId === v.id && r.job.kind === spec.kind);
  return startJob(w, {
    extra: previous ? { id: previous.job.id } : {},
    kind: spec.kind, vaultId: v.id, total, canPause: true, paused: spec.paused, done: spec.done, stepMs: 400,
    titles: spec.retry ? [] : d.clips.map((c) => c.title),
    onStep(rec) {
      if (spec.kind !== "encrypt" || spec.retry) return;
      v.encryption = "partial";
      v.encryptedPercent = Math.min(99, Math.round((rec.job.done / rec.job.total) * 100));
      emitVaults(w);
    },
    onDone() {
      const files: MigrationFile[] = paths.map((path) => ({ path, outcome: "converted", reason: null }));
      if (!spec.retry && spec.kind === "encrypt" && files.length >= 3) {
        files[1] = { path: (files[1] as MigrationFile).path, outcome: "skipped", reason: "in_use" };
        files[2] = { path: (files[2] as MigrationFile).path, outcome: "failed", reason: "unreadable" };
      }
      const count = (o: MigrationFile["outcome"]): number => files.filter((f) => f.outcome === o).length;
      const result: MigrationResult = {
        kind: spec.kind, converted: count("converted"), skipped: count("skipped"), attention: count("skipped"), failed: count("failed"),
        leftovers: spec.kind === "encrypt" ? ["recycle_bin", "backups", "search_index"] : [],
        folder: spec.kind === "export_plain" ? spec.folder ?? null : null, recoveryKey: null, finishedAt: nowS(w),
      };
      if (spec.kind === "encrypt") {
        v.encryption = result.failed ? "partial" : "full";
        v.encryptedPercent = result.failed ? Math.floor(100 * result.converted / total) : null;
      } else if (spec.kind === "decrypt") {
        v.encryption = "none";
        v.encryptedPercent = null;
        v.passphrase = null;
        v.recoveryKey = null;
        v.pendingRecoveryKey = null;
        v.hello = false;
        v.deviceUnlock = false;
      } else if (spec.kind === "rekey") {
        if (spec.next) v.passphrase = spec.next;
        v.hello = false;
        v.deviceUnlock = false;
        v.pendingRecoveryKey = newRecoveryKey(w, v);
        result.recoveryKey = v.pendingRecoveryKey;
      }
      if (spec.retry && v.lastResult) {
        // The retried files join the earlier result.
        for (const f of v.migrationFiles) if (spec.retry.includes(f.path)) { f.outcome = "converted"; f.reason = null; }
        const all = v.migrationFiles;
        v.lastResult = { ...v.lastResult, converted: all.filter((f) => f.outcome === "converted").length, failed: all.filter((f) => f.outcome === "failed").length, skipped: all.filter((f) => f.outcome === "skipped").length, attention: all.filter((f) => f.outcome === "skipped").length, finishedAt: nowS(w) };
      } else {
        v.migrationFiles = files;
        v.lastResult = result;
      }
      emitVaults(w);
      if (v.id === w.openVaultId) emitSession(w);
    },
  });
}
