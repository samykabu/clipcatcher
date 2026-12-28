// Every edit the toolbar, the slash menu and the keys can make, as changes to the Markdown text.
import { EditorSelection, findClusterBreak } from "@codemirror/state";
import type { ChangeSpec, EditorState, Line } from "@codemirror/state";
import type { EditorView } from "@codemirror/view";
import type { MarkdownNode } from "../views/markdownSource.ts";
import { blockFrom, blockIndexAt, blockTo, pathAt } from "./blocks.ts";
import type { Block } from "./blocks.ts";
import { blocksOf, hostOf } from "./state.ts";
import { focusTable, newTable, tableData } from "./table.ts";
import { fenceLine, toggleTask } from "./widgets.ts";

export type InlineKind = "strong" | "em" | "strike" | "mark" | "code";
const MARKS: Record<InlineKind, string> = { strong: "**", em: "*", strike: "~~", mark: "==", code: "`" };
const say = (view: EditorView, message: string) => { hostOf(view.state).ui?.say(message); return true; };

interface Found { node: MarkdownNode; base: number; from: number; to: number; }
const found = (node: MarkdownNode, base: number): Found => ({ node, base, from: base + node.start, to: base + node.end });

/** The innermost node of one of these kinds around a place. */
export function nodeAt(state: EditorState, at: number, kinds: readonly string[]): Found | null {
  const { base, path } = pathAt(blocksOf(state), at);
  for (let i = path.length - 1; i >= 0; i--) if (kinds.includes(path[i]!.kind)) return found(path[i]!, base);
  return null;
}

/** All nodes of these kinds that touch [from, to], in order. Does not look inside a node it returns. */
function nodesIn(state: EditorState, from: number, to: number, kinds: readonly string[], inside: readonly string[] = ["quote", "ul", "ol", "li"]): Found[] {
  const blocks = blocksOf(state);
  const out: Found[] = [];
  const walk = (node: MarkdownNode, base: number) => {
    if (base + node.end < from || base + node.start > to) return;
    if (kinds.includes(node.kind)) out.push(found(node, base));
    else if (inside.includes(node.kind)) node.children?.forEach((child) => walk(child, base));
  };
  for (let i = Math.max(0, blockIndexAt(blocks, from)); i < blocks.length && blockFrom(blocks[i]!) <= to; i++) {
    if (!blocks[i]!.front) walk(blocks[i]!.node, blocks[i]!.base);
  }
  return out;
}

/** The stretches of plain writing in [from, to]: one per line of each paragraph or heading, without their marks. */
function writing(state: EditorState, from: number, to: number): [number, number][] {
  const out: [number, number][] = [];
  for (const { node, base } of nodesIn(state, from, to, ["p", "heading"])) {
    const children = node.children ?? [];
    if (children.length === 1 && children[0]!.kind === "opaque") continue;
    let start: number | undefined;
    const close = (end: number) => {
      if (start === undefined) return;
      let a = Math.max(from, base + start), b = Math.min(to, base + end);
      const text = state.sliceDoc(a, Math.max(a, b));
      a += text.length - text.trimStart().length;
      b -= text.length - text.trimEnd().length;
      if (b > a) out.push([a, b]);
      start = undefined;
    };
    for (const child of children) {
      if (child.kind === "soft" || child.kind === "break") close(child.start);
      else start ??= child.start;
    }
    close(children.at(-1)?.end ?? node.end);
  }
  return out;
}

/** Which inline styles and which kind of block the caret is in, for the toolbar. */
export function describe(state: EditorState) {
  const { head, from, to } = state.selection.main;
  const { path } = pathAt(blocksOf(state), head);
  const kinds = new Set(path.map(({ kind }) => kind));
  const item = [...path].reverse().find(({ kind }) => kind === "li");
  const list = item ? [...path].reverse().find(({ kind }) => kind === "ul" || kind === "ol") : undefined;
  const heading = path.find(({ kind }) => kind === "heading");
  const quote = [...path].reverse().find(({ kind }) => kind === "quote");
  const block = kinds.has("pre") ? "Code block" : kinds.has("table") ? "Table" : heading ? "Heading " + heading.level
    : item ? (item.checked !== undefined ? "Task list" : list?.kind === "ol" ? "Numbered list" : "Bullet list")
    : quote ? (quote.callout ? "Callout" : "Quote") : "Paragraph";
  return {
    block, level: heading?.level ?? 0, selected: from !== to,
    strong: kinds.has("strong"), em: kinds.has("em"), strike: kinds.has("strike"), mark: kinds.has("mark"), code: kinds.has("code"),
    link: kinds.has("link") || kinds.has("wiki"), quote: !!quote && !quote.callout, callout: !!quote?.callout, pre: kinds.has("pre"),
    ul: !!item && item.checked === undefined && list?.kind === "ul", ol: !!item && item.checked === undefined && list?.kind === "ol",
    task: !!item && item.checked !== undefined, table: kinds.has("table"),
  };
}
export type Described = ReturnType<typeof describe>;

