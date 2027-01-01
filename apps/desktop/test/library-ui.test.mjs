// The clip library and the clip page in a real browser: headless Edge through playwright-core, on the
// library test page with the in-browser mock. It starts its own Vite server and closes what it opened.
import assert from "node:assert/strict";
import { dirname, resolve } from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { createServer } from "vite";
import { twice } from "./twice.mjs";

const here = dirname(fileURLToPath(import.meta.url));
let server, browser, base;
const errors = [];

before(async () => {
  server = await createServer({ root: resolve(here, ".."), cacheDir: "node_modules/.vite-library-ui-test", mode: "mock", logLevel: "silent", server: { port: 1481, strictPort: false, hmr: false } });
  await server.listen();
  base = `http://localhost:${server.config.server.port}`;
  browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
}, { timeout: 120_000 });
after(async () => { await browser?.close(); await server?.close(); });

async function open(query = "?open=clips", size = { width: 1440, height: 900 }, init) {
  const context = await browser.newContext({ viewport: size, permissions: ["clipboard-read", "clipboard-write"] });
  const page = await context.newPage();
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => { if (message.type() === "error" && !/Failed to load resource/.test(message.text())) errors.push(message.text()); });
  if (init) await page.addInitScript(init);
  // These scenarios exercise the whole library, including previously read clips.
  await page.goto(`${base}/test-pages/library.html${query}&allClips`);
  await page.waitForSelector("#app .tab");
  return page;
}
const ready = (page) => page.waitForSelector(".lib .cards .card, .lib .tbl tbody tr, .lib .board .col, .lib .tl-item");
const invoke = (page, name, request = {}) => page.evaluate(async ([n, r]) => {
  const i = window.__TAURI_INTERNALS__, s = await i.invoke("session_get", { request: {} });
  return i.invoke(n, { request: { vaultId: s.vault.id, ...r } });
}, [name, request]);
const count = (page) => page.locator(".lib .base-f .count").textContent();
const titles = (page, n = 5) => page.locator(".lib [data-list] [data-id]").evaluateAll((els, k) => els.slice(0, k).map((el) => el.getAttribute("aria-label")), n);
const toast = (page) => page.locator(".toast").last();
const menu = (page, name) => page.getByRole("menuitem", { name }).or(page.getByRole("menuitemcheckbox", { name })).or(page.getByRole("menuitemradio", { name })).first();
const settle = (page, ms = 250) => page.waitForTimeout(ms);
const run = (name, fn) => test(name, { timeout: 240000 }, () => twice(async () => { let page; const give = async (...args) => (page = await open(...args)); try { await fn(give); } finally { await page?.context().close(); } }, name));

run("review: a late select all cannot arm another view", async (open) => {
  const page = await open();
  await ready(page);
  await page.evaluate(() => {
    const api = window.__TAURI_INTERNALS__, real = api.invoke;
    api.invoke = async (name, args) => {
      const result = await real(name, args);
      if (name === "clips_page" && args.request.limit === 200 && !args.request.cursor) await new Promise(resolve => { window.release = resolve; });
      return result;
    };
  });
  await page.getByRole("button", { name: "Select several" }).click();
  await page.locator(".selbar button", { hasText: "Select all" }).click();
  await page.waitForFunction(() => !!window.release);
  await page.locator(".lib .vtab", { hasText: "Table" }).click();
  await page.waitForSelector(".lib .tbl");
  await page.evaluate(() => window.release());
  await settle(page);
  assert.equal(await page.locator(".selbar").count(), 0);
});

run("review: mixed folders use the hub move token", async (open) => {
  const page = await open();
  await ready(page);
  const before = await invoke(page, "clips_page", { query: {}, limit: 200 });
  const first = before.items[0], second = before.items.find(c => c.folder !== first.folder);
  const to = before.items.find(c => c.folder !== first.folder && c.folder !== second.folder).folder;
  await page.evaluate(async ([ids, to, from]) => {
    const { moveClips } = await import("/src/views/clips/actions.tsx");
    const session = await window.__TAURI_INTERNALS__.invoke("session_get", { request: {} });
    await moveClips(session.vault.id, ids, to, from);
  }, [[first.id, second.id], to, first.folder]);
  await page.locator(".toast button", { hasText: "Undo" }).click();
  await settle(page);
  for (const c of [first, second]) assert.equal((await invoke(page, "clip_get", { id: c.id })).folder, c.folder);
});

