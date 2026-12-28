// The mock backend behaves like the hub around vaults: switching, locking, waiting clips and long work.
import assert from "node:assert/strict";
import test from "node:test";
import { call, listen } from "../src/api/client.ts";
import { installMock, manualClock } from "../src/mock/index.ts";

const PASSPHRASE = "correct horse battery staple notes";
const RECOVERY_KEY = "K7QF-2MXD-9TRA-HV4C-PL8N-W3YE";
const LOOK = { paper: "A4", cover: true, contents: true, pictures: true, sourceAddress: true, newPage: true };

async function start(switches = {}, switchMs = 0) {
  const clock = manualClock();
  globalThis.window = {};
  const mock = installMock(globalThis.window, { clock, switches, switchMs });
  const vaults = await call("vaults_list", {});
  const [personal, company, archive] = vaults.map((v) => v.id);
  return { mock, clock, personal, company, archive };
}

test("review: only window activity postpones the idle warning and lock", async () => {
  const { clock, personal } = await start();
  const activity = () => window.__TAURI_INTERNALS__.invoke("plugin:event|emit", { event: "window-activity" });
  await call("lock_settings_set", { vaultId: personal, change: { lockAfterMinutes: 5 } });
  const warnings = [];
  await listen("lock-soon", e => warnings.push(e.seconds));
  await activity();
  clock.tick(280000);
  await activity();
  clock.tick(20000);
  assert.equal((await call("session_get", {})).state, "open");
  clock.tick(270000);
  assert.deepEqual(warnings, [10]);
  clock.tick(10000);
  assert.equal((await call("session_get", {})).state, "locked");
});

async function rejection(promise) {
  try {
    await promise;
  } catch (error) {
    return error;
  }
  assert.fail("the call should have been rejected");
}

async function startPdf(vaultId) {
  const plan = await call("pdf_plan", { vaultId, source: { kind: "folder", path: "Engineering/Rust" } });
  const made = await call("pdf_make", {
    vaultId, title: plan.title, clipIds: plan.clips.map((c) => c.id), look: LOOK, folder: plan.saveFolder,
    fileName: plan.fileName, existing: "ask",
  });
  assert.equal(made.kind, "started");
  return { plan, job: made.job };
}

test("switching to Company changes what the window sees", async () => {
  const { personal, company } = await start();
  const sessions = [];
  const lists = [];
  const counts = [];
  await listen("session-changed", (s) => sessions.push(s));
  await listen("vaults-changed", (p) => lists.push(p));
  await listen("feeds-counts", (p) => counts.push(p));
  const before = await call("session_get", {});
  const personalClips = await call("clips_page", { vaultId: personal, query: {} });
  const personalFeeds = await call("feeds_list", { vaultId: personal });

  const session = await call("vault_open", { vaultId: company });
  assert.equal(session.state, "open");
  assert.equal(session.vault.id, company);
  assert.equal(session.vault.name, "Company");
  assert.ok(session.generation > before.generation, "the generation rises");
  assert.deepEqual(sessions.map((s) => s.state), ["switching", "open"]);
  assert.equal(sessions[0].next, company);
  assert.deepEqual(sessions.at(-1), session);
  assert.equal(lists.at(-1).vaults.find((v) => v.open).id, company);
  assert.equal(counts.at(-1).vaultId, company);

  const clips = await call("clips_page", { vaultId: company, query: {} });
  assert.notEqual(clips.total, personalClips.total);
  assert.ok(clips.total > 0);
  assert.ok(!clips.items.some((c) => personalClips.items.some((p) => p.id === c.id)));
  const feeds = await call("feeds_list", { vaultId: company });
  assert.deepEqual(feeds.map((f) => f.title), ["Industry Brief", "Standards Watch"]);
  assert.ok(!personalFeeds.some((f) => f.title === "Industry Brief"));

  const old = await rejection(call("clips_page", { vaultId: personal, query: {} }));
  assert.equal(old.code, "vault_changed");
  assert.deepEqual(old.detail, { kind: "vault", openVaultId: company });
});

