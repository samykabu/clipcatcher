// Toolbar, menus, slash menu, selection bar, links, pictures, code, callouts, tables, find and plugin commands.
import test from "node:test";
import assert from "node:assert/strict";
import { open } from "./page.mjs";

const mod = "Control";
const TOOLS = ["Bold", "Italic", "Strikethrough", "Highlight", "Inline code", "Link", "Picture", "Bullet list", "Numbered list", "Task list",
  "Quote", "Callout", "Code block", "Table", "Divider", "Undo", "Redo", "Find in this note"];

test("the toolbar shows every tool on one line, with a tooltip and its shortcut; narrow widths move the rest under More", async () => {
  const editor = await open("note=welcome");
  const { page } = editor;
  const bar = page.getByRole("toolbar", { name: "Formatting" });
  for (const name of TOOLS) assert.ok(await bar.getByRole("button", { name, exact: true }).isVisible(), name);
  assert.ok(await bar.getByRole("button", { name: "Paragraph" }).isVisible());
  assert.ok(await page.locator("[data-more]").isHidden());
  assert.equal(await bar.evaluate((node) => node.scrollWidth <= node.clientWidth + 1 && node.offsetHeight < 40), true, "one line");
  await bar.getByRole("button", { name: "Bold", exact: true }).hover();
  await page.waitForSelector(".cfe-tip");
  assert.equal(await page.locator(".cfe-tip").innerText(), "BoldCtrl+B");
  // Keyboard users get the same tooltip on focus.
  await page.mouse.move(600, 500);
  await page.setViewportSize({ width: 560, height: 700 });
  await page.waitForTimeout(150);
  const more = page.locator("[data-more]");
  assert.ok(await more.isVisible());
  assert.ok(await bar.getByRole("button", { name: "Divider", exact: true }).isHidden());
  assert.equal(await bar.evaluate((node) => node.scrollWidth <= node.clientWidth + 1), true);
  await editor.caret("Measure twice, cut once", true);
  await more.click();
  const menu = page.getByRole("menu", { name: "More formatting" });
  const offered = await menu.locator(".cfe-mi").allInnerTexts();
  const shown = [];
  for (const name of TOOLS) if (await bar.getByRole("button", { name, exact: true }).isVisible()) shown.push(name);
  for (const name of TOOLS) assert.ok(shown.includes(name) || offered.some((text) => text.startsWith(name)), name + " is on the bar or under More");
  // The menu works from the keyboard.
  await page.keyboard.press("End");
  await page.keyboard.press("Home");
  for (let i = 0; i < 20 && !(await page.evaluate(() => document.activeElement?.textContent ?? "")).startsWith("Divider"); i++) await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  assert.match(await editor.value(), /> Measure twice, cut once\.\n\n---\n/);
  await editor.close();
});

test("bold, italic, strikethrough, highlight and code by key, by button and from the small bar over a selection", async () => {
  const editor = await open("note=empty");
  const { page } = editor;
  await page.locator(".cm-content").click();
  await page.keyboard.type("one two three four five six");
  await editor.select("two");
  await page.keyboard.press(mod + "+b");
  assert.match(await editor.value(), /one \*\*two\*\* three/);
  const bold = page.getByRole("toolbar", { name: "Formatting" }).getByRole("button", { name: "Bold", exact: true });
  assert.equal(await bold.getAttribute("aria-pressed"), "true");
  await bold.click();
  assert.match(await editor.value(), /^one two three/);
  // The small bar appears over selected text, with the same tools.
  await editor.caret("three");
  for (let i = 0; i < 5; i++) await page.keyboard.press("Shift+ArrowRight");
  const bubble = page.getByRole("toolbar", { name: "Format the selected text" });
  await bubble.waitFor();
  const box = await bubble.boundingBox(), line = await page.locator(".cm-line").first().boundingBox();
  assert.ok(box.y + box.height <= line.y + 4, "the bar sits above the selection");
  await bubble.getByRole("button", { name: "Italic" }).click();
  await editor.select("four");
  await bubble.getByRole("button", { name: "Strikethrough" }).click();
  await editor.select("five");
  await page.getByRole("toolbar", { name: "Formatting" }).getByRole("button", { name: "Highlight" }).click();
  await editor.select("six");
  await page.keyboard.press(mod + "+e");
  assert.equal(await editor.value(), "one two *three* ~~four~~ ==five== `six`");
  assert.equal(await page.locator(".cm-content").innerText(), "one two three four five six");
  // With nothing selected, a style goes on the word under the caret.
  await editor.caret("one", true);
  await page.keyboard.press(mod + "+i");
  assert.match(await editor.value(), /^\*one\* two/);
  await editor.close();
});

