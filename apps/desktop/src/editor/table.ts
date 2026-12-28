// A Markdown table as real cells. Each cell edit is one change to that cell's text;
// the other rows keep their bytes. Rows and columns are added and removed as text too.
import { redo, undo } from "@codemirror/commands";
import type { Text } from "@codemirror/state";
import { EditorView, WidgetType, runScopeHandlers } from "@codemirror/view";
import type { MarkdownNode } from "../views/markdownSource.ts";
import { hostOf } from "./state.ts";

type Align = "left" | "center" | "right" | undefined;
interface Cell { from: number; to: number; text: string; nodes: MarkdownNode[]; }
export interface TableData {
  /** Offsets are counted from the start of the table. */
  rows: Cell[][];
  aligns: Align[];
  /** Each line of the table: the header, the divider, then the rows. */
  lines: { from: number; to: number }[];
  length: number;
  key: string;
}

/** What the widget needs from a parsed table, or null when the table must stay as source. */
export function tableData(node: MarkdownNode, base: number, doc: Text): TableData | null {
  const start = base + node.start;
  const first = doc.lineAt(start);
  if (first.from !== start) return null;
  const rows = node.children!.map((row) => row.children!.map((cell) => ({
    from: cell.start - node.start, to: cell.end - node.start,
    text: doc.sliceString(base + cell.start, base + cell.end), nodes: cell.children ?? [],
  })));
  if (rows.some((row) => row.length !== rows[0]!.length)) return null;
  const lines = [];
  const last = doc.lineAt(base + node.end).number;
  for (let number = first.number; number <= last; number++) {
    const line = doc.line(number);
    lines.push({ from: line.from - start, to: line.to - start });
  }
  if (lines.length !== rows.length + 1) return null;
  const aligns = node.children![0]!.children!.map((cell) => cell.align);
  return { rows, aligns, lines, length: node.end - node.start,
    key: JSON.stringify([rows.map((row) => row.map(({ from, to, text }) => [from, to, text])), aligns]) };
}

const escapeCell = (text: string) => text.replace(/\s*\n\s*/g, " ").trim().replace(/\\\||\|/g, "\\|");
const shown = (text: string) => text.replace(/\\\|/g, "|");
const rowText = (cells: string[]) => "| " + cells.map((cell) => cell || " ").join(" | ") + " |";
const dividerText = (aligns: Align[]) => rowText(aligns.map((align) =>
  align === "center" ? ":---:" : align === "left" ? ":---" : align === "right" ? "---:" : "---"));

/** The whole table as fresh Markdown. Used when columns change, since every line changes anyway. */
export function tableText(cells: string[][], aligns: Align[]): string {
  return [rowText(cells[0]!), dividerText(aligns), ...cells.slice(1).map(rowText)].join("\n");
}

export function newTable(rows: number, columns: number): string {
  return tableText(Array.from({ length: rows }, (_, row) => Array.from({ length: columns }, (_, column) =>
    row === 0 ? "Column " + (column + 1) : "")), Array<Align>(columns).fill(undefined));
}

function inlineDom(nodes: MarkdownNode[], into: Node) {
  const tags: Partial<Record<MarkdownNode["kind"], string>> = { strong: "strong", em: "em", strike: "del", mark: "mark", code: "code" };
  for (const node of nodes) {
    const tag = tags[node.kind];
    if (node.kind === "break") into.appendChild(document.createElement("br"));
    else if (node.kind === "image") into.appendChild(document.createTextNode(node.text ? "Picture: " + node.text : "Picture"));
    else if (tag || node.kind === "link" || node.kind === "wiki") {
      const element = document.createElement(tag ?? "span");
      if (!tag) element.className = "cfe-link";
      if (node.children) inlineDom(node.children, element); else element.textContent = node.text ?? "";
      into.appendChild(element);
    } else into.appendChild(document.createTextNode(node.text ?? ""));
  }
}

type Wrap = HTMLDivElement & { cfe: { data: TableData; view: EditorView; at: [number, number]; focus?: [number, number]; composing?: boolean; filling?: boolean } };
type CellElement = HTMLTableCellElement & { cfeAt: [number, number] };

