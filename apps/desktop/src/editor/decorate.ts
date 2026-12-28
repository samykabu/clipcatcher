// Visual mode: the Markdown stays the document; marks are hidden and blocks are drawn in place.
// Only the blocks parsed in a step get new decorations; the others are moved along with the text.
import { RangeSet, RangeValue, StateField } from "@codemirror/state";
import type { EditorState, Range, Text } from "@codemirror/state";
import { Decoration, EditorView } from "@codemirror/view";
import type { DecorationSet } from "@codemirror/view";
import type { MarkdownNode } from "../views/markdownSource.ts";
import { blockFrom } from "./blocks.ts";
import type { Block } from "./blocks.ts";
import { blocksField, hostOf, isRedraw } from "./state.ts";
import { TableWidget, tableData } from "./table.ts";
import type { EditorHost } from "./types.ts";
import { BreakWidget, BulletWidget, CalloutWidget, CheckWidget, CodeHeadWidget, PictureWidget, PreviewWidget, RuleWidget, fenceLine } from "./widgets.ts";

class Atom extends RangeValue {}
const atom = new Atom();
const hidden = Decoration.replace({});
const mark = (name: string) => Decoration.mark({ class: name });
const marks = { strong: mark("cfe-strong"), em: mark("cfe-em"), strike: mark("cfe-strike"), mark: mark("cfe-mark"),
  code: mark("cfe-inline-code"), link: mark("cfe-link"), raw: mark("cfe-raw"), syntax: mark("cfe-syntax"), number: mark("cfe-ol-num") };

export const calloutGroup = (kind: string) => /^(?:warning|caution|danger|important|attention)$/.test(kind) ? "warning"
  : /^(?:tip|hint|success)$/.test(kind) ? "tip" : "note";

interface LineInfo { classes: string[]; indent?: number; attributes?: Record<string, string>; }
interface Context {
  doc: Text;
  base: number;
  host: EditorHost;
  out: Range<Decoration>[];
  atoms: Range<Atom>[];
  lines: Map<number, LineInfo>;
}
interface Around { list: number; quote: number; }

function hide(ctx: Context, from: number, to: number, decoration: Decoration = hidden) {
  if (to <= from) return;
  ctx.out.push(decoration.range(from, to));
  ctx.atoms.push(atom.range(from, to));
}

function line(ctx: Context, from: number): LineInfo {
  let info = ctx.lines.get(from);
  if (!info) ctx.lines.set(from, info = { classes: [] });
  return info;
}

function eachLine(ctx: Context, from: number, to: number, run: (from: number, to: number, text: string, index: number) => void) {
  let at = ctx.doc.lineAt(from);
  for (let index = 0; ; index++) {
    run(at.from, at.to, at.text, index);
    if (at.to >= to || at.number >= ctx.doc.lines) break;
    at = ctx.doc.line(at.number + 1);
  }
}

function inline(ctx: Context, nodes: MarkdownNode[] | undefined) {
  if (!nodes) return;
  const { base, doc } = ctx;
  for (const node of nodes) {
    const from = base + node.start, to = base + node.end;
    switch (node.kind) {
      case "text":
        // An escaped character: the backslash is not shown.
        if (to - from === (node.text?.length ?? 0) + 1 && to - from === 2) hide(ctx, from, from + 1);
        break;
      case "strong": case "em": case "strike": case "mark": case "code": {
        const width = node.marker!.length;
        if (to - from <= width * 2) break;
        hide(ctx, from, from + width);
        ctx.out.push(marks[node.kind].range(from + width, to - width));
        hide(ctx, to - width, to);
        if (node.kind !== "code") inline(ctx, node.children);
        break;
      }
      case "link": {
        const labelEnd = base + node.suffixStart!;
        hide(ctx, from, from + 1);
        if (labelEnd > from + 1) ctx.out.push(Decoration.mark({ class: "cfe-link", attributes: { "data-target": node.target ?? "" } }).range(from + 1, labelEnd));
        hide(ctx, labelEnd, to);
        inline(ctx, node.children);
        break;
      }
      case "wiki": {
        const text = doc.sliceString(from, to);
        const bar = text.indexOf("|");
        const labelFrom = from + (bar === -1 ? 2 : bar + 1);
        hide(ctx, from, labelFrom);
        if (to - 2 > labelFrom) ctx.out.push(Decoration.mark({ class: "cfe-link cfe-wiki", attributes: { "data-target": node.target ?? "" } }).range(labelFrom, to - 2));
        hide(ctx, to - 2, to);
        break;
      }
      case "image": {
        const address = ctx.host.pictures?.resolve?.(node.target ?? "") ?? null;
        hide(ctx, from, to, Decoration.replace({ widget: new PictureWidget(node.target ?? "", node.text ?? "", address, to - from) }));
        break;
      }
      case "break": {
        const end = Math.min(to, doc.lineAt(from).to);
        if (doc.sliceString(from, from + 1) === "\\") hide(ctx, from, from + 1, Decoration.replace({ widget: new BreakWidget() }));
        else if (end > from) ctx.out.push(marks.syntax.range(from, end));
        break;
      }
      case "opaque":
        if (to > from) ctx.out.push(marks.raw.range(from, to));
        break;
      default:
        break;
    }
  }
}