test("while a switch is under way the session says so and vault commands wait outside", async () => {
  const { clock, personal, company } = await start({}, 300);
  const opening = call("vault_open", { vaultId: company });
  await clock.advance(10);
  const during = await call("session_get", {});
  assert.equal(during.state, "switching");
  assert.equal(during.next, company);
  assert.equal((await rejection(call("folders_tree", { vaultId: personal }))).code, "vault_changed");
  assert.equal((await rejection(call("vault_open", { vaultId: personal }))).code, "vault_busy");
  await clock.advance(300);
  assert.equal((await opening).vault.id, company);
});

test("a PDF under way stops a switch that asks, and yields to stop or wait", async () => {
  const { clock, personal, company } = await start();
  const { job } = await startPdf(personal);
  assert.equal(job.kind, "pdf");
  const busy = await rejection(call("vault_open", { vaultId: company, whenBusy: "ask" }));
  assert.equal(busy.code, "vault_busy");
  assert.deepEqual(busy.detail, { kind: "busy", blockers: ["pdf"] });
  assert.equal((await rejection(call("vault_open", { vaultId: company }))).code, "vault_busy", "asking is the default");
  assert.equal((await call("session_get", {})).vault.id, personal);
  assert.equal((await rejection(call("vault_lock", { vaultId: personal, whenBusy: "ask" }))).code, "vault_busy");

  const jobs = [];
  await listen("job-changed", (p) => jobs.push(p.job));
  const session = await call("vault_open", { vaultId: company, whenBusy: "stop" });
  assert.equal(session.vault.id, company);
  assert.equal(jobs.at(-1).phase, "cancelled");
  assert.equal(clock.pending(), 0, "no timer is left behind");

  await call("vault_open", { vaultId: personal });
  const again = await startPdf(personal);
  await call("vault_open", { vaultId: company, whenBusy: "wait" });
  assert.equal(jobs.at(-1).id, again.job.id);
  assert.equal(jobs.at(-1).phase, "done");
});

test("lock, then unlock with the passphrase", async () => {
  const { personal } = await start();
  const sessions = [];
  await listen("session-changed", (s) => sessions.push(s));
  const before = await call("session_get", {});

  const locked = await call("vault_lock", { vaultId: personal });
  assert.equal(locked.state, "locked");
  assert.ok(locked.generation > before.generation);
  assert.equal(sessions.at(-1).state, "locked");
  assert.equal((await rejection(call("clips_page", { vaultId: personal, query: {} }))).code, "vault_locked");
  assert.equal((await call("vaults_list", {}))[0].locked, true);

  const wrong = await rejection(call("vault_unlock", { vaultId: personal, with: { kind: "passphrase", passphrase: "not the passphrase at all" } }));
  assert.deepEqual(wrong, { code: "wrong_secret", message: wrong.message });
  assert.equal(wrong.detail, undefined, "a wrong secret says nothing more");
  assert.equal((await call("session_get", {})).state, "locked");

  const open = await call("vault_unlock", { vaultId: personal, with: { kind: "passphrase", passphrase: PASSPHRASE } });
  assert.equal(open.state, "open");
  assert.ok(open.generation > locked.generation);
  assert.equal((await rejection(call("clips_page", { vaultId: personal, query: {}, generation: before.generation }))).code, "vault_changed");
  assert.equal((await call("clips_page", { vaultId: personal, query: {} })).total, 467, "two clips saved while locked were filed");
});

test("unlock with the recovery key or Windows Hello; a wrong key is refused", async () => {
  const { personal, company, archive } = await start({ locked: true });
  assert.equal((await call("session_get", {})).state, "locked");
  const wrong = await rejection(call("vault_unlock", { vaultId: personal, with: { kind: "recovery", recoveryKey: "AAAA-BBBB-CCCC-DDDD-EEEE-FFFF" } }));
  assert.equal(wrong.code, "wrong_secret");
  const other = await rejection(call("vault_unlock", { vaultId: archive, with: { kind: "recovery", recoveryKey: RECOVERY_KEY } }));
  assert.equal(other.code, "wrong_secret", "one vault's key does not open another");

  const open = await call("vault_unlock", { vaultId: personal, with: { kind: "recovery", recoveryKey: ` ${RECOVERY_KEY.toLowerCase()} ` } });
  assert.equal(open.state, "open");

  await call("vault_lock", { vaultId: personal });
  assert.equal((await call("vault_unlock", { vaultId: personal, with: { kind: "hello" } })).state, "open");
  assert.equal((await rejection(call("vault_unlock", { vaultId: archive, with: { kind: "hello" } }))).code, "unsupported");
  assert.equal((await rejection(call("vault_lock", { vaultId: company }))).code, "unsupported", "a plain vault has no lock");
});

