// Protected folders in the mock backend (plan/protected-folders.md, section 6): what a locked folder hides,
// protecting a folder as a job, lock and unlock, removing the protection, and what the other commands refuse.
import assert from "node:assert/strict";
import test from "node:test";
import { call, listen } from "../src/api/client.ts";
import { installMock, manualClock } from "../src/mock/index.ts";

const PRIVATE = "Private";
const PASSWORD = "seven quiet lamps guard this drawer";
const RECOVERY = "P4TX-9LQA-6MRD-HK2V-W8NC-Y3EJ";
const GOOD = "eleven green kettles sing before dawn";
const HIDDEN = "Notes from the bank meeting";
const pass = (passphrase) => ({ kind: "passphrase", passphrase });

async function start(switches = {}) {
  const clock = manualClock();
  globalThis.window = {};
  const mock = installMock(globalThis.window, { clock, switches, switchMs: 0 });
  const vaultId = (await call("vaults_list", {}))[0].id;
  const events = [];
  for (const name of ["session-changed", "vault-data-changed", "job-changed"]) await listen(name, (payload) => events.push([name, payload]));
  return { mock, clock, vaultId, events };
}

async function rejection(promise) {
  try {
    await promise;
  } catch (error) {
    return error;
  }
  assert.fail("the call should have been rejected");
}

const folder = (tree, path) => tree.folders.find((f) => f.path === path);
const unlock = (vaultId, how = pass(PASSWORD)) => call("folder_unlock", { vaultId, path: PRIVATE, with: how });

/** Protects a folder and lets the job run to its end. */
async function protect(vaultId, clock, path, password = GOOD) {
  const { recoveryKey } = await call("folder_protect_setup", { vaultId, path, password });
  const job = await call("folder_protect_start", { vaultId, path, recoveryKey });
  await clock.advance(60_000);
  return { recoveryKey, job };
}

test("a locked folder shows its name only: no counts, no folders below, no clip anywhere", async () => {
  const { vaultId } = await start();
  const tree = await call("folders_tree", { vaultId });
  const locked = folder(tree, PRIVATE);
  assert.equal(locked.protection, "locked");
  assert.equal(typeof locked.folderId, "string");
  assert.deepEqual([locked.direct, locked.clips, locked.unread], [0, 0, 0]);
  assert.ok(!tree.folders.some((f) => f.path.startsWith("Private/")), "no folder below it is listed");
  assert.equal(tree.clips, 465, "the vault's total leaves it out");
  assert.equal(folder(tree, "Engineering").protection, undefined);

  const page = await call("clips_page", { vaultId, query: { folder: PRIVATE }, limit: 50 });
  assert.equal(page.total, 0);
  assert.equal((await call("clips_page", { vaultId, query: {}, limit: 1 })).total, 465);
  assert.equal((await call("clips_page", { vaultId, query: { search: "bank meeting" } })).total, 0);
  assert.equal((await call("clips_page", { vaultId, query: { tag: "private" } })).total, 0);
  assert.ok(!(await call("clips_groups", { vaultId, query: {}, by: "folder" })).some((g) => g.key.startsWith(PRIVATE)));
  assert.ok(!(await call("tags_list", { vaultId })).some((t) => t.tag === "private"));
  assert.equal((await call("search_page", { vaultId, text: "bank meeting" })).total, 0);
  assert.equal((await call("search_page", { vaultId, text: "tag:private" })).total, 0);
  assert.ok(!(await call("switcher_find", { vaultId, text: "bank meeting" })).some((item) => item.kind === "clip"));
  assert.ok(!(await call("switcher_find", { vaultId, text: "Taxes" })).some((item) => item.kind === "folder"));
  assert.deepEqual(await call("clip_titles", { vaultId, text: "bank meeting" }), []);
  assert.equal(await call("clip_by_title", { vaultId, title: HIDDEN }), null);
  assert.ok(!JSON.stringify(await call("home_overview", { vaultId })).includes(HIDDEN));
  assert.ok(!JSON.stringify(await call("categories_list", { vaultId })).includes(HIDDEN));

  // The clip is there after an unlock, so its id is real; while locked it answers as a clip that is gone.
  const shown = async () => (await call("agents_get", {})).folders.items.find(f => f.path === PRIVATE).protection;
  assert.equal(await shown(), "locked");
  const opened = await unlock(vaultId);
  assert.equal(await shown(), "open");
  const id = (await call("clip_by_title", { vaultId, title: HIDDEN })).id;
  assert.equal(folder(opened, PRIVATE).protection, "open");
  await call("folder_lock", { vaultId, path: PRIVATE });
  assert.equal(await shown(), "locked");
  assert.equal((await rejection(call("clip_get", { vaultId, id }))).code, "not_found");
  assert.equal((await rejection(call("clip_links", { vaultId, id }))).code, "not_found");
  assert.deepEqual((await call("clips_move_to", { vaultId, ids: [id], folder: "Inbox" })).failed, [{ id, code: "not_found" }], "a clip of a locked folder cannot be moved out");
  assert.equal((await call("folders_tree", { vaultId })).clips, 465);
});

