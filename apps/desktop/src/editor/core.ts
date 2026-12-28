// The editor without React: CodeMirror, the two modes, keys, and text in and out.
import { history, historyKeymap, defaultKeymap, undo, redo, undoDepth, redoDepth, insertNewline } from "@codemirror/commands";
import { Compartment, EditorSelection, EditorState, Prec, StateEffect, StateField, Transaction } from "@codemirror/state";
import { Decoration, EditorView, drawSelection, keymap, placeholder } from "@codemirror/view";
import { openSearchPanel, search, searchKeymap } from "@codemirror/search";
import { blockFrom, blockIndexAt, blockTo, frontMatterEnd } from "./blocks.ts";
import { deleteLetter, enter, indentItem, intoTable, setHeading, toggleInline, toggleTaskHere, typeBeside } from "./commands.ts";
import { visualField } from "./decorate.ts";
import { closeSource, openSource } from "./lineEndings.ts";
import type { Opened } from "./lineEndings.ts";
import { trackedField } from "./plugins.ts";
import { blocksField, blocksOf, eolField, hostFacet, hostOf, redraw, startEols } from "./state.ts";
import type { EditorHost, EditorMode } from "./types.ts";

export interface CoreOptions {
  parent: HTMLElement;
  value: string;
  mode: EditorMode;
  host: { current: EditorHost };
  /** Show the properties at the top of the file in Visual too. Off: they are hidden there and cannot be changed there. */
  showProperties?: boolean;
  readOnly?: boolean;
  label?: string;
  placeholder?: string;
  /** Called after every change of text, selection or focus. */
  onUpdate?(change: { doc: boolean; selection: boolean; focus: boolean; typed: boolean }): void;
  /** Keys a window of ours wants first: "ArrowDown", "ArrowUp", "Enter", "Tab", "Escape". True when it used the key. */
  onKey?(key: string): boolean;
  onSave?(): void;
  onLink?(): void;
}

export interface Core {
  view: EditorView;
  getValue(): string;
  setValue(value: string): void;
  isDirty(): boolean;
  /** `saved`: the text that went to the file, when it is no longer the text on the screen. */
  markSaved(saved?: string): void;
  /** The properties at the top of the text, from the first `---` to the closing one. "" when there are none. */
  getProperties(): string;
  /** Replace the properties as one step that Undo takes back. The app's own header writes through this. */
  setProperties(properties: string): void;
  getMode(): EditorMode;
  setMode(mode: EditorMode): void;
  setReadOnly(readOnly: boolean): void;
  canUndo(): boolean;
  canRedo(): boolean;
  undo(): void;
  redo(): void;
  find(): void;
  redraw(): void;
  destroy(): void;
}

const setOpened = StateEffect.define<Opened>();
const openedField = StateField.define<{ opened: Opened; saved: string }>({
  create: () => { const opened = openSource(""); return { opened, saved: "" }; },
  update: (value, tr) => {
    for (const effect of tr.effects) if (effect.is(setOpened)) return { opened: effect.value, saved: effect.value.text };
    return value;
  },
});

/** Each shown line finds its own direction; code is always left to right. */
const lineDirection = EditorView.decorations.of((view) => {
  const blocks = blocksOf(view.state);
  const auto = Decoration.line({ attributes: { dir: "auto" } });
  return Decoration.set(view.viewportLineBlocks.flatMap((line) => {
    const block = blocks[blockIndexAt(blocks, line.from)];
    return block && block.node.kind === "pre" && blockTo(block) >= line.from && blockFrom(block) <= line.from ? [] : [auto.range(line.from)];
  }), true);
});

