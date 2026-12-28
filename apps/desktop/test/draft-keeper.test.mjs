// The keeper of an unsaved edit, without a browser: when it writes, in which order, what it does after
// a failure, and that a draft only goes when it is acknowledged.
import assert from "node:assert/strict";
import test from "node:test";
import { addPending, flushPending, markDiscard, unmarkDiscard } from "../src/shell/pending.ts";
import { draftKeeper } from "../src/views/clips/draftKeeper.ts";

/** A clock that only moves when the test says so. */
function clock() {
  let now = 0, next = 1;
  const waiting = new Map();
  return {
    set(run, ms) { const id = next++; waiting.set(id, { at: now + ms, run }); return id; },
    clear(id) { waiting.delete(id); },
    async pass(ms) {
      const end = now + ms;
      for (;;) {
        const due = [...waiting].filter(([, timer]) => timer.at <= end).sort((a, b) => a[1].at - b[1].at)[0];
        if (!due) break;
        now = due[1].at; waiting.delete(due[0]); due[1].run();
        await settle();
      }
      now = end;
      await settle();
    },
    count: () => waiting.size,
  };
}
const settle = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };
function setup(extra = {}) {
  const timers = clock();
  const calls = [];
  const state = { edit: null, failKeep: false };
  const keeper = draftKeeper({
    id: "d1", timers, quiet: 700, atMost: 3000,
    read: () => state.edit,
    keep: async (draft) => { if (state.failKeep) { calls.push("keep failed"); throw new Error("no"); } calls.push(`keep ${draft.draft} ${draft.text} @${draft.baseRevision}`); },
    drop: async (draft) => { calls.push(`drop ${draft}`); },
    onProblem: (failing) => calls.push(failing ? "problem" : "fine"),
    ...extra,
  });
  const type = (text, baseRevision = 1) => { state.edit = { text, markdown: text, baseRevision }; keeper.changed(); };
  return { timers, calls, state, keeper, type };
}

test("the draft is written shortly after the typing stops, and at the latest every few seconds while it goes on", async () => {
  const { timers, calls, type } = setup();
  type("a");
  await timers.pass(699);
  assert.deepEqual(calls, [], "not on every key");
  await timers.pass(1);
  assert.deepEqual(calls, ["keep d1 a @1"]);
  // Typing without a pause: one write every three seconds at the latest.
  calls.length = 0;
  for (let i = 0; i < 20; i++) { type("b" + i); await timers.pass(300); }
  assert.deepEqual(calls, ["keep d1 b9 @1", "keep d1 b19 @1"]);
  await timers.pass(5000);
  assert.deepEqual(calls, ["keep d1 b9 @1", "keep d1 b19 @1"], "the same text is not written twice");
});

test("a flush writes at once, and writes go one after the other", async () => {
  const order = [];
  let release;
  const { timers, state, keeper, type } = setup({
    keep: (draft) => { order.push("start " + draft.text); return new Promise((resolve) => { release = () => { order.push("end " + draft.text); resolve(); }; }); },
    drop: async () => { order.push("drop"); },
  });
  type("first");
  const one = keeper.flush();
  await settle();
  assert.deepEqual(order, ["start first"]);
  // Newer text while the first write is on its way, and the edit is ended right after.
  state.edit = { text: "second", markdown: "second", baseRevision: 1 };
  const two = keeper.flush();
  const gone = keeper.acknowledge();
  await settle();
  assert.deepEqual(order, ["start first"], "nothing overtakes a running write");
  release(); await settle();
  assert.deepEqual(order, ["start first", "end first", "start second"]);
  release(); await Promise.all([one, two, gone]);
  assert.deepEqual(order, ["start first", "end first", "start second", "end second", "drop"], "the drop comes last: no draft is left behind");
  assert.equal(timers.count(), 0);
});

test("a write that failed is tried again and says so; a later one that works says that too", async () => {
  const { timers, calls, state, type } = setup();
  state.failKeep = true;
  type("a");
  await timers.pass(700);
  assert.deepEqual(calls, ["keep failed", "problem"]);
  await timers.pass(3000);
  assert.deepEqual(calls, ["keep failed", "problem", "keep failed"]);
  state.failKeep = false;
  await timers.pass(3000);
  assert.deepEqual(calls, ["keep failed", "problem", "keep failed", "keep d1 a @1", "fine"]);
});

