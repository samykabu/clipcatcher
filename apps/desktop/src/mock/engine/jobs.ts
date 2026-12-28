// Long work that moves on by timer: migrations, PDFs, feed checks, installs.
import type { Job, JobKind, VaultId } from "../../api/contract/common";
import type { JobRec, World } from "./types";
import { fail, nth } from "./util.ts";
import { findVault, newId, nowS } from "./world.ts";

export interface JobSpec {
  kind: JobKind;
  vaultId: VaultId | null;
  total: number;
  canPause: boolean;
  titles?: string[];
  /** Extra fields for a richer job (PdfJob). */
  extra?: Record<string, unknown>;
  stepMs?: number;
  /** Start from here (a migration that continues). */
  done?: number;
  paused?: boolean;
  onStep?: (rec: JobRec) => void;
  onDone?: (rec: JobRec) => void;
  /** Fails when the job cannot go on now (a folder job while its folder is locked). */
  gate?: () => void;
}

const ACTIVE = ["checking", "running", "paused"];

/** A job as the window may see it: no file title while its vault is locked. */
export function publicJob<J extends Job = Job>(w: World, rec: JobRec): J {
  const v = findVault(w, rec.job.vaultId);
  return { ...rec.job, current: v?.locked ? null : rec.job.current } as J;
}

function announce(w: World, rec: JobRec): void {
  w.bus.emit("job-changed", { job: publicJob(w, rec) });
}

function schedule(w: World, rec: JobRec): void {
  if (rec.timer !== null) w.clock.clearTimeout(rec.timer);
  rec.timer = w.clock.setTimeout(() => {
    rec.timer = null;
    step(w, rec);
  }, rec.stepMs);
}

function step(w: World, rec: JobRec): void {
  const job = rec.job;
  if (job.phase === "checking") {
    job.phase = "running";
  } else if (job.phase === "running") {
    job.done = Math.min(job.total, job.done + rec.perStep);
    job.current = job.done < job.total && rec.titles.length ? nth(rec.titles, job.done) : null;
    rec.onStep?.(rec);
  } else {
    return;
  }
  if (job.phase === "running" && job.done >= job.total) {
    job.phase = "done";
    job.current = null;
    rec.onDone?.(rec);
  } else {
    schedule(w, rec);
  }
  announce(w, rec);
}

export function startJob(w: World, spec: JobSpec): JobRec {
  const total = Math.max(1, spec.total);
  const job: Job = {
    id: newId(w, "job"),
    kind: spec.kind,
    vaultId: spec.vaultId,
    phase: spec.paused ? "paused" : "checking",
    done: spec.done ?? 0,
    total,
    current: spec.titles?.length ? nth(spec.titles, spec.done ?? 0) : null,
    canPause: spec.canPause,
    startedAt: nowS(w),
    error: null,
    ...spec.extra,
  };
  const rec: JobRec = {
    job, stepMs: spec.stepMs ?? 300, perStep: Math.max(1, Math.ceil(total / 10)), timer: null,
    titles: spec.titles ?? [], onStep: spec.onStep ?? null, onDone: spec.onDone ?? null,
    gate: spec.gate ?? null,
  };
  w.jobs.set(job.id, rec);
  if (!spec.paused) schedule(w, rec);
  announce(w, rec);
  return rec;
}

export function jobById(w: World, id: unknown): JobRec {
  const rec = typeof id === "string" ? w.jobs.get(id) : undefined;
  return rec ?? fail("not_found", "That work is not running any more.");
}

export function isActive(rec: JobRec): boolean {
  return ACTIVE.includes(rec.job.phase);
}

export function activeJobs(w: World, vaultId: VaultId | null | undefined, kinds?: JobKind[]): JobRec[] {
  return [...w.jobs.values()].filter((r) => isActive(r) && (vaultId === undefined || r.job.vaultId === vaultId) && (!kinds || kinds.includes(r.job.kind)));
}

export function pauseJob(w: World, rec: JobRec): void {
  if (!rec.job.canPause) fail("unsupported", "This work cannot be paused.");
  if (rec.job.phase !== "running" && rec.job.phase !== "checking") return;
  if (rec.timer !== null) w.clock.clearTimeout(rec.timer);
  rec.timer = null;
  rec.job.phase = "paused";
  announce(w, rec);
}

export function resumeJob(w: World, rec: JobRec): void {
  if (rec.job.phase !== "paused") return;
  if (findVault(w, rec.job.vaultId)?.locked) fail("vault_locked", "Unlock the vault to continue.");
  rec.gate?.();
  rec.job.phase = "running";
  schedule(w, rec);
  announce(w, rec);
}

export function cancelJob(w: World, rec: JobRec): void {
  if (!isActive(rec)) return;
  if (rec.timer !== null) w.clock.clearTimeout(rec.timer);
  rec.timer = null;
  rec.job.phase = "cancelled";
  rec.job.current = null;
  announce(w, rec);
}

/** Runs a job to its end at once (a switch that waits for a PDF). */
export function finishNow(w: World, rec: JobRec): void {
  if (!isActive(rec)) return;
  if (rec.timer !== null) w.clock.clearTimeout(rec.timer);
  rec.timer = null;
  rec.job.phase = "running";
  rec.job.done = rec.job.total;
  rec.job.current = null;
  rec.onStep?.(rec);
  rec.job.phase = "done";
  rec.onDone?.(rec);
  announce(w, rec);
}

/** Stops every timer. Used when the world is rebuilt. */
export function stopAll(w: World): void {
  for (const rec of w.jobs.values()) {
    if (rec.timer !== null) w.clock.clearTimeout(rec.timer);
    rec.timer = null;
  }
}
