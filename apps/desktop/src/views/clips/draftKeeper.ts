// Keeps the unsaved edit of one clip in the vault while it is typed. The text is written shortly after
// the typing stops and at the latest every few seconds while it goes on, one write after the other, so
// the vault never holds an older text after a newer one. A write that fails is tried again. The draft
// goes when the person saves, discards or keeps both, and only then; nothing here reads a clip.
// No React and no hub in this file: ClipEdit.tsx gives it the editor and the commands.

/** The edit as it is now. */
export interface EditNow<Revision> { text: string; markdown: string; baseRevision: Revision }
export interface KeeperOptions<Revision> {
  /** The name of this edit's draft. One per edit; an edit that continues a kept draft keeps its name. */
  id: string;
  /** The edit now; null when nothing is unsaved; undefined when the editor cannot be read (it is gone). */
  read(): EditNow<Revision> | null | undefined;
  keep(draft: EditNow<Revision> & { draft: string }): Promise<unknown>;
  drop(draft: string): Promise<unknown>;
  /** The vault already holds this edit under `id` (it was kept before and is being continued). */
  stored?: EditNow<Revision> | null;
  /** True while the last write failed and is waiting for its next try, false once one worked. */
  onProblem?(failing: boolean): void;
  /** Milliseconds after the last change, and the longest time a change may wait. */
  quiet?: number;
  atMost?: number;
  timers?: { set(run: () => void, ms: number): unknown; clear(timer: unknown): void };
}
export interface DraftKeeper {
  /** The text changed. */
  changed(): void;
  /**
   * Write now what is not written yet. Never rejects. True when the vault holds the edit as it is (or
   * nothing is unsaved), false when it could not be written. `last`: the vault closes after this; a write
   * that fails is tried once more, and an edit the person marked for discarding, and has not touched
   * since, is dropped instead of written; false when the vault did not drop it, because the draft would
   * come back after the unlock. `discard: false`: the closing will not happen (something else could not be
   * written), so a marked edit is written like any other.
   */
  flush(last?: boolean, discard?: boolean): Promise<boolean>;
  /** "Discard" was said at a lock or switch, for the edit as it is now. It takes effect in the last flush. */
  mark(): void;
  /** The last flush would drop this edit instead of writing it: it is marked and untouched since. */
  discards(): boolean;
  /**
   * That lock or switch did not happen, or is over. If the editor is still there and the vault does not
   * have its edit (the last flush dropped the draft, or the last words were never written), the edit is
   * written at once, not at the next key: now, or when a deletion that is still on its way has ended. The
   * order of the two does not matter. A write that fails is tried again, as always.
   */
  unmark(): void;
  /**
   * The person has decided about the edit (saved, dropped, kept as a copy, thrown away at a lock): its
   * draft goes. False when the vault did not drop it: the draft is still there and the choice must stay
   * open. What is still unsaved in the editor afterwards is kept again by the next write, so an editor
   * that stays on the screen never stands without a draft.
   */
  acknowledge(): Promise<boolean>;
  /** The editor is gone. Nothing is written or dropped after this, until `start`. */
  stop(): void;
  /** The editor is there (again). */
  start(): void;
}

const keyOf = (edit: EditNow<unknown>) => JSON.stringify([edit.text, edit.baseRevision]);

