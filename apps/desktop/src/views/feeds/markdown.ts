// An article as Markdown, for "Copy as Markdown". It works on the cleaned HTML (clean.ts), so only
// reading markup arrives here: headings, paragraphs, lists, quotes, code, tables, links and pictures.
const esc = (text: string) => text.replace(/([\\`*_[\]])/g, "\\$1");
const squeeze = (text: string) => text.replace(/\s+/g, " ");

function inline(node: Node): string {
  if (node.nodeType === 3) return esc(squeeze(node.nodeValue ?? ""));
  if (node.nodeType !== 1) return "";
  const el = node as Element, tag = el.tagName.toLowerCase();
  const inner = () => [...el.childNodes].map(inline).join("");
  const wrap = (mark: string) => { const text = inner(); const core = text.trim(); return core ? text.replace(core, mark + core + mark) : ""; };
  switch (tag) {
    case "br": return "  \n";
    case "strong": case "b": return wrap("**");
    case "em": case "i": case "cite": return wrap("*");
    case "del": case "s": return wrap("~~");
    case "mark": return wrap("==");
    case "code": case "kbd": { const text = el.textContent ?? ""; const fence = text.includes("`") ? "``" : "`"; return text ? `${fence}${text}${fence}` : ""; }
    case "a": { const href = el.getAttribute("href"), text = inner().trim(); return href && text ? `[${text}](${href.replace(/[()\s]/g, encodeURIComponent)})` : text; }
    case "img": { const src = el.getAttribute("src") ?? ""; const alt = esc(el.getAttribute("alt") ?? ""); return /^https?:/i.test(src) ? `![${alt}](${src})` : alt ? `*${alt}*` : ""; }
    default: return inner();
  }
}
const BLOCKS = new Set(["p", "div", "h2", "h3", "h4", "h5", "h6", "ul", "ol", "blockquote", "pre", "table", "figure", "hr", "dl", "figcaption"]);
function blocks(parent: Node, out: string[], depth = 0): void {
  let run = "";
  const flush = () => { const text = run.trim(); if (text) out.push(text); run = ""; };
  for (const node of [...parent.childNodes]) {
    const tag = node.nodeType === 1 ? (node as Element).tagName.toLowerCase() : "";
    if (!BLOCKS.has(tag)) { run += inline(node); continue; }
    flush();
    const el = node as Element;
    if (/^h[2-6]$/.test(tag)) { const text = inline(el).trim(); if (text) out.push("#".repeat(Number(tag[1])) + " " + text); }
    else if (tag === "hr") out.push("---");
    else if (tag === "pre") out.push("```\n" + (el.textContent ?? "").replace(/\n+$/, "") + "\n```");
    else if (tag === "blockquote") { const inner: string[] = []; blocks(el, inner); out.push(inner.join("\n\n").split("\n").map((line) => (line ? "> " + line : ">")).join("\n")); }
    else if (tag === "ul" || tag === "ol") out.push(list(el, depth));
    else if (tag === "table") out.push(table(el));
    else if (tag === "figcaption") { const text = inline(el).trim(); if (text) out.push("*" + text + "*"); }
    else blocks(el, out, depth);
  }
  flush();
}
function list(el: Element, depth: number): string {
  const ordered = el.tagName.toLowerCase() === "ol", start = Number(el.getAttribute("start") ?? 1) || 1, pad = "  ".repeat(depth), lines: string[] = [];
  [...el.children].filter((child) => child.tagName.toLowerCase() === "li").forEach((item, i) => {
    const own: string[] = [];
    const copy = item.cloneNode(true) as Element, nested = [...copy.children].filter((child) => /^(ul|ol)$/i.test(child.tagName));
    nested.forEach((child) => child.remove());
    blocks(copy, own, depth + 1);
    const mark = ordered ? `${start + i}. ` : "- ";
    lines.push(pad + mark + own.join("\n\n").split("\n").join("\n" + pad + " ".repeat(mark.length)));
    for (const child of nested) lines.push(list(child, depth + 1));
  });
  return lines.join("\n");
}
function table(el: Element): string {
  const rows = [...el.querySelectorAll("tr")].map((row) => [...row.children].map((cell) => inline(cell).trim().replace(/\|/g, "\\|").replace(/\n/g, " ")));
  const width = Math.max(0, ...rows.map((row) => row.length));
  if (!width) return "";
  const line = (cells: string[]) => "| " + Array.from({ length: width }, (_, i) => cells[i] ?? "").join(" | ") + " |";
  return [line(rows[0]!), line(Array.from({ length: width }, () => "---")), ...rows.slice(1).map(line)].join("\n");
}

export interface ArticleFacts { title: string; url: string; feedTitle: string; authors: string[]; publishedAt: number | null }
/** The whole article: properties at the top as Obsidian reads them, then the title and the text. */
export function articleMarkdown(facts: ArticleFacts, cleanHtml: string, doc: Document): string {
  const host = doc.createElement("div");
  host.innerHTML = cleanHtml;
  const out: string[] = [];
  blocks(host, out);
  const quote = (text: string) => JSON.stringify(text);
  const front = ["---", "title: " + quote(facts.title), "source: " + quote(facts.url), "feed: " + quote(facts.feedTitle),
    ...(facts.authors.length ? ["author: " + quote(facts.authors.join(", "))] : []),
    ...(facts.publishedAt ? ["published: " + new Date(facts.publishedAt * 1000).toISOString().slice(0, 10)] : []), "---"];
  return front.join("\n") + "\n\n# " + esc(facts.title) + "\n\n" + out.join("\n\n") + "\n";
}

/** A page of its own for the printer: the article and nothing of the app around it. */
export function printPage(facts: ArticleFacts, cleanHtml: string, rtl: boolean): string {
  const text = (value: string) => value.replace(/[&<>"]/g, (ch) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[ch]!);
  const by = [facts.feedTitle, facts.authors.join(", "), facts.publishedAt ? new Date(facts.publishedAt * 1000).toLocaleDateString("en", { day: "numeric", month: "long", year: "numeric" }) : ""].filter(Boolean).map(text).join(" · ");
  return `<!doctype html><html lang="${rtl ? "ar" : "en"}" dir="${rtl ? "rtl" : "ltr"}"><head><meta charset="utf-8"><title>${text(facts.title)}</title><style>
@page{margin:18mm 16mm}
body{font:12pt/1.6 "Sitka Text",Georgia,serif;color:#000;background:#fff;margin:0;overflow-wrap:break-word}
[dir=rtl] body,body[dir=rtl]{font-family:"Segoe UI",sans-serif;line-height:1.9}
h1{font:700 22pt/1.2 "Sitka Heading",Georgia,serif;margin:0 0 6pt}
.by{font:9.5pt "Segoe UI",sans-serif;color:#444;margin-bottom:14pt}
.from{font:9pt "Segoe UI",sans-serif;color:#444;margin-top:18pt;padding-top:6pt;border-top:.5pt solid #999;direction:ltr;text-align:left;overflow-wrap:anywhere}
h2{font:600 15pt/1.25 "Sitka Heading",Georgia,serif;margin:16pt 0 5pt}h3,h4,h5,h6{font:600 12.5pt/1.3 "Sitka Heading",Georgia,serif;margin:13pt 0 4pt}
h2,h3,h4{break-after:avoid}p{margin:0 0 8pt;orphans:3;widows:3}
blockquote{margin:10pt 0;padding:0 14pt;border-inline-start:2pt solid #888;font-style:italic}
img{max-width:100%;height:auto;break-inside:avoid}figure{margin:10pt 0;break-inside:avoid}figcaption{font-size:9.5pt;color:#444}
pre{font:9.5pt/1.45 "Cascadia Mono",Consolas,monospace;border:.5pt solid #999;padding:6pt;white-space:pre-wrap;direction:ltr;text-align:left;break-inside:avoid}code{font-family:"Cascadia Mono",Consolas,monospace;font-size:.9em}
table{border-collapse:collapse;width:100%;font-size:10.5pt;margin:8pt 0}td,th{border:.5pt solid #777;padding:3pt 5pt;text-align:start;vertical-align:top}
a{color:#000;text-decoration:underline}
</style></head><body dir="${rtl ? "rtl" : "ltr"}"><h1>${text(facts.title)}</h1><div class="by" dir="ltr"${rtl ? ' style="text-align:right"' : ""}>${by}</div>${cleanHtml}<div class="from">${text(facts.url)}</div></body></html>`;
}
