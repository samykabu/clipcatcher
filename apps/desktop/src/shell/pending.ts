// Whatever is unsaved is registered here until it is written or the person has dropped it: the draft of
// an open edit, canvas changes that wait for their turn. Who registers is the owner of that work, not the
// page that happens to be on the screen: a canvas whose page was left stays here until its last write is
// through. The window asks all of them before the vault closes (lock, switch, quit), and answers the app
// only when every one has answered. Writing must never throw: an owner reports its own failures.
export interface Pending {
  /**
   * Write now what is not written yet. Answers true when nothing of this owner is unwritten any more,
   * false when something could not be put into the vault. `last`: the vault closes after this, there
   * is no later chance; a write that fails is tried once more before the answer. `discard`: work that was
   * marked may be dropped now instead of written; without it, marked work is written like any other.
   */
  flush(last: boolean, discard?: boolean): Promise<boolean>;
  /** The person said "discard" at a lock or switch, for the work as it is at this moment. */
  mark?(): void;
  /** The last flush would drop this work instead of writing it (it is marked and untouched since). */
  discards?(): boolean;
  /** That lock or switch did not happen: nothing is to be discarded any more. */
  unmark?(): void;
}
const all = new Set<Pending>();

/** Call the answer to take it back, when the work is written or dropped. */
export function addPending(entry: Pending): () => void {
  all.add(entry);
  return () => { all.delete(entry); };
}
/**
 * Everything that waits is written. Resolves when all of it has answered: true when all of it is in the
 * vault, false when anything is still unwritten (or a marked draft could not be dropped). The window
 * passes that on to the app, which keeps the vault open for a Quit, lock or switch the person asked for.
 */
export async function flushPending(last = false, anyway = false): Promise<boolean> {
  const ask = (entries: Pending[], discard: boolean): Promise<boolean> =>
    Promise.allSettled(entries.map((entry) => { try { return entry.flush(last, discard); } catch (error) { return Promise.reject(error); } }))
      .then((answers) => answers.every((answer) => answer.status === "fulfilled" && answer.value !== false));
  const entries = [...all];
  if (!last) return ask(entries, false);
  // Dropping is the one thing here that cannot be taken back, so it comes last and only when the closing
  // will happen: when every other write is in the vault, or when the app closes whatever the answer
  // (`anyway`, "Close anyway"). If something could not be written the app keeps the vault open, and the
  // marked edits are then written like the others, so an editor that stays has its draft.
  const dropping = entries.filter((entry) => { try { return !!entry.discards?.(); } catch { return false; } });
  const written = await ask(entries.filter((entry) => !dropping.includes(entry)), false);
  const dropped = await ask(dropping, written || anyway);
  return written && dropped;
}
/**
 * "Discard and lock", "Discard and switch": the unsaved edits of this moment are dropped by the last flush,
 * when the vault really closes, and not before. Until then they stay kept, so a lock that is given up
 * (work is still running, "Stay") leaves every edit with its draft. `unmarkDiscard` is called when the lock
 * or switch is over, whichever way: an edit whose draft the last flush dropped, and whose editor is still
 * there because the vault stayed open after all, is written again at once.
 */
export const markDiscard = (): void => { for (const entry of all) entry.mark?.(); };
export const unmarkDiscard = (): void => { for (const entry of all) entry.unmark?.(); };
