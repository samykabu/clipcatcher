export type Kind = "text" | "opaque" | "break" | "soft" | "strong" | "em" | "strike" | "mark" | "code" | "link" | "wiki" | "image"
  | "p" | "heading" | "quote" | "ul" | "ol" | "li" | "pre" | "hr" | "table" | "row" | "th" | "td";

export interface MarkdownNode {
  kind: Kind;
  start: number;
  end: number;
  children?: MarkdownNode[];
  text?: string;
  marker?: string;
  prefixEnd?: number;
  suffixStart?: number;
  target?: string;
  title?: string;
  level?: number;
  align?: "left" | "center" | "right";
  sibling?: string;
  caption?: boolean;
  /** A task item: whether it is ticked, and where its box ends (after "[ ] "). */
  checked?: boolean;
  markEnd?: number;
  /** A quote that is a callout: its kind in lower case. The title is `title`, from prefixEnd to suffixStart. */
  callout?: string;
  /** A heading written as a line of text over a line of = or -. */
  setext?: boolean;
}

interface Line { text: string; start: number; eol: string; }

const fence = /^ {0,3}(`{3,}|~{3,})(.*)$/;
const heading = /^ {0,3}(#{1,6})[ \t]+(.*)$/;
const quote = /^ {0,3}>[ \t]?/;
const item = /^( *)([-+*]|\d{1,9}[.)])([ \t]+)(.*)$/;
const rule = /^ {0,3}(?:(?:-[ \t]*){3,}|(?:\*[ \t]*){3,}|(?:_[ \t]*){3,})$/;
const setext = /^ {0,3}(?:=+|-+)\s*$/;
const indented = /^(?: {4}| *\t)/;

function trimPrefix(line: Line, width: number): Line {
  return { ...line, text: line.text.slice(width), start: line.start + width };
}

function leaf(kind: Kind, start: number, end: number, text: string): MarkdownNode {
  return { kind, start, end, text };
}

function closingFence(text: string, marker: string): boolean {
  return new RegExp("^ {0,3}" + marker[0] + "{" + marker.length + ",}[ \\t]*$").test(text);
}

function tableCells(line: string) {
  const pipes = [];
  let slashes = 0;
  for (let i = 0; i < line.length; i++) {
    const char = line[i];
    if (char === "|" && slashes % 2 === 0) pipes.push(i);
    slashes = char === "\\" ? slashes + 1 : 0;
  }
  if (!pipes.length) return [];
  const first = line.length - line.trimStart().length;
  const last = line.trimEnd().length - 1;
  const ends = [...pipes, line.length];
  let start = pipes[0] === first ? ends.shift()! + 1 : 0;
  if (pipes.at(-1) === last) ends.pop();
  return ends.map((end) => {
    const raw = line.slice(start, end);
    const text = raw.trim();
    const offset = start + (text ? raw.length - raw.trimStart().length : Math.floor(raw.length / 2));
    start = end + 1;
    return { text, offset };
  });
}

const reference = /!?\[(?:\\.|[^\\\]])*\]\[(?:\\.|[^\\\]])*\]|!?\[\[[^\]]*\]\]|\[\^[^\]]+\]|\[[ xX]\](?=\s|$)/y;
const opaqueInline = /<!--.*?(?:-->|$)|<[A-Za-z!/][^>]*>|\$[^$]+\$/y;
const wiki = /\[\[([^\]|\n]+)(?:\|([^\]\n]*))?\]\]/y;
const callout = /^\[!([A-Za-z]+)\][+-]?[ \t]*(.*)$/;
const task = /^\[([ xX])\](?:[ \t]+|$)/;
const destination = String.raw`<[^>\n]+>|(?:\\[()]|[^\s()]|\([^()\s]*\))+`;
const entities: Record<string, string> = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'" };
/** The address a written destination stands for: escapes and entities are part of the writing only. */
export function unescaped(written: string): string {
  return written.replace(/^<([^>]*)>$/, "$1").replace(/\\([!-/:-@[-`{-~])/g, "$1")
    .replace(/&(?:(amp|lt|gt|quot|apos)|#(\d{1,7})|#[xX]([0-9a-fA-F]{1,6}));/g, (whole, name?: string, ten?: string, hex?: string) => {
      const code = name ? 0 : parseInt(ten ?? hex!, ten ? 10 : 16);
      return name ? entities[name]! : code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : whole;
    });
}
const target = String.raw`\((${destination})(?:\s+"([^"]*)")?\)`;
// A label may hold pictures, so a linked picture is one link.
const picture = String.raw`!\[(?:\\.|[^\\\]])*\]\((?:${destination})(?:\s+"[^"]*")?\)`;
const link = new RegExp(String.raw`(!?)\[((?:\\.|${picture}|!(?!\[)|[^\\\]!])*)\]${target}`, "y");
const closedLink = new RegExp(String.raw`^\]${target}`);

