// The owner of a canvas's unwritten changes, without a browser: it stays registered until the last write
// is through, whichever page is on the screen; it writes one after the other; it retries; a conflict keeps
// the changes and the closing vault saves them as a copy.
import assert from "node:assert/strict";
import test from "node:test";
import { recoveryCopy } from "../src/views/canvas/copy.ts";
import { saveQueue } from "../src/views/canvas/saveQueue.ts";

const settle = async () => { for (let i = 0; i < 30; i++) await Promise.resolve(); };
function setup(extra = {}) {
  const log = [], held = new Set(), timers = new Map();
  let nextTimer = 1, release = null, fail = null;
  const state = { doc: { name: "Map", x: 0 }, done: 0 };
  const queue = saveQueue({
    write: (canvas, rev) => { log.push(`write x${canvas.x} @${rev}`); return new Promise((ok, no) => { release = () => { if (fail) { const code = fail; no({ code }); } else ok({ revision: rev + 1 }); }; }); },
    copy: async (canvas) => { log.push(`copy x${canvas.x}`); return canvas.name + " (my changes)"; },
    code: (reason) => reason.code,
    hold: (entry) => { held.add(entry); return () => held.delete(entry); },
    tell: (what, canvas, shown) => log.push(`tell ${what}${shown ? " shown" : ""}`),
    closed: () => log.push("closed"),
    done: () => { state.done += 1; },
    timers: { set: (run, ms) => { const id = nextTimer++; timers.set(id, { run, ms }); return id; }, clear: (id) => timers.delete(id) },
    ...extra,
  });
  const source = { read: () => state.doc };
  return { queue, log, held, state, source, timers,
    answer: async () => { const go = release; release = null; go(); await settle(); },
    failWith: (code) => { fail = code; },
    tick: async () => { const [id, timer] = [...timers][0]; timers.delete(id); timer.run(); await settle(); },
    move: (x) => { state.doc = { ...state.doc, x }; queue.touch("doc"); } };
}

test("a change queued behind a running write stays registered after the page went, and the flush waits for it", async () => {
  const { queue, log, held, state, source, answer, move, tick } = setup();
  queue.attach(source); queue.sync();
  move(1);
  await tick(); // the save timer: the first write is on its way
  move(2);
  queue.detach(source);
  await settle();
  assert.equal(held.size, 1, "still registered: a write runs and another waits");
  let flushed = false;
  const closing = Promise.all([...held].map((entry) => entry.flush(true))).then(() => { flushed = true; });
  await settle();
  assert.equal(flushed, false);
  await answer();
  assert.deepEqual(log, ["write x1 @0", "write x2 @1"]);
  assert.equal(flushed, false, "the second write is not through yet");
  await answer();
  await closing;
  assert.equal(held.size, 0, "written: nothing is registered any more");
  assert.equal(state.done, 1);
  assert.equal(queue.revision(), 2);
});

test("a write that fails after the page went is tried again, and stays registered until it worked", async () => {
  const { queue, log, held, source, answer, failWith, move, tick } = setup();
  queue.attach(source); queue.sync();
  move(1);
  queue.detach(source);
  await settle();
  failWith("storage_failure");
  await answer();
  assert.deepEqual(log, ["write x1 @0", "tell failed"]);
  assert.equal(held.size, 1);
  assert.deepEqual(queue.unwritten(), { name: "Map", x: 1 }, "a page that comes back gets the unwritten canvas");
  failWith(null);
  await tick(); // the retry
  await answer();
  assert.deepEqual(log, ["write x1 @0", "tell failed", "write x1 @0", "tell saved"]);
  assert.equal(held.size, 0);
  assert.equal(queue.unwritten(), null);
});

test("a conflict after the page went keeps the changes; the closing vault saves them as a copy", async () => {
  const { queue, log, held, source, answer, failWith, move } = setup();
  queue.attach(source); queue.sync();
  move(5);
  queue.detach(source);
  await settle();
  failWith("conflict");
  await answer();
  assert.deepEqual(log, ["write x5 @0", "tell conflict"]);
  assert.equal(queue.state(), "conflict");
  assert.equal(held.size, 1, "undecided changes stay registered");
  assert.deepEqual(queue.unwritten(), { name: "Map", x: 5 });
  // Not the last flush: nothing is decided for the person.
  await [...held][0].flush(false);
  assert.deepEqual(log, ["write x5 @0", "tell conflict"]);
  await [...held][0].flush(true);
  assert.deepEqual(log, ["write x5 @0", "tell conflict", "copy x5", "tell copied"]);
  assert.equal(held.size, 0);
  assert.equal(queue.unwritten(), null);
});