test("a previously open clip cannot be edited, exported or stripped of its draft after lock", async () => {
  const { vaultId } = await start();
  await unlock(vaultId);
  const { id } = await call("clip_by_title", { vaultId, title: HIDDEN });
  const clip = await call("clip_get", { vaultId, id });
  const source = { kind: "clips", ids: [id] };
  const pdf = await call("pdf_plan", { vaultId, source });
  assert.equal(pdf.plainWarning, true);
  const order = { title: pdf.title, clipIds: [id], look: pdf.look, folder: pdf.saveFolder, fileName: pdf.fileName, existing: "ask" };
  await call("draft_keep", { vaultId, id, draft: "original", markdown: "unsaved" });
  await call("folder_lock", { vaultId, path: PRIVATE });
  for (const [cmd, args] of [
    ["clip_save", { expectedRevision: clip.revision, markdown: "changed" }],
    ["draft_keep", { markdown: "changed" }],
    ["clip_pictures_get", { expectedRevision: clip.revision }],
    ["clip_picture_add", { name: "sample.png", data: "iVBORw==" }],
    ["clip_suggestion_dismiss", {}],
    ["pdf_plan", { source }],
    ["pdf_pages", { ...order, clipId: id }],
    ["pdf_make", order],
  ]) {
    assert.equal((await rejection(call(cmd, { vaultId, id, ...args }))).code, "not_found", cmd);
  }
  await call("draft_drop", { vaultId, id, draft: "original" });
  const plan = await call("pdf_plan", { vaultId, source: { kind: "folder", path: "" } });
  assert.ok(!plan.clips.some(c => c.id === id || c.folder?.startsWith(PRIVATE)));
  await unlock(vaultId);
  assert.equal((await call("clip_get", { vaultId, id })).draft.markdown, "unsaved");
});