const TOOLS: [string, string, string][] = [
  ["row", "Add row", "Add a row below (Alt+Shift+Down)"], ["column", "Add column", "Add a column to the right (Alt+Shift+Right)"],
  ["remove-row", "Remove row", "Remove this row (Alt+Shift+Up)"], ["remove-column", "Remove column", "Remove this column (Alt+Shift+Left)"],
  ["header", "Header row", "Header row on or off"], ["left", "Left", "Line this column up on the left"],
  ["center", "Centre", "Centre this column"], ["right", "Right", "Line this column up on the right"],
  ["remove", "Remove table", "Remove the whole table"],
];

function cellAt(wrap: Wrap, row: number, column: number) {
  return wrap.querySelector<CellElement>(`[data-cell="${row},${column}"]`);
}

function caret(cell: HTMLElement, atStart = false) {
  cell.focus();
  const range = document.createRange();
  range.selectNodeContents(cell);
  range.collapse(atStart);
  const selection = getSelection();
  selection?.removeAllRanges();
  selection?.addRange(range);
}

function caretOffset(cell: HTMLElement): [number, number] {
  const selection = getSelection();
  const length = (cell.textContent ?? "").length;
  if (!selection?.rangeCount || !cell.contains(selection.focusNode)) return [length, length];
  const range = document.createRange();
  range.selectNodeContents(cell);
  range.setEnd(selection.focusNode!, selection.focusOffset);
  return [range.toString().length, length];
}

/**
 * Where the widget's table starts in the document as it is now, or null when the widget is out of date.
 * The widget only knows its table's offsets from the table's start; the start is read from where its DOM sits.
 * Once the host replaces the text (a reload after the file changed elsewhere) the old DOM is taken out of the
 * editor, and a cell of it may still send its text (it loses the focus as it is removed, or typing arrives late).
 * For such a detached widget the editor answers 0, so the cell's offsets would land on unrelated text or past the end.
 */
function place(wrap: Wrap): number | null {
  const { view, data } = wrap.cfe;
  if (!wrap.isConnected || !view.contentDOM.contains(wrap)) return null;
  let start: number;
  try { start = view.posAtDOM(wrap); } catch { return null; }
  const { doc } = view.state;
  if (start < 0 || start + data.length > doc.length) return null;
  // The same table must still be there: every cell's text where the widget believes it is.
  for (const row of data.rows) for (const cell of row) if (doc.sliceString(start + cell.from, start + cell.to) !== cell.text) return null;
  return start;
}

/** Leave the table for the text before or after it, making a line there when there is none. */
function leave(wrap: Wrap, after: boolean) {
  const { view, data } = wrap.cfe;
  const start = place(wrap);
  if (start === null) return;
  const end = start + data.length;
  const { doc } = view.state;
  if (after) {
    if (end >= doc.length) view.dispatch({ changes: { from: end, insert: "\n\n" }, selection: { anchor: end + 2 }, userEvent: "input" });
    else view.dispatch({ selection: { anchor: Math.min(doc.length, end + (doc.sliceString(end + 1, end + 2) === "\n" ? 2 : 1)) }, scrollIntoView: true });
  } else if (start === 0) view.dispatch({ changes: { from: 0, insert: "\n\n" }, selection: { anchor: 0 }, userEvent: "input" });
  else view.dispatch({ selection: { anchor: start - 1 }, scrollIntoView: true });
  view.focus();
}

function push(wrap: Wrap, cell: CellElement) {
  const { view, data } = wrap.cfe;
  const [row, column] = cell.cfeAt;
  const now = data.rows[row]?.[column];
  // While the editor is redrawing the table (a cell may lose focus then) nothing may be sent to it.
  if (!now || wrap.cfe.filling) return;
  const text = escapeCell(cell.textContent ?? "");
  if (text === now.text) return;
  // A cell that is no longer drawn (the table was redrawn in another shape) or a table the text no longer has: nothing to send.
  if (!wrap.contains(cell)) return;
  const start = place(wrap);
  if (start === null) return;
  let from = start + now.from, to = start + now.to, insert = text;
  if (from === to) {
    // An empty cell is only spaces between two bars: the text takes their place, with one space each side.
    const line = view.state.doc.lineAt(from);
    let left = from - line.from, right = left;
    while (left > 0 && line.text[left - 1] === " ") left--;
    while (right < line.length && line.text[right] === " ") right++;
    if (line.text[left - 1] === "|" && (right === line.length || line.text[right] === "|")) {
      from = line.from + left; to = line.from + right; insert = " " + text + " ";
    }
  }
  if (from < 0 || from > to || to > view.state.doc.length) return;
  view.dispatch({ changes: { from, to, insert }, userEvent: "input.type" });
}