export function draftKeeper<Revision>(options: KeeperOptions<Revision>): DraftKeeper {
  const quiet = options.quiet ?? 700, atMost = options.atMost ?? 3000;
  const timers = options.timers ?? { set: (run, ms) => setTimeout(run, ms), clear: (timer) => clearTimeout(timer as ReturnType<typeof setTimeout>) };
  /** What the vault holds under our name, as far as we know. null: nothing. */
  let stored: string | null = options.stored ? keyOf(options.stored) : null;
  /** The edit as it was when the person said "discard" at a lock. Words typed after that are not meant. */
  let marked: string | null = null;
  let soon: unknown = null, latest: unknown = null, retry: unknown = null;
  let queue: Promise<void> = Promise.resolve();
  let stopped = false, failing = false;
  /**
   * The last flush is throwing the marked edit away, or has: from its start until the mark is taken back
   * or the vault refuses the deletion. Meanwhile that edit, unchanged, is not written again by anything
   * (the window may be hidden to the tray at that moment, which asks for an ordinary write).
   */
  let discarding = false;
  /** The edit on the screen is the one being thrown away. */
  const thrownAway = (edit: EditNow<Revision>) => discarding && keyOf(edit) === marked;
  /** The vault has the edit as it is now, or there is nothing to have, or it is being thrown away. */
  const written = () => {
    const edit = stopped ? undefined : options.read();
    return edit === undefined || (edit === null ? stored === null : keyOf(edit) === stored || thrownAway(edit));
  };

  const unset = () => {
    if (soon !== null) timers.clear(soon);
    if (latest !== null) timers.clear(latest);
    if (retry !== null) timers.clear(retry);
    soon = latest = retry = null;
  };
  const problem = (now: boolean) => { if (now !== failing) { failing = now; options.onProblem?.(now); } };
  const write = async (): Promise<void> => {
    if (stopped) return;
    const now = options.read();
    if (now === undefined) return;
    try {
      if (now === null) {
        // Back to what the file says, for example by Undo: there is nothing to keep any more.
        if (stored !== null) { await options.drop(options.id); stored = null; }
      } else {
        const key = keyOf(now);
        if (key !== stored && !thrownAway(now)) { await options.keep({ ...now, draft: options.id }); stored = key; }
      }
      problem(false);
    } catch {
      // A locked or changed vault ends the edit by other means; anything else is tried again.
      if (!stopped) { problem(true); if (retry === null) retry = timers.set(() => { retry = null; void enqueue(write); }, atMost); }
    }
  };
  const enqueue = (work: () => Promise<void>): Promise<void> => { queue = queue.then(work, work); return queue; };
  /**
   * The rule of this file: while the editor is there and the vault does not have its edit as it is, a
   * write is on its way or has its time set. Whoever takes the timers away (`unset`) and then does not
   * write, or fails, calls this.
   */
  const ensure = () => {
    if (stopped || written() || soon !== null || latest !== null || retry !== null) return;
    retry = timers.set(() => { retry = null; void enqueue(write); }, atMost);
  };
  const end = (): Promise<boolean> => {
    unset();
    let dropped = true;
    return enqueue(async () => {
      if (stopped) return;
      try { await options.drop(options.id); stored = null; problem(false); } catch { dropped = false; }
    }).then(() => {
      // The draft is still there, and the editor may hold newer words whose write was just called off.
      if (!dropped) ensure();
      return dropped;
    });
  };
  const discards = () => { if (marked === null || stopped) return false; const now = options.read(); return !!now && keyOf(now) === marked; };
  return {
    changed() {
      if (stopped) return;
      if (soon !== null) timers.clear(soon);
      soon = timers.set(() => { soon = null; if (latest !== null) { timers.clear(latest); latest = null; } void enqueue(write); }, quiet);
      if (latest === null) latest = timers.set(() => { latest = null; void enqueue(write); }, atMost);
    },
    flush(last = false, discard = true) {
      // Dropping what the person threw away. A drop that fails leaves the draft, which loses nothing but
      // is not what was asked for: the answer says so, and the closing is held like for any failed write.
      if (last && discard && discards()) {
        const mine = marked;
        discarding = true;
        return end().then((dropped) => {
          // Refused: the closing will not happen for this, so the edit is unsaved work like any other
          // again, unless a later attempt has started its own deletion meanwhile.
          if (!dropped && marked === mine) { discarding = false; ensure(); }
          return dropped;
        });
      }
      unset();
      return enqueue(write).then(() => written() || !last ? written() : enqueue(write).then(written));
    },
    mark() { const now = options.read(); marked = now ? keyOf(now) : null; discarding = false; },
    discards,
    unmark() {
      marked = null;
      discarding = false;
      // The vault stayed open and the editor with it: it never stands without its draft. The write takes
      // its turn behind a deletion that still runs, so it does not matter which of the two ends first, and
      // it writes nothing when the vault has the edit already.
      if (!stopped) void enqueue(write);
    },
    acknowledge: end,
    stop() { stopped = true; discarding = false; unset(); },
    start() { stopped = false; },
  };
}