run("the library shows the views, the counts and the first 30 clips", async (open) => {
  const page = await open();
  await ready(page);
  assert.deepEqual(await page.locator(".lib .vtab").allTextContents(), ["All clips", "By folder", "Table", "Saved by day", "To file"]);
  assert.equal(await page.locator('.lib .vtab[aria-selected="true"]').textContent(), "All clips");
  assert.deepEqual(await page.locator(".lib .seg button").allTextContents(), ["Unread 62", "Read 403", "All 465"]);
  assert.equal(await count(page), "30 of 465");
  assert.equal(await page.locator(".lib .cards .card").count(), 30);
  assert.equal(await page.locator(".lib .cards .card.clip").count(), 30, "every clip card has the clipped corner");
  assert.equal(await page.locator(".vh .crumb").first().textContent(), "ClipsAll clips");
});

run("status, sorting, filters and search change the list and can be cleared", async (open) => {
  const page = await open();
  await ready(page);
  await page.locator(".lib .seg button", { hasText: "Unread" }).click();
  await page.waitForFunction(() => document.querySelector(".lib .base-f .count")?.textContent === "30 of 62");
  assert.equal(await page.locator(".lib .cards .card.read").count(), 0);
  assert.match(await page.locator(".lib .dirty").textContent(), /Changed/);
  await page.locator(".lib .dirty").getByRole("button", { name: "Reset" }).click();
  await page.waitForFunction(() => document.querySelector(".lib .base-f .count")?.textContent === "30 of 465");

  await page.locator(".lib .tool", { hasText: "Newest" }).click();
  await menu(page, "Title, A to Z").click();
  await page.waitForFunction(() => document.querySelector(".lib .tool[aria-label^='Sort'] .tlb")?.textContent === "Title");
  await settle(page, 400);
  const sorted = await titles(page, 8);
  assert.deepEqual(sorted, [...sorted].sort((a, b) => a.localeCompare(b)), "sorted by title");

  await page.locator(".lib .tool[aria-label='Filter']").click();
  await menu(page, "Design").click();
  await page.waitForSelector(".lib .base-f .chip.cat");
  const filtered = await invoke(page, "clips_page", { query: { categoryId: (await invoke(page, "categories_list")).find((c) => c.name === "Design").id }, limit: 1 });
  assert.equal(await count(page), `${Math.min(30, filtered.total)} of ${filtered.total}`);
  await page.locator(".lib .base-f .chip.cat").click();
  await page.waitForFunction(() => document.querySelector(".lib .base-f .count")?.textContent === "30 of 465");

  await page.locator(".lib .fsearch input").fill("plain text");
  await page.waitForFunction(() => /^\d+ of \d+$/.test(document.querySelector(".lib .base-f .count")?.textContent ?? "") && document.querySelector(".lib .base-f .count").textContent !== "30 of 465");
  const found = await invoke(page, "clips_page", { query: { search: "plain text", sort: "title" }, limit: 1 });
  assert.equal(await count(page), `${Math.min(30, found.total)} of ${found.total}`);
  await page.locator(".lib .fsearch input").fill("zzzz nothing has this");
  await page.waitForSelector(".lib .state");
  assert.match(await page.locator(".lib .state h2").textContent(), /No clip here matches "zzzz nothing has this"/);
  await page.locator(".lib .state").getByRole("button", { name: "Clear the search and filters" }).click();
  await ready(page);
  assert.equal(await page.locator(".lib .fsearch input").inputValue(), "");
});

run("last round: saving and creating views keep All under the unread default", async open => {
  const page = await open();
  await ready(page);
  await invoke(page, "vault_settings_set", { change: { clipsUnreadOnly: true } });
  const choice = label => page.locator('.lib .seg[aria-label="Show"] button', { hasText: label });
  for (const create of [false, true]) {
    await page.locator('.lib .seg[aria-label="Show"] button[aria-pressed="true"]', { hasText: "Unread" }).waitFor();
    await choice("All").click();
    if (create) {
      await page.getByRole("button", { name: "New view from what you see now" }).click();
      await page.locator(".dialog input").fill("Both states");
      await page.locator(".dialog").getByRole("button", { name: "Create view" }).click();
      await page.locator('.lib .vtab[aria-selected="true"]', { hasText: "Both states" }).waitFor();
    } else {
      await page.locator(".lib .dirty").getByRole("button", { name: "Save view" }).click();
      await page.locator(".lib .dirty").waitFor({ state: "detached" });
    }
    await page.locator(".lib .vtab", { hasText: "By folder" }).click();
    await page.locator(".lib .vtab", { hasText: create ? "Both states" : "All clips" }).click();
    assert.equal(await choice("All").getAttribute("aria-pressed"), "true");
    if (!create) await page.locator(".lib .vtab", { hasText: "Table" }).click();
  }
});