test("unlock with the password, the recovery key or Hello; a wrong secret is refused", async () => {
  const { vaultId, events } = await start();
  assert.equal((await rejection(unlock(vaultId, pass("not the password at all")))).code, "wrong_secret");
  assert.equal((await rejection(unlock(vaultId, { kind: "recovery", recoveryKey: "AAAA-BBBB-CCCC-DDDD-EEEE-FFFF" }))).code, "wrong_secret");
  assert.equal((await rejection(unlock(vaultId, { kind: "hello" }))).code, "unsupported", "Hello is off for this folder");
  assert.equal((await rejection(call("folder_unlock", { vaultId, path: "Inbox", with: pass(PASSWORD) }))).code, "not_found");
  assert.equal(folder(await call("folders_tree", { vaultId }), PRIVATE).protection, "locked");

  const before = (await call("session_get", {})).generation;
  assert.equal((await call("folder_protection_status", { vaultId, path: PRIVATE })).waiting, true);
  events.length = 0;
  const tree = await unlock(vaultId);
  const open = folder(tree, PRIVATE);
  // Seven clips were sealed in it, and one that was saved while it was locked is filed now.
  assert.deepEqual([open.protection, open.direct, open.clips], ["open", 5, 8]);
  assert.equal(folder(tree, "Private/Taxes").clips, 3);
  assert.equal(folder(tree, "Private/Taxes").protection, undefined, "only the folder itself carries the state");
  assert.equal(tree.clips, 473);
  assert.equal((await call("session_get", {})).generation, before, "an unlock does not start a new generation");
  const told = events.filter(([name]) => name === "vault-data-changed");
  assert.equal(told.length, 1);
  assert.deepEqual(told[0][1].kinds, ["folders", "clips", "tags", "categories", "home"]);
  assert.equal(told[0][1].folder, PRIVATE);
  assert.ok(!events.some(([name]) => name === "session-changed"));

  const page = await call("clips_page", { vaultId, query: { folder: PRIVATE }, limit: 50 });
  assert.equal(page.total, 8);
  assert.ok(page.items.every((c) => c.sealed === true));
  assert.equal((await call("clip_get", { vaultId, id: page.items[0].id })).sealed, true);
  const outside = (await call("clips_page", { vaultId, query: { folder: "Inbox" }, limit: 1 })).items[0];
  assert.equal(outside.sealed, undefined);
  assert.equal((await call("clip_get", { vaultId, id: outside.id })).sealed, undefined);
  assert.equal((await call("search_page", { vaultId, text: "tag:private" })).total, 7);
  const status = await call("folder_protection_status", { vaultId, path: PRIVATE });
  assert.deepEqual(status, { state: "open", percent: null, job: null, lastResult: null, notProtected: 0, hello: false, waiting: false, arrived: 0, recent: [] });

  // The recovery key opens it too, typed in small letters; and Hello once it is turned on.
  await call("folder_lock", { vaultId, path: PRIVATE });
  assert.equal(folder(await unlock(vaultId, { kind: "recovery", recoveryKey: RECOVERY.toLowerCase() }), PRIVATE).protection, "open");
  assert.equal((await rejection(call("folder_hello_set", { vaultId, path: PRIVATE, enabled: true }))).code, "wrong_secret", "turning Hello on needs the secret");
  assert.equal((await rejection(call("folder_hello_set", { vaultId, path: PRIVATE, enabled: true, current: pass("wrong words") }))).code, "wrong_secret");
  assert.equal((await call("folder_hello_set", { vaultId, path: PRIVATE, enabled: true, current: pass(PASSWORD) })).hello, true);
  await call("folder_lock", { vaultId, path: PRIVATE });
  assert.equal((await call("folder_protection_status", { vaultId, path: PRIVATE })).hello, true, "readable while locked, for the unlock card");
  assert.equal(folder(await unlock(vaultId, { kind: "hello" }), PRIVATE).protection, "open");
  assert.equal((await call("folder_hello_set", { vaultId, path: PRIVATE, enabled: false })).hello, false);
});

test("locking a folder raises the generation and tells the window with session-changed", async () => {
  const { vaultId, events } = await start();
  await unlock(vaultId);
  const before = await call("session_get", {});
  events.length = 0;
  const session = await call("folder_lock", { vaultId, path: PRIVATE });
  assert.equal(session.state, "open", "the vault stays open");
  assert.equal(session.generation, before.generation + 1);
  const told = events.filter(([name]) => name === "session-changed").map(([, payload]) => payload);
  assert.deepEqual(told, [session]);
  // A request that was on its way with the old number is refused, as after any other session change.
  const late = await rejection(call("folders_tree", { vaultId, generation: before.generation }));
  assert.equal(late.code, "vault_changed");
  const tree = await call("folders_tree", { vaultId, generation: session.generation });
  assert.deepEqual([folder(tree, PRIVATE).protection, folder(tree, PRIVATE).clips, tree.clips], ["locked", 0, 465]);
  // Locking what is locked changes nothing.
  assert.equal((await call("folder_lock", { vaultId, path: PRIVATE })).generation, session.generation);
  assert.equal((await rejection(call("folder_lock", { vaultId, path: "Inbox" }))).code, "not_found");
});

test("a protected folder locks with its vault and stays locked when the vault opens again", async () => {
  const { vaultId } = await start();
  await unlock(vaultId);
  await call("vault_lock", { vaultId });
  await call("vault_unlock", { vaultId, with: pass("correct horse battery staple notes") });
  const tree = await call("folders_tree", { vaultId });
  assert.equal(folder(tree, PRIVATE).protection, "locked");
  assert.ok(!tree.folders.some((f) => f.path === "Private/Taxes"));
});