test("paragraph and headings from the block menu; quote, callout, lists, code block and divider from the toolbar", async () => {
  const editor = await open("note=empty");
  const { page } = editor;
  const bar = page.getByRole("toolbar", { name: "Formatting" });
  const tool = (name) => bar.getByRole("button", { name, exact: true }).click();
  await page.locator(".cm-content").click();
  await page.keyboard.type("Alpha");
  await page.locator(".cfe-block").click();
  await page.getByRole("menuitemcheckbox", { name: /Heading 2/ }).click();
  assert.equal(await editor.value(), "## Alpha");
  assert.equal(await page.locator(".cfe-block").innerText(), "Heading 2");
  await page.locator(".cfe-block").click();
  await page.getByRole("menuitemcheckbox", { name: /Paragraph/ }).click();
  assert.equal(await editor.value(), "Alpha");
  await tool("Quote");
  assert.equal(await editor.value(), "> Alpha");
  await tool("Quote");
  await tool("Bullet list");
  assert.equal(await editor.value(), "- Alpha");
  await tool("Numbered list");
  assert.equal(await editor.value(), "1. Alpha");
  await tool("Task list");
  assert.equal(await editor.value(), "- [ ] Alpha");
  await tool("Task list");
  assert.equal(await editor.value(), "Alpha");
  await tool("Callout");
  assert.equal(await editor.value(), "> [!note] Note\n> Alpha");
  assert.equal(await page.locator(".cfe-callout").count(), 2);
  await page.locator(".cfe-callout-kind").selectOption("warning");
  assert.equal(await editor.value(), "> [!warning] Note\n> Alpha");
  assert.equal(await page.locator(".cfe-callout-warning").count(), 2);
  await editor.caret("Alpha", true);
  await tool("Divider");
  await page.keyboard.type("After");
  await tool("Code block");
  await page.keyboard.type("let a = 1;");
  assert.equal(await editor.value(), "> [!warning] Note\n> Alpha\n\n---\n\nAfter\n\n```\nlet a = 1;\n```");
  // Language and Copy on the code block.
  await page.locator(".cfe-codehead select").selectOption("rust");
  assert.match(await editor.value(), /```rust\nlet a = 1;\n```$/);
  await page.locator(".cfe-codehead button").click();
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()), "let a = 1;");
  assert.equal(await page.locator(".cfe-codehead button").innerText(), "Copied");
  // Typing with the caret on the fence line goes into the code, not into the fence.
  await editor.caret("```rust", true);
  await page.keyboard.type("// ");
  assert.match(await editor.value(), /```rust\n\/\/ let a = 1;\n```$/);
  await editor.close();
});

