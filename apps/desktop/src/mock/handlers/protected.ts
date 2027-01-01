// Protected folders: a folder with a key of its own (plan/protected-folders.md, section 6).
// The mock keeps the password and the recovery key as text; engine/protect.ts hides what is in a locked folder.
import type { FolderProtectCheck, FolderProtectionStatus } from "../../api/contract/clips";
import type { ChangeKind } from "../../api/contract/events";
import type { MigrationFile, Unlock } from "../../api/contract/vaults";
import type { SomeHandlers } from "../engine/ctx";
import { isActive, publicJob, startJob } from "../engine/jobs.ts";
import { pageOf } from "../engine/paging.ts";
import { folderJobRunning, hideFolder, jobOf, protectedAt, protectedBelow, showFolder, stateOf } from "../engine/protect.ts";
import { inFolder, relPath } from "../engine/query.ts";
import { HELLO_AVAILABLE, WEAK, lastFlush, newRecoveryKey, runningMigration, strongEnough } from "../engine/session.ts";
import type { JobRec, ProtectedRec, VaultData, VaultRec, World } from "../engine/types";
import { fail, uuid } from "../engine/util.ts";
import { changed, emitSession, nowS, open, sessionOf } from "../engine/world.ts";
import { treeOf } from "./folders.ts";

/** What the window reloads after an unlock, a filed clip and the end of a job. */
const LISTS: ChangeKind[] = ["folders", "clips", "tags", "categories", "home"];
const NO_MATCH = "That did not match. Try again.";
const typed = (key: unknown): string => String(key ?? "").trim().toUpperCase();

/** A folder that is there. Nothing is said about the folders below a locked one. */
function folderAt(d: VaultData, path: unknown): string {
  if (typeof path !== "string") return fail("invalid_input", "Name a folder.", { kind: "field", field: "path" });
  const outer = protectedAt(d, path);
  if (outer?.locked && outer.path !== path) fail("folder_locked", "This folder is locked. Unlock it first.");
  if (path !== "" && !d.folders.includes(path)) fail("not_found", "That folder is gone.");
  return path;
}

/** The protected folder at exactly this path. */
function prot(d: VaultData, path: unknown): ProtectedRec {
  return d.protected.find((p) => !p.gone && p.path === path) ?? fail("not_found", "That folder is not protected.");
}

/** The same, and it must be open. */
function opened(w: World, d: VaultData, path: unknown): ProtectedRec {
  const p = prot(d, path);
  if (p.locked) {
    if (stateOf(w, p) === "damaged") fail("folder_damaged", "This folder cannot be opened: its key files are missing.");
    fail("folder_locked", "This folder is locked. Unlock it first.");
  }
  return p;
}

/** As for a vault: Hello only where it was turned on; anything else that does not fit is a wrong secret. */
function needFolderSecret(p: ProtectedRec, unlock: Unlock | undefined): void {
  if (unlock && unlock.kind === "hello" && !p.hello) fail("unsupported", "Windows Hello is not set up for this folder.");
  const fits = !!unlock && typeof unlock === "object" && (
    unlock.kind === "passphrase" ? unlock.passphrase === p.password
      : unlock.kind === "recovery" ? typed(unlock.recoveryKey) === p.recoveryKey
        : unlock.kind === "hello" && p.hello);
  if (!fits) fail("wrong_secret", NO_MATCH);
}

function blockersOf(w: World, v: VaultRec, d: VaultData, path: string): FolderProtectCheck["blockers"] {
  const out: FolderProtectCheck["blockers"] = [];
  if (path === "") out.push({ path: "", reason: "root" });
  const outer = path === "" ? undefined : protectedAt(d, path);
  if (outer) out.push({ path: outer.path, reason: "nested" });
  for (const p of protectedBelow(d, path)) if (p !== outer) out.push({ path: p.path, reason: "contains_protected" });
  if (runningMigration(w, v)) out.push({ path: "", reason: "job_running" });
  for (const p of d.protected) {
    const rec = jobOf(w, p);
    if (rec && isActive(rec)) out.push({ path: p.path, reason: "job_running" });
  }
  return out;
}

/** Refuses what `folder_protect_check` would report. */
function needFree(w: World, v: VaultRec, d: VaultData, path: string): void {
  const first = blockersOf(w, v, d, path)[0];
  if (!first) return;
  if (first.reason === "job_running") fail("vault_busy", "Other work is changing this vault's files. Wait for it to end.", { kind: "busy", blockers: ["migration"] });
  fail("conflict", first.reason === "root" ? "The whole vault cannot be a protected folder. Encrypt the vault instead."
    : first.reason === "nested" ? "This folder lies in a protected folder already." : "This folder holds a protected folder.");
}