export function toggleInline(view: EditorView, kind: InlineKind): boolean {
  const { state } = view;
  const { from, to, empty, head } = state.selection.main;
  const around = nodeAt(state, from, [kind]);
  if (around && around.to >= to) {
    const width = around.node.marker!.length;
    view.dispatch({ changes: [{ from: around.from, to: around.from + width }, { from: around.to - width, to: around.to }], userEvent: "input.format" });
    return true;
  }
  if (nodeAt(state, head, ["pre"])) return say(view, "Text in a code block has no styles.");
  // With nothing selected the style goes on the word under the caret.
  const word = empty ? state.wordAt(head) : null;
  const ranges = empty ? (word ? writing(state, word.from, word.to).filter(([a, b]) => a === word.from && b === word.to) : []) : writing(state, from, to);
  if (!ranges.length) return say(view, "Select some text first.");
  const markText = MARKS[kind];
  const changes: ChangeSpec[] = ranges.flatMap(([a, b]) => [{ from: a, insert: markText }, { from: b, insert: markText }]);
  const first = ranges[0]![0], last = ranges.at(-1)![1];
  view.dispatch({ changes, userEvent: "input.format",
    selection: empty ? { anchor: head + markText.length }
      : EditorSelection.range(first + markText.length, last + markText.length * (ranges.length * 2 - 1)) });
  return true;
}

/** 0 makes a paragraph; the same level again does too. */
export function setHeading(view: EditorView, level: number): boolean {
  const { state } = view;
  const { from, to, head } = state.selection.main;
  const targets = nodesIn(state, from, to, ["p", "heading"]).filter(({ node }) =>
    !(node.kind === "p" && node.children?.length === 1 && node.children[0]!.kind === "opaque"));
  const prefix = level ? "#".repeat(level) + " " : "";
  if (!targets.length) {
    const line = state.doc.lineAt(head);
    if (line.text.trim() || !level) return say(view, "Put the cursor in a paragraph or heading first.");
    view.dispatch({ changes: { from: line.from, to: line.to, insert: prefix }, selection: { anchor: line.from + prefix.length }, userEvent: "input.block" });
    return true;
  }
  const same = level > 0 && targets.every(({ node }) => node.kind === "heading" && node.level === level);
  const next = same ? "" : prefix;
  const changes: ChangeSpec[] = targets.map(({ node, base, from: start, to: end }) => {
    if (node.kind === "p") return { from: start, insert: next };
    const text = state.sliceDoc(base + node.prefixEnd!, base + node.suffixStart!);
    return node.setext ? { from: start, to: end, insert: next + text }
      : [{ from: start, to: base + node.prefixEnd!, insert: next }, ...(next ? [] : [{ from: base + node.suffixStart!, to: end }])];
  });
  view.dispatch({ changes, userEvent: "input.block" });
  return true;
}

function topBlocks(state: EditorState, from: number, to: number): Block[] {
  const blocks = blocksOf(state);
  const out: Block[] = [];
  for (let i = Math.max(0, blockIndexAt(blocks, from)); i < blocks.length && blockFrom(blocks[i]!) <= to; i++) {
    if (!blocks[i]!.front && blockTo(blocks[i]!) >= from) out.push(blocks[i]!);
  }
  return out;
}

function lines(state: EditorState, from: number, to: number): Line[] {
  const out: Line[] = [];
  for (let number = state.doc.lineAt(from).number; number <= state.doc.lineAt(to).number; number++) out.push(state.doc.line(number));
  return out;
}

