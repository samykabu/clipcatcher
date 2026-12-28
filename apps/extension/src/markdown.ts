/**
 * Draws Markdown for the preview. Everything becomes elements made here and
 * text nodes: no HTML from the page is parsed, nothing is loaded from the
 * network, and links and pictures are shown but lead nowhere.
 */

const SAFE_LINK = /^(?:https?:|mailto:)/i;

/** Each of these finds its own direction, so an Arabic heading does not turn an English paragraph around. */
const OWN_DIRECTION = /^(?:p|h[1-6]|li|blockquote|th|td|pre)$/;

function make(tag: string, className?: string, text?: string): HTMLElement {
  const node = document.createElement(tag);
  if (OWN_DIRECTION.test(tag)) node.dir = tag === "pre" ? "ltr" : "auto";
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

/** The end of a bracketed part that starts at `from`, counting nested pairs and skipping escapes. */
function closing(text: string, from: number, open: string, close: string): number {
  let depth = 0;
  for (let at = from; at < text.length; at++) {
    const char = text[at];
    if (char === "\\") at++;
    else if (char === open) depth++;
    else if (char === close && --depth === 0) return at;
  }
  return -1;
}

/** `[text](address "title")` at `from`, or undefined. */
function link(text: string, from: number): { label: string; url: string; end: number } | undefined {
  const labelEnd = closing(text, from, "[", "]");
  if (labelEnd < 0 || text[labelEnd + 1] !== "(") return undefined;
  const urlEnd = closing(text, labelEnd + 1, "(", ")");
  if (urlEnd < 0) return undefined;
  const url = text.slice(labelEnd + 2, urlEnd).trim().replace(/\s+"[^"]*"$/, "").replace(/^<(.*)>$/, "$1");
  return { label: text.slice(from + 1, labelEnd), url, end: urlEnd + 1 };
}

const MARKS: [string, string][] = [["**", "strong"], ["__", "strong"], ["~~", "s"], ["==", "mark"], ["*", "em"], ["_", "em"]];

/** Inline Markdown into `into`. */
export function inline(text: string, into: Node, depth = 0): void {
  let plain = "";
  const flush = (): void => { if (plain) into.appendChild(document.createTextNode(plain)); plain = ""; };
  for (let at = 0; at < text.length;) {
    const char = text[at]!;
    if (char === "\\" && at + 1 < text.length && /[!-/:-@[-`{-~]/.test(text[at + 1]!)) {
      plain += text[at + 1];
      at += 2;
      continue;
    }
    if (char === "\n") {
      const hard = / {2,}$/.test(plain) || plain.endsWith("\\");
      plain = plain.replace(/(?: +|\\)$/, "");
      if (hard) { flush(); into.appendChild(make("br")); } else plain += " ";
      at++;
      continue;
    }
    if (char === "`") {
      const ticks = /^`+/.exec(text.slice(at))![0];
      const end = text.indexOf(ticks, at + ticks.length);
      if (end > 0) {
        flush();
        into.appendChild(make("code", "", text.slice(at + ticks.length, end).replace(/^ (.+) $/s, "$1")));
        at = end + ticks.length;
        continue;
      }
    }
    if (char === "!" && text[at + 1] === "[") {
      const found = link(text, at + 1);
      if (found) {
        flush();
        into.appendChild(make("span", "pic", found.label.trim() ? `Picture: ${found.label.trim()}` : "Picture")).title = found.url;
        at = found.end;
        continue;
      }
    }
    if (char === "[" && depth < 6) {
      const found = link(text, at);
      if (found) {
        flush();
        const node = make("span", "lnk");
        if (SAFE_LINK.test(found.url)) node.title = found.url;
        inline(found.label, node, depth + 1);
        into.appendChild(node);
        at = found.end;
        continue;
      }
    }
    if (char === "<") {
      const auto = /^<((?:https?:\/\/|mailto:)[^\s<>]+)>/.exec(text.slice(at));
      if (auto) {
        flush();
        into.appendChild(make("span", "lnk", auto[1]));
        at += auto[0].length;
        continue;
      }
    }
    const mark = depth < 6 ? MARKS.find(([sign]) => text.startsWith(sign, at)) : undefined;
    if (mark) {
      const [sign, tag] = mark;
      const before = text[at - 1] ?? " ", after = text[at + sign.length] ?? " ";
      // An underscore inside a word is part of the word, as in snake_case.
      const opens = !/\s/.test(after) && (sign[0] !== "_" || !/[\p{L}\p{N}]/u.test(before));
      let end = opens ? text.indexOf(sign, at + sign.length + 1) : -1;
      while (end > 0 && (/\s/.test(text[end - 1]!) || text[end - 1] === "\\" ||
          (sign[0] === "_" && /[\p{L}\p{N}]/u.test(text[end + sign.length] ?? " ")))) {
        end = text.indexOf(sign, end + 1);
      }
      if (end > 0 && !text.slice(at, end).includes("\n\n")) {
        flush();
        const node = make(tag);
        inline(text.slice(at + sign.length, end), node, depth + 1);
        into.appendChild(node);
        at = end + sign.length;
        continue;
      }
      plain += sign;
      at += sign.length;
      continue;
    }
    plain += char;
    at++;
  }
  flush();
}

const FENCE = /^ {0,3}(`{3,}|~{3,})\s*([^\s`]*)/;
const ITEM = /^(\s*)([-*+]|\d{1,9}[.)])(?: +|$)(.*)$/;
const RULE = /^ {0,3}([-*_])(?: *\1){2,} *$/;
const HEADING = /^ {0,3}(#{1,6})(?: +|$)(.*?)(?: +#+)? *$/;
const TABLE_RULE = /^ *\|?(?: *:?-+:? *\|)+ *:?-*:? *$/;

const cells = (row: string): string[] =>
  row.trim().replace(/^\|/, "").replace(/\|$/, "").split(/(?<!\\)\|/).map((cell) => cell.trim().replaceAll("\\|", "|"));

const startsBlock = (line: string, next: string | undefined): boolean =>
  FENCE.test(line) || HEADING.test(line) || RULE.test(line) || /^ {0,3}>/.test(line) || ITEM.test(line) ||
  (line.includes("|") && next !== undefined && TABLE_RULE.test(next));

/** Block Markdown into `into`. */
export function blocks(lines: string[], into: Node, depth = 0): void {
  for (let at = 0; at < lines.length;) {
    const line = lines[at]!;
    if (!line.trim()) { at++; continue; }

    const fence = FENCE.exec(line);
    if (fence) {
      const body: string[] = [];
      for (at++; at < lines.length && !new RegExp(`^ {0,3}${fence[1]![0]}{${fence[1]!.length},}\\s*$`).test(lines[at]!); at++) body.push(lines[at]!);
      at++;
      const pre = make("pre");
      pre.appendChild(make("code", "", body.join("\n")));
      if (fence[2]) pre.dataset.lang = fence[2];
      into.appendChild(pre);
      continue;
    }
    const heading = HEADING.exec(line);
    if (heading) {
      inline(heading[2]!, into.appendChild(make(`h${heading[1]!.length}`)));
      at++;
      continue;
    }
    if (RULE.test(line)) { into.appendChild(make("hr")); at++; continue; }

    if (/^ {0,3}>/.test(line) && depth < 8) {
      const inner: string[] = [];
      for (; at < lines.length && (/^ {0,3}>/.test(lines[at]!) || (lines[at]!.trim() !== "" && inner.at(-1)?.trim())); at++) {
        inner.push(lines[at]!.replace(/^ {0,3}> ?/, ""));
      }
      blocks(inner, into.appendChild(make("blockquote")), depth + 1);
      continue;
    }

    const item = ITEM.exec(line);
    if (item && depth < 8) {
      const ordered = /\d/.test(item[2]!);
      const list = make(ordered ? "ol" : "ul");
      if (ordered && item[2] !== "1." && item[2] !== "1)") list.setAttribute("start", String(parseInt(item[2]!, 10)));
      const indent = item[1]!.length;
      while (at < lines.length) {
        const first = ITEM.exec(lines[at]!);
        if (!first || first[1]!.length !== indent || /\d/.test(first[2]!) !== ordered) break;
        const inner = [first[3]!];
        const hang = indent + first[2]!.length + 1;
        for (at++; at < lines.length; at++) {
          const next = lines[at]!;
          const space = /^\s*/.exec(next)![0].length;
          if (!next.trim()) {
            // A blank line ends the item unless more of it follows, indented.
            const after = lines.slice(at + 1).find((later) => later.trim());
            if (after === undefined || /^\s*/.exec(after)![0].length <= indent) break;
            inner.push("");
          } else if (space > indent) inner.push(next.slice(Math.min(space, hang)));
          else if (!startsBlock(next, lines[at + 1])) inner.push(next.trim());
          else break;
        }
        const li = make("li");
        const task = /^\[([ xX])\] +/.exec(inner[0]!);
        if (task) {
          inner[0] = inner[0]!.slice(task[0].length);
          li.className = "task";
          li.appendChild(make("span", task[1] === " " ? "box" : "box on", task[1] === " " ? "☐" : "☑"));
        }
        // A short item is one line of text; a long one has blocks of its own.
        if (inner.length === 1) inline(inner[0]!, li);
        else blocks(inner, li, depth + 1);
        list.appendChild(li);
        while (at < lines.length && !lines[at]!.trim()) at++;
      }
      into.appendChild(list);
      continue;
    }

    if (line.includes("|") && TABLE_RULE.test(lines[at + 1] ?? "")) {
      const table = make("table"), head = cells(line);
      const row = (names: string[], tag: string): HTMLElement => {
        const tr = make("tr");
        head.forEach((_, i) => inline(names[i] ?? "", tr.appendChild(make(tag))));
        return tr;
      };
      table.appendChild(make("thead")).appendChild(row(head, "th"));
      const body = table.appendChild(make("tbody"));
      for (at += 2; at < lines.length && lines[at]!.includes("|") && lines[at]!.trim(); at++) body.appendChild(row(cells(lines[at]!), "td"));
      const wrap = make("div", "tbl");
      wrap.appendChild(table);
      into.appendChild(wrap);
      continue;
    }

    const text = [line.replace(/^\s+/, "")];
    for (at++; at < lines.length && lines[at]!.trim() && !startsBlock(lines[at]!, lines[at + 1]); at++) {
      text.push(lines[at]!.replace(/^\s+/, ""));
    }
    const p = make("p");
    inline(text.join("\n"), p);
    // A list item that holds one paragraph reads as plain text.
    into.appendChild(p);
  }
}

/** Replaces what `into` shows with the drawn Markdown. */
export function renderMarkdown(markdown: string, into: HTMLElement): void {
  const part = document.createDocumentFragment();
  blocks(markdown.replace(/\r\n?/g, "\n").replace(/\t/g, "    ").split("\n"), part);
  into.replaceChildren(part);
}