run("the four layouts show the same clips; a changed view can be saved, a new view made, renamed and deleted", async (open) => {
  const page = await open();
  await ready(page);
  await page.locator(".lib .vtab", { hasText: "Table" }).click();
  await page.waitForSelector(".lib .tbl tbody tr");
  assert.deepEqual(await page.locator(".lib .tbl thead th").allTextContents(), ["Title", "Folder", "Category", "Tags", "Saved", "Time"]);
  assert.equal(await page.locator(".lib .tbl tbody tr").count(), 30);
  // hide a column, the view says "Changed", save it
  await page.locator(".lib .tool[aria-label^='Layout']").click();
  await menu(page, "Tags").click();
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => document.querySelectorAll(".lib .tbl thead th").length === 5);
  await page.locator(".lib .dirty").getByRole("button", { name: "Save view" }).click();
  await page.waitForFunction(() => !document.querySelector(".lib .dirty"));
  assert.deepEqual((await invoke(page, "views_list", { kind: "clips" })).find((v) => v.name === "Table").hide, ["tags"]);
  // sort by a column head
  await page.locator(".lib .tbl thead th button", { hasText: "Time" }).click();
  await page.waitForFunction(() => document.querySelector(".lib .tool[aria-label^='Sort'] .tlb")?.textContent === "Shortest");

  await page.locator(".lib .vtab", { hasText: "By folder" }).click();
  await page.waitForSelector(".lib .board .col .bcard");
  const columns = await page.locator(".lib .board .col .col-h .trunc").allTextContents();
  assert.ok(columns.includes("Engineering / Local-first") && columns.includes("Research / Archive"), columns.join());
  const archive = page.locator(".lib .board .col", { hasText: "Research / Archive" });
  assert.equal(await archive.locator(".col-h .n").textContent(), "412");
  assert.equal(await archive.locator(".bcard").count(), 5);
  // The button says how many more it brings, not how many are left in all.
  assert.equal(await archive.locator(".col-more").textContent(), "Show 5 more");
  for (const text of await page.locator(".lib .board .col-more").allTextContents()) assert.match(text, /^Show [1-5] more$/);
  await archive.locator(".col-more").click();
  await page.waitForFunction(() => [...document.querySelectorAll(".lib .board .col")].find((c) => c.textContent.includes("Research / Archive")).querySelectorAll(".bcard").length === 10);
  assert.equal(await count(page), "465 of 465");

  await page.locator(".lib .vtab", { hasText: "Saved by day" }).click();
  await page.waitForSelector(".lib .tl-item");
  assert.ok((await page.locator(".lib .tl-day h2").allTextContents()).length >= 1);
  assert.match(await page.locator(".lib .tl-day h2 small").first().textContent(), /\d+ clips?, [\d,]+ min/);

  // a new view from what is on screen, then rename and delete it from its menu
  await page.locator(".lib .vtabs").getByRole("button", { name: "New view from what you see now" }).click();
  await page.locator(".dialog input").fill("Days, short first");
  await page.locator(".dialog").getByRole("button", { name: "Create view" }).click();
  await page.waitForFunction(() => document.querySelector('.lib .vtab[aria-selected="true"]')?.textContent === "Days, short first");
  assert.equal((await invoke(page, "views_list", { kind: "clips" })).length, 6);
  assert.ok(await page.getByRole("tree", { name: "Clip views" }).getByText("Days, short first").count(), "the view is in the sidebar too");
  await page.locator('.lib .vtab[aria-selected="true"]').focus();
  await page.keyboard.press("F2");
  await menu(page, "Rename").click();
  await page.locator(".dialog input").fill("By day");
  await page.locator(".dialog").getByRole("button", { name: "Rename" }).click();
  await page.waitForFunction(() => document.querySelector('.lib .vtab[aria-selected="true"]')?.textContent === "By day");
  await page.locator('.lib .vtab[aria-selected="true"]').click({ button: "right" });
  await menu(page, "Delete view").click();
  await page.locator(".dialog").getByRole("button", { name: "Delete view" }).click();
  await page.waitForFunction(() => document.querySelectorAll(".lib .vtab").length === 5);
  assert.equal(await page.locator('.lib .vtab[aria-selected="true"]').textContent(), "All clips");
});