test("while a page shows the canvas it is registered, so what is being typed is asked for; a view change goes with the page", async () => {
  const { queue, log, held, state, source, answer } = setup();
  let asked = 0;
  const page = { ...source, before: () => { asked += 1; } };
  queue.attach(page); queue.sync();
  assert.equal(held.size, 1);
  await [...held][0].flush(false);
  assert.equal(asked, 1);
  assert.deepEqual(log, [], "nothing changed, nothing written");
  queue.touch("view");
  assert.equal(queue.busy(), false, "a moved view is not a change of the content");
  state.doc = { ...state.doc, x: 9 };
  queue.detach(page);
  await settle();
  assert.deepEqual(log, ["write x9 @0"]);
  await answer();
  assert.equal(held.size, 0);
});

test("a vault that closed under a write, a deleted canvas and a forgotten session leave nothing registered", async () => {
  const a = setup();
  a.queue.attach(a.source); a.queue.sync(); a.move(1); a.queue.detach(a.source); await settle();
  a.failWith("vault_locked");
  await a.answer();
  assert.deepEqual(a.log, ["write x1 @0", "closed"]);
  assert.equal(a.held.size, 0);
  const b = setup();
  b.queue.attach(b.source); b.queue.sync(); b.move(1);
  await b.queue.drop();
  await b.queue.flush(true);
  assert.deepEqual(b.log, [], "a canvas that is being deleted writes nothing");
  const c = setup();
  c.queue.attach(c.source); c.queue.sync(); c.move(1);
  c.queue.forget();
  assert.equal(c.held.size, 0);
  assert.equal(c.timers.size, 0);
});

test("one page edits: a second page is refused, feeds nothing, and takes nothing away when it goes", async () => {
  const { queue, log, state, source, answer, move, tick } = setup();
  const other = { read: () => ({ name: "Map", x: 0 }) }; // the other pane's unchanged copy
  assert.equal(queue.attach(source), true);
  queue.sync();
  assert.equal(queue.attach(other), false, "the canvas has its editor");
  assert.equal(queue.attach(source), true, "asking again changes nothing for the editor");
  move(7);
  await tick();
  assert.deepEqual(log, ["write x7 @0"], "the editor's canvas is written, not the other pane's");
  await answer();
  // The other pane closes: the editor stays the editor.
  queue.detach(other);
  assert.equal(queue.owner(), source);
  move(8);
  await tick();
  await answer();
  assert.deepEqual(log, ["write x7 @0", "write x8 @1"]);
  assert.equal(state.done, 0);
});

test("taking over puts the editor's unwritten change into the queue first; a page that takes over is read only once it shows the current canvas", async () => {
  const { queue, log, source, answer, move } = setup();
  let released = 0;
  const first = { ...source, released: () => { released += 1; } };
  const second = { read: () => ({ name: "Map", x: 0 }) }; // still shows the older canvas
  queue.attach(first); queue.sync();
  move(3); // not written yet
  queue.take(second);
  assert.equal(released, 1, "the page that had it is told");
  assert.equal(queue.owner(), second);
  const flushed = queue.flush();
  await settle();
  assert.deepEqual(log, ["write x3 @0"], "the change of the page that had it is what is written, not the newcomer's old canvas");
  await answer();
  assert.equal(await flushed, true);
  // The page that had it closes later: nothing happens to the new editor.
  queue.detach(first);
  assert.equal(queue.owner(), second);
  // The editor goes: whoever follows along is told, and can become the editor.
  let told = 0;
  queue.subscribe(() => { told += 1; });
  queue.detach(second);
  assert.equal(queue.owner(), null);
  assert.ok(told > 0);
  assert.equal(queue.attach(first), true);
});