test("the Archive opens as locked and shows its 412 clips after its own passphrase", async () => {
  const { archive } = await start();
  const session = await call("vault_open", { vaultId: archive });
  assert.equal(session.state, "locked");
  assert.equal((await rejection(call("folders_tree", { vaultId: archive }))).code, "vault_locked");
  assert.equal((await rejection(call("vault_unlock", { vaultId: archive, with: { kind: "passphrase", passphrase: PASSPHRASE } }))).code, "wrong_secret");
  await call("vault_unlock", { vaultId: archive, with: { kind: "passphrase", passphrase: "old shelves keep quiet secrets" } });
  assert.equal((await call("clips_page", { vaultId: archive, query: {} })).total, 412);
});

test("three clips wait after an unlock; one is of unknown origin", async () => {
  const { personal } = await start({ locked: true });
  assert.equal((await call("vaults_list", {}))[0].waiting, 3);
  const told = [];
  await listen("waiting-clips", (p) => told.push(p));
  await call("vault_unlock", { vaultId: personal, with: { kind: "passphrase", passphrase: PASSPHRASE } });
  assert.deepEqual(told, [{ vaultId: personal, waiting: 1, unknownOrigin: 1 }]);

  const items = await call("waiting_clips", { vaultId: personal });
  const waiting = items.filter(x => x.state !== "folder_locked");
  assert.deepEqual(items.filter(x => x.state === "folder_locked").map(x => [x.folder, x.title, x.clipId, x.sizeBytes]), [["Private", null, null, 0]]);
  assert.equal(waiting.length, 3);
  assert.deepEqual(waiting.map((x) => x.state).sort(), ["filed", "filed", "unknown_origin"]);
  for (const item of waiting.filter((x) => x.state === "filed")) {
    assert.equal(item.folder, "Inbox");
    assert.equal((await call("clip_get", { vaultId: personal, id: item.clipId })).properties.title, item.title);
  }
  assert.equal(waiting[0].markdown, undefined, "the list carries no text");

  const unknown = waiting.find((x) => x.state === "unknown_origin");
  assert.equal(unknown.clipId, null);
  const detail = await call("waiting_clip_get", { vaultId: personal, requestId: unknown.requestId });
  assert.ok(detail.markdown.length > 0);
  assert.match(detail.claimedUrl, /^https:/);

  const before = (await call("clips_page", { vaultId: personal, query: {} })).total;
  const accepted = await call("waiting_clip_accept", { vaultId: personal, requestId: unknown.requestId, folder: "Research" });
  assert.equal(accepted.state, "filed");
  assert.equal(accepted.folder, "Research");
  assert.equal((await call("clips_page", { vaultId: personal, query: {} })).total, before + 1);
  assert.deepEqual(told.at(-1), { vaultId: personal, waiting: 0, unknownOrigin: 0 });

  await call("waiting_clip_discard", { vaultId: personal, requestId: waiting[0].requestId });
  assert.equal((await call("waiting_clips", { vaultId: personal })).filter(x => x.state !== "folder_locked").length, 2);
  assert.equal((await rejection(call("waiting_clip_get", { vaultId: personal, requestId: "nothing" }))).code, "not_found");
});