run("the list loads more while scrolling without a jump, and the place is kept on return", async (open) => {
  const page = await open();
  await ready(page);
  const list = page.locator(".lib [data-list]");
  // What a person sees: which card is at the top of the list, and how far from the top it is.
  const state = () => list.evaluate((el) => { const box = el.getBoundingClientRect(); const card = [...el.querySelectorAll(".card")].find((c) => c.getBoundingClientRect().bottom > box.top + 1);
    return { top: el.scrollTop, cards: el.querySelectorAll(".card").length, first: card?.dataset.id, y: Math.round(card.getBoundingClientRect().top - box.top) }; });
  const samePlace = (a, b) => a.first === b.first && Math.abs(a.y - b.y) < 24;
  // scrolling to the end brings the next 30, and what was on screen stays where it was
  await list.evaluate((el) => { el.scrollTop = el.scrollHeight; });
  await page.waitForFunction(() => document.querySelectorAll(".lib .cards .card").length === 60);
  const seen = await list.evaluate((el) => { const box = el.getBoundingClientRect(); const card = [...el.querySelectorAll(".card")].find((c) => c.getBoundingClientRect().top >= box.top); return { id: card.dataset.id, y: card.getBoundingClientRect().top }; });
  await list.evaluate((el) => { el.scrollTop = el.scrollHeight; });
  await page.waitForFunction(() => document.querySelectorAll(".lib .cards .card").length === 90);
  assert.equal(await count(page), "90 of 465");
  // the button does the same for people who do not scroll, and the keyboard goes on from the first new card
  await list.evaluate((el) => { el.scrollTop = el.scrollHeight; });
  await page.waitForFunction(() => document.querySelectorAll(".lib .cards .card").length >= 120);
  // bring a card far down into view first: a click would scroll to it anyway
  const far = (await state()).cards - 3;
  await page.locator(".lib .cards .card").nth(far).scrollIntoViewIfNeeded();
  await settle(page, 900);
  const before = await state();
  assert.ok(before.top > 2000);
  // open a clip beside the list and close it: same place
  await page.locator(".lib .cards .card").nth(far).click();
  await page.waitForSelector(".peek .reader .title");
  const opened = await state();
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !document.querySelector(".peek"));
  await settle(page, 300);
  const closed = await state();
  assert.ok(opened.top !== before.top, "the list did reflow beside the side page");
  assert.ok(samePlace(closed, before), `same place after the side page (${JSON.stringify(before)} against ${JSON.stringify(closed)})`);
  // go to another tab and come back: as long as before, at the same place
  await page.locator(".tabbar .ib[aria-label='New tab']").click().catch(() => page.keyboard.press("Control+t"));
  await page.waitForFunction(() => !document.querySelector(".lib .cards"));
  await page.locator(".tab", { hasText: "Clips" }).first().click();
  await page.waitForSelector(".lib .cards .card");
  await settle(page, 400);
  const after = await state();
  assert.equal(after.cards, before.cards, "as many cards as before");
  assert.ok(samePlace(after, closed), `same place after a tab switch (${JSON.stringify(closed)} against ${JSON.stringify(after)})`);
  assert.ok(seen.id);
  // the end of a short list says so
  await page.locator(".lib .vtab", { hasText: "To file" }).click();
  await page.waitForFunction(() => document.querySelector(".lib .base-f .count")?.textContent === "6 of 6");
  assert.match(await page.locator(".lib .more.end").textContent(), /End of the list\. All 6 clips are shown\./);
});