test("a flush that could not write says so, after one more try when the vault is closing", async () => {
  const { queue, log, source, answer, failWith, move } = setup();
  queue.attach(source); queue.sync();
  move(1);
  failWith("storage_failure");
  const closing = queue.flush(true);
  await settle();
  await answer(); // the first try fails
  await answer(); // the second try, inside the same flush, fails too
  assert.equal(await closing, false, "the answer is: something is still unwritten");
  assert.deepEqual(log, ["write x1 @0", "tell failed shown", "write x1 @0"]);
  // Not the last flush: one try, and still an honest answer.
  const early = queue.flush(false);
  await settle();
  await answer();
  assert.equal(await early, false);
  // The vault works again.
  failWith(null);
  const again = queue.flush(true);
  await settle();
  await answer();
  assert.equal(await again, true);
});

test("Keep both makes one copy, also when the last flush meets the running copy; a copy that fails keeps the changes and is said", async () => {
  let finish, refuse = false;
  const made = [];
  const { queue, held, source, answer, failWith, move, log } = setup({
    copy: (canvas) => { made.push(canvas.x); return new Promise((ok, no) => { finish = () => (refuse ? no(new Error("no")) : ok("Map (my changes)")); }); },
  });
  queue.attach(source); queue.sync();
  move(5);
  failWith("conflict");
  const first = queue.flush();
  await settle();
  await answer();
  await first;
  assert.equal(queue.state(), "conflict");
  const one = queue.keepBoth(), two = queue.keepBoth();
  assert.equal(one, two, "a second press is the same copy");
  assert.equal(queue.state(), "copying");
  move(6); // a change while the copy is made is not taken by the queue
  const closing = [...held][0].flush(true);
  await settle();
  assert.deepEqual(made, [5], "the lock's flush waits for the running copy and starts no other");
  finish();
  assert.equal(await one, "Map (my changes)");
  assert.equal(await closing, true);
  assert.deepEqual(made, [5]);
  assert.equal(queue.state(), "idle");
  // A copy that cannot be made: the conflict and the changes stay, and the flush says "unwritten".
  const b = setup({ copy: async () => { throw new Error("no"); } });
  b.queue.attach(b.source); b.queue.sync();
  b.move(9);
  b.failWith("conflict");
  const w = b.queue.flush();
  await settle();
  await b.answer();
  await w;
  assert.equal(await [...b.held][0].flush(true), false);
  assert.equal(b.queue.state(), "conflict");
  await assert.rejects(b.queue.keepBoth());
  assert.equal(b.queue.busy(), true);
  assert.ok(log.length >= 0);
});

// A write that is on its way belongs to nobody's screen once the editing has moved: the queue keeps what was
// sent until the vault has it, whoever edits now.
test("taking over while a write runs that then fails: the change is kept, tried again and written; no flush says done before", async () => {
  const { queue, log, held, source, answer, failWith, move, tick } = setup();
  const second = { read: () => ({ name: "Map", x: 0 }) }; // the other pane still shows the older canvas
  queue.attach(source); queue.sync();
  move(1);
  await tick(); // the write of x1 is on its way; nothing else waits
  queue.take(second); // "Edit here", before the new pane has read anything
  failWith("storage_failure");
  await answer();
  assert.deepEqual(queue.unwritten(), { name: "Map", x: 1 }, "the pane that took over is given the change that was sent");
  assert.equal(queue.busy(), true);
  const closing = [...held][0].flush(true);
  await settle();
  await answer(); // one try
  await answer(); // and one more, because the vault closes
  assert.equal(await closing, false, "the last flush says: something is unwritten");
  assert.deepEqual(log, ["write x1 @0", "tell failed shown", "write x1 @0", "write x1 @0"], "what is tried again is the change, not nothing");
  failWith(null);
  const again = queue.flush(true);
  await settle();
  await answer();
  assert.equal(await again, true);
  assert.equal(queue.revision(), 1);
  assert.equal(queue.unwritten(), null);
});