export function tableAction(wrap: Wrap, action: string) {
  const { view, data } = wrap.cfe;
  const [row, column] = wrap.cfe.at;
  const start = place(wrap);
  if (start === null) return;
  const cells = data.rows.map((line) => line.map(({ text }) => text));
  const columns = cells[0]!.length;
  const say = (message: string) => hostOf(view.state).ui?.say(message);
  const whole = (next: string[][], aligns: Align[], focus: [number, number]) => {
    wrap.cfe.focus = focus;
    view.dispatch({ changes: { from: start, to: start + data.length, insert: tableText(next, aligns) }, userEvent: "input.table" });
  };
  if (action === "row") {
    const line = data.lines[row === 0 ? 1 : row + 1]!;
    wrap.cfe.focus = [row + 1, column];
    view.dispatch({ changes: { from: start + line.to, insert: "\n" + rowText(Array<string>(columns).fill("")) }, userEvent: "input.table" });
  } else if (action === "remove-row") {
    if (cells.length < 2) return say("A table needs one row. Remove the table instead.");
    if (row === 0) return whole(cells.slice(1), data.aligns, [0, column]);
    const line = data.lines[row + 1]!;
    wrap.cfe.focus = [Math.min(row, cells.length - 2), column];
    view.dispatch({ changes: { from: start + line.from - 1, to: start + line.to }, userEvent: "delete.table" });
  } else if (action === "column") {
    whole(cells.map((line) => [...line.slice(0, column + 1), "", ...line.slice(column + 1)]),
      [...data.aligns.slice(0, column + 1), undefined, ...data.aligns.slice(column + 1)], [row, column + 1]);
  } else if (action === "remove-column") {
    if (columns < 2) return say("A table needs one column. Remove the table instead.");
    whole(cells.map((line) => line.filter((_, index) => index !== column)), data.aligns.filter((_, index) => index !== column),
      [row, Math.max(0, column - 1)]);
  } else if (action === "left" || action === "center" || action === "right") {
    const line = data.lines[1]!;
    const aligns = data.aligns.map((align, index) => index !== column ? align : align === action ? undefined : action);
    wrap.cfe.focus = [row, column];
    view.dispatch({ changes: { from: start + line.from, to: start + line.to, insert: dividerText(aligns) }, userEvent: "input.table" });
  } else if (action === "header") {
    // Markdown tables always have a first line. "Off" leaves it empty, and an empty one is not shown when reading.
    if (cells[0]!.some(Boolean)) whole([Array<string>(columns).fill(""), ...cells], data.aligns, [row + 1, column]);
    else if (cells.length > 1) whole(cells.slice(1), data.aligns, [Math.max(0, row - 1), column]);
    else say("Type in the first row to use it as the header.");
  } else if (action === "remove") {
    const { doc } = view.state;
    const end = start + data.length;
    const to = Math.min(doc.length, end + 1);
    view.dispatch({ changes: { from: start, to }, selection: { anchor: start }, userEvent: "delete.table" });
    view.focus();
  }
}

export class TableWidget extends WidgetType {
  constructor(readonly data: TableData) { super(); }
  eq(other: TableWidget) { return other.data.key === this.data.key; }
  get estimatedHeight() { return (this.data.rows.length + 1) * 38; }

