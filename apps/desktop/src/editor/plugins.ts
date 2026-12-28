// Running a plugin's editor command, as plan/plugin-structure.md A5 sets out. The plugin sees the text it
// was given and nothing else; its answer replaces that text or goes after it, in one step that one undo takes back.
import { isolateHistory } from "@codemirror/commands";
import { StateEffect, StateField } from "@codemirror/state";
import type { EditorView } from "@codemirror/view";
import { blockFrom, blockIndexAt, blockTo } from "./blocks.ts";
import { blocksOf } from "./state.ts";
import type { CommandResult, PluginCommand } from "./types.ts";

export const LIMITS = { input: 256 * 1024, output: 1024 * 1024, time: 5000, cancelAfter: 500 };

interface Tracked { from: number; to: number; }
const track = StateEffect.define<Tracked | null>();
/** The text a running command was given, moved along with edits made elsewhere while it runs. */
export const trackedField = StateField.define<Tracked | null>({
  create: () => null,
  update(value, tr) {
    for (const effect of tr.effects) if (effect.is(track)) return effect.value;
    if (!value || !tr.docChanged) return value;
    return { from: tr.changes.mapPos(value.from, 1), to: Math.max(tr.changes.mapPos(value.from, 1), tr.changes.mapPos(value.to, -1)) };
  },
});

export interface RunUi {
  /** A command is running and may be cancelled, or null when none is. */
  busy(state: { name: string; cancel(): void } | null): void;
  say(message: string): void;
  /** A message with things to do about it. */
  offer(message: string, actions: { label: string; run(): void }[]): void;
}

const bytes = (text: string) => new TextEncoder().encode(text).length;
const running = new WeakSet<EditorView>();

function check(result: unknown): CommandResult | null {
  if (!result || typeof result !== "object") return null;
  const keys = Object.keys(result);
  if (keys.length !== 1) return null;
  const value = result as Record<string, unknown>;
  if (typeof value.nothing === "string" || typeof value.error === "string") return value as CommandResult;
  const edit = value.edit as Record<string, unknown> | undefined;
  if (!edit || typeof edit !== "object" || Object.keys(edit).length !== 1) return null;
  return typeof edit.replace === "string" || typeof edit.insertAfter === "string" ? value as CommandResult : null;
}

export async function runPluginCommand(view: EditorView, command: PluginCommand, ui: RunUi): Promise<void> {
  const name = command.plugin.name;
  if (running.has(view)) return ui.say("Another plugin command is still working.");
  const { state } = view;
  const blocks = blocksOf(state);
  const { main } = state.selection;
  let from = main.from, to = main.to, block = "document";
  const index = blockIndexAt(blocks, main.head);
  const top = blocks[index] && blockTo(blocks[index]!) >= main.head && !blocks[index]!.front ? blocks[index] : undefined;
  const kind = top?.node.kind;
  const blockName = kind === "p" ? "paragraph" : kind === "ul" || kind === "ol" ? "list" : kind === "pre" ? "code" : kind ?? "paragraph";
  if (command.input === "block") {
    if (!top) return ui.say("Put the cursor in the text " + name + " should work on.");
    from = blockFrom(top); to = blockTo(top); block = blockName;
  } else if (command.input === "document") {
    from = blocks[0]?.front ? Math.min(state.doc.length, blockTo(blocks[0]) + 1) : 0;
    to = state.doc.length;
  } else block = blockName;
  const text = state.sliceDoc(from, to);
  if (bytes(text) > LIMITS.input) return ui.say("That is too much text for " + name + ". Select less.");

  running.add(view);
  view.dispatch({ effects: track.of({ from, to }) });
  const abort = new AbortController();
  let ended: "cancel" | "time" | undefined;
  let timeout: ReturnType<typeof setTimeout> | undefined;
  let showCancel: ReturnType<typeof setTimeout> | undefined;
  function beginExecution() {
    if (timeout !== undefined) return;
    timeout = setTimeout(() => { ended = "time"; abort.abort(); }, LIMITS.time);
    showCancel = setTimeout(() => ui.busy({ name, cancel() { ended = "cancel"; abort.abort(); } }), LIMITS.cancelAfter);
  }
  if (!command.waitsForUser) beginExecution();
  const stopped = new Promise<never>((_, reject) => abort.signal.addEventListener("abort", () => reject(new Error("stopped"))));
  const direction = view.textDirectionAt(Math.min(from, state.doc.length)) === 1 ? "rtl" : "ltr";
  let result: CommandResult | null = null;
  let failed = false;
  try {
    result = check(await Promise.race([command.run({ input: command.input, text, block, direction, signal: abort.signal, beginExecution }), stopped]));
  } catch { failed = true; }
  clearTimeout(timeout);
  clearTimeout(showCancel);
  ui.busy(null);
  running.delete(view);
  const again = { label: "Run again", run: () => { void runPluginCommand(view, command, ui); } };
  // The editor may have closed while the plugin worked.
  if (!view.dom.isConnected) return;
  const now = view.state.field(trackedField, false) ?? null;
  view.dispatch({ effects: track.of(null) });
  if (ended === "cancel") return;
  if (ended === "time") return ui.offer(name + " took too long and was stopped.", [again]);
  if (failed || !result) return ui.offer(name + " gave an answer ClipCatcher does not understand.", [again]);
  if ("error" in result) return ui.offer(name + ": " + result.error, [again]);
  if ("nothing" in result) return ui.say(result.nothing);
  const answer = "replace" in result.edit ? result.edit.replace : result.edit.insertAfter;
  if (bytes(answer) > LIMITS.output) return ui.say(name + " gave back too much text. Nothing was changed.");
  if (!now || view.state.sliceDoc(now.from, now.to) !== text) {
    return ui.offer("The text changed while " + name + " was working.", [again, { label: "Copy the result", run() {
      navigator.clipboard.writeText(answer).then(() => ui.say("Copied."), () => ui.say("The result could not be copied."));
    } }]);
  }
  const clean = answer.replace(/\r\n?/g, "\n");
  if ("replace" in result.edit) {
    // Undo goes back to the words as they were selected, also when the caret has moved on since.
    view.dispatch({ selection: { anchor: now.from, head: now.to } });
    view.dispatch({ changes: { from: now.from, to: now.to, insert: clean }, selection: { anchor: now.from, head: now.from + clean.length },
      annotations: isolateHistory.of("full"), userEvent: "input.plugin", scrollIntoView: true });
  } else {
    // After the block the text is in, as a block of its own.
    const all = blocksOf(view.state);
    const holder = all[blockIndexAt(all, now.to)];
    const inBlock = !!holder && blockTo(holder) >= now.to;
    const line = view.state.doc.lineAt(now.to);
    const at = inBlock ? blockTo(holder!) : line.to;
    // On an empty line the answer takes that line; otherwise it goes below the block, one empty line apart.
    const lead = inBlock || line.text.trim() ? "\n\n" : line.number === 1 || !view.state.doc.line(line.number - 1).text.trim() ? "" : "\n";
    const tail = view.state.sliceDoc(at, at + 2) === "\n\n" || at >= view.state.doc.length ? "" : "\n";
    view.dispatch({ changes: { from: at, insert: lead + clean + tail }, selection: { anchor: at + lead.length, head: at + lead.length + clean.length },
      annotations: isolateHistory.of("full"), userEvent: "input.plugin", scrollIntoView: true });
  }
  view.focus();
}