export function createCore(options: CoreOptions): Core {
  const mode = new Compartment();
  const editable = new Compartment();
  let current = options.mode;
  const key = (name: string) => () => options.onKey?.(name) ?? false;
  const visualOnly = (run: (view: EditorView) => boolean) => (view: EditorView) => current === "visual" && run(view);

  const visual = () => {
    const field = visualField(!!options.showProperties);
    return [
      field,
      EditorView.editorAttributes.of({ class: "cfe-visual" }),
      EditorView.inputHandler.of((view, from, to, text) => typeBeside(view, from, to, text)),
      // The hidden properties stay as they are, whatever is selected and deleted around them.
      options.showProperties ? [] : EditorState.changeFilter.of((tr) => {
        const front = tr.startState.field(blocksField).blocks[0];
        if (!front?.front || tr.annotation(Transaction.userEvent) === undefined) return true;
        return [0, blockTo(front)];
      }),
    ];
  };
  const source = () => [EditorView.editorAttributes.of({ class: "cfe-source" })];
  const modeOf = (which: EditorMode) => which === "visual" ? visual() : source();
  const access = (readOnly: boolean) => [EditorState.readOnly.of(readOnly), EditorView.editable.of(!readOnly)];

  const opened = openSource(options.value);
  const start = (text: Opened) => EditorState.create({
    doc: text.text,
    extensions: [
      hostFacet.of(options.host),
      openedField.init(() => ({ opened: text, saved: text.text })),
      startEols(text.eols),
      blocksField,
      trackedField,
      history(),
      drawSelection(),
      EditorView.lineWrapping,
      EditorView.perLineTextDirection.of(true),
      lineDirection,
      search({ top: true }),
      placeholder(options.placeholder ?? ""),
      EditorView.contentAttributes.of({ "aria-label": options.label ?? "Note text. Type / to insert a heading, list, table and more",
        "aria-multiline": "true", spellcheck: "false", autocapitalize: "sentences" }),
      editable.of(access(!!options.readOnly)),
      mode.of(modeOf(current)),
      Prec.highest(keymap.of([
        { key: "ArrowDown", run: key("ArrowDown") }, { key: "ArrowUp", run: key("ArrowUp") }, { key: "Enter", run: key("Enter") },
        { key: "Tab", run: key("Tab") }, { key: "Escape", run: key("Escape") },
      ])),
      keymap.of([
        { key: "Mod-s", run: () => { options.onSave?.(); return true; }, preventDefault: true },
        { key: "Mod-k", run: () => { options.onLink?.(); return true; }, preventDefault: true },
        { key: "Mod-b", run: (view) => toggleInline(view, "strong") },
        { key: "Mod-i", run: (view) => toggleInline(view, "em") },
        { key: "Mod-Shift-x", run: (view) => toggleInline(view, "strike") },
        { key: "Mod-Shift-h", run: (view) => toggleInline(view, "mark") },
        { key: "Mod-e", run: (view) => toggleInline(view, "code") },
        ...[1, 2, 3, 4].map((level) => ({ key: "Mod-Alt-" + level, run: (view: EditorView) => setHeading(view, level) })),
        { key: "Mod-Alt-0", run: (view) => setHeading(view, 0) },
        { key: "Mod-Enter", run: toggleTaskHere },
        { key: "Enter", run: (view) => current === "visual" ? enter(view) : insertNewline(view), shift: (view) => current === "visual" ? enter(view, true) : insertNewline(view) },
        { key: "Backspace", run: visualOnly((view) => deleteLetter(view, false)) },
        { key: "Delete", run: visualOnly((view) => deleteLetter(view, true)) },
        { key: "Tab", run: (view) => indentItem(view, false), shift: (view) => indentItem(view, true) },
        { key: "ArrowDown", run: visualOnly((view) => intoTable(view, true)) },
        { key: "ArrowUp", run: visualOnly((view) => intoTable(view, false)) },
        ...searchKeymap, ...historyKeymap, ...defaultKeymap,
      ]),
      EditorView.updateListener.of((update) => {
        if (!update.docChanged && !update.selectionSet && !update.focusChanged) return;
        options.onUpdate?.({ doc: update.docChanged, selection: update.selectionSet, focus: update.focusChanged,
          typed: update.transactions.some((tr) => tr.isUserEvent("input.type") || tr.isUserEvent("delete")) });
      }),
    ],
  });

  const view = new EditorView({ parent: options.parent, state: start(opened) });
  const value = () => {
    const { opened: from } = view.state.field(openedField);
    return closeSource(view.state.doc.toString(), view.state.field(eolField).eols, from);
  };
  return {
    view,
    getValue: value,
    setValue(next) { view.setState(start(openSource(next))); },
    isDirty: () => view.state.doc.toString() !== view.state.field(openedField).saved,
    markSaved(saved) {
      // What was saved is the new starting point: an untouched note is again written back as it is.
      // Words typed while the save was under way are not part of it: they stay unsaved.
      const text = openSource(saved ?? value());
      view.dispatch({ effects: setOpened.of(text) });
    },
    getProperties() { const text = view.state.doc.toString(); return text.slice(0, frontMatterEnd(text)); },
    setProperties(next) {
      const text = view.state.doc.toString(), end = frontMatterEnd(text);
      if (text.slice(0, end) === next) return;
      // Not a user event: the filter that guards the hidden properties in Visual lets it through.
      view.dispatch({ changes: { from: 0, to: end, insert: end || !next ? next : next + "\n\n" } });
    },
    getMode: () => current,
    setMode(next) {
      if (next === current) return;
      current = next;
      view.dispatch({ effects: mode.reconfigure(modeOf(next)) });
      // Marks that were hidden may hold the caret: the text and the place stay, the view follows.
      view.dispatch({ selection: EditorSelection.create([view.state.selection.main]), effects: EditorView.scrollIntoView(view.state.selection.main.head, { y: "center" }) });
      view.focus();
    },
    setReadOnly(readOnly) { view.dispatch({ effects: editable.reconfigure(access(readOnly)) }); },
    canUndo: () => undoDepth(view.state) > 0,
    canRedo: () => redoDepth(view.state) > 0,
    undo() { undo(view); view.focus(); },
    redo() { redo(view); view.focus(); },
    find() { openSearchPanel(view); },
    redraw() { view.dispatch({ effects: redraw.of(null) }); },
    destroy() { view.destroy(); },
  };
}

export { hostOf };