test("protect: check, password, recovery key typed back, a job with progress, then open", async () => {
  const { vaultId, clock, events } = await start();
  const path = "Design";
  const check = await call("folder_protect_check", { vaultId, path });
  assert.deepEqual(check.blockers, []);
  assert.equal(check.helloAvailable, true);
  assert.equal(check.clips, (await call("clips_page", { vaultId, query: { folder: path }, limit: 1 })).total);
  assert.ok(check.pictures > 0 && check.pictures <= check.clips);

  // The password follows the one rule that passphrase_check answers from.
  for (const weak of ["short", "four words are few", "same same same same same same same"]) {
    assert.equal((await call("passphrase_check", { passphrase: weak })).ok, false, weak);
    assert.equal((await rejection(call("folder_protect_setup", { vaultId, path, password: weak }))).code, "weak_passphrase", weak);
  }
  assert.equal((await call("passphrase_check", { passphrase: GOOD })).ok, true);
  const { recoveryKey } = await call("folder_protect_setup", { vaultId, path, password: GOOD, hello: true });
  assert.match(recoveryKey, /^([A-Z2-9]{4}-){5}[A-Z2-9]{4}$/);
  assert.equal(folder(await call("folders_tree", { vaultId }), path).protection, undefined, "nothing shows before the key was typed back");
  assert.equal((await rejection(call("folder_protection_status", { vaultId, path }))).code, "not_found");

  assert.equal((await rejection(call("folder_protect_start", { vaultId, path, recoveryKey: "AAAA-BBBB-CCCC-DDDD-EEEE-FFFF" }))).code, "wrong_secret");
  // A setup that was cancelled is forgotten.
  assert.equal(await call("folder_protect_cancel", { vaultId, path }), null);
  assert.equal((await rejection(call("folder_protect_start", { vaultId, path, recoveryKey }))).code, "not_found");

  const again = (await call("folder_protect_setup", { vaultId, path, password: GOOD, hello: true })).recoveryKey;
  events.length = 0;
  const job = await call("folder_protect_start", { vaultId, path, recoveryKey: again });
  assert.deepEqual([job.kind, job.total, job.canPause, job.current, job.vaultId], ["folder_protect", check.clips, true, null, vaultId]);
  assert.equal(folder(await call("folders_tree", { vaultId }), path).protection, "converting");
  assert.equal((await rejection(call("folder_protect_setup", { vaultId, path, password: GOOD }))).code, "already_exists");

  await clock.advance(1200);
  const moving = await call("folder_protection_status", { vaultId, path });
  assert.equal(moving.state, "converting");
  assert.equal(moving.job.phase, "running");
  assert.ok(moving.job.done > 0 && moving.job.done < moving.job.total);
  assert.equal(moving.percent, Math.round((moving.job.done / moving.job.total) * 100));
  assert.equal(moving.notProtected, moving.job.total - moving.job.done, "files not reached yet are still readable");
  assert.equal(moving.hello, true);

  // Pause, resume and cancel go through the commands of every job.
  const paused = await call("job_pause", { jobId: job.id });
  assert.equal(paused.phase, "paused");
  await clock.advance(60_000);
  assert.equal((await call("folder_protection_status", { vaultId, path })).job.done, paused.done, "a paused job stands still");
  assert.ok((await call("jobs_list", { vaultId })).some((j) => j.id === job.id && j.kind === "folder_protect"));
  // No vault job starts while a folder job is unfinished.
  assert.equal((await rejection(call("export_plain_start", { vaultId, folder: "D:\\Out" }))).code, "vault_busy");
  assert.deepEqual((await call("folder_protect_check", { vaultId, path: "Research" })).blockers, [{ path, reason: "job_running" }]);
  assert.equal((await call("job_resume", { jobId: job.id })).phase, "running");
  await clock.advance(60_000);

  const done = await call("folder_protection_status", { vaultId, path });
  assert.equal(done.state, "open");
  assert.equal(done.job, null);
  assert.equal(done.percent, null);
  assert.equal(done.lastResult.kind, "encrypt");
  assert.equal(done.lastResult.converted + done.lastResult.skipped + done.lastResult.failed, check.clips);
  assert.equal(done.notProtected, done.lastResult.skipped + done.lastResult.failed);
  const progress = events.filter(([name, payload]) => name === "job-changed" && payload.job.id === job.id).map(([, payload]) => payload.job);
  assert.ok(progress.length > 4);
  assert.ok(progress.every((j) => j.current === null), "a folder job names no file");
  assert.equal(progress.at(-1).phase, "done");
  assert.ok(events.some(([name, payload]) => name === "vault-data-changed" && payload.folder === path && payload.kinds.includes("folders")));

  const tree = await call("folders_tree", { vaultId });
  assert.equal(folder(tree, path).protection, "open");
  assert.equal(folder(tree, path).clips, check.clips);
  assert.ok((await call("clips_page", { vaultId, query: { folder: path }, limit: 200 })).items.every((c) => c.sealed === true));

  // The result list, by outcome, in the shape of migration_files.
  const converted = await call("folder_job_files", { vaultId, path, group: "converted", limit: 5 });
  assert.equal(converted.total, done.lastResult.converted);
  assert.equal(converted.items.length, 5);
  assert.deepEqual(Object.keys(converted.items[0]).sort(), ["outcome", "path", "reason"]);
  const next = await call("folder_job_files", { vaultId, path, group: "converted", limit: 5, cursor: converted.nextCursor });
  assert.notEqual(next.items[0].path, converted.items[0].path);
  assert.deepEqual((await call("folder_job_files", { vaultId, path, group: "failed" })).items.map((f) => f.reason), ["unreadable"]);
  assert.equal((await rejection(call("folder_job_files", { vaultId, path: "Inbox", group: "failed" }))).code, "not_found");
});