function status(w: World, p: ProtectedRec): FolderProtectionStatus {
  const rec = jobOf(w, p);
  const unfinished = !!rec && rec.job.phase !== "done";
  // Until a protect job ends, the files it has not reached are readable; an unprotect job makes them so one by one.
  const open = !rec ? 0 : unfinished ? (rec.job.kind === "folder_protect" ? rec.job.total - rec.job.done : rec.job.done)
    : p.files.filter((f) => f.outcome !== "converted").length;
  return {
    state: stateOf(w, p), percent: rec && unfinished ? Math.round((rec.job.done / rec.job.total) * 100) : null,
    job: rec && isActive(rec) ? publicJob(w, rec) : null, lastResult: p.lastResult, notProtected: open + (p.locked ? 0 : p.held), hello: p.hello, waiting: p.waiting,
    arrived: p.arrived, recent: p.locked ? [] : p.recent.slice(0, 20),
  };
}

/** Seals the folder's files, or the reverse, with the job machinery of the vault migrations. */
function run(w: World, v: VaultRec, d: VaultData, p: ProtectedRec, kind: "folder_protect" | "folder_unprotect", include: string[]): JobRec {
  const paths = (): string[] => [...d.clips.filter((c) => inFolder(c.folder, p.path, true)).map(relPath), ...include];
  const rec = startJob(w, {
    // No titles: `current` stays null for a folder job.
    kind, vaultId: v.id, total: paths().length, canPause: true, stepMs: 400,
    gate() { if (p.locked) fail("folder_locked", "Unlock the folder to continue."); },
    onDone() {
      const files = paths().map((path): MigrationFile => ({ path, outcome: "converted", reason: null }));
      if (kind === "folder_protect" && files.length >= 3) {
        files[1] = { path: (files[1] as MigrationFile).path, outcome: "skipped", reason: "in_use" };
        files[2] = { path: (files[2] as MigrationFile).path, outcome: "failed", reason: "unreadable" };
      }
      const count = (o: MigrationFile["outcome"]): number => files.filter((f) => f.outcome === o).length;
      p.files = files;
      p.lastResult = {
        kind: kind === "folder_protect" ? "encrypt" : "decrypt", converted: count("converted"), skipped: count("skipped"),
        attention: count("skipped"), failed: count("failed"), leftovers: kind === "folder_protect" ? ["recycle_bin", "backups"] : [],
        folder: null, recoveryKey: null, finishedAt: nowS(w),
      };
      // Unprotected: a normal folder again. The record stays for the result list.
      if (kind === "folder_unprotect") p.gone = true;
      if (v.id === w.openVaultId) changed(w, LISTS, { folder: p.path });
    },
  });
  p.jobId = rec.job.id;
  return rec;
}

