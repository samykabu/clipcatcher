// The small pieces the visual editor draws in place of Markdown marks.
import { EditorView, WidgetType } from "@codemirror/view";
import { blockIndexAt, blockTo } from "./blocks.ts";
import { blocksOf, hostOf } from "./state.ts";
import type { CodeBlockPreview } from "./types.ts";

export const LANGUAGES = ["plain", "js", "ts", "python", "rust", "sql", "bash", "json", "html", "css", "yaml", "markdown"];
export const CALLOUTS: Record<string, string> = { note: "Note", tip: "Tip", warning: "Warning" };
export const fenceLine = /^([ \t>]*)(`{3,}|~{3,})[ \t]*([^\s`]*)(.*)$/;

const element = <K extends keyof HTMLElementTagNameMap>(tag: K, className: string, text?: string) => {
  const node = document.createElement(tag);
  node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
};

export class BulletWidget extends WidgetType {
  eq() { return true; }
  toDOM() {
    const dot = element("span", "cfe-bullet", "\u2022");
    dot.setAttribute("aria-hidden", "true");
    return dot;
  }
  ignoreEvent() { return false; }
}

export class BreakWidget extends WidgetType {
  eq() { return true; }
  toDOM() {
    const mark = element("span", "cfe-break", "\u21b5");
    mark.title = "Line break";
    return mark;
  }
  ignoreEvent() { return false; }
}

/** Tick or untick the task whose box starts the text at `from`. */
export function toggleTask(view: EditorView, from: number) {
  const text = view.state.sliceDoc(from, Math.min(view.state.doc.length, from + 12));
  const box = /\[([ xX])\]/.exec(text);
  if (!box) return false;
  view.dispatch({ changes: { from: from + box.index + 1, to: from + box.index + 2, insert: box[1] === " " ? "x" : " " },
    userEvent: "input.task" });
  return true;
}

export class CheckWidget extends WidgetType {
  constructor(readonly checked: boolean) { super(); }
  eq(other: CheckWidget) { return other.checked === this.checked; }
  toDOM(view: EditorView) {
    const box = element("input", "cfe-check");
    box.type = "checkbox";
    box.checked = this.checked;
    box.tabIndex = -1;
    box.setAttribute("aria-label", this.checked ? "Done. Ctrl+Enter changes it" : "Not done. Ctrl+Enter changes it");
    box.addEventListener("mousedown", (event) => event.preventDefault());
    box.addEventListener("click", (event) => {
      event.preventDefault();
      toggleTask(view, view.posAtDOM(box));
    });
    return box;
  }
  ignoreEvent() { return true; }
}

export class RuleWidget extends WidgetType {
  eq() { return true; }
  toDOM() {
    const rule = element("span", "cfe-hr");
    rule.setAttribute("role", "separator");
    return rule;
  }
  ignoreEvent() { return false; }
}

export class PictureWidget extends WidgetType {
  constructor(readonly target: string, readonly alt: string, readonly address: string | null, readonly length: number) { super(); }
  eq(other: PictureWidget) {
    return other.target === this.target && other.alt === this.alt && other.address === this.address && other.length === this.length;
  }
  toDOM(view: EditorView) {
    const open = (node: HTMLElement) => node.addEventListener("click", () => {
      const from = view.posAtDOM(node);
      hostOf(view.state).ui?.editPicture({ from, to: from + this.length });
    });
    const chip = () => {
      const label = element("span", "cfe-picture-missing", this.alt ? "Picture: " + this.alt : "Picture");
      label.title = this.target;
      open(label);
      return label;
    };
    if (!this.address) return chip();
    const picture = element("img", "cfe-picture");
    picture.src = this.address;
    picture.alt = this.alt;
    picture.title = this.alt || this.target;
    picture.draggable = false;
    picture.addEventListener("error", () => picture.replaceWith(chip()), { once: true });
    open(picture);
    return picture;
  }
  ignoreEvent() { return false; }
}

/** The line a widget stands on, with the fence found on it. */
function fenceAt(view: EditorView, node: Node) {
  const line = view.state.doc.lineAt(view.posAtDOM(node));
  const match = fenceLine.exec(line.text);
  return match && { line, match, infoFrom: line.from + match[1]!.length + match[2]!.length };
}

