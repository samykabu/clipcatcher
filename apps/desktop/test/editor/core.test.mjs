import test from "node:test";
import assert from "node:assert/strict";
import { closeSource, commonEol, mapEols, openSource } from "../../src/editor/lineEndings.ts";
import { blockFrom, blockTo, frontMatterEnd, parseBlocks, pathAt, updateBlocks } from "../../src/editor/blocks.ts";

function random(seed) {
  return () => { seed = (seed * 1664525 + 1013904223) >>> 0; return seed / 2 ** 32; };
}

test("an untouched note is written back byte for byte, whatever its line endings", () => {
  for (const source of ["", "a", "a\nb\n", "a\r\nb\r\n", "a\r\nb\nc\rd", "\ufeffa\r\nb", "\ufeff", "\r\n\r\n", "\r\r\n\n",
    "---\r\ntitle: x\r\n---\r\n\r\nText\r\n", "a\n\r\n\rb"]) {
    const opened = openSource(source);
    assert.ok(!/\r|\ufeff/.test(opened.text));
    assert.equal(opened.eols.length, opened.text.split("\n").length - 1);
    assert.equal(closeSource(opened.text, opened.eols, opened), source);
    // The same through the general path, which rebuilds the text from its lines.
    assert.equal(closeSource(opened.text, opened.eols, { ...opened, text: "\u0000" }), source);
  }
});

test("an edit changes only its own bytes; new lines end like their neighbours", () => {
  const opened = openSource("\ufeffone\r\ntwo\nthree\rfour");
  // "two" becomes "t\nw\no": two breaks added on line 1, which follows a Windows ending.
  const eols = mapEols(opened.eols, [{ line: 1, removed: 0, added: 2 }]);
  assert.equal(closeSource("one\nt\nw\no\nthree\nfour", eols, opened), "\ufeffone\r\nt\r\nw\r\no\nthree\rfour");
  // Joining "three" and "four" removes the old Mac ending only.
  assert.equal(closeSource("one\ntwo\nthreefour", mapEols(opened.eols, [{ line: 2, removed: 1, added: 0 }]), opened),
    "\ufeffone\r\ntwo\nthreefour");
  // Two changes in one step, given in old line numbers.
  const both = mapEols(opened.eols, [{ line: 0, removed: 1, added: 0 }, { line: 3, removed: 0, added: 1 }]);
  assert.equal(closeSource("onetwo\nthree\nfo\nur", both, opened), "\ufeffonetwo\nthree\rfo\rur");
  assert.equal(mapEols([], [{ line: 0, removed: 0, added: 1 }], "\r\n")[0], "\r\n");
  assert.equal(commonEol(["\r\n", "\r\n", "\n"]), "\r\n");
  assert.equal(commonEol([]), "\n");
});

test("a lone carriage return never joins a following line feed into one break", () => {
  const opened = openSource("a\rb\nc");
  // Deleting "b" leaves "\r" straight before "\n".
  const out = closeSource("a\n\nc", opened.eols, opened);
  assert.equal(out, "a\r\n\nc");
  assert.equal(openSource(out).eols.length, 2);
});

const absolute = (blocks) => JSON.stringify(blocks.map((block) => {
  const move = (node) => {
    const next = { ...node, start: node.start + block.base, end: node.end + block.base };
    for (const key of ["prefixEnd", "suffixStart", "markEnd"]) if (next[key] !== undefined) next[key] += block.base;
    if (next.children) next.children = next.children.map(move);
    return next;
  };
  return { front: !!block.front, node: move(block.node) };
}));

const pieces = ["# Title\n\n", "Some **bold** and *soft* words\nover two lines.\n\n", "- one\n- two\n  - deep\n\n", "1. first\n2. second\n\n",
  "- [ ] todo\n- [x] done\n\n", "> quoted\n> more\n\n", "> [!note] Title\n> body\n\n", "```js\nconst a = 1;\n\nlet b;\n```\n\n",
  "| A | B |\n| --- | --- |\n| 1 | 2 |\n\n", "---\n\n", "Head\n====\n\n", "    indented code\n\n", "<!-- note\n\nstill -->\n\n",
  "نص عربي **عريض** هنا\n\n", "a ~~b~~ ==c== [[d]] [e](f)\n\n", "\n", "- loose\n\n  still the item\n\n", "$$\nx\n$$\n\n", "text\n"];
const inserts = ["x", " ", "\n", "\n\n", "- ", "> ", "# ", "```", "```\n", "---", "|", "**", "  ", "1. ", "<!--", "-->", "$$", "==", "\n---\n",
  "عربي", "    ", "[!tip]", "= "];

test("parsing only around an edit gives the same blocks as parsing everything", () => {
  const next = random(20261225);
  for (let round = 0; round < 60; round++) {
    let text = (round % 5 === 0 ? "---\ntitle: a\n---\n\n" : "") + Array.from({ length: 4 + Math.floor(next() * 14) },
      () => pieces[Math.floor(next() * pieces.length)]).join("");
    let blocks = parseBlocks(text);
    for (let step = 0; step < 60; step++) {
      const from = Math.floor(next() * (text.length + 1));
      const kind = next();
      const oldTo = kind < 0.35 ? from : Math.min(text.length, from + 1 + Math.floor(next() * (kind < 0.9 ? 3 : 40)));
      const insert = kind < 0.35 || next() < 0.3 ? inserts[Math.floor(next() * inserts.length)] : "";
      const before = text;
      text = text.slice(0, from) + insert + text.slice(oldTo);
      const result = updateBlocks(blocks, (a, b) => text.slice(a, b), text.length, from, oldTo, from + insert.length);
      blocks = result.blocks;
      assert.equal(absolute(blocks), absolute(parseBlocks(text)),
        `round ${round} step ${step}: ${JSON.stringify(before)} -> ${JSON.stringify(text)} at ${from}..${oldTo} + ${JSON.stringify(insert)}`);
      assert.ok(result.from <= from && result.to >= Math.min(text.length, from + insert.length));
    }
  }
});

test("a key in a long note parses a few blocks, not the note", () => {
  let text = Array.from({ length: 2000 }, (_, i) => pieces[i % 15]).join("");
  let blocks = parseBlocks(text);
  const from = text.indexOf("words", text.length / 2);
  text = text.slice(0, from) + "x" + text.slice(from);
  const result = updateBlocks(blocks, (a, b) => text.slice(a, b), text.length, from, from, from + 1);
  assert.ok(result.to - result.from < 2000, `parsed ${result.to - result.from} of ${text.length}`);
  assert.equal(absolute(result.blocks), absolute(parseBlocks(text)));
});

test("properties at the top are one block, and the path to a place names what is around it", () => {
  const text = "---\ntitle: x\n---\n\n- a **b** c\n";
  assert.equal(frontMatterEnd(text), 16);
  assert.equal(frontMatterEnd("---\n\ntext"), 0);
  const blocks = parseBlocks(text);
  assert.deepEqual(blocks.map((block) => [!!block.front, blockFrom(block), blockTo(block)]), [[true, 0, 16], [false, 18, 29]]);
  assert.deepEqual(pathAt(blocks, text.indexOf("b")).path.map(({ kind }) => kind), ["ul", "li", "p", "strong", "text"]);
  assert.deepEqual(pathAt(blocks, 17).path, []);
});