test("taking over while a write runs that then meets a conflict: Keep both has the change to keep", async () => {
  const { queue, log, source, answer, failWith, move, tick } = setup();
  const second = { read: () => ({ name: "Map", x: 0 }) };
  queue.attach(source); queue.sync();
  move(4);
  await tick();
  queue.take(second);
  failWith("conflict");
  await answer();
  assert.equal(queue.state(), "conflict");
  assert.deepEqual(queue.unwritten(), { name: "Map", x: 4 });
  assert.equal(await queue.keepBoth(), "Map (my changes)");
  assert.deepEqual(log, ["write x4 @0", "tell conflict shown", "copy x4", "tell copied shown"]);
  // The same when the vault closes over the undecided conflict.
  const b = setup();
  b.queue.attach(b.source); b.queue.sync();
  b.move(6);
  await b.tick();
  b.queue.take(second);
  b.failWith("conflict");
  await b.answer();
  assert.equal(await [...b.held][0].flush(true), true);
  assert.deepEqual(b.log, ["write x6 @0", "tell conflict shown", "copy x6", "tell copied shown"]);
});

test("the editor's pane closes while its write runs and the other pane becomes the editor: a failure keeps the change all the same", async () => {
  const { queue, log, source, answer, failWith, move, tick } = setup();
  const second = { read: () => ({ name: "Map", x: 0 }) };
  queue.attach(source); queue.sync();
  move(2);
  await tick();
  queue.detach(source);
  assert.equal(queue.attach(second), true, "the pane that stays edits now");
  failWith("storage_failure");
  await answer();
  // The page that went had its queue write to the end: the next try is on its way already, with the change.
  assert.deepEqual(log.filter((line) => line.startsWith("write")), ["write x2 @0", "write x2 @0"]);
  assert.deepEqual(queue.unwritten(), { name: "Map", x: 2 }, "a pane that reads now is given the change, also while it is tried again");
  await answer();
  assert.deepEqual(queue.unwritten(), { name: "Map", x: 2 });
  assert.equal(queue.busy(), true);
  failWith(null);
  const flushed = queue.flush();
  await settle();
  await answer();
  assert.equal(await flushed, true);
  assert.deepEqual(log.filter((line) => line.startsWith("write")), ["write x2 @0", "write x2 @0", "write x2 @0"]);
  assert.equal(queue.unwritten(), null);
});

test("a pane that took over and goes before it has shown the canvas takes nothing of its older picture into the queue", async () => {
  const { queue, log, source, answer, move } = setup();
  const second = { read: () => ({ name: "Map", x: 0 }) }; // never synced
  queue.attach(source); queue.sync();
  move(3);
  queue.take(second);
  queue.detach(second); // closed, or handed back, before it had read the canvas
  await settle();
  assert.deepEqual(log, ["write x3 @0"], "the first editor's change, not the newcomer's old canvas");
  await answer();
  // Handing back and forth before anybody has read: the same.
  const b = setup();
  b.queue.attach(b.source); b.queue.sync();
  b.move(5);
  b.queue.take(second);
  b.queue.take(b.source);
  b.state.doc = { name: "Map", x: 0 }; // the first pane went back to the vault's canvas when it was released
  const flushed = b.queue.flush();
  await settle();
  assert.deepEqual(b.log, ["write x5 @0"]);
  await b.answer();
  assert.equal(await flushed, true);
});