// Split inline syntax before pairing marks so delimiter text in links, escapes and code cannot close a mark.
function inline(text: string, start: number, cell: boolean, depth = 0): MarkdownNode[] {
  if (depth > 12) return [leaf("opaque", start, start + text.length, text)];
  const result: MarkdownNode[] = [];
  let plain = 0;
  const flush = (end: number) => {
    if (end > plain) result.push(leaf("text", start + plain, start + end, text.slice(plain, end)));
  };
  for (let i = 0; i < text.length;) {
    let node: MarkdownNode | undefined;
    const at = start + i;
    const char = text[i]!;
    if (char === "\\" && /[\\`*_\[\]!<>#|~+.)\-=$]/.test(text[i + 1] ?? "")) {
      const next = text[i + 1]!;
      // Keep an escaped cell token in one mapped literal, including its leading backslash.
      if (cell && text.startsWith("\\<br/>", i)) node = leaf("text", at, at + 6, "<br/>");
      else if (/[\\`*_\[\]!<]/.test(next) || (next === "|" && cell)
        || (/[#>~+=\-$]/.test(next) && /^\s*$/.test(text.slice(0, i)))
        || (/[.)]/.test(next) && /^\s*\d+$/.test(text.slice(0, i)))
        || ((next === "~" || next === "=") && text[i + 2] === next)) node = leaf("text", at, at + 2, next);
    } else if (char === "`") {
      const run = /^`+/.exec(text.slice(i))![0];
      let close = i + run.length;
      while (close < text.length) {
        const next = text.indexOf("`", close);
        if (next === -1) break;
        const length = /^`+/.exec(text.slice(next))![0].length;
        if (length === run.length && next > i + length) {
          node = { kind: "code", start: at, end: start + next + length, marker: run,
            children: [leaf("text", at + length, start + next, text.slice(i + length, next))] };
          break;
        }
        close = next + length;
      }
      if (!node) {
        // A lone delimiter can pair with a later insertion, so it is opaque in rich mode.
        node = leaf("opaque", at, at + run.length, run);
      }
    } else if (char === "[" || char === "!") {
      link.lastIndex = reference.lastIndex = wiki.lastIndex = i;
      const match = link.exec(text);
      const note = char === "[" ? wiki.exec(text) : null;
      if (note) {
        node = { kind: "wiki", start: at, end: at + note[0].length, target: note[1]!.trim(),
          text: (note[2] ?? note[1]!).trim() || note[1]!.trim() };
      } else if (match) {
        const [raw, image, label, destination, title] = match;
        const labelStart = at + image!.length + 1;
        node = { kind: image ? "image" : "link", start: at, end: at + raw.length,
          text: label!.replace(/\\([\\\[\]*_`!])/g, "$1"), target: unescaped(destination!),
          title, suffixStart: labelStart + label!.length,
          children: image ? undefined : inline(label!, labelStart, cell, depth + 1) };
      } else {
        const match = reference.exec(text);
        if (match) node = leaf("opaque", at, start + reference.lastIndex, match[0]);
      }
    } else if (cell && text.startsWith("<br/>", i)) {
      node = leaf("break", at, at + 5, "");
    } else if ((char === "~" || char === "=") && text[i + 1] === char) {
      // Struck and highlighted text. Words only: "a == b" stays as it is.
      const close = text.indexOf(char + char, i + 3);
      const inner = close === -1 ? "" : text.slice(i + 2, close);
      if (inner && !/^\s|\s$/.test(inner) && text[close + 2] !== char) {
        node = { kind: char === "~" ? "strike" : "mark", start: at, end: start + close + 2, marker: char + char,
          children: inline(inner, at + 2, cell, depth + 1) };
      } else {
        let end = i + 2;
        while (text[end] === char) end++;
        node = leaf("text", at, start + end, text.slice(i, end));
      }
    } else if (char === "<" || char === "$") {
      opaqueInline.lastIndex = i;
      const match = opaqueInline.exec(text);
      if (match) node = leaf("opaque", at, start + opaqueInline.lastIndex, match[0]);
    } else if (char === "*" || char === "_") {
      let end = i + 1;
      while (text[end] === char) end++;
      flush(i);
      result.push({ ...leaf("opaque", at, start + end, text.slice(i, end)), marker: text.slice(i, end) });
      i = plain = end;
      continue;
    }
    if (node) {
      flush(i);
      result.push(node);
      i = plain = node.end - start;
    } else i++;
  }
  flush(text.length);
  if (!result.length) return [leaf("text", start, start, "")];

  const stack: { marker: MarkdownNode; children: MarkdownNode[] }[] = [];
  const paired: MarkdownNode[] = [];
  const append = (node: MarkdownNode) => (stack.at(-1)?.children ?? paired).push(node);
  for (const token of result) {
    const marker = token.marker;
    if (token.kind !== "opaque" || !marker || marker.length > 3) {
      append(token);
      continue;
    }
    const open = stack.at(-1);
    if (open?.marker.marker === marker && open.children.length && /\S/.test(text[token.start - start - 1] ?? "")) {
      stack.pop();
      const triple = marker.length === 3;
      const children: MarkdownNode[] = triple ? [{ kind: "strong", start: open.marker.start + 1,
        end: token.end - 1, marker: marker.slice(1), children: open.children }] : open.children;
      append({ kind: marker.length === 2 ? "strong" : "em", start: open.marker.start,
        end: token.end, marker: triple ? marker[0]! : marker, children });
    } else if (stack.length < 12 && /\S/.test(text[token.end - start] ?? "")) {
      stack.push({ marker: token, children: [] });
    } else append(token);
  }
  while (stack.length) {
    const { marker, children } = stack.pop()!;
    append(marker);
    for (const child of children) append(child);
  }
  return paired.flatMap((node, index) => node.kind === "break"
    && (paired[index + 1]?.kind !== "text" || paired[index + 1]?.start !== node.end)
    ? [node, leaf("text", node.end, node.end, "")] : [node]);
}