test("a lock pauses the folder's job, and the unlock lets it go on", async () => {
  const { vaultId, clock } = await start();
  const path = "Research";
  const { recoveryKey } = await call("folder_protect_setup", { vaultId, path, password: GOOD });
  const job = await call("folder_protect_start", { vaultId, path, recoveryKey });
  await clock.advance(1200);
  await call("folder_lock", { vaultId, path });
  const locked = await call("folder_protection_status", { vaultId, path });
  assert.deepEqual([locked.state, locked.job.phase, locked.job.current], ["locked", "paused", null]);
  assert.ok(locked.notProtected > 0, "the status says how many files are still readable");
  await clock.advance(60_000);
  assert.equal((await call("folder_protection_status", { vaultId, path })).job.done, locked.job.done);
  assert.equal((await rejection(call("job_resume", { jobId: job.id }))).code, "folder_locked");
  assert.equal((await rejection(call("folder_job_files", { vaultId, path, group: "converted" }))).code, "folder_locked");
  assert.equal((await call("folders_tree", { vaultId })).folders.filter((f) => f.path.startsWith("Research")).length, 1);

  const tree = await call("folder_unlock", { vaultId, path, with: pass(GOOD) });
  assert.equal(folder(tree, path).protection, "converting");
  assert.equal((await call("folder_protection_status", { vaultId, path })).job.phase, "running");
  await clock.advance(120_000);
  assert.equal((await call("folder_protection_status", { vaultId, path })).state, "open");

  // A stopped job leaves the folder protected, with the files it did not reach still readable.
  const other = "Engineering";
  const second = await call("folder_protect_start", { vaultId, path: other, recoveryKey: (await call("folder_protect_setup", { vaultId, path: other, password: GOOD })).recoveryKey });
  await clock.advance(1200);
  assert.equal((await call("job_cancel", { jobId: second.id })).phase, "cancelled");
  const stopped = await call("folder_protection_status", { vaultId, path: other });
  assert.deepEqual([stopped.state, stopped.job], ["open", null]);
  assert.ok(stopped.percent > 0 && stopped.percent < 100 && stopped.notProtected > 0);
});

