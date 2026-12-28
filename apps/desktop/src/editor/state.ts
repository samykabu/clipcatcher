// What the editor keeps beside CodeMirror's text: the file's line endings, the parsed blocks,
// and the callbacks the app gave us.
import { Facet, StateEffect, StateField } from "@codemirror/state";
import type { EditorState, Transaction } from "@codemirror/state";
import { parseBlocks, updateBlocks } from "./blocks.ts";
import type { Block } from "./blocks.ts";
import { commonEol, mapEols } from "./lineEndings.ts";
import type { BreakChange } from "./lineEndings.ts";
import type { EditorHost } from "./types.ts";

/** The app's callbacks. One object for the editor's life; its `current` is replaced as props change. */
export const hostFacet = Facet.define<{ current: EditorHost }, { current: EditorHost }>({
  combine: (values) => values[0] ?? { current: {} },
});

/** Draw everything again: a picture arrived, or the previews changed. */
export const redraw = StateEffect.define<null>();

export const eolField = StateField.define<{ eols: readonly string[]; fallback: string }>({
  create: () => ({ eols: [], fallback: "\n" }),
  update(value, tr) {
    if (!tr.docChanged) return value;
    const changes: BreakChange[] = [];
    const before = tr.startState.doc;
    tr.changes.iterChanges((fromA, toA, _fromB, _toB, inserted) => {
      const line = before.lineAt(fromA).number - 1;
      changes.push({ line, removed: before.lineAt(toA).number - 1 - line, added: inserted.lines - 1 });
    });
    const eols = mapEols(value.eols, changes, value.fallback);
    return eols === value.eols ? value : { eols, fallback: value.fallback };
  },
});

export const startEols = (eols: readonly string[]) => eolField.init(() => ({ eols, fallback: commonEol(eols) }));

export interface Parsed {
  blocks: readonly Block[];
  /** The part parsed in the last step, or null when nothing changed. */
  from: number;
  to: number;
  changed: boolean;
}

export const blocksField = StateField.define<Parsed>({
  create: (state) => ({ blocks: parseBlocks(state.doc.toString()), from: 0, to: state.doc.length, changed: true }),
  update(value, tr) {
    if (!tr.docChanged) return value.changed ? { ...value, changed: false } : value;
    let from = Infinity, oldTo = 0, newTo = 0;
    tr.changes.iterChangedRanges((fromA, toA, _fromB, toB) => {
      from = Math.min(from, fromA);
      oldTo = Math.max(oldTo, toA);
      newTo = Math.max(newTo, toB);
    });
    const doc = tr.newDoc;
    const result = updateBlocks(value.blocks, (a, b) => doc.sliceString(a, b), doc.length, from, oldTo, newTo);
    return { blocks: result.blocks, from: result.from, to: result.to, changed: true };
  },
});

export const blocksOf = (state: EditorState) => state.field(blocksField).blocks;
export const hostOf = (state: EditorState) => state.facet(hostFacet).current;
export const isRedraw = (tr: Transaction) => tr.effects.some((effect) => effect.is(redraw));