test("a draft goes only when it is acknowledged: back to the file's text, saved, or thrown away", async () => {
  const { timers, calls, state, keeper, type } = setup();
  type("a");
  await keeper.flush();
  // Undo back to what the file says.
  state.edit = null; keeper.changed();
  await timers.pass(700);
  assert.deepEqual(calls, ["keep d1 a @1", "drop d1"]);
  // Saved while more was typed: the newer text is kept on the new revision.
  calls.length = 0;
  type("b");
  await keeper.flush();
  state.edit = { text: "b", markdown: "b", baseRevision: 2 };
  await keeper.flush();
  assert.deepEqual(calls, ["keep d1 b @1", "keep d1 b @2"], "the same words on a newer revision are a new draft");
  // "Discard" said at a lock counts in the last flush, when the vault really closes, and only for the text
  // as it was when it was said.
  calls.length = 0;
  keeper.mark();
  await keeper.flush();
  assert.deepEqual(calls, [], "an ordinary flush drops nothing");
  await keeper.flush(true);
  assert.deepEqual(calls, ["drop d1"], "the last flush drops the marked edit");
  // The vault stayed open after all: the edit on the screen is unsaved work and is kept again.
  keeper.unmark();
  await keeper.flush(true);
  assert.deepEqual(calls, ["drop d1", "keep d1 b @2"], "an editor that stays never stands without its draft");
  // A lock that was given up: the mark goes, and the next lock keeps the edit.
  calls.length = 0;
  keeper.mark();
  keeper.unmark();
  type("c", 2);
  await keeper.flush(true);
  assert.deepEqual(calls, ["keep d1 c @2"]);
  // Words typed after "discard" was said are not what was meant: they are written, not dropped.
  calls.length = 0;
  keeper.mark();
  type("d", 2);
  await keeper.flush(true);
  assert.deepEqual(calls, ["keep d1 d @2"]);
  // A drop the vault refuses is said, so the choice can stay open.
  assert.equal(await keeper.acknowledge(), true);
});

test("an edit that continues a kept draft does not write it again, and ends it by its name", async () => {
  const kept = { text: "kept", markdown: "kept", baseRevision: 1 };
  const { calls, state, keeper } = setup({ stored: kept });
  state.edit = kept;
  await keeper.flush();
  assert.deepEqual(calls, []);
  await keeper.acknowledge();
  assert.deepEqual(calls, ["drop d1"]);
});

test("an editor that is gone neither writes nor drops", async () => {
  const { timers, calls, state, keeper, type } = setup();
  type("a");
  await keeper.flush();
  calls.length = 0;
  // The page was taken down (the vault locked): the editor cannot be read any more.
  state.edit = undefined;
  await keeper.flush();
  assert.deepEqual(calls, [], "an unreadable editor is not an empty one: the draft stays");
  type("b");
  keeper.stop();
  await timers.pass(10000);
  await keeper.flush();
  await keeper.acknowledge();
  assert.deepEqual(calls, []);
  assert.equal(timers.count(), 0);
});

test("a drop that the vault refuses is reported, and the draft counts as still there", async () => {
  let refuse = true;
  const { calls, keeper, type } = setup({ drop: async (draft) => { if (refuse) throw new Error("no"); calls.push(`drop ${draft}`); } });
  type("a");
  await keeper.flush();
  assert.equal(await keeper.acknowledge(), false);
  refuse = false;
  assert.equal(await keeper.acknowledge(), true);
  assert.deepEqual(calls, ["keep d1 a @1", "drop d1"]);
});

test("a flush answers whether the vault has the edit; the last one tries a failed write once more", async () => {
  const { calls, state, keeper, type } = setup();
  assert.equal(await keeper.flush(true), true, "nothing unsaved: nothing unwritten");
  type("a");
  assert.equal(await keeper.flush(), true);
  state.failKeep = true;
  type("b");
  calls.length = 0;
  assert.equal(await keeper.flush(), false, "the write failed: the answer says so");
  assert.deepEqual(calls, ["keep failed", "problem"]);
  calls.length = 0;
  assert.equal(await keeper.flush(true), false);
  assert.deepEqual(calls, ["keep failed", "keep failed"], "two tries when the vault is closing");
  state.failKeep = false;
  assert.equal(await keeper.flush(true), true);
});