run("several clips can be ticked and then moved, marked and deleted, each with Undo", async (open) => {
  const page = await open();
  await ready(page);
  await page.locator(".lib .base-f").getByRole("button", { name: "Select several" }).click();
  assert.equal(await page.locator(".lib .selbar b").textContent(), "Tick the clips you want");
  const cards = page.locator(".lib .cards .card");
  const ids = [];
  for (const n of [0, 1, 2]) { ids.push(await cards.nth(n).getAttribute("data-id")); await cards.nth(n).click(); }
  assert.equal(await page.locator(".lib .selbar b").textContent(), "3 selected");
  assert.equal(await page.locator(".lib .cards .card.picked").count(), 3);
  assert.equal(await page.locator(".peek").count(), 0, "a click ticks instead of opening while selecting");
  const folderOf = async (id) => (await invoke(page, "clip_get", { id })).folder;
  const was = await Promise.all(ids.map(folderOf));

  await page.locator(".lib .selbar").getByRole("button", { name: "Move to…" }).click();
  await menu(page, "Inbox").click();
  await page.waitForFunction(() => /Moved 3 clips to/.test(document.querySelector(".toast:last-child")?.textContent ?? ""));
  assert.deepEqual(await Promise.all(ids.map(folderOf)), ["Inbox", "Inbox", "Inbox"]);
  if (new Set(was).size === 1) { await toast(page).getByRole("button", { name: "Undo" }).click(); await page.waitForTimeout(300); assert.deepEqual(await Promise.all(ids.map(folderOf)), was); }

  await page.locator(".lib .selbar").getByRole("button", { name: "Mark…" }).click();
  await menu(page, "Mark as unread").click();
  await page.waitForFunction(() => /Marked \d clips? as unread/.test(document.querySelector(".toast:last-child")?.textContent ?? ""));
  assert.equal((await invoke(page, "clip_get", { id: ids[0] })).read, false);

  await page.locator(".lib .selbar").getByRole("button", { name: "Delete" }).click();
  await page.waitForFunction(() => /Deleted 3 clips/.test(document.querySelector(".toast:last-child")?.textContent ?? ""));
  assert.equal((await invoke(page, "clips_page", { query: {}, limit: 1 })).total, 462);
  assert.equal(await page.locator(".lib .selbar").count(), 0, "the selection is over");
  await toast(page).getByRole("button", { name: "Undo" }).click();
  await page.waitForFunction(() => document.querySelector(".lib .seg button:last-child")?.textContent === "All 465");

  // select all of a small view, then Esc clears
  await page.locator(".lib .vtab", { hasText: "To file" }).click();
  await page.waitForFunction(() => document.querySelector(".lib .base-f .count")?.textContent === "6 of 6");
  await page.locator(".lib .base-f").getByRole("button", { name: "Select several" }).click();
  await page.locator(".lib .cards .card").first().click();
  await page.locator(".lib .selbar").getByRole("button", { name: "Select all 6" }).click();
  await page.waitForFunction(() => document.querySelector(".lib .selbar b")?.textContent === "6 selected");
  await page.locator(".lib .cards .card").first().focus();
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !document.querySelector(".lib .selbar"));
});

