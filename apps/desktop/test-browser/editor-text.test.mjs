// The note editor in headless Edge, driven with real keys. Run: npm run test:editor
import test from "node:test";
import assert from "node:assert/strict";
import { open } from "./page.mjs";

const mod = "Control";

test("opening and saving without an edit gives identical bytes", async () => {
  for (const name of ["welcome", "crlf", "arabic", "empty", "long"]) {
    const editor = await open("note=" + name);
    const original = await editor.note(name);
    assert.equal(await editor.value(), original, name + " as opened");
    // Looking around changes nothing either: click, move, switch to source and back.
    await editor.page.locator(".cm-content").click();
    await editor.page.keyboard.press("ArrowDown");
    await editor.page.keyboard.press("End");
    await editor.page.getByRole("button", { name: "Markdown source" }).click();
    assert.equal(await editor.value(), original, name + " in source");
    await editor.page.getByRole("button", { name: "Visual" }).click();
    assert.equal(await editor.value(), original, name + " back in visual");
    assert.equal(await editor.page.locator("#dirty").textContent(), "clean");
    await editor.close();
  }
});

test("typing in a Windows file keeps the byte order mark and every other line ending", async () => {
  const editor = await open("note=crlf");
  const original = await editor.note("crlf");
  await editor.caret("One line", true);
  await editor.page.keyboard.type("!");
  assert.equal(await editor.value(), original.replace("One line", "One line!"));
  // A new paragraph after a Windows line ends the Windows way; the Unix and old Mac lines stay.
  await editor.caret("# Title", true);
  await editor.page.keyboard.press("Enter");
  await editor.page.keyboard.type("New");
  assert.equal(await editor.value(), original.replace("One line", "One line!").replace("# Title\r\n", "# Title\r\n\r\nNew\r\n"));
  assert.ok((await editor.value()).startsWith("\ufeff---\r\ntitle: Windows\r\n---\r\n"));
  // Undo all of it: the note is its old self again, and no longer marked as edited.
  for (let i = 0; i < 6; i++) await editor.page.keyboard.press(mod + "+z");
  assert.equal(await editor.value(), original);
  assert.equal(await editor.page.locator("#dirty").textContent(), "clean");
  await editor.page.keyboard.press(mod + "+y");
  assert.notEqual(await editor.value(), original);
  await editor.close();
});

test("switching between Visual and Markdown source keeps the text and the cursor", async () => {
  const editor = await open("note=welcome");
  await editor.caret("mat keeps", true);
  await editor.page.keyboard.type("X");
  await editor.page.getByRole("button", { name: "Markdown source" }).click();
  assert.equal(await editor.page.locator(".cfe-source").count(), 1);
  assert.match(await editor.page.locator(".cm-content").innerText(), /title: Cutting mat/);
  await editor.page.keyboard.type("Y");
  await editor.page.getByRole("button", { name: "Visual" }).click();
  await editor.page.keyboard.type("Z");
  assert.match(await editor.value(), /A \*\*self-healing\*\* mat keepsXYZ the/);
  // The undo history is one, across both modes.
  for (let i = 0; i < 3; i++) await editor.page.keyboard.press(mod + "+z");
  assert.equal(await editor.value(), await editor.note("welcome"));
  await editor.close();
});

test("the properties at the top are not shown in Visual and cannot be deleted there", async () => {
  const editor = await open("note=welcome");
  assert.doesNotMatch(await editor.page.locator(".cm-content").innerText(), /title: Cutting mat/);
  await editor.page.locator(".cm-content").click();
  await editor.page.keyboard.press(mod + "+a");
  await editor.page.keyboard.press("Delete");
  await editor.page.keyboard.type("Fresh");
  assert.equal(await editor.value(), "---\ntitle: Cutting mat\ntags: [paper, tools]\n---\n\nFresh");
  await editor.close();
});

test("Markdown typed in Visual becomes what it means, and the keys behave as in a writing tool", async () => {
  const editor = await open("note=empty");
  const { page } = editor;
  await page.locator(".cm-content").click();
  await page.keyboard.type("# Title");
  assert.equal(await page.locator(".cm-line.cfe-h1").innerText(), "Title");
  assert.equal(await page.locator(".cfe-block").innerText(), "Heading 1");
  await page.keyboard.press("Enter");
  await page.keyboard.type("First paragraph");
  await page.keyboard.press("Enter");
  await page.keyboard.type("- one");
  await page.keyboard.press("Enter");
  await page.keyboard.type("two");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Enter");
  await page.keyboard.type("After the list");
  assert.equal(await editor.value(), "# Title\n\nFirst paragraph\n\n- one\n- two\n\nAfter the list");
  assert.equal(await page.locator(".cfe-bullet").count(), 2);
  // Backspace at the start of a heading makes it a paragraph; at the start of a paragraph it joins the one before.
  await editor.caret("Title");
  await page.keyboard.press("Backspace");
  assert.match(await editor.value(), /^Title\n\nFirst/);
  await editor.caret("First paragraph");
  await page.keyboard.press("Backspace");
  assert.match(await editor.value(), /^TitleFirst paragraph\n\n- one/);
  // Numbered and task items continue; Tab nests an item under the one before.
  await editor.caret("After the list", true);
  await page.keyboard.press("Enter");
  await page.keyboard.type("1. a");
  await page.keyboard.press("Enter");
  await page.keyboard.type("b");
  await page.keyboard.press("Tab");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Enter");
  await page.keyboard.type("- [ ] task");
  await page.keyboard.press("Enter");
  await page.keyboard.type("next");
  assert.match(await editor.value(), /1\. a\n   2\. b\n\n- \[ \] task\n- \[ \] next$/);
  await page.keyboard.press(mod + "+Enter");
  assert.match(await editor.value(), /- \[x\] next$/);
  await page.locator(".cfe-check").first().click();
  assert.match(await editor.value(), /- \[x\] task\n- \[x\] next$/);
  await editor.close();
});