export const protectedFolders = {
  folder_protect_check(input, w) {
    const { v, d } = open(w);
    const path = folderAt(d, input.path);
    const inside = d.clips.filter((c) => inFolder(c.folder, path, true));
    return {
      clips: inside.filter((c) => c.origin === "app").length, pictures: inside.filter((c) => c.picture).length,
      otherNotes: inside.filter((c) => c.origin !== "app").length, sharedPictures: 0,
      blockers: blockersOf(w, v, d, path), helloAvailable: HELLO_AVAILABLE,
    };
  },
  folder_protect_setup(input, w) {
    const { v, d } = open(w);
    const path = folderAt(d, input.path);
    if (d.protected.some((p) => !p.gone && p.path === path)) fail("already_exists", "This folder is protected already.");
    needFree(w, v, d, path);
    if (!strongEnough(input.password)) fail("weak_passphrase", WEAK);
    if (input.hello === true && !HELLO_AVAILABLE) fail("unsupported", "This computer cannot do Windows Hello.");
    const recoveryKey = newRecoveryKey(w, { id: `${v.id}/folder/${path}` });
    // Nothing shows yet: the folder is protected when the key was typed back (`folder_protect_start`).
    d.protectSetups = [...d.protectSetups.filter((s) => s.path !== path), { path, password: input.password, recoveryKey, hello: input.hello === true }];
    return { recoveryKey };
  },
  folder_protect_start(input, w) {
    const { v, d } = open(w);
    const path = folderAt(d, input.path);
    const setup = d.protectSetups.find((s) => s.path === path) ?? fail("not_found", "Choose a password for this folder first.");
    if (typed(input.recoveryKey) !== setup.recoveryKey) fail("wrong_secret", NO_MATCH);
    needFree(w, v, d, path);
    d.protectSetups = d.protectSetups.filter((s) => s !== setup);
    d.protected = d.protected.filter((p) => !(p.gone && p.path === path));
    const p: ProtectedRec = {
      path, folderId: uuid(`${v.id}/folder/${path}/${w.seq += 1}`), locked: false, damaged: false, password: setup.password,
      recoveryKey: setup.recoveryKey, pendingRecoveryKey: null, hello: setup.hello, hidden: null, jobId: null, lastResult: null,
      files: [], waiting: false, arrived: 0, held: 0, recent: [], gone: false,
    };
    d.protected.push(p);
    const rec = run(w, v, d, p, "folder_protect", input.include ?? []);
    changed(w, LISTS, { folder: path });
    return publicJob(w, rec);
  },
  folder_protect_cancel(input, w) {
    const { d } = open(w);
    d.protectSetups = d.protectSetups.filter((s) => s.path !== input.path);
    return null;
  },
  folder_unlock(input, w) {
    const { v, d } = open(w);
    const p = prot(d, input.path);
    if (p.locked) {
      if (stateOf(w, p) === "damaged") fail("folder_damaged", "This folder cannot be opened: its key files are missing.");
      needFolderSecret(p, input.with);
      const filed = showFolder(w, v, d, p);
      // No new generation: only the lists that show the folder are read again.
      changed(w, LISTS, { folder: p.path, ...(filed.length ? { clipIds: filed } : {}) });
    }
    return treeOf(d, w);
  },
  async folder_lock(input, w) {
    const { v, d } = open(w);
    const p = prot(d, input.path);
    if (!p.locked) {
      // As a vault lock: the window writes first, and unwritten work keeps the folder open unless told otherwise.
      const end = await lastFlush(w, "lock", input.unsaved);
      hideFolder(w, v, d, p);
      // The session stays "open" with a higher generation: the window rebuilds, and answers on their way are dropped.
      w.generation += 1;
      emitSession(w);
      end();
    }
    return sessionOf(w);
  },
  folder_protection_status(input, w) {
    const { d } = open(w);
    return status(w, prot(d, input.path));
  },
  folder_password_change(input, w) {
    const { d } = open(w);
    const p = opened(w, d, input.path);
    needFolderSecret(p, input.current);
    if (input.next === p.password || !strongEnough(input.next)) fail("weak_passphrase", WEAK);
    p.password = input.next;
    return null;
  },
  folder_recovery_new(input, w) {
    const { v, d } = open(w);
    const p = opened(w, d, input.path);
    needFolderSecret(p, input.current);
    p.pendingRecoveryKey = newRecoveryKey(w, { id: `${v.id}/folder/${p.folderId}` });
    return { recoveryKey: p.pendingRecoveryKey };
  },
  folder_recovery_confirm(input, w) {
    const { d } = open(w);
    const p = prot(d, input.path);
    if (p.pendingRecoveryKey === null) fail("not_found", "There is no new recovery key to confirm.");
    if (typed(input.recoveryKey) !== p.pendingRecoveryKey) fail("wrong_secret", NO_MATCH);
    p.recoveryKey = p.pendingRecoveryKey;
    p.pendingRecoveryKey = null;
    return null;
  },
  folder_recovery_cancel(input, w) {
    const { d } = open(w);
    prot(d, input.path).pendingRecoveryKey = null;
    return null;
  },
  folder_hello_set(input, w) {
    const { d } = open(w);
    const p = opened(w, d, input.path);
    if (input.enabled) {
      if (!HELLO_AVAILABLE) fail("unsupported", "This computer cannot do Windows Hello.");
      if (!input.current || input.current.kind === "hello") fail("wrong_secret", NO_MATCH);
      needFolderSecret(p, input.current);
    }
    p.hello = input.enabled === true;
    return status(w, p);
  },
  folder_unprotect_start(input, w) {
    const { v, d } = open(w);
    const p = opened(w, d, input.path);
    needFolderSecret(p, input.current);
    if (runningMigration(w, v) || folderJobRunning(w, v)) fail("vault_busy", "Other work is changing this vault's files. Wait for it to end.", { kind: "busy", blockers: ["migration"] });
    const rec = run(w, v, d, p, "folder_unprotect", []);
    changed(w, ["folders"], { folder: p.path });
    return publicJob(w, rec);
  },
  folder_arrivals_retry(_i, w) {
    w.freed?.();
    return null;
  },
  folder_job_files(input, w) {
    const { v, d } = open(w);
    // Also after the protection was removed, for the result of that run.
    const p = d.protected.find((x) => !x.gone && x.path === input.path) ?? d.protected.find((x) => x.path === input.path)
      ?? fail("not_found", "That folder is not protected.");
    // No path of a locked folder leaves the app.
    if (p.locked) fail("folder_locked", "This folder is locked. Unlock it first.");
    return pageOf(p.files.filter((f) => f.outcome === input.group), input, ["folder-job", v.id, p.folderId, input.group, p.lastResult?.finishedAt]);
  },
} satisfies SomeHandlers;