test("the slash menu: opens on / at the start of a line or after a space, filters as you type, keyboard only", async () => {
  const editor = await open("note=empty");
  const { page } = editor;
  const menu = page.getByRole("listbox", { name: "Insert" });
  await page.locator(".cm-content").click();
  await page.keyboard.type("a/b");
  assert.equal(await menu.count(), 0, "no menu inside a word");
  await page.keyboard.press("Enter");
  await page.keyboard.type("/");
  await menu.waitFor();
  const all = await menu.getByRole("option").allInnerTexts();
  for (const name of ["Paragraph", "Heading 1", "Heading 2", "Heading 3", "Bullet list", "Numbered list", "Task list", "Quote", "Callout",
    "Code block", "Table", "Divider", "Picture", "Link", "Link to a clip"]) assert.ok(all.includes(name), name);
  // Plugin commands come under the plugin's name.
  assert.deepEqual(await menu.getByRole("group").evaluateAll((groups) => groups.map((group) => group.getAttribute("aria-label"))),
    ["Insert", "Shout plugin", "Diagrams plugin", "Broken plugin"]);
  await page.keyboard.type("head");
  assert.deepEqual(await menu.getByRole("option").allInnerTexts(), ["Heading 1", "Heading 2", "Heading 3"]);
  await page.keyboard.press("ArrowDown");
  assert.equal(await menu.locator('[aria-selected="true"]').innerText(), "Heading 2");
  await page.keyboard.press("Enter");
  assert.equal(await menu.count(), 0);
  await page.keyboard.type("Sub");
  assert.equal(await editor.value(), "a/b\n\n## Sub");
  // Esc closes and leaves what was typed; a name that matches nothing says so.
  await page.keyboard.press("Enter");
  await page.keyboard.type("/zzz");
  assert.match(await page.locator(".cfe-slash").innerText(), /Nothing to insert/);
  await page.keyboard.press("Escape");
  assert.equal(await page.locator(".cfe-slash").count(), 0);
  assert.match(await editor.value(), /\/zzz$/);
  for (let i = 0; i < 4; i++) await page.keyboard.press("Backspace");
  // Arabic words find the same things, also after a space in the middle of a line.
  await page.keyboard.type("نص /جدول");
  assert.deepEqual(await menu.getByRole("option").allInnerTexts(), ["Table"]);
  await page.keyboard.press("Enter");
  await page.waitForSelector(".cfe-table");
  assert.match(await editor.value(), /نص \n\n\| Column 1 \| Column 2 \| Column 3 \|\n\| --- \| --- \| --- \|\n\|   \|   \|   \|\n\|   \|   \|   \|$/);
  assert.equal(await page.evaluate(() => document.activeElement?.tagName), "TH", "the caret is in the first cell");
  await editor.close();
});

test("tables: real cells, one cell edit changes one cell's bytes, Tab and arrows, rows and columns, header, undo across cells", async () => {
  const editor = await open("note=welcome");
  const { page } = editor;
  const original = await editor.note("welcome");
  const cells = page.locator(".cfe-table :is(td,th)");
  await cells.nth(4).click();
  await page.keyboard.press("End");
  await page.keyboard.type("0");
  assert.equal(await editor.value(), original.replace("| A4 | 210 | 297 |", "| A4 | 2100 | 297 |"), "only that cell changed");
  await page.keyboard.press("Tab");
  await page.keyboard.type("x");
  await page.keyboard.press("Shift+Tab");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.type("y");
  assert.match(await editor.value(), /\| A4 \| 2100 \| 297x \|\n\| A5 \| 148y \| 210 \|/);
  // Undo goes back one cell at a time, from inside a cell.
  await page.keyboard.press(mod + "+z");
  assert.match(await editor.value(), /\| A4 \| 2100 \| 297x \|\n\| A5 \| 148 \| 210 \|/);
  assert.equal(await cells.nth(7).innerText(), "148");
  await page.keyboard.press(mod + "+z");
  await page.keyboard.press(mod + "+z");
  assert.equal(await editor.value(), original);
  // A bar pipe typed in a cell stays inside the cell.
  await cells.nth(3).click();
  await page.keyboard.press("End");
  await page.keyboard.type("|b");
  assert.match(await editor.value(), /\| A4\\\|b \| 210 \| 297 \|/);
  await page.keyboard.press(mod + "+z");
  await page.keyboard.press(mod + "+z");
  // Tab in the last cell adds a row; the tools add and remove rows and columns.
  await cells.nth(8).click();
  await page.keyboard.press("Tab");
  await page.keyboard.type("A6");
  assert.match(await editor.value(), /\| A5 \| 148 \| 210 \|\n\| A6 \|   \|   \|\n/);
  const tools = page.getByRole("toolbar", { name: "Table" });
  assert.ok(await tools.isVisible());
  await tools.getByRole("button", { name: "Add column" }).click();
  await page.keyboard.type("Depth");
  assert.match(await editor.value(), /\| A6 \| Depth \|   \|   \|/);
  assert.match(await editor.value(), /\| --- \| --- \| ---: \| :---: \|/);
  await tools.getByRole("button", { name: "Remove column" }).click();
  await tools.getByRole("button", { name: "Remove row" }).click();
  assert.match(await editor.value(), /\| Size \| Width \| Height \|\n\| --- \| ---: \| :---: \|\n\| A4 \| 210 \| 297 \|\n\| A5 \| 148 \| 210 \|\n\n/);
  // Alignment of a column, and the header row off and on.
  await cells.nth(3).click();
  await tools.getByRole("button", { name: "Centre" }).click();
  assert.match(await editor.value(), /\| :---: \| ---: \| :---: \|/);
  await tools.getByRole("button", { name: "Header row" }).click();
  assert.match(await editor.value(), /\|   \|   \|   \|\n\| :---: \| ---: \| :---: \|\n\| Size \| Width \| Height \|\n\| A4/);
  await tools.getByRole("button", { name: "Header row" }).click();
  assert.match(await editor.value(), /\| Size \| Width \| Height \|\n\| :---: \| ---: \| :---: \|\n\| A4/);
  // The tools are reached from the keyboard too, and the arrows leave the table at its edges.
  await cells.nth(0).click();
  await page.keyboard.press("Shift+F10");
  assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Add row");
  await page.keyboard.press("Escape");
  assert.equal(await page.evaluate(() => document.activeElement?.tagName), "TH");
  await page.keyboard.press("ArrowUp");
  assert.equal(await page.evaluate(() => document.activeElement?.className.includes("cm-content")), true);
  await page.keyboard.press("ArrowDown");
  assert.equal(await page.evaluate(() => document.activeElement?.tagName), "TH", "the arrow goes back into the table");
  await tools.getByRole("button", { name: "Remove table" }).click();
  assert.equal(await page.locator(".cfe-table").count(), 0);
  assert.doesNotMatch(await editor.value(), /\| Size/);
  await page.keyboard.press(mod + "+z");
  assert.match(await editor.value(), /\| Size \| Width \| Height \|/);
  await editor.close();
});