/* ---------- "Discard and lock/switch": the marked draft and the other writes of the same closing ---------- */
test("a marked draft the vault refuses to drop is said: the last flush does not answer that all is well", async () => {
  let refuse = true;
  const { calls, keeper, type } = setup({ drop: async (draft) => { if (refuse) { calls.push("drop failed"); throw new Error("no"); } calls.push(`drop ${draft}`); } });
  type("a");
  await keeper.flush();
  keeper.mark();
  assert.equal(await keeper.flush(true), false, "the draft is still in the vault and would come back after the unlock");
  refuse = false;
  assert.equal(await keeper.flush(true), true);
  assert.deepEqual(calls, ["keep d1 a @1", "drop failed", "drop d1"]);
});

test("a closing that dropped the marked draft and then did not happen: the edit on the screen is kept again at once", async () => {
  const { timers, calls, keeper, type } = setup();
  type("a");
  await keeper.flush();
  keeper.mark();
  assert.equal(keeper.discards(), true);
  assert.equal(await keeper.flush(true), true);
  assert.deepEqual(calls, ["keep d1 a @1", "drop d1"]);
  // Something else held the vault open ("Stay"): nobody types, and still the draft is there again.
  keeper.unmark();
  assert.equal(keeper.discards(), false);
  await settle();
  assert.deepEqual(calls, ["keep d1 a @1", "drop d1", "keep d1 a @1"], "written again without waiting for the next key");
  assert.equal(timers.count(), 0);
  // A mark that dropped nothing writes nothing when it goes.
  calls.length = 0;
  keeper.mark(); keeper.unmark();
  await settle();
  assert.deepEqual(calls, []);
  // The editor went with the vault (the closing did happen): nothing is written into the next session.
  keeper.mark();
  await keeper.flush(true);
  keeper.stop();
  keeper.unmark();
  await settle();
  assert.deepEqual(calls, ["drop d1"]);
});

test("the last flush drops a marked draft only when it is told to; otherwise it makes sure the vault has it", async () => {
  const { calls, keeper, type } = setup();
  type("a");
  keeper.mark();
  assert.equal(await keeper.flush(true, false), true);
  assert.deepEqual(calls, ["keep d1 a @1"], "not dropped, and written although it was marked");
  assert.equal(await keeper.flush(true, true), true);
  assert.deepEqual(calls, ["keep d1 a @1", "drop d1"]);
});

test("the window drops marked drafts only after every other write of the closing worked", async () => {
  const order = [];
  const { calls, keeper, type } = setup();
  let canvasWorks = false;
  const canvas = { flush: async (last) => { await settle(); order.push("canvas " + (canvasWorks ? "written" : "failed")); return canvasWorks; } };
  const offs = [addPending(keeper), addPending(canvas)];
  try {
    type("a");
    await keeper.flush();
    calls.length = 0;
    markDiscard();
    // An ordinary flush drops nothing.
    assert.equal(await flushPending(false), false);
    assert.deepEqual(calls, []);
    // The vault is about to close, and the canvas cannot be written: the closing will be refused, so the
    // draft stays.
    assert.equal(await flushPending(true), false);
    assert.deepEqual(calls, [], "no drop while something else is unwritten");
    // "Close anyway": the closing goes on whatever the answer, so the person's "discard" counts.
    assert.equal(await flushPending(true, true), false);
    assert.deepEqual(calls, ["drop d1"]);
    unmarkDiscard();
    await settle();
    assert.deepEqual(calls, ["drop d1", "keep d1 a @1"]);
    // Everything else is written: the drop comes after it.
    calls.length = 0; order.length = 0;
    canvasWorks = true;
    markDiscard();
    assert.equal(await flushPending(true), true);
    assert.deepEqual(order, ["canvas written"]);
    assert.deepEqual(calls, ["drop d1"]);
  } finally { unmarkDiscard(); offs.forEach((off) => off()); }
});