/* ---------- Keep both: the copy itself (copy.ts) ---------- */
/** A small library of canvases: create, save and delete as the hub does them, each can be made to fail. */
function library() {
  const canvases = new Map();
  const fail = { create: null, save: null, remove: null, read: null };
  /** What another pane does at a moment of the copy: called with the moment's name and the canvas's id. */
  const meanwhile = { run: null };
  const calls = [];
  let next = 1;
  const copy = recoveryCopy({
    create: async (name) => {
      calls.push("create " + name);
      if (fail.create) throw { code: fail.create };
      if ([...canvases.values()].some((canvas) => canvas.name === name)) throw { code: "already_exists" };
      const made = { id: "c" + next++, name, revision: 1, x: null };
      canvases.set(made.id, made);
      meanwhile.run?.("created", made.id);
      return { id: made.id, name, revision: 1 };
    },
    read: async (id) => {
      calls.push("read " + id);
      if (fail.read) throw { code: fail.read };
      const there = canvases.get(id);
      if (!there) throw { code: "not_found" };
      meanwhile.run?.("read", id);
      return { name: there.name, revision: there.revision, empty: there.x === null };
    },
    save: async (canvas, expectedRevision) => {
      calls.push("save " + canvas.id);
      if (fail.save) { meanwhile.run?.("save failed", canvas.id); throw { code: fail.save }; }
      const there = canvases.get(canvas.id);
      if (!there) throw { code: "not_found" };
      if (there.revision !== expectedRevision) throw { code: "conflict" };
      canvases.set(canvas.id, { ...canvas, revision: expectedRevision + 1 });
      return { revision: expectedRevision + 1 };
    },
    // As the hub does it: with a revision, only the canvas at that revision is deleted.
    remove: async (id, expectedRevision) => {
      calls.push("remove " + id);
      if (fail.remove) throw { code: fail.remove };
      const there = canvases.get(id);
      if (!there) throw { code: "not_found" };
      if (expectedRevision !== undefined && there.revision !== expectedRevision) throw { code: "conflict" };
      canvases.delete(id);
    },
    code: (reason) => reason?.code ?? "internal",
  });
  /** Another pane saves something on a canvas, as the hub would take it. */
  const theirs = (id, x) => { const there = canvases.get(id); canvases.set(id, { ...there, x, revision: there.revision + 1 }); };
  return { canvases, fail, calls, copy, meanwhile, theirs, names: () => [...canvases.values()].map((canvas) => canvas.name), empty: () => [...canvases.values()].filter((canvas) => canvas.x === null).length };
}
const MINE = { id: "map", name: "Map", x: 7 };

test("Keep both whose content cannot be written leaves no empty canvas, and trying again makes one copy", async () => {
  const { canvases, fail, copy, names, empty } = library();
  fail.save = "storage_failure";
  await assert.rejects(copy(MINE), { code: "storage_failure" });
  assert.deepEqual(names(), [], "the canvas that was made for the copy is taken back");
  await assert.rejects(copy(MINE), { code: "storage_failure" });
  assert.deepEqual(names(), []);
  fail.save = null;
  assert.equal(await copy(MINE), "Map (my changes)");
  assert.deepEqual(names(), ["Map (my changes)"], "one copy, under the first free name");
  assert.equal(empty(), 0);
  assert.equal([...canvases.values()][0].x, 7, "with the changes on it");
});

test("Keep both when neither the content nor the taking back works: the next try fills the canvas that is there", async () => {
  const { canvases, fail, calls, copy, names, empty } = library();
  fail.save = "storage_failure"; fail.remove = "storage_failure";
  await assert.rejects(copy(MINE), { code: "storage_failure" });
  await assert.rejects(copy(MINE), { code: "storage_failure" });
  assert.deepEqual(names(), ["Map (my changes)"], "the second try made no second canvas");
  fail.save = null; fail.remove = null;
  assert.equal(await copy(MINE), "Map (my changes)");
  assert.deepEqual(names(), ["Map (my changes)"]);
  assert.equal(empty(), 0, "the canvas of the first try has the changes now");
  assert.equal(calls.filter((call) => call.startsWith("create")).length, 1);
  // A later conflict gets a canvas of its own: nothing is remembered after a copy that worked.
  assert.equal(await copy({ ...MINE, x: 8 }), "Map (my changes 2)");
  assert.equal(canvases.size, 2);
});

test("Keep both does not fill or delete a remembered canvas that somebody deleted or changed meanwhile", async () => {
  const a = library();
  a.fail.save = "storage_failure"; a.fail.remove = "storage_failure";
  await assert.rejects(a.copy(MINE));
  a.fail.save = null; a.fail.remove = null;
  a.canvases.clear(); // deleted by hand
  assert.equal(await a.copy(MINE), "Map (my changes)");
  assert.deepEqual(a.names(), ["Map (my changes)"]);
  assert.equal(a.empty(), 0);
  const b = library();
  b.fail.save = "storage_failure"; b.fail.remove = "storage_failure";
  await assert.rejects(b.copy(MINE));
  b.fail.save = null; b.fail.remove = null;
  const theirs = [...b.canvases.values()][0];
  b.canvases.set(theirs.id, { ...theirs, x: 99, revision: 2 }); // somebody put something on it
  assert.equal(await b.copy(MINE), "Map (my changes 2)");
  assert.equal(b.canvases.get(theirs.id).x, 99, "their canvas is untouched");
  assert.equal(b.calls.filter((call) => call === "remove " + theirs.id).length, 1, "it was not deleted after it changed: the one try to take it back was before");
});

