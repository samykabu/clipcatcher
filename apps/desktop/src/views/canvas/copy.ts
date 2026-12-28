// "Keep both": the changes of a conflict become a canvas of their own. The hub makes a canvas in two steps,
// the empty canvas with its name and then its content, and the second can fail when the first worked. An
// empty canvas must not stay in the library for that, and trying again must not make a second one: the one
// that was made is taken back, and if that fails too it is remembered and filled by the next try.
// The canvas is in the library from the moment it is made, so another pane can open it and save to it. Then
// it is theirs: a write of ours that meets a conflict there never deletes or fills it, and before a canvas
// is taken back it is read, and deleted only while it is still the empty one that was made. The delete names
// the revision that was read, so a save that arrives between the look and the delete keeps the canvas.
// No React and no hub in this file: CanvasPage.tsx gives it the commands.

export interface CopyCommands<S> {
  /** A new, empty canvas with this name. Rejects with the code "already_exists" when the name is taken. */
  create(name: string): Promise<{ id: string; name: string; revision: number }>;
  save(canvas: S, expectedRevision: number): Promise<unknown>;
  /** The canvas as the vault has it now. `empty`: nothing is on it. */
  read(id: string): Promise<{ name: string; revision: number; empty: boolean }>;
  /**
   * Deletes the canvas if it still has this revision; rejects with the code "conflict", and deletes nothing,
   * when somebody has saved to it meanwhile. Only called after `read` showed our empty canvas.
   */
  remove(id: string, expectedRevision: number): Promise<unknown>;
  /** The error code of a rejection. */
  code(reason: unknown): string;
}

/** Answers the function that saves a canvas as a copy of its own, under a free name, and answers that name. */
export function recoveryCopy<S extends { id: string; name: string }>(commands: CopyCommands<S>): (canvas: S) => Promise<string> {
  /** A canvas an earlier try made and could neither fill nor take back. It is empty and it is ours. */
  let spare: { id: string; name: string; revision: number } | null = null;
  const create = async (name: string) => {
    // A name that is free: "… (my changes)", then "… (my changes 2)" and so on.
    for (let n = 1; ; n++) {
      try { return await commands.create(`${name} (my changes${n > 1 ? " " + n : ""})`); }
      catch (reason) { if (commands.code(reason) !== "already_exists" || n >= 9) throw reason; }
    }
  };
  /**
   * A canvas of ours whose content could not be written is taken back, if it still is what was made. When
   * it cannot be read or deleted it is remembered for the next try; when it is gone or changed it is
   * forgotten and left alone.
   */
  const takeBack = async (target: { id: string; name: string; revision: number }) => {
    spare = target;
    try {
      const now = await commands.read(target.id);
      if (now.revision !== target.revision || now.name !== target.name || !now.empty) { spare = null; return; }
      await commands.remove(target.id, now.revision);
      spare = null;
    } catch (failed) {
      // Gone, or saved to between the look and the delete: either way no longer ours.
      const code = commands.code(failed);
      if (code === "not_found" || code === "conflict") spare = null;
    }
  };
  return async (canvas) => {
    for (let tries = 1; ; tries++) {
      const target = spare ?? await create(canvas.name);
      try {
        await commands.save({ ...canvas, id: target.id, name: target.name }, target.revision);
        spare = null;
        return target.name;
      } catch (reason) {
        const code = commands.code(reason);
        // Somebody has saved to the canvas (a conflict), or it is gone: fresh or remembered, it is no
        // longer ours to fill or to delete. Another one, a few times at most.
        if (code === "conflict" || code === "not_found") { spare = null; if (tries < 3) continue; throw reason; }
        await takeBack(target);
        throw reason;
      }
    }
  };
}