export function toggleQuote(view: EditorView, callout = false): boolean {
  const { state } = view;
  const { from, to, head } = state.selection.main;
  const blocks = topBlocks(state, from, to);
  if (!blocks.length) {
    const line = state.doc.lineAt(head);
    const text = callout ? "> [!note] Note\n> " : "> ";
    view.dispatch({ changes: { from: line.from, to: line.to, insert: text + line.text.trim() }, userEvent: "input.block",
      selection: { anchor: line.from + text.length + line.text.trim().length } });
    return true;
  }
  const start = blockFrom(blocks[0]!), end = blockTo(blocks.at(-1)!);
  const all = lines(state, start, end);
  if (blocks.every(({ node }) => node.kind === "quote")) {
    // Take one level of quote away. A callout's first line gives up its mark too.
    const changes = all.map((line) => {
      const mark = /^ {0,3}>[ \t]?(?:\[![A-Za-z]+\][+-]?[ \t]*)?/.exec(line.text);
      return { from: line.from, to: line.from + (mark?.[0].length ?? 0) };
    });
    view.dispatch({ changes, userEvent: "input.block" });
    return true;
  }
  const changes: ChangeSpec[] = all.map((line) => ({ from: line.from, insert: line.text ? "> " : ">" }));
  if (callout) changes.unshift({ from: start, insert: "> [!note] Note\n" });
  view.dispatch({ changes, userEvent: "input.block" });
  return true;
}

export type ListKind = "ul" | "ol" | "task";
export function toggleList(view: EditorView, kind: ListKind): boolean {
  const { state } = view;
  const { from, to, head } = state.selection.main;
  const targets = nodesIn(state, from, to, ["p", "li"], ["quote", "ul", "ol"]).filter(({ node, from: start }) =>
    node.kind === "li" ? state.doc.lineAt(start).to >= from : !(node.children?.length === 1 && node.children[0]!.kind === "opaque"));
  const mark = (index: number) => kind === "ol" ? index + 1 + ". " : kind === "task" ? "- [ ] " : "- ";
  if (!targets.length) {
    const line = state.doc.lineAt(head);
    if (line.text.trim()) return say(view, "Put the cursor in a paragraph first.");
    view.dispatch({ changes: { from: line.from, to: line.to, insert: mark(0) }, selection: { anchor: line.from + mark(0).length }, userEvent: "input.block" });
    return true;
  }
  const kindOf = ({ node, base, from: start }: Found): ListKind | null => node.kind !== "li" ? null
    : node.checked !== undefined ? "task" : /^\s*\d/.test(state.sliceDoc(start, base + node.prefixEnd!)) ? "ol" : "ul";
  const same = targets.every((target) => kindOf(target) === kind);
  const changes: ChangeSpec[] = [];
  targets.forEach((target, index) => {
    const { node, base, from: start, to: end } = target;
    if (node.kind === "li") {
      const markerFrom = start + (/^ */.exec(state.sliceDoc(start, base + node.prefixEnd!))?.[0].length ?? 0);
      changes.push({ from: markerFrom, to: base + (node.markEnd ?? node.prefixEnd!), insert: same ? "" : mark(index) });
    } else {
      const text = mark(index);
      lines(state, start, end).forEach((line, row) => changes.push({ from: row ? line.from : start, insert: row ? " ".repeat(text.length) : text }));
    }
  });
  view.dispatch({ changes, userEvent: "input.block" });
  return true;
}

/** Put a block on its own lines at the caret. `caret` is where the caret goes inside it; "after" puts it on a line below. */
export function insertBlock(view: EditorView, text: string, caret: number | "after" = text.length): number {
  const { state } = view;
  const { doc } = state;
  const { head } = state.selection.main;
  const line = doc.lineAt(head);
  const blank = (number: number) => number < 1 || number > doc.lines || !doc.line(number).text.trim();
  let from: number, to: number, before = "", after = "";
  if (!line.text.trim()) {
    from = line.from; to = line.to;
    if (!blank(line.number - 1)) before = "\n";
    if (!blank(line.number + 1)) after = "\n";
  } else {
    const block = topBlocks(state, head, head).at(-1);
    const end = doc.lineAt(block ? blockTo(block) : head);
    from = to = end.to;
    before = "\n\n";
    if (!blank(end.number + 1)) after = "\n";
  }
  if (caret === "after") after = after || doc.lineAt(to).number === doc.lines || !blank(doc.lineAt(to).number + 2) ? "\n\n" : "\n";
  const start = from + before.length;
  const anchor = caret === "after" ? start + text.length + (after === "\n\n" ? 2 : 1) : start + caret;
  view.dispatch({ changes: { from, to, insert: before + text + after }, selection: { anchor: Math.min(anchor, doc.length - (to - from) + before.length + text.length + after.length) },
    userEvent: "input.block", scrollIntoView: true });
  return start;
}