test("tables: a note replaced from outside while a cell has the focus keeps the new text; the cell's late edit is dropped", async () => {
  // "crlf" is shorter than the place of the old table, "arabic" has a table of its own elsewhere, "long" has other text at that place.
  for (const next of ["crlf", "arabic", "long"]) {
    const editor = await open("note=welcome");
    const { page } = editor;
    const cell = page.locator(".cfe-table :is(td,th)").nth(4);
    await cell.click();
    await page.keyboard.press("End");
    await page.keyboard.type("0");
    assert.match(await editor.value(), /\| A4 \| 2100 \| 297 \|/);
    await page.keyboard.press("Tab");
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.cell), "1,2", "a cell has the focus");
    // The host gives another text (a reload after the file changed elsewhere) without taking the focus away first.
    await page.evaluate((name) => {
      window.oldCell = document.activeElement;
      const select = document.querySelector(".dev select");
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set.call(select, name);
      select.dispatchEvent(new Event("change", { bubbles: true }));
    }, next);
    const given = await editor.note(next);
    await page.waitForFunction((text) => window.editor.current.getValue() === text, given);
    // What the old cell still sends afterwards: typing that arrives late, then the loss of focus.
    await page.evaluate(() => {
      const cell = window.oldCell;
      cell.textContent = "late";
      cell.dispatchEvent(new InputEvent("input", { bubbles: true }));
      cell.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
      document.activeElement?.blur?.();
    });
    await page.waitForTimeout(50);
    assert.deepEqual(editor.errors, [], next);
    assert.equal(await editor.value(), given, next + ": the text is the given one");
    assert.equal(await editor.doc(), await page.evaluate((text) => text.replace(/^\ufeff/, "").replace(/\r\n?/g, "\n"), given), next);
    if (next === "arabic") {
      // The new note's own table is edited as always.
      await page.locator(".cfe-table td").first().click();
      await page.keyboard.press("End");
      await page.keyboard.type("x");
      assert.equal(await editor.value(), given.replace("| A4 | 210 |", "| A4x | 210 |"));
    }
    await editor.close();
  }
});