test("password, recovery key: changed only with the current secret, the folder open", async () => {
  const { vaultId } = await start();
  const change = (current, next) => call("folder_password_change", { vaultId, path: PRIVATE, current, next });
  assert.equal((await rejection(change(pass(PASSWORD), GOOD))).code, "folder_locked");
  assert.equal((await rejection(call("folder_recovery_new", { vaultId, path: PRIVATE, current: pass(PASSWORD) }))).code, "folder_locked");
  await unlock(vaultId);
  assert.equal((await rejection(change(pass("wrong words here"), GOOD))).code, "wrong_secret");
  assert.equal((await rejection(change(undefined, GOOD))).code, "wrong_secret");
  assert.equal((await rejection(change(pass(PASSWORD), "too short"))).code, "weak_passphrase");
  assert.equal((await rejection(change(pass(PASSWORD), PASSWORD))).code, "weak_passphrase");
  assert.equal(await change(pass(PASSWORD), GOOD), null);

  assert.equal((await rejection(call("folder_recovery_new", { vaultId, path: PRIVATE, current: pass(PASSWORD) }))).code, "wrong_secret", "the old password is gone");
  assert.equal((await rejection(call("folder_recovery_confirm", { vaultId, path: PRIVATE, recoveryKey: RECOVERY }))).code, "not_found");
  const first = (await call("folder_recovery_new", { vaultId, path: PRIVATE, current: pass(GOOD) })).recoveryKey;
  assert.notEqual(first, RECOVERY);
  assert.equal(await call("folder_recovery_cancel", { vaultId, path: PRIVATE }), null);
  assert.equal((await rejection(call("folder_recovery_confirm", { vaultId, path: PRIVATE, recoveryKey: first }))).code, "not_found");
  const second = (await call("folder_recovery_new", { vaultId, path: PRIVATE, current: { kind: "recovery", recoveryKey: RECOVERY } })).recoveryKey;
  assert.equal((await rejection(call("folder_recovery_confirm", { vaultId, path: PRIVATE, recoveryKey: RECOVERY }))).code, "wrong_secret");
  assert.equal(await call("folder_recovery_confirm", { vaultId, path: PRIVATE, recoveryKey: second }), null);

  await call("folder_lock", { vaultId, path: PRIVATE });
  assert.equal((await rejection(unlock(vaultId, pass(PASSWORD)))).code, "wrong_secret");
  assert.equal((await rejection(unlock(vaultId, { kind: "recovery", recoveryKey: RECOVERY }))).code, "wrong_secret");
  assert.equal(folder(await unlock(vaultId, { kind: "recovery", recoveryKey: second }), PRIVATE).protection, "open");
  await call("folder_lock", { vaultId, path: PRIVATE });
  assert.equal(folder(await unlock(vaultId, pass(GOOD)), PRIVATE).protection, "open");
});

test("unprotect: the folder open, the secret again, a job, then a normal folder", async () => {
  const { vaultId, clock, events } = await start();
  const start_ = (current) => call("folder_unprotect_start", { vaultId, path: PRIVATE, current });
  assert.equal((await rejection(start_(pass(PASSWORD)))).code, "folder_locked");
  await unlock(vaultId);
  assert.equal((await rejection(start_(pass("wrong words here")))).code, "wrong_secret");
  assert.equal((await rejection(call("folder_unprotect_start", { vaultId, path: "Inbox", current: pass(PASSWORD) }))).code, "not_found");
  events.length = 0;
  const job = await start_(pass(PASSWORD));
  assert.deepEqual([job.kind, job.total, job.current], ["folder_unprotect", 8, null]);
  assert.equal((await call("folder_protection_status", { vaultId, path: PRIVATE })).state, "converting");
  assert.equal((await rejection(start_(pass(PASSWORD)))).code, "vault_busy");
  await clock.advance(60_000);

  const tree = await call("folders_tree", { vaultId });
  assert.equal(folder(tree, PRIVATE).protection, undefined);
  assert.equal(folder(tree, PRIVATE).folderId, undefined);
  assert.equal(folder(tree, PRIVATE).clips, 8);
  const page = await call("clips_page", { vaultId, query: { folder: PRIVATE }, limit: 50 });
  assert.ok(page.items.every((c) => c.sealed === undefined), "its clips are ordinary again");
  assert.equal((await rejection(call("folder_protection_status", { vaultId, path: PRIVATE }))).code, "not_found");
  assert.equal((await rejection(call("folder_lock", { vaultId, path: PRIVATE }))).code, "not_found");
  assert.equal((await call("folder_job_files", { vaultId, path: PRIVATE, group: "converted" })).total, 8, "the result of the run can still be read");
  assert.equal(events.filter(([name, payload]) => name === "job-changed" && payload.job.id === job.id).at(-1)[1].job.phase, "done");
  assert.ok(events.some(([name, payload]) => name === "vault-data-changed" && payload.kinds.includes("clips")));
  // It can be deleted like any folder now, and protected again.
  assert.deepEqual((await call("folder_protect_check", { vaultId, path: PRIVATE })).blockers, []);
});

