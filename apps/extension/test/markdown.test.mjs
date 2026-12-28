/** The preview draws Markdown with elements it makes itself. Nothing from the page becomes markup. */
import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";

const { window } = new JSDOM("<!doctype html><div id=box></div>");
globalThis.document = window.document;
const { renderMarkdown } = await import("../dist/markdown.js");
const box = window.document.getElementById("box");
/** Every block finds its own direction. That attribute is left out here so the structure reads plainly. */
const html = (markdown) => { renderMarkdown(markdown, box); return box.innerHTML.replace(/ dir="(auto|ltr)"/g, ""); };

test("blocks: headings, paragraphs, quotes, rules and code", () => {
  assert.equal(html("# One\n\n## Two ##\n\nA line\nand its end.\n\n---"), "<h1>One</h1><h2>Two</h2><p>A line and its end.</p><hr>");
  assert.equal(html("> quoted\n> more\n\nafter"), "<blockquote><p>quoted more</p></blockquote><p>after</p>");
  assert.equal(html("```js\nconst a = \"<b>\";\n# not a heading\n```\nafter"), '<pre data-lang="js"><code>const a = "&lt;b&gt;";\n# not a heading</code></pre><p>after</p>');
  assert.equal(html("~~~\nopen to the end"), "<pre><code>open to the end</code></pre>");
  assert.equal(html("first  \nsecond\\\nthird"), "<p>first<br>second<br>third</p>");
});

test("lists: bullets, numbers, nesting and tasks", () => {
  assert.equal(html("- one\n- two\n  - inner\n- three"), "<ul><li>one</li><li><p>two</p><ul><li>inner</li></ul></li><li>three</li></ul>");
  assert.equal(html("3. three\n4. four"), '<ol start="3"><li>three</li><li>four</li></ol>');
  assert.equal(html("1. one\n\n2. two\n\ntext"), "<ol><li>one</li><li>two</li></ol><p>text</p>");
  assert.equal(html("- [ ] todo\n- [x] done"), '<ul><li class="task"><span class="box">☐</span>todo</li><li class="task"><span class="box on">☑</span>done</li></ul>');
  assert.equal(html("- one\n* other list"), "<ul><li>one</li><li>other list</li></ul>");
});

test("tables", () => {
  assert.equal(html("| a | b |\n|---|:-:|\n| 1 | 2 \\| 3 |\n| only |"),
    '<div class="tbl"><table><thead><tr><th>a</th><th>b</th></tr></thead><tbody><tr><td>1</td><td>2 | 3</td></tr><tr><td>only</td><td></td></tr></tbody></table></div>');
  assert.equal(html("a | b"), "<p>a | b</p>", "a line with a bar is not a table by itself");
});

test("inline: emphasis, code, links and pictures", () => {
  assert.equal(html("**bold** *em* _em_ ~~gone~~ ==marked== `code <b>`"), "<p><strong>bold</strong> <em>em</em> <em>em</em> <s>gone</s> <mark>marked</mark> <code>code &lt;b&gt;</code></p>");
  assert.equal(html("snake_case_name and 2 * 3 * 4 and \\*not\\*"), "<p>snake_case_name and 2 * 3 * 4 and *not*</p>");
  assert.equal(html("**bold with *em* inside**"), "<p><strong>bold with <em>em</em> inside</strong></p>");
  assert.equal(html("[text **b**](https://example.com/a_(b) \"t\")"), '<p><span class="lnk" title="https://example.com/a_(b)">text <strong>b</strong></span></p>');
  assert.equal(html("![A chart](https://example.com/c.png) <https://example.com>"), '<p><span class="pic" title="https://example.com/c.png">Picture: A chart</span> <span class="lnk">https://example.com</span></p>');
  assert.equal(html("[open [x] end"), "<p>[open [x] end</p>");
});

test("nothing from the page becomes markup, a link or a request", () => {
  const evil = '<img src=x onerror="hacked=1"><script>hacked=1</script>\n\n[a](javascript:hacked=1) [b](data:text/html,x) ![c](javascript:1)\n\n<a href="https://evil.example">x</a>';
  renderMarkdown(evil, box);
  assert.equal(box.querySelectorAll("img, script, a, iframe, object, embed, link, style, form, input, [href], [src], [onerror], [style]").length, 0);
  assert.match(box.textContent, /<img src=x onerror="hacked=1">/);
  assert.deepEqual([...box.querySelectorAll(".lnk")].map((node) => node.title), ["", ""], "an unsafe address is not even shown as a hint");
  assert.equal(globalThis.hacked, undefined);
  const allowed = new Set(["P", "SPAN", "STRONG", "EM", "S", "MARK", "CODE", "PRE", "BR", "HR", "UL", "OL", "LI", "BLOCKQUOTE", "H1", "H2", "H3", "H4", "H5", "H6", "DIV", "TABLE", "THEAD", "TBODY", "TR", "TH", "TD"]);
  renderMarkdown(evil + "\n\n# h\n\n- l\n\n> q\n\n| a |\n|---|\n| b |\n\n```\nc\n```", box);
  for (const node of box.querySelectorAll("*")) assert.ok(allowed.has(node.tagName), node.tagName);
});

test("each block has its own direction", () => {
  renderMarkdown("# عنوان\n\nEnglish text.\n\n- بند\n\n```\ncode\n```", box);
  assert.deepEqual([...box.querySelectorAll("h1, p, li, pre")].map((node) => node.getAttribute("dir")), ["auto", "auto", "auto", "ltr"]);
});

test("deep nesting and long input end", () => {
  renderMarkdown("> ".repeat(200) + "deep", box);
  assert.match(box.textContent, /deep/);
  renderMarkdown("*".repeat(5000) + "[".repeat(5000), box);
  renderMarkdown(("- item\n".repeat(3000)) + "\n" + "word ".repeat(20000), box);
  assert.equal(box.querySelectorAll("li").length, 3000);
  renderMarkdown("نص **عربي** طويل\r\n\r\n- بند", box);
  assert.equal(box.querySelector("strong").textContent, "عربي");
});
