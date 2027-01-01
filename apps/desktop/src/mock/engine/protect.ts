// Protected folders: a folder with a key of its own. While one is locked, its clips and the folders below
// it are taken out of the vault's lists (`ProtectedRec.hidden`), so every list, count, search, tag, link and
// `clip_get` of the mock leaves them out without knowing why. Unlocking puts them back.
import type { ProtectedFolderState } from "../../api/contract/clips";
import type { JobKind } from "../../api/contract/common";
import { makeClip } from "../data/make.ts";
import { activeJobs, isActive, pauseJob, resumeJob } from "./jobs.ts";
import type { JobRec, ProtectedRec, VaultData, VaultRec, World } from "./types";
import { fail } from "./util.ts";

export const FOLDER_JOBS: JobKind[] = ["folder_protect", "folder_unprotect"];

/** `path` is `root` or lies below it. */
export const within = (path: string, root: string): boolean => path === root || path.startsWith(`${root}/`);

/** The protected folder this path is, or lies in. */
export function protectedAt(d: VaultData, path: string): ProtectedRec | undefined {
  return d.protected.find((p) => !p.gone && within(path, p.path));
}

/** The protected folders at this path and below it. */
export function protectedBelow(d: VaultData, path: string): ProtectedRec[] {
  return d.protected.filter((p) => !p.gone && (path === "" || within(p.path, path)));
}

/** A clip that is listed and lies in a protected folder: `sealed` in cards and documents. */
export function isSealed(d: VaultData, folder: string): boolean {
  return protectedAt(d, folder) !== undefined;
}

export function jobOf(w: World, p: ProtectedRec): JobRec | undefined {
  return p.jobId === null ? undefined : w.jobs.get(p.jobId);
}

export function stateOf(w: World, p: ProtectedRec): ProtectedFolderState {
  if (p.locked) return p.damaged || w.sw.current.damaged ? "damaged" : "locked";
  const rec = jobOf(w, p);
  return rec && isActive(rec) ? "converting" : "open";
}

/** A job of a protected folder of this vault has not ended. */
export function folderJobRunning(w: World, v: VaultRec): boolean {
  return activeJobs(w, v.id, FOLDER_JOBS).length > 0;
}

/** Refuses a write into a protected folder that is locked (or damaged, which behaves as locked). */
export function needUnlocked(d: VaultData, folder: string): void {
  if (protectedAt(d, folder)?.locked) fail("folder_locked", "This folder is locked. Unlock it first.");
}

/** Drops the folder's key: what is in it goes out of sight, its job pauses, and undo steps are forgotten. */
export function hideFolder(w: World, v: VaultRec, d: VaultData, p: ProtectedRec): void {
  if (p.locked || p.gone) return;
  const inside = (f: string): boolean => within(f, p.path);
  p.hidden = { at: p.path, folders: d.folders.filter((f) => f !== p.path && inside(f)), clips: d.clips.filter((c) => inside(c.folder)) };
  d.folders = d.folders.filter((f) => f === p.path || !inside(f));
  d.clips = d.clips.filter((c) => !inside(c.folder));
  p.locked = true;
  const rec = jobOf(w, p);
  if (rec && isActive(rec) && rec.job.phase !== "paused") pauseJob(w, rec);
  // An undo step could put a clip of the folder back on a list.
  for (const [token, undo] of w.undo) if (undo.vaultId === v.id) w.undo.delete(token);
}

/** The key is in memory again: what was hidden comes back (under the folder's present path), a waiting clip is filed, a paused job goes on. */
export function showFolder(w: World, v: VaultRec, d: VaultData, p: ProtectedRec): string[] {
  if (!p.locked) return [];
  const h = p.hidden;
  p.hidden = null;
  p.locked = false;
  p.arrived = 0;
  const filed: string[] = [];
  if (h) {
    const swap = (f: string): string => (f === h.at ? p.path : `${p.path}${f.slice(h.at.length)}`);
    for (const f of h.folders) if (!d.folders.includes(swap(f))) d.folders.push(swap(f));
    for (const c of h.clips) {
      c.folder = swap(c.folder);
      d.clips.push(c);
    }
  }
  if (p.waiting) {
    p.waiting = false;
    const clip = makeClip({
      vault: `${v.id}/${p.folderId}/${w.seq += 1}`, title: "Saved while this folder was locked", folder: p.path,
      markdown: "This page was saved from the browser while the folder was locked.\n\nIt was filed when the folder was unlocked.\n",
      savedAt: Math.floor(w.clock.now() / 1000), site: "longreads.example", read: false, picture: false,
    });
    d.clips.push(clip);
    filed.push(clip.id);
  }
  const rec = jobOf(w, p);
  if (rec && rec.job.phase === "paused") resumeJob(w, rec);
  return filed;
}