test("a PDF job runs to its end as the clock moves", async () => {
  const { clock, personal } = await start();
  const seen = [];
  await listen("job-changed", (p) => seen.push(p.job));
  const { plan, job } = await startPdf(personal);
  assert.equal(job.phase, "checking");
  assert.equal(job.done, 0);
  assert.equal(job.total, plan.clips.length);
  assert.equal(job.clips, plan.clips.length);
  assert.equal(job.canPause, false);
  assert.equal((await call("pdf_job", { vaultId: personal })).id, job.id);
  assert.deepEqual((await call("jobs_list", { vaultId: personal })).map((j) => j.id), [job.id]);
  assert.equal((await rejection(call("pdf_show", { vaultId: personal, jobId: job.id, how: "open" }))).code, "not_found");

  const second = await rejection(call("pdf_make", {
    vaultId: personal, title: "Again", clipIds: plan.clips.map((c) => c.id), look: LOOK, folder: plan.saveFolder, fileName: "Again.pdf", existing: "ask",
  }));
  assert.equal(second.code, "vault_busy");

  await clock.advance(250);
  assert.equal((await call("pdf_job", { vaultId: personal })).phase, "running");
  await clock.advance(60_000);
  const done = await call("pdf_job", { vaultId: personal });
  assert.equal(done.phase, "done");
  assert.equal(done.done, done.total);
  assert.ok(done.pages > 0 && done.bytes > 0);
  assert.equal(done.current, null);
  assert.equal(clock.pending(), 0);
  assert.deepEqual(await call("jobs_list", {}), [], "finished work is not listed");

  const phases = seen.map((j) => j.phase);
  assert.equal(phases[0], "checking");
  assert.equal(phases.at(-1), "done");
  assert.ok(seen.every((j, i) => i === 0 || j.done >= seen[i - 1].done), "progress never goes back");
  assert.equal(await call("pdf_show", { vaultId: personal, jobId: job.id, how: "reveal" }), null);

  // The same name again: the hub asks before it replaces a file.
  const order = { vaultId: personal, title: plan.title, clipIds: plan.clips.map((c) => c.id), look: LOOK, folder: plan.saveFolder, fileName: plan.fileName };
  const exists = await call("pdf_make", { ...order, existing: "ask" });
  assert.equal(exists.kind, "fileExists");
  assert.notEqual(exists.freeName, exists.fileName);
  assert.ok(exists.replaceToken);
  const both = await call("pdf_make", { ...order, existing: "keepBoth" });
  assert.equal(both.job.fileName, exists.freeName);
  const stopped = await call("pdf_stop", { vaultId: personal, jobId: both.job.id });
  assert.equal(stopped.phase, "cancelled");
  assert.equal((await call("pdf_again", { vaultId: personal, jobId: both.job.id })).phase, "checking");
  await clock.advance(60_000);
  assert.equal((await call("pdf_job", { vaultId: personal })).phase, "done");

  // Replace is for the file the question was about. Without its token both files are kept.
  const kept = await call("pdf_make", { ...order, existing: "replace" });
  assert.notEqual(kept.job.fileName, exists.fileName);
  await clock.advance(60_000);
  const replaced = await call("pdf_make", { ...order, existing: "replace", replaceToken: exists.replaceToken });
  assert.equal(replaced.job.fileName, exists.fileName);
});

test("a migration can pause and go on, and ends with a result", async () => {
  const { clock, personal } = await start();
  const wrong = await rejection(call("rekey_start", { vaultId: personal, current: { kind: "passphrase", passphrase: "wrong one" } }));
  assert.equal(wrong.code, "wrong_secret");
  const current = { kind: "passphrase", passphrase: PASSPHRASE };
  const same = await rejection(call("rekey_start", { vaultId: personal, current, next: PASSPHRASE }));
  assert.equal(same.code, "weak_passphrase");
  const job = await call("rekey_start", { vaultId: personal, current, next: "violet forest meadow ocean sapphire" });
  assert.equal(job.kind, "rekey");
  assert.equal(job.canPause, true);
  await clock.advance(1200);
  const moving = (await call("jobs_list", { vaultId: personal }))[0];
  assert.equal(moving.phase, "running");
  assert.ok(moving.done > 0 && moving.done < moving.total);
  assert.equal(typeof moving.current, "string");

  const paused = await call("job_pause", { jobId: job.id });
  assert.equal(paused.phase, "paused");
  await clock.advance(60_000);
  const still = (await call("encryption_status", { vaultId: personal })).job;
  assert.equal(still.phase, "paused");
  assert.equal(still.done, paused.done, "a paused job stands still");

  // A paused migration does not stop a lock; locked, it cannot go on and shows no title.
  await call("vault_lock", { vaultId: personal });
  assert.equal((await rejection(call("job_resume", { jobId: job.id }))).code, "vault_locked");
  assert.equal((await call("jobs_list", {}))[0].current, null);
  await call("vault_unlock", { vaultId: personal, with: { kind: "passphrase", passphrase: PASSPHRASE } });

  assert.equal((await call("job_resume", { jobId: job.id })).phase, "running");
  await clock.advance(60_000);
  const status = await call("encryption_status", { vaultId: personal });
  assert.equal(status.job, null);
  assert.equal(status.lastResult.kind, "rekey");
  assert.equal(status.lastResult.converted, 465, "the files it started with");
  assert.match(status.lastResult.recoveryKey, /^[A-Z2-9]{4}(-[A-Z2-9]{4}){5}$/);
  await call("recovery_key_confirm", { vaultId: personal, recoveryKey: status.lastResult.recoveryKey });
  assert.equal((await call("encryption_status", { vaultId: personal })).lastResult.recoveryKey, null);
  assert.equal((await rejection(call("job_pause", { jobId: "no-such-job" }))).code, "not_found");
  assert.equal(clock.pending(), 0);
});