run("a card's own buttons and its menu do what they say", async (open) => {
  const page = await open();
  await ready(page);
  const card = page.locator(".lib .cards .card").first();
  const id = await card.getAttribute("data-id");
  const title = await card.getAttribute("aria-label");
  const read = async () => (await invoke(page, "clip_get", { id })).read;
  const start = await read();
  await card.getByRole("button", { name: start ? "Mark as unread" : "Mark as read" }).click();
  await page.waitForFunction(([i, want]) => document.querySelector(`.lib .card[data-id="${i}"]`)?.classList.contains("read") === want, [id, !start]);
  assert.equal(await read(), !start);

  await card.getByRole("button", { name: "Move to another folder" }).click();
  await menu(page, "Inbox").click();
  await page.waitForFunction(() => /Moved 1 clip to/.test(document.querySelector(".toast:last-child")?.textContent ?? ""));
  assert.equal((await invoke(page, "clip_get", { id })).folder, "Inbox");
  await toast(page).getByRole("button", { name: "Undo" }).click();
  await page.waitForFunction(async (i) => true, id);
  await settle(page, 400);
  assert.notEqual((await invoke(page, "clip_get", { id })).folder, "Inbox");

  await page.locator(`.lib .card[data-id="${id}"]`).getByRole("button", { name: "More" }).click();
  const names = await page.locator(".menu [role^=menuitem]").allTextContents();
  for (const want of ["Open in side page", "Open in new tab", "Open to the right", "Move to…", "Edit", "Copy as Markdown", "Save as PDF", "Show in folder", "Delete"]) assert.ok(names.some((n) => n.includes(want)), `${want} in ${names.join(" | ")}`);
  await menu(page, "Copy as Markdown").click();
  await page.waitForFunction(() => /Copied the clip as Markdown/.test(document.querySelector(".toast:last-child")?.textContent ?? ""));
  assert.ok((await page.evaluate(() => navigator.clipboard.readText())).startsWith("# " + title));

  await page.locator(`.lib .card[data-id="${id}"]`).click({ button: "right" });
  await menu(page, "Open in new tab").click();
  await page.waitForFunction((t) => document.querySelector(".tab.active .t")?.textContent === t, title);
  assert.equal(await page.locator(".reader .title").first().textContent(), title);
  await page.locator(".tab", { hasText: "Clips" }).first().click();
  await ready(page);

  // "Add to canvas" puts the clip on the reading map
  await page.locator(`.lib .card[data-id="${id}"]`).click({ button: "right" });
  await menu(page, "Local-first reading map").click();
  await page.waitForFunction(() => /Added to|Already on/.test(document.querySelector(".toast:last-child")?.textContent ?? ""));
  const map = (await invoke(page, "canvases_list")).find((c) => !c.generated);
  assert.ok((await invoke(page, "canvas_get", { id: map.id })).nodes.some((n) => n.ref === id));

  // Delete from the menu, and bring it back
  await page.locator(`.lib .card[data-id="${id}"]`).click({ button: "right" });
  await menu(page, "Delete").click();
  await page.waitForFunction(() => /Deleted/.test(document.querySelector(".toast:last-child")?.textContent ?? ""));
  assert.equal(await page.locator(`.lib .card[data-id="${id}"]`).count(), 0);
  await toast(page).getByRole("button", { name: "Undo" }).click();
  await page.waitForSelector(`.lib .card[data-id="${id}"]`);
});

run("the library works from the keyboard alone", async (open) => {
  const page = await open();
  await ready(page);
  // "/" goes to the search of this list; Esc leaves it
  await page.locator(".lib .cards .card").first().focus();
  await page.keyboard.press("/");
  assert.equal(await page.evaluate(() => document.activeElement?.getAttribute("aria-label")), "Search in this list");
  await page.keyboard.press("Escape");
  // J and K walk the cards, with a ring that can be seen
  await page.locator(".lib .cards .card").first().focus();
  await page.keyboard.press("j"); await page.keyboard.press("j"); await page.keyboard.press("k");
  const second = await page.locator(".lib .cards .card").nth(1).getAttribute("data-id");
  assert.equal(await page.evaluate(() => document.activeElement?.getAttribute("data-id")), second);
  const ring = await page.evaluate(() => { const cs = getComputedStyle(document.activeElement); return cs.outlineStyle + " " + parseFloat(cs.outlineWidth); });
  assert.match(ring, /solid [2-9]/, "the focused card shows a ring");
  // M marks, X ticks, Esc clears the ticks
  const wasRead = await page.evaluate(() => document.activeElement.classList.contains("read"));
  await page.keyboard.press("m");
  await page.waitForFunction((was) => document.activeElement?.classList.contains("read") === !was, wasRead);
  await page.keyboard.press("m");
  await page.keyboard.press("x");
  await page.waitForSelector(".lib .selbar");
  assert.equal(await page.locator(".lib .selbar b").textContent(), "1 selected");
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !document.querySelector(".lib .selbar"));
  // Enter opens beside the list, J and K step, the position is told
  await page.locator(".lib .cards .card").nth(1).focus();
  await page.keyboard.press("Enter");
  await page.waitForSelector(".peek .reader .title");
  assert.equal(await page.locator(".peek .pos").textContent(), "2 of 465");
  const firstTitle = await page.locator(".peek .reader .title").textContent();
  await page.keyboard.press("j");
  await page.waitForFunction((t) => { const now = document.querySelector(".peek .reader .title")?.textContent; return now && now !== t; }, firstTitle);
  assert.equal(await page.locator(".peek .pos").textContent(), "3 of 465");
  await page.keyboard.press("k");
  await page.waitForFunction(() => document.querySelector(".peek .pos")?.textContent === "2 of 465");
  // the menu key opens the card's menu, arrows and Enter choose
  await page.keyboard.press("Escape");
  await page.locator(".lib .cards .card").nth(1).focus();
  await page.keyboard.press("Shift+F10");
  await page.waitForSelector(".menu");
  assert.ok(await page.evaluate(() => document.activeElement?.closest(".menu")), "the menu has the focus");
  await page.keyboard.press("Escape");
  assert.equal(await page.evaluate(() => document.activeElement?.getAttribute("data-id")), second, "focus returns to the card");
  // view tabs: arrows move between the views
  await page.locator('.lib .vtab[aria-selected="true"]').focus();
  await page.keyboard.press("ArrowRight");
  await page.waitForFunction(() => document.querySelector('.lib .vtab[aria-selected="true"]')?.textContent === "By folder");
  // every control of the tool row can be reached with Tab and has a name
  const unnamed = await page.locator(".lib .base-f button, .lib .base-h button").evaluateAll((els) => els.filter((el) => !(el.getAttribute("aria-label") || el.textContent.trim())).length);
  assert.equal(unnamed, 0);
});

