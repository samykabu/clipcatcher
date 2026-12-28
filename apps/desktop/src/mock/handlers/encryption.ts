// Encryption state, migrations and the jobs list.
import type { PlanFile } from "../../api/contract/vaults";
import type { SomeHandlers } from "../engine/ctx";
import { activeJobs, cancelJob, jobById, pauseJob, publicJob, resumeJob } from "../engine/jobs.ts";
import { pageOf } from "../engine/paging.ts";
import { relPath } from "../engine/query.ts";
import { folderJobRunning } from "../engine/protect.ts";
import { lastFlush, needSecret, newRecoveryKey, runningMigration, startMigration, strengthOf, strongEnough } from "../engine/session.ts";
import type { VaultData, VaultRec, World } from "../engine/types";
import { fail, isText } from "../engine/util.ts";
import { emitSession, emitVaults, findVault, open } from "../engine/world.ts";

const UNCERTAIN = ["clips/Inbox/old-export-1.md", "clips/Inbox/old-export-2.md", "clips/Research/imported-notes.md"];

function plan(d: VaultData): PlanFile[] {
  return [
    ...d.clips.map((c): PlanFile => ({ path: relPath(c), group: "will_encrypt", sizeBytes: c.markdown.length + 180, reason: null })),
    ...UNCERTAIN.map((path, i): PlanFile => ({ path, group: "uncertain", sizeBytes: 2_400 + i * 700, reason: "left_by_choice" })),
    ...d.notes.map((n): PlanFile => ({ path: n.path, group: "untouched", sizeBytes: n.markdown.length, reason: "not_ours" })),
  ];
}

function notBusy(w: World, v: VaultRec): void {
  // A vault job would leave half of such a folder behind.
  if (folderJobRunning(w, v)) fail("vault_busy", "Finish protecting the folder first.", { kind: "busy", blockers: ["migration"] });
  if (runningMigration(w, v)) fail("vault_busy", "Other work is changing this vault's files. Wait for it to end.", { kind: "busy", blockers: ["migration"] });
}

export const encryption = {
  encryption_status(input, w) {
    const v = findVault(w, input.vaultId) ?? fail("not_found", "That vault is not in the list.");
    const rec = runningMigration(w, v);
    return {
      state: v.encryption, encryptedPercent: v.encryption === "partial" ? v.encryptedPercent : null,
      job: rec ? publicJob(w, rec) : null, lastResult: v.lastResult, plainNotes: v.plainNotes,
    };
  },
  encryption_setup(input, w) {
    const { v } = open(w);
    if (v.passphrase !== null) fail("already_exists", "This vault already has a passphrase.");
    if (strengthOf(input.passphrase) < 3) fail("weak_passphrase", "Choose a longer passphrase. Four or more words work well.");
    v.passphrase = input.passphrase;
    v.hello = input.hello === true;
    v.encryption = "partial";
    v.encryptedPercent = 0;
    v.pendingRecoveryKey = newRecoveryKey(w, v);
    emitVaults(w);
    emitSession(w);
    return { recoveryKey: v.pendingRecoveryKey };
  },
  encrypt_check(_i, w) {
    const { v, d } = open(w);
    const pictures = d.clips.filter((c) => c.picture).length;
    const bytes = d.clips.reduce((sum, c) => sum + c.markdown.length + 180, 0) + pictures * 48_000;
    return {
      issues: /onedrive/i.test(v.path) ? ["synced_folder"] : [], willEncrypt: d.clips.length, pictures, uncertain: UNCERTAIN.length,
      untouched: d.notes.length, bytes, freeBytes: 182_000_000_000, blocked: [], blockedMore: 0, plainInClips: 0,
    };
  },
  encrypt_plan(input, w) {
    const { d } = open(w);
    return pageOf(plan(d).filter((f) => f.group === input.group), input, ["plan", input.vaultId, input.group]);
  },
  async encrypt_start(input, w) {
    const { v, d } = open(w);
    if (v.passphrase === null) fail("conflict", "Set a passphrase for this vault first.");
    if (folderJobRunning(w, v)) fail("vault_busy", "Finish protecting the folder first.", { kind: "busy", blockers: ["migration"] });
    const running = runningMigration(w, v);
    if (running) {
      if (running.job.kind !== "encrypt") fail("vault_busy", "Other work is changing this vault's files.", { kind: "busy", blockers: ["migration"] });
      resumeJob(w, running);
      return publicJob(w, running);
    }
    if (v.encryption === "full") fail("conflict", "This vault is encrypted already.");
    // The app restarts for this: the window writes first, and unwritten work stops it before anything changes.
    (await lastFlush(w, "restart", undefined))();
    return publicJob(w, startMigration(w, v, { kind: "encrypt", total: d.clips.length + (input.include?.length ?? 0) }));
  },
  decrypt_start(input, w) {
    const { v } = open(w);
    if (v.encryption === "none") fail("invalid_input", "This vault is not encrypted.");
    needSecret(v, input.current);
    notBusy(w, v);
    return publicJob(w, startMigration(w, v, { kind: "decrypt" }));
  },
  rekey_start(input, w) {
    const { v } = open(w);
    if (v.encryption === "none") fail("invalid_input", "This vault is not encrypted.");
    needSecret(v, input.current);
    notBusy(w, v);
    if (!input.next || input.next === v.passphrase || !strongEnough(input.next))
      fail("weak_passphrase", "Choose a different passphrase with at least five different words and 20 characters.");
    return publicJob(w, startMigration(w, v, { kind: "rekey", next: input.next }));
  },
  export_plain_start(input, w) {
    const { v } = open(w);
    if (!isText(input.folder)) fail("invalid_input", "Choose a folder.", { kind: "field", field: "folder" });
    if (/not-empty|exists/i.test(input.folder)) fail("already_exists", "That folder is not empty. Choose an empty one.");
    notBusy(w, v);
    return publicJob(w, startMigration(w, v, { kind: "export_plain", folder: input.folder }));
  },
  migration_files(input, w) {
    const { v } = open(w);
    return pageOf(v.migrationFiles.filter((f) => f.outcome === input.outcome), input, ["migration", v.id, input.outcome, v.lastResult?.finishedAt]);
  },
  migration_retry(input, w) {
    const { v } = open(w);
    notBusy(w, v);
    // As the hub: only files that failed are tried again, and one path that is not such a file refuses all.
    const paths: string[] = input.paths ?? [];
    if (!paths.length || !paths.every((p) => v.migrationFiles.some((f) => f.path === p && f.outcome === "failed"))) fail("conflict", "There is nothing to try again.");
    return publicJob(w, startMigration(w, v, { kind: v.lastResult?.kind ?? "encrypt", retry: paths }));
  },
  migration_dismiss(_i, w) {
    const { v } = open(w);
    v.lastResult = null;
    v.migrationFiles = [];
    return null;
  },
  jobs_list: (input, w) => activeJobs(w, input.vaultId ?? undefined).map((rec) => publicJob(w, rec)),
  job_pause(input, w) {
    const rec = jobById(w, input.jobId);
    pauseJob(w, rec);
    return publicJob(w, rec);
  },
  job_resume(input, w) {
    const rec = jobById(w, input.jobId);
    resumeJob(w, rec);
    return publicJob(w, rec);
  },
  job_cancel(input, w) {
    const rec = jobById(w, input.jobId);
    cancelJob(w, rec);
    return publicJob(w, rec);
  },
} satisfies SomeHandlers;