test("a draft that was marked but not yet in the vault is written when the closing is refused", async () => {
  const { calls, keeper, type } = setup();
  const stuck = { flush: async () => false };
  const offs = [addPending(keeper), addPending(stuck)];
  try {
    type("typed a moment ago");
    markDiscard();
    assert.equal(await flushPending(true), false);
    assert.deepEqual(calls, ["keep d1 typed a moment ago @1"], "the editor that stays has its draft");
  } finally { unmarkDiscard(); offs.forEach((off) => off()); }
});

test("a marked draft whose deletion ends after the closing was given up: the edit on the screen is kept again all the same", async () => {
  let finish;
  const { calls, keeper, type } = setup({ drop: (draft) => new Promise((done) => { finish = () => { calls.push(`drop ${draft}`); done(); }; }) });
  type("a");
  await keeper.flush();
  keeper.mark();
  const last = keeper.flush(true);
  await settle();
  // The app stopped waiting for the window at its deadline and kept the vault open: the mark goes while
  // the deletion is still on its way.
  keeper.unmark();
  await settle();
  assert.deepEqual(calls, ["keep d1 a @1"]);
  finish();
  assert.equal(await last, true);
  await settle();
  assert.deepEqual(calls, ["keep d1 a @1", "drop d1", "keep d1 a @1"], "the order of the two does not matter: the editor has its draft");
  // A second closing was asked for before the first deletion ended. Its own last flush has not come yet,
  // so the edit is unsaved work until then: it is written back, and that flush will drop it.
  calls.length = 0;
  keeper.mark();
  const first = keeper.flush(true);
  await settle();
  keeper.unmark();
  keeper.mark(); // "Discard and lock" once more
  finish();
  assert.equal(await first, true);
  await settle();
  assert.deepEqual(calls, ["drop d1", "keep d1 a @1"]);
  keeper.unmark(); // that one was given up too
  await settle();
  assert.deepEqual(calls, ["drop d1", "keep d1 a @1"], "nothing more to write");
  // The vault did close and the editor went with it: a late end writes nothing.
  calls.length = 0;
  keeper.mark();
  const gone = keeper.flush(true);
  await settle();
  keeper.unmark();
  keeper.stop();
  finish();
  await gone;
  await settle();
  assert.deepEqual(calls, ["drop d1"]);
});

/* ---------- third round: after a closing that was refused, whatever is not in the vault is written again ---------- */
/** A vault whose keep and drop can be made to fail, and whose drop can be made to wait. */
function shaky() {
  const vault = { keepFails: false, dropFails: false, hold: false, finish: null };
  const made = setup({
    keep: async (draft) => { if (vault.keepFails) { made.calls.push("keep failed"); throw new Error("no"); } made.calls.push(`keep ${draft.text}`); },
    drop: (draft) => new Promise((done, no) => {
      const end = () => { if (vault.dropFails) { made.calls.push("drop failed"); no(new Error("no")); } else { made.calls.push("drop"); done(); } };
      if (vault.hold) vault.finish = end; else end();
    }),
  });
  return { ...made, vault };
}

test("a discard the vault refuses, over an edit whose last words were not written yet: they are written once the vault works again, with no key pressed", async () => {
  const { timers, calls, keeper, type, vault } = shaky();
  type("a");
  await keeper.flush();
  type("a and the latest words");
  // "Discard and lock": the save before the app is asked fails, and so does the deletion in the last flush.
  vault.keepFails = true; vault.dropFails = true;
  keeper.mark();
  assert.equal(await keeper.flush(), false);
  assert.equal(await keeper.flush(true), false, "the closing is refused");
  keeper.unmark();
  await settle();
  // The vault works again. Nobody types.
  vault.keepFails = false; vault.dropFails = false;
  calls.length = 0;
  await timers.pass(3000);
  assert.deepEqual(calls, ["keep a and the latest words", "fine"], "the latest words are in the vault");
  // The same when only the deletion is refused and the mark is never taken back (the answer got lost).
  type("b");
  vault.keepFails = true;
  await keeper.flush();
  vault.dropFails = true;
  keeper.mark();
  assert.equal(await keeper.flush(true), false);
  vault.keepFails = false; vault.dropFails = false;
  calls.length = 0;
  await timers.pass(3000);
  assert.deepEqual(calls, ["keep b", "fine"]);
  keeper.unmark();
  await settle();
  assert.deepEqual(calls, ["keep b", "fine"], "once is enough");
});