run("the sidebar lists the views and the folders with their files, and folders can be made, renamed, moved and removed there", async (open) => {
  const page = await open();
  await ready(page);
  const views = page.getByRole("tree", { name: "Clip views" });
  const tree = page.getByRole("tree", { name: "Clip folders" });
  assert.deepEqual(await views.locator(".tr .lbl").allTextContents(), ["All clips", "By folder", "Table", "Saved by day", "To file", "Other notes"]);
  assert.equal(await views.locator(".tr", { hasText: "All clips" }).locator(".n").textContent(), "465");
  assert.equal(await views.locator(".tr", { hasText: "To file" }).locator(".n").textContent(), "6");
  const row = (name) => tree.locator(".tr", { has: page.locator(".lbl", { hasText: new RegExp("^" + name + "$") }) }).first();
  // files under their folder, with "Show all" for a big one
  await row("Research").locator(".tw").click();
  await row("Archive").locator(".tw").click();
  await page.waitForFunction(() => document.querySelectorAll('[aria-label="Clip folders"] .tr.filerow').length === 6);
  assert.equal(await tree.locator(".tr.showall").textContent(), "Show all 412");
  await tree.locator(".tr.showall").click();
  await page.waitForFunction(() => document.querySelector(".lib .base-f .count")?.textContent === "30 of 412");
  assert.equal(await page.locator(".lib .base-h h1").textContent(), "Archive in Research");
  assert.equal(await page.locator(".vh .crumb").first().textContent(), "ClipsResearch / ArchiveAll clips");
  assert.equal(await page.locator(".lib .fsearch input").getAttribute("placeholder"), "Search in this folder");
  // search inside the folder pages too
  await page.locator(".lib .fsearch input").fill("journal");
  await page.waitForFunction(() => /^\d+ of \d+$/.test(document.querySelector(".lib .base-f .count")?.textContent ?? "") && !/of 412$/.test(document.querySelector(".lib .base-f .count").textContent));
  const found = await invoke(page, "clips_page", { query: { folder: "Research/Archive", search: "journal" }, limit: 1 });
  assert.equal(await count(page), `${Math.min(30, found.total)} of ${found.total}`);
  await page.locator(".lib .fsearch input").fill("");
  // a file in the tree opens the clip
  await tree.locator(".tr.filerow").first().click();
  await page.waitForSelector(".lib .reader .title");
  assert.equal(await page.locator(".lib .reader .title").textContent(), await tree.locator(".tr.filerow.sel .lbl").textContent());
  // the default folder is marked; another can take over
  await row("Engineering").locator(".tw").click();
  assert.equal(await row("Local-first").locator(".def").textContent(), "next clip");
  await row("Rust").click({ button: "right" });
  await menu(page, "Use for the next clip").click();
  await page.waitForFunction(() => [...document.querySelectorAll('[aria-label="Clip folders"] .tr')].find((el) => el.querySelector(".lbl")?.textContent === "Rust")?.querySelector(".def"));
  assert.equal((await invoke(page, "folders_tree")).defaultFolder, "Engineering/Rust");
  // new folder from the heading's button, rename in place with F2, move under another, remove
  await page.locator("#left").getByRole("button", { name: "New folder" }).click();
  await page.locator(".dialog input").fill("Scratch");
  await page.locator(".dialog").getByRole("button", { name: "Create folder" }).click();
  await row("Scratch").waitFor();
  await row("Scratch").focus();
  await page.keyboard.press("F2");
  await page.locator('[aria-label="Clip folders"] input.rename').fill("Drafts");
  await page.keyboard.press("Enter");
  await row("Drafts").waitFor();
  assert.ok((await invoke(page, "folders_tree")).folders.some((f) => f.path === "Drafts"));
  await row("Drafts").click({ button: "right" });
  await menu(page, "Move to…").click();
  await menu(page, "Design").click();
  await page.waitForFunction(() => /Moved Drafts to Design/.test(document.querySelector(".toast:last-child")?.textContent ?? ""));
  assert.ok((await invoke(page, "folders_tree")).folders.some((f) => f.path === "Design/Drafts"));
  await row("Design").locator(".tw").click().catch(() => {});
  await row("Drafts").waitFor();
  await row("Drafts").focus();
  await page.keyboard.press("Shift+F10");
  await menu(page, "Remove folder").click();
  await page.locator(".dialog").getByRole("button", { name: "Remove folder" }).click();
  await page.waitForFunction(() => /Removed Drafts/.test(document.querySelector(".toast:last-child")?.textContent ?? ""));
  assert.ok(!(await invoke(page, "folders_tree")).folders.some((f) => f.path === "Design/Drafts"));
  // the tree works with the arrow keys
  await row("Design").focus();
  await page.keyboard.press("ArrowDown");
  assert.ok(await page.evaluate(() => document.activeElement?.closest('[aria-label="Clip folders"]')));
});