test("the Table tool inserts by size", async () => {
  const editor = await open("note=empty");
  const { page } = editor;
  await page.locator(".cm-content").click();
  await page.getByRole("toolbar", { name: "Formatting" }).getByRole("button", { name: "Table", exact: true }).click();
  await page.getByRole("button", { name: "2 rows, 4 columns" }).click();
  assert.equal(await editor.value(), "| Column 1 | Column 2 | Column 3 | Column 4 |\n| --- | --- | --- | --- |\n|   |   |   |   |");
  await editor.close();
});

test("the link window: an address and text, another clip, change and remove; Ctrl+click opens", async () => {
  const editor = await open("note=empty");
  const { page } = editor;
  await page.locator(".cm-content").click();
  await page.keyboard.type("Read the manual today");
  await editor.select("manual");
  await page.keyboard.press(mod + "+k");
  const window = page.getByRole("dialog", { name: "Link" });
  await window.waitFor();
  assert.equal(await window.getByLabel("Text").inputValue(), "manual");
  await page.keyboard.type("example.com/a b");
  await page.keyboard.press("Enter");
  assert.equal(await editor.value(), "Read the [manual](<https://example.com/a b>) today");
  assert.equal(await page.locator(".cm-content").innerText(), "Read the manual today");
  // A click on a link opens the window again, with Remove; Ctrl+click opens the link.
  await page.locator(".cfe-link").click({ modifiers: ["Control"] });
  assert.equal(await page.evaluate(() => window.opened), "https://example.com/a b");
  await page.locator(".cfe-link").click();
  await window.waitFor();
  assert.equal(await window.getByLabel("Address").inputValue(), "https://example.com/a b");
  await window.getByRole("button", { name: "Remove link" }).click();
  assert.equal(await editor.value(), "Read the manual today");
  // Another clip, found by typing, chosen with the arrows.
  await editor.caret("today", true);
  await page.keyboard.type(" ");
  await page.getByRole("toolbar", { name: "Formatting" }).getByRole("button", { name: "Link", exact: true }).click();
  await window.getByRole("button", { name: "Another clip" }).click();
  await page.keyboard.type("pa");
  await window.getByRole("option", { name: /Paper sizes/ }).waitFor();
  await page.waitForFunction(() => document.querySelectorAll(".cfe-clip").length === 1);
  await page.keyboard.press("Backspace");
  await page.keyboard.press("Backspace");
  await window.getByRole("option", { name: /أحجام الورق/ }).waitFor();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  assert.equal(await editor.value(), "Read the manual today [Blades and how to change them](Blades.md)");
  // Esc closes the window and the caret is back in the text.
  await page.keyboard.press(mod + "+k");
  await window.waitFor();
  await page.keyboard.press("Escape");
  assert.equal(await window.count(), 0);
  await page.keyboard.type("!");
  assert.match(await editor.value(), /Blades\.md\)!$/);
  await editor.close();
});

test("pictures come from the app's picture service and are drawn in place", async () => {
  const editor = await open("note=welcome");
  const { page } = editor;
  await editor.caret("![A green mat");
  assert.equal(await page.locator("img.cfe-picture").getAttribute("alt"), "A green mat");
  await editor.caret("Measure twice, cut once.", true);
  await page.keyboard.press("Enter");
  await page.keyboard.press("Enter");
  await page.getByRole("toolbar", { name: "Formatting" }).getByRole("button", { name: "Picture", exact: true }).click();
  const window = page.getByRole("dialog", { name: "Picture" });
  await window.getByRole("button", { name: "Choose a picture…" }).click();
  await window.getByRole("button", { name: "Add picture" }).click();
  assert.match(await editor.value(), /!\[A chosen picture\]\(attachments\/chosen\.svg\)/);
  await page.waitForSelector('img.cfe-picture[alt="A chosen picture"]');
  // A click on a picture opens its window, to describe or remove it.
  await page.locator('img.cfe-picture[alt="A chosen picture"]').click();
  await window.getByLabel("Description").fill("A mat");
  await window.getByRole("button", { name: "Change picture" }).click();
  assert.match(await editor.value(), /!\[A mat\]\(attachments\/chosen\.svg\)/);
  await editor.close();
});