export function parseMarkdown(source: string): MarkdownNode[] {
  const lines: Line[] = [];
  let start = 0;
  for (const match of source.matchAll(/\r\n|\r|\n/g)) {
    lines.push({ text: source.slice(start, match.index), start, eol: match[0] });
    start = match.index! + match[0].length;
  }
  lines.push({ text: source.slice(start), start, eol: "" });
  if (source.startsWith("\ufeff")) lines[0] = trimPrefix(lines[0]!, 1);
  const nodes = blocks(lines);
  return nodes.length ? nodes : [{ kind: "p", start: source.length, end: source.length,
    children: [leaf("text", source.length, source.length, "")] }];
}

const blank = (node: MarkdownNode) => (node.kind === "text" || node.kind === "soft") && !node.text!.trim();
const every = (nodes: MarkdownNode[] = [], test: (node: MarkdownNode) => boolean) => {
  const shown = nodes.filter((node) => !blank(node));
  return shown.length > 0 && shown.every(test);
};
const pictured = (node: MarkdownNode): boolean => node.kind === "image" || (node.kind === "link" && every(node.children, pictured));
const italic = (node: MarkdownNode): boolean => node.kind === "em" || (node.kind === "link" && every(node.children, italic));

/** Older clips kept a picture as a link with the picture's file name as its label. */
function namesPicture({ kind, text, target }: MarkdownNode) {
  const name = /^https?:\/\/[^?#]*\/([^/?#]+\.(?:png|jpe?g|gif|webp|avif|svg))(?:[?#]|$)/i.exec(target ?? "")?.[1];
  if (kind !== "link" || !name) return false;
  const label = text!.replace(/\\([!-/:-@[-`{-~])/g, "$1");
  if (label === name) return true;
  try { return label === decodeURIComponent(name); } catch { return false; }
}

/** Older clips kept what Medium tells screen readers before a picture. */
const zoomHint = "Press enter or click to view image in full size";

/** The blocks as the reading page shows them. The editor keeps the exact ones: these no longer map to the source. */
export function readable(blocks: MarkdownNode[], source: string, pictures: boolean): MarkdownNode[] {
  const raw = (node?: MarkdownNode) => node?.kind === "p" ? source.slice(node.start, node.end).trim() : "";
  const result: MarkdownNode[] = [];
  const nodes = blocks.map((node) => {
    if (node.kind === "quote" || node.kind === "li" || node.kind === "ul" || node.kind === "ol") {
      return { ...node, children: readable(node.children!, source, pictures) };
    }
    const only = node.children?.filter((child) => !blank(child)) ?? [];
    return pictures && node.kind === "p" && only.length === 1 && namesPicture(only[0]!)
      ? { ...node, children: [{ ...only[0]!, kind: "image" as const, text: "", children: undefined }] } : node;
  });
  for (let i = 0; i < nodes.length; i++) {
    let node = nodes[i]!;
    const next = nodes[i + 1];
    if (raw(node) === zoomHint && next?.kind === "p" && every(next.children, (child) => pictured(child) || namesPicture(child))) continue;
    if (raw(node) === "[") {
      // Older clips spread a link around blocks over several paragraphs: "[", the blocks, "](address)".
      let end = i + 1;
      while (end < nodes.length && end - i < 12 && raw(nodes[end]) !== "[" && !closedLink.test(raw(nodes[end]))
        && (nodes[end]!.kind === "p" || nodes[end]!.kind === "heading")) end++;
      const last = nodes[end];
      const close = closedLink.exec(raw(last));
      if (last && close) {
        const address = unescaped(close[1]!);
        const children = nodes.slice(i + 1, end).flatMap((block, index) =>
          index ? [leaf("text", block.start, block.start, " "), ...block.children!] : block.children!);
        const after = raw(last).slice(close[0].length);
        node = { kind: "p", start: node.start, end: last.end, children: [
          { kind: "link", start: node.start, end: last.end, target: address, title: close[2],
            children: children.length ? children : [leaf("text", last.start, last.start, address)] },
          ...(after ? inline(after, last.end - after.length, false) : [])] };
        i = end;
      }
    }
    const previous = result.at(-1);
    if (node.kind === "p" && previous?.kind === "p" && every(previous.children, pictured) && every(node.children, italic)) {
      node = { ...node, caption: true };
    }
    result.push(node);
  }
  return result;
}

function lineEnd(line: Line) { return line.start + line.text.length; }

function paragraph(lines: Line[]): MarkdownNode[] {
  const result: MarkdownNode[] = [];
  for (const [index, line] of lines.entries()) {
    const next = lines[index + 1];
    const hard = next && /(?:\\\\)*\\$| {2,}$/.exec(line.text);
    const hardStart = hard ? hard.index + (hard[0].startsWith("\\") ? hard[0].length - 1 : 0) : line.text.length;
    result.push(...inline(line.text.slice(0, hardStart), line.start, false));
    if (next) result.push({ ...leaf(hard ? "break" : "soft", line.start + hardStart, next.start, hard ? "" : "\n"),
      prefixEnd: lineEnd(line) + line.eol.length });
  }
  return result;
}

function tableAt(lines: Line[], i: number) {
  const header = tableCells(lines[i]?.text ?? "");
  const divider = tableCells(lines[i + 1]?.text ?? "");
  if (header.length && divider.length && divider.every(({ text }) => /^(?=.{3,}$):?-+:?$/.test(text))) {
    return { header, divider };
  }
}

function blocks(lines: Line[], depth = 0, protectedRegion = false): MarkdownNode[] {
  if (depth > 12 || protectedRegion) return lines.map((line) => ({
    kind: "p", start: line.start, end: lineEnd(line), children: [leaf("opaque", line.start, lineEnd(line), line.text)],
  }));
  const nodes: MarkdownNode[] = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i++]!;
    if (!line.text.trim()) continue;
    const at = line.start;
    const code = fence.exec(line.text);
    const title = heading.exec(line.text);
    const firstItem = item.exec(line.text);
    const table = tableAt(lines, i - 1);
    if (code) {
      const marker = code[1]!;
      const body: Line[] = [];
      while (i < lines.length && !closingFence(lines[i]!.text, marker)) body.push(lines[i++]!);
      const close = lines[i];
      if (close) i++;
      const codeIndent = code[0].length - code[0].trimStart().length;
      const children: MarkdownNode[] = [];
      for (const [index, raw] of body.entries()) {
        const content = trimPrefix(raw, Math.min(codeIndent, /^ */.exec(raw.text)![0].length));
        if (index) {
          const previous = body[index - 1]!;
          children.push({ ...leaf("soft", lineEnd(previous), content.start, "\n"),
            prefixEnd: lineEnd(previous) + previous.eol.length });
        }
        children.push(leaf("text", content.start, lineEnd(content), content.text));
      }
      nodes.push({ kind: "pre", start: at, end: lineEnd(close ?? body.at(-1) ?? line), marker,
        children: close ? children : [leaf("opaque", at, lineEnd(body.at(-1) ?? line), body.map(({ text }) => text).join("\n"))] });
    } else if (indented.test(line.text) || /^\[[^\]]+\]:|^ {0,3}<!--|^ {0,3}\$\$/.test(line.text)) {
      const body = [line];
      const terminator = line.text.startsWith("<!--") ? "-->" : line.text.startsWith("$$") ? "$$" : "";
      if (terminator && !line.text.slice(terminator === "$$" ? 2 : 4).includes(terminator)) {
        while (i < lines.length) {
          const next = lines[i++]!;
          body.push(next);
          if (next.text.includes(terminator)) break;
        }
      } else while (i < lines.length && indented.test(lines[i]!.text)) body.push(lines[i++]!);
      const end = lineEnd(body.at(-1)!);
      nodes.push({ kind: "p", start: at, end, children: [leaf("opaque", at, end, body.map(({ text }) => text).join("\n"))] });
    } else if (title) {
      const text = title[2]!.replace(/[ \t]+#+[ \t]*$/, "");
      const content = at + line.text.length - title[2]!.length;
      nodes.push({ kind: "heading", start: at, end: lineEnd(line), level: title[1]!.length,
        prefixEnd: content, suffixStart: content + text.length, children: inline(text, content, false) });
    } else if (quote.test(line.text)) {
      const body = [trimPrefix(line, quote.exec(line.text)![0].length)];
      while (i < lines.length && quote.test(lines[i]!.text)) {
        const next = lines[i++]!;
        body.push(trimPrefix(next, quote.exec(next.text)![0].length));
      }
      const lazy = [];
      while (i < lines.length && lines[i]!.text.trim() && !startsBlock(lines, i)) lazy.push(lines[i++]!);
      const call = lazy.length ? null : callout.exec(body[0]!.text);
      const first = body[0]!;
      const titleStart = call ? lineEnd(first) - call[2]!.length : 0;
      nodes.push({ kind: "quote", start: at, end: lineEnd(lazy.at(-1) ?? body.at(-1)!),
        ...(call ? { callout: call[1]!.toLowerCase(), title: call[2]!.trim(), marker: first.text.slice(0, first.text.indexOf("]") + 1),
          prefixEnd: titleStart, suffixStart: titleStart + call[2]!.trimEnd().length } : {}),
        children: blocks(call ? body.slice(1) : [...body, ...lazy], depth + 1, lazy.length > 0) });
    } else if (rule.test(line.text)) {
      nodes.push({ kind: "hr", start: at, end: lineEnd(line) });
    } else if (firstItem) {
      const ordered = /^\d/.test(firstItem[2]!);
      const indent = firstItem[1]!.length;
      const rows: MarkdownNode[] = [];
      let row = line;
      let current = firstItem;
      for (;;) {
        const width = current[1]!.length + current[2]!.length + current[3]!.length;
        const body = [trimPrefix(row, width)];
        const prefixEnd = body[0]!.start;
        const box = task.exec(body[0]!.text);
        if (box) body[0] = trimPrefix(body[0]!, box[0].length);
        let uncertain = current[3]!.includes("\t");
        while (i < lines.length) {
          const next = lines[i]!;
          const blank = !next.text.trim();
          if (blank) {
            const after = lines.slice(i + 1).find(({ text }) => text.trim());
            if (!after || !(after.text.search(/\S/) >= width || item.exec(after.text)?.[1]?.length === indent)) break;
          } else if (next.text.search(/\S/) < width) {
            if (startsBlock(lines, i) && !/^ *\t/.test(next.text)) break;
            uncertain = true;
          }
          const spaces = /^ */.exec(next.text)![0].length;
          if (/^ *\t/.test(next.text) && spaces < width) uncertain = true;
          body.push(trimPrefix(next, Math.min(width, spaces)));
          i++;
        }
        const children = blocks(body, depth + 1, uncertain);
        if (!uncertain && !children.length) {
          const start = body[0]!.start;
          children.push({ kind: "p", start, end: start, children: [leaf("text", start, start, "")] });
        }
        if (!uncertain && body.length === 1 && children[0]?.kind === "p") {
          children[0].sibling = row.text.slice(0, width);
        }
        rows.push({ kind: "li", start: row.start, end: lineEnd(body.at(-1)!),
          level: ordered ? parseInt(current[2]!, 10) : undefined, prefixEnd,
          ...(box && !uncertain ? { checked: box[1] !== " ", markEnd: body[0]!.start } : {}), children });
        const next = item.exec(lines[i]?.text ?? "");
        if (!next || next[1]!.length !== indent || /^\d/.test(next[2]!) !== ordered) break;
        row = lines[i++]!;
        current = next;
      }
      nodes.push({ kind: ordered ? "ol" : "ul", start: at, end: rows.at(-1)!.end, level: rows[0]!.level, children: rows });
    } else if (table) {
      const rows = [line];
      i++;
      while (i < lines.length && tableCells(lines[i]!.text).length && !startsNonTableBlock(lines[i]!.text)) rows.push(lines[i++]!);
      const slots = rows.map(({ text }) => tableCells(text));
      const valid = slots.every((row) => row.length === table.divider.length);
      nodes.push({ kind: "table", start: at, end: lineEnd(rows.at(-1)!),
        children: rows.map((row, index) => ({ kind: "row", start: row.start, end: lineEnd(row),
          children: slots[index]!.map(({ text, offset }, column) => {
            const start = row.start + offset;
            const separator = table.divider[column]?.text ?? "";
            return { kind: index ? "td" : "th", start, end: start + text.length,
              align: separator.startsWith(":") ? (separator.endsWith(":") ? "center" : "left")
                : separator.endsWith(":") ? "right" : undefined,
              children: valid ? inline(text, start, true) : [leaf("opaque", start, start + text.length, text)] };
          }) })),
      });
    } else {
      const body = [line];
      while (i < lines.length && lines[i]!.text.trim() && !startsBlock(lines, i) && !setext.test(lines[i]!.text)) body.push(lines[i++]!);
      const underline = lines[i] && setext.test(lines[i]!.text) ? lines[i++] : undefined;
      const end = lineEnd(underline ?? body.at(-1)!);
      if (underline && body.length === 1) {
        const content = at + line.text.length - line.text.trimStart().length;
        const text = line.text.trim();
        nodes.push({ kind: "heading", start: at, end, level: underline.text.includes("=") ? 1 : 2, setext: true,
          prefixEnd: content, suffixStart: content + text.length, children: inline(text, content, false) });
      } else nodes.push({ kind: "p", start: at, end,
        children: underline ? [leaf("opaque", at, end, [...body, underline].map(({ text }) => text).join("\n"))] : paragraph(body) });
    }
  }
  return nodes;
}

function startsNonTableBlock(text: string) {
  return [fence, heading, quote, rule, item, indented].some((pattern) => pattern.test(text));
}

function startsBlock(lines: Line[], index: number) {
  return startsNonTableBlock(lines[index]!.text) || !!tableAt(lines, index);
}