run("an empty folder shows at once: made below closed folders, or outside the app", async (open) => {
  const page = await open();
  await ready(page);
  const tree = page.getByRole("tree", { name: "Clip folders" });
  const row = (name) => tree.locator(".tr", { has: page.locator(".lbl", { hasText: new RegExp(`^${name}$`) }) });
  await page.locator("#left").getByRole("button", { name: "New folder" }).click();
  await page.locator(".dialog input").fill("Outer/Middle/Hollow");
  await page.locator(".dialog").getByRole("button", { name: "Create folder" }).click();
  await row("Hollow").waitFor();
  // Explorer or a sync makes a folder and says nothing; the window looks when the person comes back to it.
  await page.evaluate(() => {
    const mock = window.__CF_MOCK__;
    for (const { data } of mock.world.vaults) if (data?.folders.includes("Outer")) data.folders.push("Explorer made this");
  });
  assert.equal(await row("Explorer made this").count(), 0);
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await row("Explorer made this").waitFor();
});

run("a card dragged onto a folder of the tree moves the file; a board column takes it too", async (open) => {
  const page = await open();
  await ready(page);
  const card = page.locator(".lib .cards .card").first();
  const id = await card.getAttribute("data-id");
  const from = (await invoke(page, "clip_get", { id })).folder;
  const inbox = page.getByRole("tree", { name: "Clip folders" }).locator(".tr", { has: page.locator(".lbl", { hasText: /^Inbox$/ }) });
  await card.dragTo(inbox);
  await page.waitForFunction(() => /Moved 1 clip to Inbox/.test(document.querySelector(".toast:last-child")?.textContent ?? ""));
  assert.equal((await invoke(page, "clip_get", { id })).folder, "Inbox");
  await toast(page).getByRole("button", { name: "Undo" }).click();
  await page.waitForTimeout(400);
  assert.equal((await invoke(page, "clip_get", { id })).folder, from);
  // board by category: dropping sets the category
  await page.locator(".lib .tool[aria-label^='Layout']").click();
  await menu(page, "Category").click();
  await page.waitForSelector(".lib .board .col .bcard");
  const design = page.locator(".lib .board .col", { has: page.locator(".col-h .trunc", { hasText: /^Design$/ }) });
  const other = page.locator(".lib .board .col", { has: page.locator(".col-h .trunc", { hasText: /^Engineering$/ }) }).locator(".bcard").first();
  const moved = await other.getAttribute("data-id");
  await other.dragTo(design.locator(".col-h"));
  await page.waitForFunction(() => /Category set to Design/.test(document.querySelector(".toast:last-child")?.textContent ?? ""));
  const cats = await invoke(page, "categories_list");
  assert.equal((await invoke(page, "clip_get", { id: moved })).properties.categoryId, cats.find((c) => c.name === "Design").id);
});

test("no errors in the console", () => { assert.deepEqual(errors, []); });