test("find in the note", async () => {
  const editor = await open("note=welcome");
  const { page } = editor;
  await page.locator(".cm-content").click();
  await page.keyboard.press(mod + "+f");
  await page.keyboard.type("blade");
  await page.keyboard.press("Enter");
  const found = await page.evaluate(() => { const view = window.cfeView(); const { from, to } = view.state.selection.main; return view.state.sliceDoc(from, to); });
  assert.equal(found.toLowerCase(), "blade");
  assert.ok(await page.locator(".cm-searchMatch").count() >= 2);
  await page.keyboard.press("Escape");
  assert.equal(await page.locator(".cm-search").count(), 0);
  await editor.close();
});

test("a plugin's drawing under a code block, framed and named as the plugin's", async () => {
  const editor = await open("note=welcome");
  const { page } = editor;
  const preview = page.locator(".cfe-preview");
  await editor.caret("Blade -> Paper");
  assert.equal(await preview.locator(".cfe-preview-by").innerText(), "Drawn by Diagrams");
  assert.match(await preview.locator("svg").getAttribute("aria-label"), /Blade, then Paper, then Mat/);
  await editor.caret("Paper -> Mat", true);
  await page.keyboard.type(" -> Bin");
  await page.waitForFunction(() => document.querySelector(".cfe-preview svg")?.getAttribute("aria-label")?.includes("Bin"));
  await editor.close();
});

test("plugin commands: one undo step, text that moved or changed meanwhile, cancel, and what the plugin says", async () => {
  const editor = await open("note=empty&delay=900");
  const { page } = editor;
  const bar = page.getByRole("toolbar", { name: "Formatting" });
  const runFromMenu = async (name) => { await bar.getByRole("button", { name: "Plugins" }).click(); await page.getByRole("menuitem", { name }).click(); };
  await page.locator(".cm-content").click();
  await page.keyboard.type("first line");
  await page.keyboard.press("Enter");
  await page.keyboard.type("shout مرحبا 😀 here");
  // Typing elsewhere while the plugin works: the answer still lands on the selected words.
  await editor.select("مرحبا 😀 here");
  await runFromMenu(/Upper case/);
  const working = page.getByText("Shout is working…").waitFor({ timeout: 5000 });
  await editor.caret("first");
  await page.keyboard.type("my ");
  await working;
  await page.waitForFunction(() => window.editor.current.getValue().includes("HERE"));
  assert.equal(await editor.value(), "my first line\n\nshout مرحبا 😀 HERE");
  // One undo takes the plugin's change back, whole, and selects the words again.
  await page.keyboard.press(mod + "+z");
  assert.equal(await editor.value(), "my first line\n\nshout مرحبا 😀 here");
  assert.equal(await page.evaluate(() => { const view = window.cfeView(); const { from, to } = view.state.selection.main; return view.state.sliceDoc(from, to); }), "مرحبا 😀 here");
  // The selected words themselves change while it works: nothing is applied, and the owner is told.
  await runFromMenu(/Upper case/);
  await editor.caret("here");
  await page.keyboard.type("t");
  await page.getByText("The text changed while Shout was working.").waitFor({ timeout: 4000 });
  assert.equal(await editor.value(), "my first line\n\nshout مرحبا 😀 there");
  await page.getByRole("button", { name: "Copy the result" }).click();
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()), "مرحبا 😀 HERE");
  // Cancel is offered after half a second and leaves the text alone.
  await editor.select("there");
  await runFromMenu(/Upper case/);
  await page.locator(".cfe-status").getByRole("button", { name: "Cancel" }).click();
  await page.waitForTimeout(1100);
  assert.equal(await editor.value(), "my first line\n\nshout مرحبا 😀 there");
  // From the slash menu, a command that inserts after the block; and one that has only something to say.
  await editor.caret("there", true);
  await page.keyboard.press("Enter");
  await page.keyboard.type("/diag");
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => window.editor.current.getValue().includes("```diagram"));
  assert.match(await editor.value(), /there\n\n```diagram\nStart -> End\n```$/);
  await runFromMenu(/Count words/);
  await page.getByText(/\d+ words in this note\./).waitFor();
  await editor.caret("my first");
  await page.keyboard.type("/alw");
  await page.keyboard.press("Enter");
  await page.getByText("Broken: Line 3 has no arrow.").waitFor();
  await page.getByRole("button", { name: "Run again" }).waitFor();
  await editor.close();
});