test("the check names what stops protecting a folder, and setup refuses the same", async () => {
  const { vaultId } = await start();
  const check = async (path) => (await call("folder_protect_check", { vaultId, path })).blockers;
  const setup = async (path) => (await rejection(call("folder_protect_setup", { vaultId, path, password: GOOD }))).code;
  assert.deepEqual(await check(""), [{ path: "", reason: "root" }, { path: PRIVATE, reason: "contains_protected" }]);
  assert.equal(await setup(""), "conflict");
  assert.deepEqual(await check(PRIVATE), [{ path: PRIVATE, reason: "nested" }]);
  assert.equal(await setup(PRIVATE), "already_exists");
  assert.equal((await rejection(call("folder_protect_check", { vaultId, path: "Private/Taxes" }))).code, "folder_locked", "nothing is said about what lies in a locked folder");
  assert.equal((await rejection(call("folder_protect_check", { vaultId, path: "No such folder" }))).code, "not_found");

  await unlock(vaultId);
  assert.deepEqual(await check("Private/Taxes"), [{ path: PRIVATE, reason: "nested" }]);
  assert.equal(await setup("Private/Taxes"), "conflict", "no protected folder inside a protected folder");
  // A folder that holds a protected one.
  await call("folder_add", { vaultId, path: "Safe" });
  await call("folder_move", { vaultId, path: PRIVATE, parent: "Safe" });
  assert.deepEqual(await check("Safe"), [{ path: "Safe/Private", reason: "contains_protected" }]);
  assert.equal(await setup("Safe"), "conflict");
});

test("folders: a protected folder moves and renames as a whole; nothing crosses its border; it is deleted only when empty", async () => {
  const { vaultId } = await start();
  const move = async (path, parent) => (await rejection(call("folder_move", { vaultId, path, parent }))).code;
  // Locked.
  assert.equal(await move("Design", PRIVATE), "conflict", "into a locked folder");
  assert.equal((await rejection(call("folder_add", { vaultId, path: "Private/New" }))).code, "folder_locked");
  assert.equal((await rejection(call("folder_delete", { vaultId, path: PRIVATE }))).code, "conflict", "its clips would lose their protection");
  const renamed = await call("folder_rename", { vaultId, path: PRIVATE, name: "Vault of mine" });
  assert.equal(folder(renamed, "Vault of mine").protection, "locked");
  assert.equal(folder(await call("folder_unlock", { vaultId, path: "Vault of mine", with: pass(PASSWORD) }), "Vault of mine/Taxes").clips, 3, "what was hidden follows the new name");
  await call("folder_rename", { vaultId, path: "Vault of mine", name: PRIVATE });

  // Open.
  assert.equal(await move("Design", PRIVATE), "conflict", "a normal folder into a protected one");
  assert.equal(await move("Design/Typography", "Private/Taxes"), "conflict");
  assert.equal(await move("Private/Taxes", ""), "conflict", "a folder out of a protected one");
  assert.equal(await move("Private/Taxes", "Design"), "conflict");
  await call("folder_add", { vaultId, path: "Private/Letters" });
  assert.ok(folder(await call("folder_move", { vaultId, path: "Private/Letters", parent: "Private/Taxes" }), "Private/Taxes/Letters"), "inside the folder a move is a move");
  const moved = await call("folder_move", { vaultId, path: PRIVATE, parent: "Research" });
  assert.equal(folder(moved, "Research/Private").protection, "open");
  assert.equal(folder(moved, "Research/Private").clips, 8);
  // A protected folder does not go into another one.
  const { recoveryKey } = await call("folder_protect_setup", { vaultId, path: "Design", password: GOOD });
  await call("folder_protect_start", { vaultId, path: "Design", recoveryKey });
  assert.equal(await move("Research/Private", "Design"), "conflict");
  assert.equal((await rejection(call("folder_delete", { vaultId, path: "Research" }))).code, "conflict", "a folder that holds a protected folder with clips");
  assert.equal((await rejection(call("folder_delete", { vaultId, path: "Research/Private" }))).code, "conflict");

  // Empty, it goes like any folder, and the protection with it.
  const items = (await call("clips_page", { vaultId, query: { folder: "Research/Private" }, limit: 50 })).items;
  const confirmedFrom = Object.fromEntries(items.map(c => [c.id, c.folder]));
  await call("clips_move_to", { vaultId, ids: items.map(c => c.id), folder: "Inbox", confirmedFrom });
  const after = await call("folder_delete", { vaultId, path: "Research/Private" });
  assert.ok(!folder(after, "Research/Private"));
  assert.equal((await rejection(call("folder_protection_status", { vaultId, path: "Research/Private" }))).code, "not_found");
});