test("a refused discard followed by another, and a deletion that works late: the editor that stays always gets its latest words written", async () => {
  const { timers, calls, keeper, type, vault } = shaky();
  type("a");
  await keeper.flush();
  type("newer");
  vault.keepFails = true; vault.dropFails = true;
  // Two attempts, both refused, the vault still broken in between.
  for (const round of [1, 2]) {
    keeper.mark();
    await keeper.flush();
    assert.equal(await keeper.flush(true), false, "refused, round " + round);
    keeper.unmark();
    await settle();
  }
  vault.keepFails = false; vault.dropFails = false;
  calls.length = 0;
  await timers.pass(3000);
  assert.deepEqual(calls, ["keep newer", "fine"]);
  // The save before fails; the deletion is slow, the app gives the closing up, and then the deletion works.
  type("newest");
  vault.keepFails = true;
  keeper.mark();
  await keeper.flush();
  vault.hold = true;
  const last = keeper.flush(true);
  await settle();
  keeper.unmark();
  await settle();
  calls.length = 0;
  vault.finish();
  assert.equal(await last, true);
  await settle();
  assert.deepEqual(calls, ["drop", "fine", "keep failed", "problem"], "written back at once, and the vault still refuses");
  vault.keepFails = false; vault.hold = false;
  await timers.pass(3000);
  assert.deepEqual(calls, ["drop", "fine", "keep failed", "problem", "keep newest", "fine"]);
});

test("a draft the vault would not drop when the edit was decided leaves newer words with their next write", async () => {
  const { timers, calls, keeper, type, vault } = shaky();
  type("a");
  await keeper.flush();
  type("typed just before Discard"); // its write still waits for the pause
  vault.dropFails = true;
  assert.equal(await keeper.acknowledge(), false, "the choice stays open");
  vault.dropFails = false;
  calls.length = 0;
  await timers.pass(3000);
  assert.deepEqual(calls, ["keep typed just before Discard"], "the editor is still there, and so are its words");
});

test("the window is hidden while Discard and lock deletes the draft: the discarded edit is not written again", async () => {
  const { timers, calls, keeper, type, vault } = shaky();
  type("a");
  await keeper.flush();
  keeper.mark();
  vault.hold = true;
  const last = keeper.flush(true);
  await settle();
  // Closing the window to the tray asks for an ordinary write, behind the deletion that runs.
  const hide = keeper.flush(false);
  await settle();
  vault.finish();
  assert.equal(await last, true);
  assert.equal(await hide, true, "nothing of this edit is unwritten: it was thrown away");
  await timers.pass(5000);
  assert.deepEqual(calls, ["keep a", "drop"], "the draft is gone when the vault locks");
  // The same after the deletion has ended, while the vault is still closing.
  assert.equal(await keeper.flush(false), true);
  assert.deepEqual(calls, ["keep a", "drop"]);
  // Words typed meanwhile were never thrown away: they are kept.
  type("a and more");
  await keeper.flush(false);
  assert.deepEqual(calls, ["keep a", "drop", "keep a and more"]);
});

test("an edit typed after a discard the vault refused is kept like any other", async () => {
  const { timers, calls, keeper, type, vault } = shaky();
  type("a");
  await keeper.flush();
  vault.dropFails = true;
  keeper.mark();
  assert.equal(await keeper.flush(true), false);
  // Hidden to the tray before the mark is taken back: the draft is still there, and so is the edit.
  assert.equal(await keeper.flush(false), true);
  keeper.unmark();
  vault.dropFails = false;
  calls.length = 0;
  type("a, then this");
  await timers.pass(700);
  assert.deepEqual(calls, ["keep a, then this"]);
});

test("a Quit that was refused because the draft could not be written leaves the write with its next try", async () => {
  const { timers, calls, keeper, type, vault } = shaky();
  type("a");
  vault.keepFails = true;
  assert.equal(await keeper.flush(true), false);
  vault.keepFails = false;
  calls.length = 0;
  await timers.pass(3000);
  assert.deepEqual(calls, ["keep a", "fine"]);
});