test("Keep both never deletes a canvas somebody else has saved to, however its own write ended", async () => {
  // Saved by another pane right after it was made: the fill meets a conflict. The canvas is theirs now.
  const a = library();
  a.meanwhile.run = (when, id) => { if (when === "created" && id === "c1") a.theirs(id, 50); };
  assert.equal(await a.copy(MINE), "Map (my changes 2)", "the copy goes to a canvas of its own");
  assert.equal(a.canvases.get("c1")?.x, 50, "their canvas is still there, with their work");
  assert.deepEqual(a.calls.filter((call) => call.startsWith("remove")), []);
  assert.equal(a.canvases.get("c2").x, 7);
  // The fill fails for another reason, and the other pane saves before the canvas is taken back.
  const b = library();
  b.fail.save = "storage_failure";
  b.meanwhile.run = (when, id) => { if (when === "save failed") b.theirs(id, 60); };
  await assert.rejects(b.copy(MINE), { code: "storage_failure" });
  assert.equal(b.canvases.get("c1")?.x, 60, "a canvas that is no longer the empty one we made is not deleted");
  assert.deepEqual(b.calls.filter((call) => call.startsWith("remove")), []);
  b.fail.save = null; b.meanwhile.run = null;
  assert.equal(await b.copy(MINE), "Map (my changes 2)", "and it is not filled by the next try either");
  assert.equal(b.canvases.get("c1").x, 60);
  // It cannot be read: nothing is known about it, so nothing is deleted; the next try looks again.
  const c = library();
  c.fail.save = "storage_failure"; c.fail.read = "storage_failure";
  await assert.rejects(c.copy(MINE), { code: "storage_failure" });
  assert.deepEqual(c.calls.filter((call) => call.startsWith("remove")), []);
  assert.deepEqual(c.names(), ["Map (my changes)"]);
  c.fail.save = null; c.fail.read = null;
  assert.equal(await c.copy(MINE), "Map (my changes)", "the empty canvas that stayed is the one that is filled");
  assert.equal(c.empty(), 0);
  // Renamed by hand meanwhile: not the canvas we made any more.
  const d = library();
  d.fail.save = "storage_failure";
  d.meanwhile.run = (when, id) => { if (when === "save failed") d.canvases.set(id, { ...d.canvases.get(id), name: "Mine now" }); };
  await assert.rejects(d.copy(MINE));
  assert.deepEqual(d.names(), ["Mine now"]);
});

test("Keep both gives up after a few canvases that were taken from under it, and says why", async () => {
  const { copy, meanwhile, theirs, canvases } = library();
  meanwhile.run = (when, id) => { if (when === "created") theirs(id, 1); };
  await assert.rejects(copy(MINE), { code: "conflict" });
  assert.ok(canvases.size >= 1 && canvases.size <= 3, "not without end, and none deleted: " + canvases.size);
  assert.ok([...canvases.values()].every((canvas) => canvas.x === 1), "all of them are theirs and stay");
});

test("Keep both: a save by another pane between the look at the canvas and its deletion keeps the canvas", async () => {
  const { canvases, fail, calls, copy, meanwhile, theirs } = library();
  fail.save = "storage_failure";
  // The canvas is read as the empty one that was made; before the delete arrives, the other pane saves.
  meanwhile.run = (when, id) => { if (when === "read") theirs(id, 70); };
  await assert.rejects(copy(MINE), { code: "storage_failure" });
  assert.deepEqual(calls.filter((call) => !call.startsWith("create")), ["save c1", "read c1", "remove c1"]);
  assert.equal(canvases.get("c1")?.x, 70, "the delete named the revision that was read, so their canvas stayed");
  // It is theirs now: the next try does not fill it either.
  fail.save = null; meanwhile.run = null;
  assert.equal(await copy(MINE), "Map (my changes 2)");
  assert.equal(canvases.get("c1").x, 70);
  assert.equal(canvases.get("c2").x, 7);
});