test("clips: a locked folder takes none; an open one takes them and gives them back, sealed or not", async () => {
  const { vaultId } = await start();
  const inbox = (await call("clips_page", { vaultId, query: { folder: "Inbox" }, limit: 2 })).items.map((c) => c.id);
  const article = (await call("articles_page", { vaultId, query: { scope: { kind: "all" } }, limit: 1 })).items[0].id;
  const refusals = async (target) => [
    (await rejection(call("clips_move_to", { vaultId, ids: inbox, folder: target }))).code,
    (await rejection(call("clip_create", { vaultId, title: "A note", folder: target }))).code,
    (await rejection(call("clip_from_address", { vaultId, url: "https://fieldnotes.example/a", folder: target }))).code,
    (await rejection(call("article_clip", { vaultId, id: article, folder: target }))).code,
  ];
  assert.deepEqual(await refusals(PRIVATE), ["folder_locked", "folder_locked", "folder_locked", "folder_locked"]);
  assert.deepEqual(await refusals("Private/Taxes"), ["folder_locked", "folder_locked", "folder_locked", "folder_locked"]);
  assert.equal((await call("folders_tree", { vaultId })).clips, 465, "nothing was written");

  await unlock(vaultId);
  const into = await call("clips_move_to", { vaultId, ids: inbox, folder: "Private/Taxes" });
  assert.deepEqual(into.moved, inbox);
  assert.equal((await call("clip_get", { vaultId, id: inbox[0] })).sealed, true, "moved in: sealed");
  const note = await call("clip_create", { vaultId, title: "A note", folder: PRIVATE });
  assert.equal(note.sealed, true);
  assert.equal((await call("clip_from_address", { vaultId, url: "https://fieldnotes.example/a", folder: PRIVATE })).sealed, true);
  assert.equal((await call("article_clip", { vaultId, id: article, folder: PRIVATE })).folder, PRIVATE);
  const out = { vaultId, ids: [inbox[0]], folder: "Inbox" };
  assert.deepEqual((await call("clips_move_to", out)).moved, []);
  assert.deepEqual((await call("clips_move_to", { ...out, confirmedFrom: { [inbox[0]]: PRIVATE } })).moved, []);
  await call("clips_move_to", { ...out, confirmedFrom: { [inbox[0]]: "Private/Taxes" } });
  assert.equal((await call("clip_get", { vaultId, id: inbox[0] })).sealed, undefined, "moved out: an ordinary clip again");

  // Locked again, what went in is out of sight and what came out is not.
  await call("folder_lock", { vaultId, path: PRIVATE });
  assert.equal((await rejection(call("clip_get", { vaultId, id: inbox[1] }))).code, "not_found");
  assert.equal((await rejection(call("clip_get", { vaultId, id: note.id }))).code, "not_found");
  assert.equal((await call("clip_get", { vaultId, id: inbox[0] })).folder, "Inbox");
  assert.equal((await rejection(call("clips_remove_undo", { vaultId, token: into.undo.token }))).code, "not_found", "no undo reaches into a locked folder");
});

test("the damaged switch: a locked protected folder cannot be opened", async () => {
  const { vaultId, mock } = await start({ damaged: true });
  const tree = await call("folders_tree", { vaultId });
  assert.deepEqual([folder(tree, PRIVATE).protection, folder(tree, PRIVATE).clips], ["damaged", 0]);
  assert.ok(!tree.folders.some((f) => f.path.startsWith("Private/")));
  assert.equal((await call("folder_protection_status", { vaultId, path: PRIVATE })).state, "damaged");
  assert.equal((await rejection(unlock(vaultId))).code, "folder_damaged");
  assert.equal((await rejection(call("folder_password_change", { vaultId, path: PRIVATE, current: pass(PASSWORD), next: GOOD }))).code, "folder_damaged");
  assert.equal((await rejection(call("clip_create", { vaultId, title: "A note", folder: PRIVATE }))).code, "folder_locked");
  mock.set({ damaged: false });
  assert.equal(folder(await unlock(vaultId), PRIVATE).protection, "open");
});