test("a lock that cannot finish yet: the session is unavailable and says why every second, nothing can be read, then it is locked", async () => {
  const { mock, clock, personal } = await start();
  const sessions = [];
  await listen("session-changed", (s) => sessions.push(s));
  const before = await call("session_get", {});
  await mock.oweLock();
  const owed = await call("session_get", {});
  assert.equal(owed.state, "unavailable");
  assert.equal(owed.problem.code, "vault_busy");
  assert.match(owed.problem.message, /A file is still being written/);
  assert.equal(owed.generation, before.generation, "nothing has changed yet");
  assert.equal((await rejection(call("clips_page", { vaultId: personal, query: {} }))).code, "vault_busy");
  const first = sessions.length;
  assert.ok(first >= 1);
  await clock.advance(3000);
  assert.equal(sessions.length, first + 3, "said again every second");
  assert.deepEqual(sessions.at(-1), owed);
  // The closing itself runs: asked now, the app says "switching".
  mock.world.closing = true;
  assert.equal((await call("session_get", {})).state, "switching");
  mock.world.closing = false;
  mock.payLock();
  assert.equal(sessions.at(-1).state, "locked");
  assert.equal(sessions.at(-1).problem, null);
  assert.ok(sessions.at(-1).generation > owed.generation);
  await clock.advance(3000);
  assert.equal(sessions.at(-1).state, "locked", "and nothing is said after it");
  assert.equal(clock.pending(), 0);
  await call("vault_unlock", { vaultId: personal, with: { kind: "passphrase", passphrase: PASSPHRASE } });
  assert.equal((await call("session_get", {})).state, "open");
});

test("device unlock requires the passphrase, respects Lock now and expires on a passphrase change", async () => {
  const { personal: vaultId, company } = await start();
  const set = (enabled, current) => call("device_unlock_set", { vaultId, enabled, current });
  const current = { kind: "passphrase", passphrase: PASSPHRASE };
  const unlock = () => call("vault_unlock", { vaultId, with: { kind: "device" } });
  const initial = await call("lock_settings_get", { vaultId });
  assert.deepEqual([initial.lockAfterMinutes, initial.lockWithWindows, initial.deviceUnlock], [null, false, false]);
  for (const secret of [undefined, { kind: "hello" }, { kind: "recovery", recoveryKey: RECOVERY_KEY }, { ...current, passphrase: "wrong" }])
    await assert.rejects(set(true, secret), { code: "wrong_secret" });
  assert.equal((await set(true, current)).deviceUnlock, true);
  assert.equal((await call("vault_lock", { vaultId })).state, "locked");
  assert.equal((await unlock()).state, "open");
  await call("vault_lock", { vaultId });
  await call("vault_open", { vaultId: company });
  assert.equal((await call("vault_open", { vaultId })).state, "open");
  assert.equal((await set(false)).deviceUnlock, false);
  await set(true, current);
  await call("passphrase_change", { vaultId, current, next: "another set of unrelated words" });
  assert.equal((await call("vault_lock", { vaultId })).vault.deviceUnlock, false);
  await assert.rejects(unlock(), { code: "unsupported" });
});