export class CodeHeadWidget extends WidgetType {
  constructor(readonly language: string) { super(); }
  eq(other: CodeHeadWidget) { return other.language === this.language; }
  toDOM(view: EditorView) {
    const head = element("span", "cfe-codehead");
    head.contentEditable = "false";
    const select = element("select", "cfe-select");
    select.setAttribute("aria-label", "Language");
    const current = this.language || "plain";
    for (const name of LANGUAGES.includes(current) ? LANGUAGES : [...LANGUAGES, current]) {
      const option = element("option", "", name);
      option.selected = name === current;
      select.append(option);
    }
    select.addEventListener("change", () => {
      const found = fenceAt(view, head);
      if (!found) return;
      view.dispatch({ changes: { from: found.infoFrom, to: found.line.to, insert: select.value === "plain" ? "" : select.value },
        userEvent: "input.language" });
    });
    const copy = element("button", "cfe-btn cfe-quiet cfe-sm", "Copy");
    copy.type = "button";
    copy.title = "Copy the code";
    copy.addEventListener("click", () => {
      const found = fenceAt(view, head);
      if (!found) return;
      const code = codeAt(view, found.line.from);
      const done = () => { copy.textContent = "Copied"; setTimeout(() => { copy.textContent = "Copy"; }, 1500); };
      const failed = () => hostOf(view.state).ui?.say("The code could not be copied.");
      try { navigator.clipboard.writeText(code).then(done, failed); } catch { failed(); }
    });
    head.append(select, copy);
    return head;
  }
  ignoreEvent() { return true; }
}

/** The text between the fences of the code block that starts on the line at `at`. */
export function codeAt(view: EditorView, at: number): string {
  const blocks = blocksOf(view.state);
  const { doc } = view.state;
  const block = blocks[blockIndexAt(blocks, at)];
  if (!block || blockTo(block) < at) return "";
  // The block may be a list or quote that holds the code: read the lines between the fences instead.
  const first = doc.lineAt(at);
  const open = fenceLine.exec(first.text);
  if (!open) return "";
  const lines: string[] = [];
  const end = doc.lineAt(blockTo(block)).number;
  const closing = new RegExp("^[ \\t>]*" + open[2]![0] + "{" + open[2]!.length + ",}[ \\t]*$");
  for (let number = first.number + 1; number <= end; number++) {
    const { text } = doc.line(number);
    if (closing.test(text)) break;
    lines.push(text.startsWith(open[1]!) ? text.slice(open[1]!.length) : text.trimStart());
  }
  return lines.join("\n");
}

export class CalloutWidget extends WidgetType {
  constructor(readonly kind: string, readonly titled: boolean) { super(); }
  eq(other: CalloutWidget) { return other.kind === this.kind && other.titled === this.titled; }
  toDOM(view: EditorView) {
    const select = element("select", "cfe-select cfe-callout-kind");
    select.setAttribute("aria-label", "Kind of callout");
    const kinds = this.kind in CALLOUTS ? Object.keys(CALLOUTS) : [...Object.keys(CALLOUTS), this.kind];
    for (const kind of kinds) {
      const option = element("option", "", CALLOUTS[kind] ?? kind.charAt(0).toUpperCase() + kind.slice(1));
      option.value = kind;
      option.selected = kind === this.kind;
      select.append(option);
    }
    select.addEventListener("change", () => {
      const line = view.state.doc.lineAt(view.posAtDOM(select));
      const mark = /\[!([A-Za-z]+)\]/.exec(line.text);
      if (mark) view.dispatch({ changes: { from: line.from + mark.index + 2, to: line.from + mark.index + 2 + mark[1]!.length, insert: select.value },
        userEvent: "input.callout" });
    });
    return select;
  }
  ignoreEvent() { return true; }
}

/** A plugin's drawing under a code block. The frame and its label are ours; the inside is the app's. */
export class PreviewWidget extends WidgetType {
  constructor(readonly entry: CodeBlockPreview, readonly code: string) { super(); }
  eq(other: PreviewWidget) { return other.entry === this.entry && other.code === this.code; }
  toDOM() {
    const figure = element("div", "cfe-preview") as HTMLDivElement & { cfe?: Mounted };
    figure.contentEditable = "false";
    const inside = element("div", "cfe-preview-body");
    const label = element("div", "cfe-preview-by", "Drawn by " + this.entry.plugin.name);
    figure.append(inside, label);
    const theme = document.documentElement.dataset.theme === "dark" ? "dark" : "light";
    try {
      figure.cfe = { entry: this.entry, handle: this.entry.mount(inside, this.code, { theme }), timer: 0 };
    } catch {
      inside.textContent = this.entry.plugin.name + " could not draw this.";
    }
    return figure;
  }
  updateDOM(dom: HTMLElement & { cfe?: Mounted }) {
    const mounted = dom.cfe;
    if (!mounted || mounted.entry !== this.entry) return false;
    clearTimeout(mounted.timer);
    mounted.timer = window.setTimeout(() => { try { mounted.handle.update(this.code); } catch { /* the app shows its own failure */ } }, 300);
    return true;
  }
  destroy(dom: HTMLElement & { cfe?: Mounted }) {
    clearTimeout(dom.cfe?.timer);
    try { dom.cfe?.handle.destroy(); } catch { /* nothing to clean */ }
  }
  ignoreEvent() { return true; }
}
interface Mounted { entry: CodeBlockPreview; handle: { update(code: string): void; destroy(): void }; timer: number; }
