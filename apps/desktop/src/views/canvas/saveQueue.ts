// The one owner of what a canvas still has to write. It lives outside the page: a canvas whose page was
// left, or whose tab was closed, keeps its queue until the last write is through, and stays registered
// with the window's pending work for exactly that long, so a lock, a switch or Quit waits for it.
// One write at a time; a change made meanwhile goes right after it. A write that fails is tried again by
// itself, a little later each time. A conflict stops the writing and keeps the changes until the person
// chooses, or until the vault closes: then they are saved as a canvas of their own, so nothing is lost.
// One page at a time is the canvas's editor (the "owner"): the same canvas in a second pane is shown
// read-only there and never feeds the queue, so a write is always the editor's canvas and nobody else's.
// No React and no hub in this file: CanvasPage.tsx gives it the commands and the words.

/** "copying": the changes of a conflict are being saved as a canvas of their own; nothing may change meanwhile. */
export type SaveState = "idle" | "saving" | "saved" | "conflict" | "failed" | "copying";
/** The page that shows the canvas, while there is one. */
export interface QueueSource<S> {
  /** The canvas as it is on the screen now. */
  read(): S | null;
  /** Called before a flush reads: lets the page put in what is still being typed. */
  before?(): void;
  /** Another page has taken the editing over: this one shows the canvas read-only from now on. */
  released?(): void;
}
export interface QueueOptions<S> {
  write(canvas: S, expectedRevision: number): Promise<{ revision: number }>;
  /** Saves the changes as a canvas of their own; answers its name. */
  copy(canvas: S): Promise<string>;
  /** The error code of a rejection. */
  code(reason: unknown): string;
  /** Registers with the window's pending work; the answer takes it back. */
  hold(entry: { flush(last: boolean): Promise<boolean> }): () => void;
  /**
   * Something the person should hear. `shown`: a page shows this canvas and says it itself (banner, status).
   * "failed": a write failed and is tried again. "saved": it worked after failures. "conflict": the canvas
   * changed elsewhere. "copied": the changes were saved as the canvas named in `detail`. "gone": the canvas
   * no longer exists.
   */
  tell(what: "failed" | "saved" | "conflict" | "copied" | "gone", canvas: S, shown: boolean, detail?: unknown): void;
  /** The vault closed under a write. */
  closed(): void;
  /** Nothing is left to write and no page shows the canvas: the queue can be forgotten. */
  done(): void;
  /** Milliseconds between a change and its write. */
  wait?: number;
  timers?: { set(run: () => void, ms: number): unknown; clear(timer: unknown): void };
}
export interface SaveQueue<S> {
  /** The revision the next write builds on. */
  revision(): number;
  setRevision(revision: number): void;
  state(): SaveState;
  subscribe(fn: () => void): () => void;
  /** Changes whenever the state or the editing page changes; for pages that follow along. */
  stamp(): number;
  /**
   * A page shows the canvas and wants to edit it. True when it is the editor now (or was already): only
   * one page is. False when another page edits; this one then shows the canvas read-only.
   */
  attach(source: QueueSource<S>): boolean;
  /** The page that edits, if any. */
  owner(): QueueSource<S> | null;
  /**
   * "Edit here": the editing moves to this page. What the page that had it has not written yet, and what
   * it sent and the vault has not confirmed, is taken into the queue first, so nothing of it is lost; that
   * page is told and shows read-only.
   */
  take(source: QueueSource<S>): void;
  /** The editing page shows the canvas as it is now (the vault's, with what is unwritten on top): from here on the queue reads it. */
  sync(): void;
  /** The page goes. If it is the editor, what is unwritten is taken from it and written all the same; any other page changes nothing. */
  detach(source: QueueSource<S>): void;
  /** Something changed. "doc" is written shortly; "view" goes with the next write, or when the page goes. */
  touch(what: "doc" | "view"): void;
  /** A change of the content waits, is being written, or is held by a conflict. */
  busy(): boolean;
  /** Changes the vault does not have yet, for a page that comes back to the canvas. */
  unwritten(): S | null;
  /** One write, now. */
  save(): Promise<void>;
  /**
   * Writes until nothing waits. Never rejects. True when everything is in the vault, false when something
   * is not (a write failed, a conflict is undecided, a copy failed). `last`: the vault closes after this;
   * a failed write is tried once more, and an undecided conflict is saved as a copy.
   */
  flush(last?: boolean): Promise<boolean>;
  /** Conflict: take the newer canvas, drop mine. */
  dropMine(): void;
  /** Conflict: save mine as a canvas of its own. Answers its name. One copy, however often it is asked for while it runs. */
  keepBoth(): Promise<string>;
  /** The canvas is being deleted: nothing more is written. Resolves when the running write has ended. */
  drop(): Promise<void>;
  /** The delete did not happen. */
  undrop(): void;
  /** The session is over: nothing can be written any more. */
  forget(): void;
}