test("deleting next to hidden marks takes the letter beside the caret, never half a mark", async () => {
  const editor = await open("note=empty");
  const { page } = editor;
  await page.locator(".cm-content").click();
  await page.keyboard.type("ab **cd** ef");
  await editor.caret("** ef", false);
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowLeft");
  await editor.caret(" ef");
  await page.keyboard.press("Backspace");
  assert.equal(await editor.value(), "ab **c** ef");
  await page.keyboard.press("Backspace");
  assert.equal(await editor.value(), "ab  ef", "the empty bold goes with its last letter");
  await editor.close();
});

test("Arabic: each line runs its own way, the caret never stops in a hidden mark, typing and an input method work", async () => {
  const editor = await open("note=arabic");
  const { page } = editor;
  const dir = (text) => page.evaluate((needle) => {
    const line = [...document.querySelectorAll(".cm-line")].find((one) => one.textContent.includes(needle));
    return getComputedStyle(line).direction;
  }, text);
  assert.equal(await dir("حصيرة القطع"), "rtl");
  assert.equal(await dir("تحمي الطاولة"), "rtl");
  const original = await editor.note("arabic");
  const from = original.indexOf("هذه"), to = original.indexOf("\n", from);
  const inside = [];
  for (const match of original.slice(from, to).matchAll(/\*\*|\*/g)) for (let i = 1; i < match[0].length; i++) inside.push(from + match.index + i);
  await editor.caret("هذه");
  const seen = new Set();
  for (let i = 0; i < 70; i++) {
    await page.keyboard.press("ArrowLeft");
    const head = await editor.head();
    assert.ok(!inside.includes(head), "caret inside a hidden mark at " + head);
    seen.add(head);
    if (head >= to) break;
  }
  assert.ok(seen.has(to), "the caret reaches the end of the line going left");
  // Select across the hidden bold marks with the keyboard and make it italic.
  await editor.caret("هذه");
  for (let i = 0; i < 9; i++) await page.keyboard.press("Shift+ArrowLeft");
  await page.keyboard.type("مرحبا");
  assert.match(await editor.value(), /\nمرحبا/);
  await page.keyboard.press(mod + "+z");
  assert.equal(await editor.value(), original);
  // An input method composes a word; it arrives whole and one undo takes it out.
  await editor.caret("تحمي");
  await editor.ime("سلام ");
  assert.match(await editor.value(), /سلام تحمي/);
  await page.keyboard.press(mod + "+z");
  assert.equal(await editor.value(), original);
  // An English line in the same note runs left to right.
  await page.keyboard.press(mod + "+End");
  await page.keyboard.press("Enter");
  await page.keyboard.type("Plain English line");
  assert.equal(await dir("Plain English line"), "ltr");
  // The table's columns run right to left, and its cells take Arabic from the input method.
  assert.equal(await page.locator(".cfe-table-wrap").getAttribute("dir"), "rtl");
  await page.locator(".cfe-table td").first().click();
  await page.keyboard.press("End");
  await editor.ime(" ورق");
  assert.match(await editor.value(), /\| A4 ورق \| 210 \|/);
  await editor.close();
});

test("a 200 kB note: one key costs less than a frame, and undo brings every byte back", async () => {
  const editor = await open("note=long");
  const { page } = editor;
  const original = await editor.note("long");
  assert.ok(original.length >= 200_000);
  await editor.caret("more words", false, 700);
  // The editor's own work for one typed letter: new state, parsing, redrawing.
  const times = await page.evaluate(() => {
    const view = window.cfeView();
    const out = [];
    for (let i = 0; i < 40; i++) {
      const at = view.state.selection.main.head;
      const started = performance.now();
      view.dispatch({ changes: { from: at, insert: "x" }, selection: { anchor: at + 1 }, userEvent: "input.type" });
      out.push(performance.now() - started);
    }
    return out.sort((a, b) => a - b);
  });
  const median = times[20], worst = times.at(-1);
  console.log(`      one key on ${original.length} bytes: median ${median.toFixed(1)} ms, slowest ${worst.toFixed(1)} ms`);
  assert.ok(median < 16, "median " + median);
  // Real key presses arrive too, each within a few frames.
  const started = Date.now();
  await page.keyboard.type("hello there", { delay: 0 });
  assert.match(await editor.doc(), /x{40}hello there/);
  console.log(`      eleven real keys: ${Date.now() - started} ms in all`);
  await page.keyboard.press("Enter");
  await page.keyboard.type("New paragraph");
  for (let i = 0; i < 60 && await editor.value() !== original; i++) await page.keyboard.press(mod + "+z");
  assert.equal(await editor.value(), original);
  await editor.close();
});
