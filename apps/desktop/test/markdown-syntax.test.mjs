// The reading view shows every shared sample; Clip to PDF checks the same file (plugins/clip-to-pdf/src/tests.rs).
import test from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL, fileURLToPath } from "node:url";
import { build } from "esbuild";
import { parseMarkdown } from "../src/views/markdownSource.ts";

const { samples } = JSON.parse(readFileSync(new URL("./fixtures/markdown-syntax.json", import.meta.url), "utf8"));

/** The same simplifying the Rust test does: no attributes, one heading tag, no space between tags. */
export const simplify = (html) => html.replace(/<input[^>]*>/g, "").replace(/<(\/?)([a-z0-9]+)[^>]*>/g, "<$1$2>")
  .replace(/<(\/?)h[1-6]>/g, "<$1h>").replace(/<\/?(?:button|span)>/g, "").replace(/>\s+</g, "><");

const bundle = await build({ bundle: true, write: false, format: "esm", platform: "node", jsx: "automatic",
  loader: { ".css": "empty" }, external: ["react", "react-dom", "react/jsx-runtime", "react-dom/server"],
  stdin: { resolveDir: fileURLToPath(new URL("..", import.meta.url)), loader: "tsx", contents: `
    import { renderToStaticMarkup } from "react-dom/server";
    import { Markdown } from "./src/views/Markdown";
    const actions = { openUrl() {}, openAttachment() {}, openNote: () => true };
    export const render = (source) => renderToStaticMarkup(<Markdown source={source} actions={actions} />);` } });
// Beside node_modules, so that react is found.
const cache = fileURLToPath(new URL("../../../node_modules/.cache/clipperfeed-test/", import.meta.url));
mkdirSync(cache, { recursive: true });
writeFileSync(cache + "reader.mjs", bundle.outputFiles[0].text);
const { render } = await import(pathToFileURL(cache + "reader.mjs").href);

for (const sample of samples) {
  test("reading view: " + sample.name, () => {
    const raw = render(sample.markdown);
    const html = simplify(raw);
    for (const piece of sample.both) assert.ok(html.includes(piece), `${piece} in ${html}`);
    for (const piece of sample.neither) assert.ok(!raw.includes(piece), `no ${piece} in ${raw}`);
    if (sample.tasks) assert.deepEqual([...raw.matchAll(/data-done="(\w+)"/g)].map((m) => m[1] === "true"), sample.tasks);
    if (sample.callout) assert.ok(raw.includes(`class="callout" data-kind="${sample.callout}"`), raw);
  });
}

test("the parser says where each new piece is", () => {
  const source = "- [x] done ~~old~~ ==new==\n\n> [!Tip] A title \n> body\n\nHead\n====\n\n[[A|B]] \\~~no~~ \\==no==";
  const [list, quote, heading, last] = parseMarkdown(source);
  const item = list.children[0];
  assert.equal(item.checked, true);
  assert.equal(source.slice(item.prefixEnd, item.markEnd), "[x] ");
  assert.deepEqual(item.children[0].children.map(({ kind }) => kind), ["text", "strike", "text", "mark"]);
  const strike = item.children[0].children[1];
  assert.equal(source.slice(strike.start, strike.end), "~~old~~");
  assert.equal(quote.callout, "tip");
  assert.equal(source.slice(quote.prefixEnd, quote.suffixStart), "A title");
  assert.equal(quote.children.length, 1);
  assert.equal(source.slice(quote.children[0].start, quote.children[0].end), "body");
  assert.deepEqual([heading.kind, heading.level, heading.setext], ["heading", 1, true]);
  assert.equal(source.slice(heading.prefixEnd, heading.suffixStart), "Head");
  assert.equal(source.slice(heading.start, heading.end), "Head\n====");
  assert.deepEqual([last.children[0].kind, last.children[0].target, last.children[0].text], ["wiki", "A", "B"]);
  assert.ok(last.children.every(({ kind }) => kind !== "strike" && kind !== "mark"));
});