export function saveQueue<S>(options: QueueOptions<S>): SaveQueue<S> {
  const wait = options.wait ?? 700;
  const timers = options.timers ?? { set: (run, ms) => setTimeout(run, ms), clear: (timer) => clearTimeout(timer as ReturnType<typeof setTimeout>) };
  let revision = 0, dirty = false, viewDirty = false, fails = 0, conflict = false, gone = false;
  let inflight: Promise<void> | null = null, copying: Promise<string> | null = null, stamp = 0;
  let source: QueueSource<S> | null = null;
  /** The latest canvas that is not in the vault, while no page holds it. */
  let kept: S | null = null;
  let state: SaveState = "idle";
  let timer: unknown = null, retry: unknown = null;
  let release: (() => void) | null = null, live = false;
  const listeners = new Set<() => void>();
  const tellAll = () => { stamp += 1; [...listeners].forEach((fn) => fn()); };
  const say = (next: SaveState) => { if (state !== next) { state = next; tellAll(); } };
  const unset = () => { if (timer !== null) timers.clear(timer); if (retry !== null) timers.clear(retry); timer = retry = null; };
  // A page that has only just become the editor (it came back, or took over from another pane) may still
  // show an older canvas: until it says it shows the current one (`sync`), what was kept is what counts.
  let synced = false;
  const current = () => (synced ? source?.read() : null) ?? kept;
  /**
   * The editing leaves a page (it goes, or another pane takes over): whatever the vault does not have yet is
   * taken along, and that includes a write that is still on its way, because it may fail when nobody shows
   * its canvas any more. A page that never came to show the current canvas has nothing to give: what was
   * kept before it stays.
   */
  const takeAlong = (page: QueueSource<S>) => {
    try { page.before?.(); } catch { /* the page's business */ }
    if (dirty || viewDirty || conflict || inflight) kept = current();
  };

  const save = (): Promise<void> => {
    unset();
    if (inflight) return inflight.then(save);
    if (gone || conflict || (!dirty && !viewDirty)) return Promise.resolve();
    const canvas = current();
    dirty = false; viewDirty = false;
    if (!canvas) { settle(); return Promise.resolve(); }
    // While writes fail the state goes on saying so, until one works: no flicker at every try.
    if (!fails) say("saving");
    const work = options.write(canvas, revision).then((answer) => {
      revision = answer.revision;
      if (!dirty && !viewDirty) kept = null;
      if (fails) options.tell("saved", canvas, !!source);
      fails = 0;
      say(dirty ? "saving" : "saved");
    }, (reason: unknown) => {
      const code = options.code(reason);
      // What was sent stays kept until a write of it is through: it is the newest there is, unless
      // something newer was kept or the editing page shows it. A page that has only just become the editor
      // (the other pane closed, or "Edit here") does not show it yet and must not be asked for it.
      if (!(source && synced) && !kept) kept = canvas;
      if (code === "vault_locked" || code === "vault_changed") { kept = null; fails = 0; options.closed(); return; }
      if (code === "conflict") { conflict = true; say("conflict"); options.tell("conflict", canvas, !!source); return; }
      // A canvas that is gone cannot take the change; anything else is tried again.
      if (code === "not_found") { kept = null; fails = 0; options.tell("gone", canvas, !!source, reason); return; }
      dirty = true;
      say("failed");
      // Once per run of failures, not once per try.
      if (!fails) options.tell("failed", canvas, !!source, reason);
      fails += 1;
      retry = timers.set(() => { retry = null; void save(); }, Math.min(30_000, 1500 * 2 ** Math.min(fails - 1, 5)));
    }).finally(() => { inflight = null; settle(); });
    inflight = work;
    return work;
  };
  /** Registered while a page shows the canvas or anything is unwritten or undecided; forgotten after that. */
  function settle() {
    if (source || dirty || viewDirty || inflight || conflict) { live = true; if (!release && !gone) release = options.hold({ flush }); return; }
    release?.();
    release = null;
    kept = null;
    if (live) { live = false; options.done(); }
  }
  function keepBoth(): Promise<string> {
    // A second press, or the last flush meeting a copy that is on its way: the same copy.
    if (copying) return copying;
    try { source?.before?.(); } catch { /* the page's business */ }
    const canvas = current();
    if (!canvas) return Promise.reject(new Error("nothing to keep"));
    // From here until the copy is made nothing may change: the page shows "copying" and takes no edit.
    say("copying");
    copying = options.copy(canvas).then((name) => {
      conflict = false; dirty = false; viewDirty = false; kept = null;
      say("idle");
      options.tell("copied", canvas, !!source, name);
      return name;
    }, (reason: unknown) => {
      // The changes are still here and still undecided.
      if (!(source && synced)) kept = kept ?? canvas;
      say("conflict");
      throw reason;
    }).finally(() => { copying = null; settle(); });
    return copying;
  }
  async function flush(last = false): Promise<boolean> {
    try { source?.before?.(); } catch { /* the page's business */ }
    const drain = async () => {
      for (let round = 0; round < 8 && (inflight || dirty || viewDirty) && !conflict && !gone; round++) {
        const failedBefore = fails;
        await save();
        if (fails > failedBefore) return;
      }
    };
    await drain();
    // The vault closes after this: a write that failed gets one more try before the answer.
    if (last && fails && !conflict && !gone) await drain();
    if (copying) await copying.catch(() => {});
    // The vault closes with a conflict nobody has decided: the changes become a canvas of their own.
    if (last && conflict && !gone) await keepBoth().catch(() => {});
    return gone || !(dirty || viewDirty || inflight || conflict);
  }
  return {
    revision: () => revision,
    setRevision(next) { revision = next; },
    state: () => state,
    subscribe(fn) { listeners.add(fn); return () => { listeners.delete(fn); }; },
    stamp: () => stamp,
    attach(next) {
      if (source && source !== next) return false;
      if (source !== next) { source = next; synced = false; settle(); tellAll(); }
      return true;
    },
    owner: () => source,
    take(next) {
      if (source === next) return;
      const had = source;
      if (had) takeAlong(had);
      // Nobody edits for a moment: what was taken is what counts until the new page has shown it.
      source = null;
      try { had?.released?.(); } catch { /* the page's business */ }
      source = next;
      synced = false;
      settle();
      tellAll();
    },
    sync() { synced = true; },
    detach(mine) {
      // A page that only looked at the canvas takes nothing away from the one that edits it.
      if (source !== mine) return;
      takeAlong(mine);
      source = null;
      tellAll();
      void flush().then(settle);
    },
    touch(what) {
      if (gone || conflict) return;
      if (what === "view") { viewDirty = true; settle(); return; }
      dirty = true;
      settle();
      if (!fails) say("saving");
      if (timer !== null) timers.clear(timer);
      timer = timers.set(() => { timer = null; void save(); }, wait);
    },
    busy: () => dirty || !!inflight || conflict,
    // Also while a write of it runs: it may fail, and a page that asks now and shows the vault's canvas
    // instead would be read in its place afterwards.
    unwritten: () => dirty || viewDirty || conflict || inflight ? kept : null,
    save,
    flush,
    dropMine() { conflict = false; dirty = false; viewDirty = false; kept = null; say("idle"); settle(); },
    keepBoth,
    drop() { unset(); gone = true; dirty = false; viewDirty = false; return inflight ?? Promise.resolve(); },
    undrop() { gone = false; settle(); },
    forget() { unset(); gone = true; dirty = false; viewDirty = false; conflict = false; kept = null; source = null; release?.(); release = null; tellAll(); },
  };
}