  toDOM(view: EditorView) {
    const wrap = document.createElement("div") as Wrap;
    wrap.className = "cfe-table-wrap";
    wrap.contentEditable = "false";
    wrap.cfe = { data: this.data, view, at: [0, 0] };
    const bar = document.createElement("div");
    bar.className = "cfe-tblbar";
    bar.setAttribute("role", "toolbar");
    bar.setAttribute("aria-label", "Table");
    TOOLS.forEach(([action, label, tip], index) => {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "cfe-btn cfe-quiet cfe-sm";
      button.textContent = label;
      button.title = tip;
      button.dataset.action = action;
      button.tabIndex = index ? -1 : 0;
      bar.append(button);
    });
    bar.addEventListener("mousedown", (event) => event.preventDefault());
    bar.addEventListener("click", (event) => {
      const button = (event.target as HTMLElement).closest<HTMLElement>("[data-action]");
      if (!button) return;
      const [row, column] = wrap.cfe.at;
      wrap.cfe.focus ??= [row, column];
      tableAction(wrap, button.dataset.action!);
      const target = wrap.isConnected && wrap.cfe.focus && cellAt(wrap, ...wrap.cfe.focus);
      wrap.cfe.focus = undefined;
      if (target) caret(target);
    });
    bar.addEventListener("keydown", (event) => {
      const buttons = [...bar.querySelectorAll<HTMLElement>("button")];
      const index = buttons.indexOf(document.activeElement as HTMLElement);
      if (event.key === "ArrowRight" || event.key === "ArrowLeft") {
        event.preventDefault();
        buttons[(index + (event.key === "ArrowRight" ? 1 : buttons.length - 1)) % buttons.length]!.focus();
      } else if (event.key === "Escape" || event.key === "Tab") {
        event.preventDefault();
        const cell = cellAt(wrap, ...wrap.cfe.at);
        if (cell) caret(cell);
      }
    });
    const table = document.createElement("table");
    table.className = "cfe-table";
    const scroll = document.createElement("div");
    scroll.className = "cfe-table-scroll";
    scroll.append(table);
    wrap.append(bar, scroll);
    this.wire(wrap);
    this.fill(wrap);
    return wrap;
  }

  updateDOM(dom: HTMLElement, view: EditorView) {
    const wrap = dom as Wrap;
    if (!wrap.cfe) return false;
    wrap.cfe.data = this.data;
    wrap.cfe.view = view;
    this.fill(wrap);
    return true;
  }

  private fill(wrap: Wrap) {
    wrap.cfe.filling = true;
    try { this.draw(wrap); } finally { wrap.cfe.filling = false; }
  }

  private draw(wrap: Wrap) {
    const { data } = wrap.cfe;
    const table = wrap.querySelector("table")!;
    const columns = data.rows[0]!.length;
    const shape = data.rows.length + "x" + columns;
    const empty = !data.rows[0]!.some(({ text }) => text);
    table.classList.toggle("cfe-nohead", empty && data.rows.length > 1);
    // The columns run the way the table's own words do.
    const words = data.rows.flat().map(({ text }) => text).join(" ");
    const rtl = (words.match(/[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufefc]/g)?.length ?? 0) * 2 > (words.match(/\p{L}/gu)?.length ?? 0);
    wrap.dir = rtl ? "rtl" : "ltr";
    if (table.dataset.shape !== shape) {
      table.dataset.shape = shape;
      table.replaceChildren();
      data.rows.forEach((cells, row) => {
        const line = table.insertRow();
        cells.forEach((_, column) => {
          const cell = document.createElement(row ? "td" : "th") as CellElement;
          if (!row) cell.scope = "col";
          cell.contentEditable = "plaintext-only";
          cell.spellcheck = false;
          cell.dir = "auto";
          cell.dataset.cell = row + "," + column;
          cell.cfeAt = [row, column];
          cell.setAttribute("aria-label", `Row ${row + 1}, column ${column + 1}. Shift+F10 opens the table tools`);
          line.append(cell);
        });
      });
    }
    const active = document.activeElement;
    data.rows.forEach((cells, row) => cells.forEach((cell, column) => {
      const element = cellAt(wrap, row, column)!;
      element.style.textAlign = data.aligns[column] ?? "";
      if (element === active) {
        if (!wrap.cfe.composing && escapeCell(element.textContent ?? "") !== cell.text) {
          element.textContent = shown(cell.text);
          caret(element);
        }
      } else {
        element.replaceChildren();
        inlineDom(cell.nodes, element);
      }
    }));
    if (wrap.cfe.focus) {
      const target = cellAt(wrap, ...wrap.cfe.focus);
      wrap.cfe.focus = undefined;
      if (target) queueMicrotask(() => caret(target, true));
    }
  }