test("pinning a plugin puts its commands on the toolbar", async () => {
  const editor = await open("note=empty");
  const { page } = editor;
  const bar = page.getByRole("toolbar", { name: "Formatting" });
  await bar.getByRole("button", { name: "Plugins" }).click();
  await page.getByRole("menuitemcheckbox", { name: "Diagrams" }).click();
  await bar.getByRole("button", { name: "Diagram, from the Diagrams plugin" }).click();
  await page.waitForFunction(() => window.editor.current.getValue().includes("```diagram"));
  await bar.getByRole("button", { name: "Plugins" }).click();
  await page.getByRole("menuitem", { name: "Manage plugins" }).click();
  assert.equal(await page.evaluate(() => window.managed), true);
  await editor.close();
});

test("without the app's callbacks the tools that need them are not offered", async () => {
  const editor = await open("note=empty&plain");
  const { page } = editor;
  assert.equal(await page.getByRole("button", { name: "Plugins" }).count(), 0);
  await page.locator(".cm-content").click();
  await page.keyboard.type("/");
  const names = await page.getByRole("listbox", { name: "Insert" }).getByRole("option").allInnerTexts();
  assert.ok(!names.includes("Link to a clip") && names.includes("Link"));
  await page.keyboard.press("Escape");
  await page.keyboard.press("Backspace");
  await page.keyboard.press(mod + "+k");
  assert.equal(await page.getByRole("dialog", { name: "Link" }).getByRole("button", { name: "Another clip" }).count(), 0);
  await editor.close();
});

test("both themes keep text readable (WCAG AA), and assistive technology is told what the editor is", async () => {
  for (const theme of ["light", "dark"]) {
    const editor = await open("note=welcome&theme=" + theme);
    const { page } = editor;
    const ratios = await page.evaluate(() => {
      const light = (color) => {
        const canvas = document.createElement("canvas").getContext("2d");
        canvas.fillStyle = color; canvas.fillRect(0, 0, 1, 1);
        const [r, g, b] = [...canvas.getImageData(0, 0, 1, 1).data].map((v) => { const c = v / 255; return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; });
        return 0.2126 * r + 0.7152 * g + 0.0722 * b;
      };
      const style = getComputedStyle(document.querySelector(".cfe"));
      const pair = (a, b) => { const [x, y] = [light(style.getPropertyValue(a)), light(style.getPropertyValue(b))]; return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };
      return { text: pair("--e-text", "--e-bg"), text2: pair("--e-text2", "--e-bg2"), text3onBg2: pair("--e-text3", "--e-bg2"), text3: pair("--e-text3", "--e-bg"),
        accentText: pair("--e-accent-text", "--e-accent-soft"), onAccent: pair("--e-on-accent", "--e-accent"), link: pair("--e-accent-text", "--e-bg"),
        warn: pair("--e-warn", "--e-warn-soft"), textOnWarn: pair("--e-text", "--e-warn-soft"), textOnMark: pair("--e-text", "--e-mark"), struck: pair("--e-text3", "--e-bg") };
    });
    for (const [name, ratio] of Object.entries(ratios)) assert.ok(ratio >= 4.5, `${theme} ${name}: ${ratio.toFixed(2)}`);
    const cdp = await editor.context.newCDPSession(page);
    const { nodes } = await cdp.send("Accessibility.getFullAXTree");
    const box = nodes.find((node) => node.role?.value === "textbox" && node.name?.value?.startsWith("Note text"));
    assert.ok(box, "a named text box");
    assert.equal(box.properties.find((property) => property.name === "multiline")?.value.value, true);
    assert.ok(nodes.filter((node) => node.role?.value === "heading").length >= 2, "headings are told as headings");
    assert.ok(nodes.some((node) => node.role?.value === "table" || node.role?.value === "grid"), "the table is told as a table");
    await editor.close();
  }
});