export function toggleCodeBlock(view: EditorView): boolean {
  const { state } = view;
  const { from, to, empty, head } = state.selection.main;
  const inside = nodeAt(state, head, ["pre"]);
  if (inside) {
    const first = state.doc.lineAt(inside.from), last = state.doc.lineAt(inside.to);
    if (first.number === last.number || !fenceLine.test(first.text)) return say(view, "This code is not between fences.");
    view.dispatch({ changes: [{ from: first.from, to: Math.min(state.doc.length, first.to + 1) }, { from: Math.max(first.to + 1, last.from - 1), to: last.to }],
      userEvent: "input.block" });
    return true;
  }
  if (empty) { insertBlock(view, "```\n\n```", 4); return true; }
  const first = state.doc.lineAt(from), last = state.doc.lineAt(to);
  const text = state.sliceDoc(first.from, last.to);
  const fence = "`".repeat(Math.max(3, ...[...text.matchAll(/`+/g)].map((run) => run[0].length + 1)));
  view.dispatch({ changes: [{ from: first.from, insert: fence + "\n" }, { from: last.to, insert: "\n" + fence }], userEvent: "input.block" });
  return true;
}

export function insertTable(view: EditorView, rows: number, columns: number): boolean {
  const at = insertBlock(view, newTable(rows, columns), 0);
  requestAnimationFrame(() => focusTable(view, at));
  return true;
}

export const insertRule = (view: EditorView) => { insertBlock(view, "---", "after"); return true; };

const linkText = (text: string) => text.replace(/([\\\[\]])/g, "\\$1");
const linkTarget = (target: string) => /[\s()<>]/.test(target) ? "<" + target.replace(/[<>]/g, encodeURIComponent) + ">" : target;

/** The link or picture around the selection, or the selection itself as a link to be. */
export function linkAt(state: EditorState, picture = false) {
  const { from, to } = state.selection.main;
  const around = nodeAt(state, from, picture ? ["image"] : ["link", "wiki"]);
  if (around && around.to >= to) {
    const { node, base } = around;
    const text = node.kind === "link" ? state.sliceDoc(around.from + 1, base + node.suffixStart!).replace(/\\([\\\[\]])/g, "$1") : node.text ?? "";
    return { from: around.from, to: around.to, text, target: node.target ?? "", existing: true, clip: node.kind === "wiki" };
  }
  return { from, to, text: picture ? "" : state.sliceDoc(from, to).replace(/\n+/g, " "), target: "", existing: false, clip: false };
}

export function applyLink(view: EditorView, range: { from: number; to: number }, text: string, target: string, picture = false) {
  const insert = (picture ? "!" : "") + "[" + linkText(text || (picture ? "" : target)) + "](" + linkTarget(target) + ")";
  view.dispatch({ changes: { from: range.from, to: range.to, insert }, selection: { anchor: range.from + insert.length }, userEvent: "input.link" });
  view.focus();
}

export function removeLink(view: EditorView, range: { from: number; to: number }, text: string) {
  view.dispatch({ changes: { from: range.from, to: range.to, insert: text }, selection: { anchor: range.from + text.length }, userEvent: "input.link" });
  view.focus();
}

/** The block a caret cannot be typed into: a table drawn as cells, a divider, or the fence lines of a code block. */
function fixedAt(state: EditorState, at: number) {
  const line = state.doc.lineAt(at);
  const around = nodeAt(state, at, ["pre", "hr", "table"]);
  if (!around) return null;
  if (around.node.kind === "hr") return { kind: "hr" as const, line, ...around };
  if (around.node.kind === "table") {
    const top = blocksOf(state)[blockIndexAt(blocksOf(state), at)];
    return top?.node === around.node && tableData(around.node, around.base, state.doc) ? { kind: "table" as const, line, ...around } : null;
  }
  const first = state.doc.lineAt(around.from), last = state.doc.lineAt(around.to);
  const closed = !(around.node.children?.length === 1 && around.node.children[0]!.kind === "opaque");
  if (!closed || first.number === last.number || !fenceLine.test(first.text)) return null;
  return { kind: line.number === first.number ? "open" as const : line.number === last.number ? "close" as const : "code" as const, line, first, last, ...around };
}

/** Typed text that would land in a drawn block goes beside it instead. */
export function typeBeside(view: EditorView, from: number, to: number, text: string): boolean {
  if (from !== to) return false;
  const { state } = view;
  const fixed = fixedAt(state, from);
  const put = (at: number, insert: string, caret: number) => {
    view.dispatch({ changes: { from: at, insert }, selection: { anchor: at + caret }, userEvent: "input.type", scrollIntoView: true });
    return true;
  };
  const front = blocksOf(state)[0];
  if (front?.front && from <= blockTo(front)) return put(blockTo(front), "\n\n" + text, 2 + text.length);
  if (!fixed || fixed.kind === "code") return false;
  if (fixed.kind === "open") {
    const empty = fixed.first.number + 1 === fixed.last.number;
    return put(fixed.first.to + 1, empty ? text + "\n" : text, text.length);
  }
  if (fixed.kind === "close") return put(fixed.last.to, "\n\n" + text, 2 + text.length);
  if (from === fixed.from) return put(fixed.from, text + "\n\n", text.length);
  return put(fixed.to, "\n\n" + text, 2 + text.length);
}

const quoteLead = /^(?:[ \t]*>[ \t]?)+/;

export function enter(view: EditorView, hard = false): boolean {
  let { state } = view;
  if (!state.selection.main.empty) {
    view.dispatch(state.replaceSelection(""));
    state = view.state;
  }
  const at = state.selection.main.head;
  const line = state.doc.lineAt(at);
  const put = (insert: string, from = at, to = at, caret = insert.length) => {
    view.dispatch({ changes: { from, to, insert }, selection: { anchor: from + caret }, userEvent: "input", scrollIntoView: true });
    return true;
  };
  const move = (anchor: number) => { view.dispatch({ selection: { anchor }, scrollIntoView: true }); return true; };
  // Leaving a list or a quote: its empty last line goes, and an empty line keeps what comes next apart from it.
  const leave = (from: number) => {
    const before = line.number > 1 && state.doc.line(line.number - 1).text.trim() ? "\n" : "";
    return put(before, from, line.to);
  };
  const fixed = fixedAt(state, at);
  if (fixed?.kind === "open") return fixed.first.number + 1 === fixed.last.number ? put("\n", fixed.first.to, fixed.first.to) : move(fixed.first.to + 1);
  if (fixed?.kind === "close" || fixed?.kind === "hr") return put("\n", line.to);
  if (fixed?.kind === "table") return at === fixed.from ? put("\n\n", at, at, 0) : put("\n\n", fixed.to);
  if (fixed?.kind === "code") return put("\n" + (/^[ \t]*/.exec(line.text)?.[0] ?? ""));
  const front = blocksOf(state)[0];
  if (front?.front && at <= blockTo(front)) return put("\n\n", blockTo(front));

  const item = nodeAt(state, at, ["li"]);
  const quote = nodeAt(state, at, ["quote"]);
  if (item && (!quote || quote.node.start <= item.node.start)) {
    const { node, base } = item;
    const first = state.doc.lineAt(item.from);
    const content = base + (node.markEnd ?? node.prefixEnd!);
    const lead = state.sliceDoc(first.from, item.from);
    const marker = state.sliceDoc(item.from, base + node.prefixEnd!);
    if (line.number === first.number && !state.sliceDoc(content, item.to).trim()) {
      // An empty item ends the list.
      const inQuote = quoteLead.exec(first.text)?.[0].length ?? 0;
      return inQuote ? put("", first.from + inQuote, first.to) : leave(first.from);
    }
    if (hard) return put("\\\n" + " ".repeat(lead.replace(/[^ ]/g, " ").length + marker.length));
    const number = /^(\s*)(\d+)([.)])(\s+)$/.exec(marker);
    const next = number ? number[1]! + (parseInt(number[2]!, 10) + 1) + number[3]! + number[4]! : marker;
    return put("\n" + lead + next + (node.checked !== undefined ? "[ ] " : ""), Math.max(at, content));
  }
  if (quote) {
    const lead = quoteLead.exec(line.text)?.[0] ?? "> ";
    const title = quote.node.callout && line.number === state.doc.lineAt(quote.from).number;
    if (!title && !line.text.slice(lead.length).trim()) return leave(line.from);
    return put((hard ? "\\\n" : "\n") + lead.replace(/>[ \t]?$/, "> "));
  }
  if (nodeAt(state, at, ["heading"])) return put("\n\n");
  if (hard && line.text.trim()) return put("\\\n");
  return put(line.text.trim() ? "\n\n" : "\n");
}

const WRAPS = ["strong", "em", "strike", "mark", "code", "link", "wiki"];
/** Step out of hidden marks, so that deleting takes the letter the owner sees beside the caret. */
function pastMarks(state: EditorState, at: number, forward: boolean): number {
  for (let guard = 0; guard < 24; guard++) {
    const { base, path } = pathAt(blocksOf(state), at);
    let next = at;
    for (let i = path.length - 1; i >= 0 && next === at; i--) {
      const node = path[i]!;
      if (!WRAPS.includes(node.kind)) continue;
      const from = base + node.start, to = base + node.end;
      const text = node.kind === "wiki" ? state.sliceDoc(from, to) : "";
      const open = node.kind === "link" ? from + 1 : node.kind === "wiki" ? from + (text.includes("|") ? text.indexOf("|") + 1 : 2) : from + node.marker!.length;
      const close = node.kind === "link" ? base + node.suffixStart! : node.kind === "wiki" ? to - 2 : to - node.marker!.length;
      if (forward) next = at === from ? open : at === close ? to : at;
      else next = at === to ? close : at === open ? from : at;
    }
    if (next === at) return at;
    at = next;
  }
  return at;
}

/** Delete one letter, or the mark of the block when the caret is at its start. */
export function deleteLetter(view: EditorView, forward: boolean): boolean {
  const { state } = view;
  const { main } = state.selection;
  if (!main.empty) return false;
  const at = main.head;
  const { doc } = state;
  const line = doc.lineAt(at);
  const cut = (from: number, to: number, anchor = from) => {
    view.dispatch({ changes: { from, to }, selection: { anchor }, userEvent: forward ? "delete.forward" : "delete.backward", scrollIntoView: true });
    return true;
  };
  const move = (anchor: number) => { view.dispatch({ selection: { anchor }, scrollIntoView: true }); return true; };
  const fixed = fixedAt(state, at);
  if (fixed?.kind === "open") return forward || at === fixed.line.to ? true : doc.lineAt(Math.max(0, at - 1)).text.trim() ? true : false;
  if (fixed?.kind === "close") return forward ? at === fixed.line.to ? false : true : move(fixed.last.from - 1);
  if (fixed?.kind === "code") {
    const empty = fixed.first.number + 2 === fixed.last.number && !doc.line(fixed.first.number + 1).text;
    if (!forward && at === fixed.first.to + 1) return empty ? cut(fixed.first.from, Math.min(doc.length, fixed.last.to + 1), fixed.first.from) : true;
    if (forward && at === fixed.last.from - 1) return true;
    return false;
  }
  if (fixed?.kind === "table") return focusTable(view, fixed.from, !forward) || true;

  if (!forward) {
    // At the start of what is shown on the line: take the block's mark away, innermost first.
    const heading = nodeAt(state, at, ["heading"]);
    if (heading && !heading.node.setext && at === heading.base + heading.node.prefixEnd! && at > heading.from) return cut(heading.from, at);
    const item = nodeAt(state, at, ["li"]);
    const quote = nodeAt(state, at, ["quote"]);
    if (item && (!quote || quote.node.start <= item.node.start) && at === item.base + (item.node.markEnd ?? item.node.prefixEnd!)) return cut(item.from, at);
    if (quote) {
      const lead = quoteLead.exec(line.text)?.[0] ?? "";
      if (lead && at === line.from + lead.length) {
        const mark = /[ \t]*>[ \t]?$/.exec(lead)![0].length;
        return cut(at - mark, at);
      }
    }
    if (at === line.from && line.number > 1) {
      const previous = doc.line(line.number - 1);
      const before = fixedAt(state, previous.to);
      if (before?.kind === "table") return focusTable(view, before.from, true) || true;
      if (before?.kind === "close") return line.text ? move(before.last.from - 1) : cut(previous.to, at, before.last.from - 1);
      // Two paragraphs with one empty line between them become one.
      if (!previous.text && line.text.trim() && line.number > 2 && doc.line(line.number - 2).text.trim()
        && !fixedAt(state, doc.line(line.number - 2).to) && nodeAt(state, at, ["p"]) && nodeAt(state, doc.line(line.number - 2).to, ["p"])
        && !nodeAt(state, at, ["li", "quote"]) && !nodeAt(state, doc.line(line.number - 2).to, ["li", "quote"])) {
        return cut(doc.line(line.number - 2).to, at);
      }
      return false;
    }
  } else if (at === line.to && line.number < doc.lines) {
    const after = fixedAt(state, doc.line(line.number + 1).from);
    if (after?.kind === "table") return focusTable(view, after.from) || true;
    if (after?.kind === "open") return line.text.trim() ? true : false;
    return false;
  }

  const from = pastMarks(state, at, forward);
  const edge = doc.lineAt(from);
  if (forward ? from >= edge.to : from <= edge.from) return from === at ? false : move(from);
  const other = edge.from + findClusterBreak(edge.text, from - edge.from, forward);
  let [a, b] = forward ? [from, other] : [other, from];
  // A style left with nothing in it goes too.
  for (let guard = 0; guard < 8; guard++) {
    const around = nodeAt(state, a, WRAPS.filter((kind) => kind !== "wiki" && kind !== "link"));
    if (!around) break;
    const width = around.node.marker!.length;
    if (around.from + width !== a || around.to - width !== b) break;
    a = around.from; b = around.to;
  }
  // Nothing hidden was in the way: the usual delete does the same.
  if (from === at && b - a === Math.abs(other - from)) return false;
  return cut(a, b);
}

export function indentItem(view: EditorView, outdent: boolean): boolean {
  const { state } = view;
  const at = state.selection.main.head;
  if (nodeAt(state, at, ["pre"])) {
    if (fixedAt(state, at)?.kind !== "code" || outdent) return false;
    view.dispatch(state.replaceSelection("  "), { userEvent: "input" });
    return true;
  }
  const { base, path } = pathAt(blocksOf(state), at);
  const items = path.filter(({ kind }) => kind === "li");
  const item = items.at(-1);
  if (!item) return false;
  const all = lines(state, base + item.start, base + item.end);
  if (outdent) {
    const parent = items.at(-2);
    if (!parent) return true;
    const width = parent.prefixEnd! - parent.start;
    view.dispatch({ changes: all.map((line) => ({ from: line.from, to: line.from + Math.min(width, /^ */.exec(line.text)![0].length) })), userEvent: "delete.dedent" });
    return true;
  }
  const list = path[path.lastIndexOf(item) - 1];
  const index = list?.children?.indexOf(item) ?? 0;
  if (index < 1) return true;
  const sibling = list!.children![index - 1]!;
  const width = sibling.prefixEnd! - sibling.start - (/^ */.exec(state.sliceDoc(base + sibling.start, base + sibling.prefixEnd!))?.[0].length ?? 0);
  view.dispatch({ changes: all.map((line) => ({ from: line.from, insert: " ".repeat(width) })), userEvent: "input.indent" });
  return true;
}

/** Down into the first row of a table below, up into the last row of one above. */
export function intoTable(view: EditorView, down: boolean): boolean {
  const { state } = view;
  const { main } = state.selection;
  if (!main.empty) return false;
  const line = state.doc.lineAt(main.head);
  const number = line.number + (down ? 1 : -1);
  if (number < 1 || number > state.doc.lines) return false;
  const next = state.doc.line(number);
  const fixed = fixedAt(state, down ? next.from : next.to);
  if (fixed?.kind !== "table") return false;
  const here = view.coordsAtPos(main.head), edge = view.coordsAtPos(down ? line.to : line.from);
  if (here && edge && Math.abs(here.top - edge.top) > 4) return false;
  return focusTable(view, fixed.from, !down);
}

export function toggleTaskHere(view: EditorView): boolean {
  const item = nodeAt(view.state, view.state.selection.main.head, ["li"]);
  if (!item || item.node.checked === undefined) return false;
  return toggleTask(view, item.base + item.node.prefixEnd!);
}