  private wire(wrap: Wrap) {
    const table = wrap.querySelector("table")!;
    const cellOf = (event: Event) => (event.target as HTMLElement).closest<CellElement>("[data-cell]");
    table.addEventListener("focusin", (event) => {
      const cell = cellOf(event);
      if (!cell) return;
      wrap.cfe.at = cell.cfeAt;
      const now = wrap.cfe.data.rows[cell.cfeAt[0]]?.[cell.cfeAt[1]];
      // While a cell is edited it shows its Markdown; the others show it as it will read.
      if (now && cell.textContent !== shown(now.text)) cell.textContent = shown(now.text);
    });
    table.addEventListener("focusout", (event) => {
      const cell = cellOf(event);
      if (!cell) return;
      push(wrap, cell);
      const now = wrap.cfe.data.rows[cell.cfeAt[0]]?.[cell.cfeAt[1]];
      if (now) { cell.replaceChildren(); inlineDom(now.nodes, cell); }
    });
    table.addEventListener("compositionstart", () => { wrap.cfe.composing = true; });
    table.addEventListener("compositionend", (event) => {
      wrap.cfe.composing = false;
      const cell = cellOf(event);
      if (cell) push(wrap, cell);
    });
    table.addEventListener("input", (event) => {
      const cell = cellOf(event);
      if (cell && !(event as InputEvent).isComposing && !wrap.cfe.composing) push(wrap, cell);
    });
    table.addEventListener("keydown", (event) => {
      const cell = cellOf(event);
      if (!cell || event.isComposing) return;
      const { view, data } = wrap.cfe;
      const [row, column] = cell.cfeAt;
      const rows = data.rows.length, columns = data.rows[0]!.length;
      const key = event.key;
      const mod = event.ctrlKey || event.metaKey;
      const go = (r: number, c: number, atStart = false) => { const next = cellAt(wrap, r, c); if (next) caret(next, atStart); };
      const act = (action: string) => { push(wrap, cell); wrap.cfe.at = [row, column]; tableAction(wrap, action); };
      const stop = () => { event.preventDefault(); event.stopPropagation(); };
      if (mod && !event.altKey && key.toLowerCase() === "z") { stop(); push(wrap, cell); (event.shiftKey ? redo : undo)(view); }
      else if (mod && key.toLowerCase() === "y") { stop(); redo(view); }
      // Save from inside a cell: the cell's text goes into the note first, then the editor's own shortcut runs.
      else if (mod && !event.altKey && !event.shiftKey && key.toLowerCase() === "s") { stop(); push(wrap, cell); runScopeHandlers(view, event, "editor"); }
      else if (event.altKey && event.shiftKey && key.startsWith("Arrow")) {
        stop();
        act(key === "ArrowDown" ? "row" : key === "ArrowRight" ? "column" : key === "ArrowUp" ? "remove-row" : "remove-column");
      } else if (key === "ContextMenu" || (key === "F10" && event.shiftKey)) {
        stop();
        wrap.querySelector<HTMLElement>(".cfe-tblbar button")?.focus();
      } else if (key === "Tab") {
        stop();
        const index = row * columns + column + (event.shiftKey ? -1 : 1);
        if (index < 0) leave(wrap, false);
        else if (index >= rows * columns) { push(wrap, cell); wrap.cfe.at = [row, 0]; tableAction(wrap, "row"); }
        else go(Math.floor(index / columns), index % columns);
      } else if (key === "Enter") {
        stop();
        if (mod) leave(wrap, true);
        else if (row + 1 < rows) go(row + 1, column, true);
        else act("row");
      } else if (key === "Escape") { stop(); leave(wrap, true); }
      else if (key === "ArrowDown" || key === "ArrowUp") {
        const next = row + (key === "ArrowDown" ? 1 : -1);
        stop();
        if (next < 0) leave(wrap, false); else if (next >= rows) leave(wrap, true); else go(next, column);
      } else if ((key === "ArrowLeft" || key === "ArrowRight") && !event.shiftKey && getSelection()?.isCollapsed) {
        const [offset, length] = caretOffset(cell);
        const forward = (key === "ArrowRight") !== (getComputedStyle(cell).direction === "rtl");
        const index = row * columns + column + (forward ? 1 : -1);
        if ((forward ? offset === length : offset === 0) && index >= 0 && index < rows * columns) {
          stop();
          go(Math.floor(index / columns), index % columns, forward);
        }
      }
    });
  }

  ignoreEvent() { return true; }
}

/** Put the caret in a cell of the table that starts at `from`. */
export function focusTable(view: EditorView, from: number, last = false): boolean {
  for (const wrap of view.contentDOM.querySelectorAll<Wrap>(".cfe-table-wrap")) {
    if (view.posAtDOM(wrap) !== from) continue;
    const cell = last ? cellAt(wrap, wrap.cfe.data.rows.length - 1, 0) : cellAt(wrap, 0, 0);
    if (cell) { caret(cell, !last); return true; }
  }
  return false;
}