/** Hide the `>` of the quote that is `depth` quotes deep on a line that does not start the quote. */
function quotePrefix(ctx: Context, lineFrom: number, text: string, depth: number) {
  let at = 0;
  for (let level = 0; level <= depth; level++) {
    while (text[at] === " " || text[at] === "\t") at++;
    if (text[at] !== ">") return;
    const start = at++;
    if (text[at] === " " || text[at] === "\t") at++;
    if (level === depth) hide(ctx, lineFrom + start, lineFrom + at);
  }
}

function block(ctx: Context, node: MarkdownNode, around: Around) {
  const { base, doc } = ctx;
  const from = base + node.start, to = base + node.end;
  switch (node.kind) {
    case "heading": {
      const first = doc.lineAt(from);
      const info = line(ctx, first.from);
      info.classes.push("cfe-h", "cfe-h" + node.level);
      info.attributes = { ...info.attributes, role: "heading", "aria-level": String(node.level) };
      hide(ctx, from, base + node.prefixEnd!);
      if (node.setext) {
        const under = doc.lineAt(to);
        line(ctx, under.from).classes.push("cfe-setext");
        if (under.to > under.from) ctx.out.push(marks.syntax.range(under.from, under.to));
      } else hide(ctx, base + node.suffixStart!, to);
      inline(ctx, node.children);
      break;
    }
    case "p":
      if (node.children?.length === 1 && node.children[0]!.kind === "opaque") {
        eachLine(ctx, from, to, (lineFrom) => { line(ctx, lineFrom).classes.push("cfe-raw-line"); });
      }
      inline(ctx, node.children);
      break;
    case "hr":
      line(ctx, doc.lineAt(from).from).classes.push("cfe-hr-line");
      hide(ctx, from, to, Decoration.replace({ widget: new RuleWidget() }));
      break;
    case "quote": {
      const group = node.callout ? calloutGroup(node.callout) : "";
      const last = doc.lineAt(to).from;
      eachLine(ctx, from, to, (lineFrom, lineTo, text, index) => {
        const info = line(ctx, lineFrom);
        info.classes.push(node.callout ? "cfe-callout cfe-callout-" + group : "cfe-quote");
        if (index === 0) info.classes.push("cfe-first");
        if (lineFrom === last) info.classes.push("cfe-last");
        if (index > 0) return quotePrefix(ctx, lineFrom, text, around.quote);
        const prefix = /^>[ \t]?/.exec(doc.sliceString(from, lineTo))?.[0].length ?? 0;
        hide(ctx, from, from + prefix);
        if (!node.callout) return;
        info.classes.push("cfe-callout-title");
        const titleFrom = base + node.prefixEnd!;
        hide(ctx, from + prefix, titleFrom, Decoration.replace({ widget: new CalloutWidget(node.callout, !!node.title) }));
      });
      for (const child of node.children ?? []) block(ctx, child, { ...around, quote: around.quote + 1 });
      break;
    }
    case "ul": case "ol":
      for (const item of node.children ?? []) {
        const itemFrom = base + item.start, itemTo = base + item.end, prefixEnd = base + item.prefixEnd!;
        const first = doc.lineAt(itemFrom);
        const column = itemFrom - first.from;
        const width = prefixEnd - itemFrom;
        const markerFrom = itemFrom + (/^ */.exec(doc.sliceString(itemFrom, prefixEnd))?.[0].length ?? 0);
        const task = item.checked !== undefined && item.markEnd !== undefined;
        eachLine(ctx, itemFrom, itemTo, (lineFrom, lineTo, text, index) => {
          const info = line(ctx, lineFrom);
          info.indent = around.list + 1;
          info.classes = info.classes.filter((name) => name !== "cfe-li" && name !== "cfe-li-more" && name !== "cfe-done");
          info.classes.push(index ? "cfe-li-more" : "cfe-li");
          if (item.checked) info.classes.push("cfe-done");
          if (!index) return;
          // The spaces that only say "still this item".
          let end = column;
          while (end < column + width && end < text.length && text[end] === " ") end++;
          hide(ctx, lineFrom + column, Math.min(lineTo, lineFrom + end));
        });
        hide(ctx, itemFrom, markerFrom);
        if (node.kind === "ul") {
          hide(ctx, markerFrom, task ? base + item.markEnd! : prefixEnd,
            Decoration.replace({ widget: task ? new CheckWidget(item.checked!) : new BulletWidget() }));
        } else {
          ctx.out.push(marks.number.range(markerFrom, prefixEnd));
          if (task) hide(ctx, prefixEnd, base + item.markEnd!, Decoration.replace({ widget: new CheckWidget(item.checked!) }));
        }
        for (const child of item.children ?? []) block(ctx, child, { ...around, list: around.list + 1 });
      }
      break;
    case "pre": {
      const first = doc.lineAt(from), last = doc.lineAt(to);
      const closed = !(node.children?.length === 1 && node.children[0]!.kind === "opaque");
      const fence = fenceLine.exec(first.text);
      if (!closed || !fence || first.number === last.number) {
        eachLine(ctx, from, to, (lineFrom) => { const info = line(ctx, lineFrom); info.classes.push("cfe-raw-line"); info.attributes = { ...info.attributes, dir: "ltr" }; });
        if (to > from) ctx.out.push(marks.raw.range(from, to));
        break;
      }
      const language = fence[3]!.toLowerCase();
      eachLine(ctx, from, to, (lineFrom, lineTo, text) => {
        const info = line(ctx, lineFrom);
        info.attributes = { ...info.attributes, dir: "ltr" };
        if (lineFrom === first.from) {
          info.classes.push("cfe-code-open");
          hide(ctx, from, lineTo, Decoration.replace({ widget: new CodeHeadWidget(language) }));
        } else if (lineFrom === last.from) {
          info.classes.push("cfe-code-close");
          const start = text.search(/[`~]/);
          hide(ctx, lineFrom + Math.max(0, start), lineTo);
        } else info.classes.push("cfe-code");
      });
      const preview = ctx.host.codeBlockPreviews?.find((entry) => entry.language === language);
      if (preview && around.list === 0 && around.quote === 0) {
        const code = doc.sliceString(Math.min(first.to + 1, last.from), Math.max(first.to + 1, last.from - 1));
        ctx.out.push(Decoration.widget({ widget: new PreviewWidget(preview, code), block: true, side: 1 }).range(to));
      }
      break;
    }
    case "table": {
      const data = around.list === 0 && around.quote === 0 ? tableData(node, base, doc) : null;
      if (data) {
        ctx.out.push(Decoration.replace({ widget: new TableWidget(data), block: true }).range(from, to));
        ctx.atoms.push(atom.range(from, to));
      } else eachLine(ctx, from, to, (lineFrom) => { line(ctx, lineFrom).classes.push("cfe-raw-line"); });
      break;
    }
    default:
      break;
  }
}

function decorate(blocks: readonly Block[], doc: Text, host: EditorHost, showFront: boolean) {
  const out: Range<Decoration>[] = [];
  const atoms: Range<Atom>[] = [];
  for (const item of blocks) {
    const ctx: Context = { doc, base: item.base, host, out, atoms, lines: new Map() };
    if (item.front) {
      if (!showFront) {
        out.push(Decoration.replace({ block: true }).range(0, item.node.end));
        atoms.push(atom.range(0, item.node.end));
      } else eachLine(ctx, 0, item.node.end, (lineFrom) => { line(ctx, lineFrom).classes.push("cfe-raw-line"); });
    } else block(ctx, item.node, { list: 0, quote: 0 });
    for (const [at, info] of ctx.lines) {
      const attributes: Record<string, string> = { ...info.attributes };
      if (info.classes.length) attributes.class = info.classes.join(" ");
      if (info.indent) attributes.style = `--cfe-depth:${info.indent}`;
      out.push(Decoration.line({ attributes }).range(at));
    }
  }
  return { out, atoms };
}

export interface Visual { decorations: DecorationSet; atoms: RangeSet<Atom>; }

function build(state: EditorState, showFront: boolean): Visual {
  const { out, atoms } = decorate(state.field(blocksField).blocks, state.doc, hostOf(state), showFront);
  return { decorations: Decoration.set(out, true), atoms: RangeSet.of(atoms, true) };
}

/** The visual editor's decorations. `showFront` shows the properties at the top as text instead of hiding them. */
export function visualField(showFront: boolean) {
  const field: StateField<Visual> = StateField.define<Visual>({
    create: (state) => build(state, showFront),
    update(value, tr) {
      if (isRedraw(tr)) return build(tr.state, showFront);
      if (!tr.docChanged) return value;
      const parsed = tr.state.field(blocksField);
      const { from, to } = parsed;
      const end = tr.newDoc.length;
      const fresh = parsed.blocks.filter((item) => { const at = blockFrom(item); return at >= from && (at < to || to >= end); });
      // Properties are parsed with everything else, from 0.
      const { out, atoms } = decorate(fresh, tr.newDoc, hostOf(tr.state), showFront);
      const keep = (at: number) => at < from || (at >= to && to < end);
      return {
        decorations: value.decorations.map(tr.changes).update({ filterFrom: from, filterTo: to, filter: keep, add: out, sort: true }),
        atoms: value.atoms.map(tr.changes).update({ filterFrom: from, filterTo: to, filter: keep, add: atoms, sort: true }),
      };
    },
    provide: (self) => [
      EditorView.decorations.from(self, (value) => value.decorations),
      EditorView.atomicRanges.of((view) => view.state.field(self, false)?.atoms ?? RangeSet.empty),
    ],
  });
  return field;
}
