// The library's states in a real browser: locked, slow, failing, read-only, long Arabic titles, narrow
// windows, 5,000 clips and contrast. Headless Edge through playwright-core on the browser mock.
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
  server = await createServer({ root: resolve(here, ".."), cacheDir: "node_modules/.vite-library-states-test", mode: "mock", logLevel: "silent", server: { port: 1483, strictPort: false, hmr: false } });
  await server.listen();
  base = `http://localhost:${server.config.server.port}`;
  browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
}, { timeout: 120_000 });
after(async () => { await browser?.close(); await server?.close(); });

async function open(query = "?open=clips", size = { width: 1440, height: 900 }, init) {
  const context = await browser.newContext({ viewport: size });
  const page = await context.newPage();
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => { if (message.type() === "error" && !/Failed to load resource/.test(message.text())) errors.push(message.text()); });
  if (init) await page.addInitScript(init);
  await page.goto(`${base}/test-pages/library.html${query}`);
  await page.waitForSelector("#app .tab");
  return page;
}
const invoke = (page, name, request = {}) => page.evaluate(async ([n, r]) => {
  const i = window.__TAURI_INTERNALS__, s = await i.invoke("session_get", { request: {} });
  return i.invoke(n, { request: { vaultId: s.vault.id, ...r } });
}, [name, request]);
const toasted = (page, pattern) => page.waitForFunction((source) => [...document.querySelectorAll(".toast")].some((el) => new RegExp(source).test(el.textContent)), pattern.source);
const menu = (page, name) => page.getByRole("menuitem", { name }).or(page.getByRole("menuitemcheckbox", { name })).or(page.getByRole("menuitemradio", { name })).first();
const run = (name, fn) => test(name, { timeout: 360000 }, () => twice(async () => { let page; const give = async (...args) => (page = await open(...args)); try { await fn(give); } finally { await page?.context().close(); } }, name));
const MAIN = "Your files should outlive the app";
const PASS = "correct horse battery staple notes";

run("a locked vault shows no title, count or folder; unlocking brings them, locking drops them again", async (open) => {
  const page = await open("?mock=locked");
  await page.waitForSelector(".content .state");
  const quiet = async () => {
    const text = await page.locator("#app").innerText();
    assert.doesNotMatch(text, /outlive|Local-first|Engineering|465|Merging edits/, "nothing of the vault's content is on screen");
  };
  await quiet();
  assert.match(await page.locator(".content .state h2").textContent(), /This vault is locked/);
  assert.match(await page.locator("#left").innerText(), /Locked\. Unlock the vault to see its folders\./);
  for (const tab of ["Clips", "Can"]) { await page.locator(".tab", { hasText: tab }).first().click(); await page.waitForSelector(".content .state"); await quiet(); }
  // unlock: everything is read
  await page.evaluate(async (pass) => { const i = window.__TAURI_INTERNALS__, s = await i.invoke("session_get", { request: {} }); await i.invoke("vault_unlock", { request: { vaultId: s.vault.id, with: { kind: "passphrase", passphrase: pass } } }); }, PASS);
  await page.locator(".tab", { hasText: "Clips" }).first().click();
  await page.waitForSelector(".lib .cards .card");
  assert.ok(await page.getByRole("tree", { name: "Clip folders" }).locator(".tr").count() >= 5);
  await page.locator(".lib .cards .card").first().click();
  await page.waitForSelector(".peek .reader .title");
  // lock again while a clip is open: the list, the tree and the clip all go
  await page.evaluate(async () => { const i = window.__TAURI_INTERNALS__, s = await i.invoke("session_get", { request: {} }); await i.invoke("vault_lock", { request: { vaultId: s.vault.id, whenBusy: "force" } }).catch(() => i.invoke("vault_lock", { request: { vaultId: s.vault.id } })); });
  await page.waitForFunction(() => !document.querySelector(".lib .cards .card") && !document.querySelector(".reader .title"));
  assert.equal(await page.locator(".prose").count(), 0);
  assert.equal(await page.getByRole("tree", { name: "Clip folders" }).count(), 0);
  assert.doesNotMatch(await page.locator("#left").innerText(), /Local-first|Engineering/);
  assert.doesNotMatch(await page.locator(".work .pane-body").innerText(), /outlive|Local-first|Engineering/);
});

run("slow answers show shapes first, then the clips; a failing read can be tried again", async (open) => {
  let page = await open("?open=clips&mock=slow:700");
  await page.waitForSelector(".lib [aria-busy=true], [aria-busy=true]");
  assert.equal(await page.locator(".lib .cards .card.clip").count(), 0);
  await page.waitForSelector(".lib .cards .card.clip", { timeout: 20_000 });
  // a slow "more" keeps the list and says it is loading
  await page.locator(".lib [data-list]").evaluate((el) => { el.scrollTop = el.scrollHeight; });
  assert.equal(await page.locator(".lib .cards .card").count(), 30);
  await page.waitForFunction(() => document.querySelectorAll(".lib .cards .card").length === 60, null, { timeout: 20_000 });
  await page.context().close();

  page = await open("?open=clips", undefined, () => { window.__failList = true; });
  await page.evaluate(() => { const inner = window.__TAURI_INTERNALS__.invoke; window.__TAURI_INTERNALS__.invoke = (name, args) => name === "clips_page" && window.__failList ? Promise.reject({ code: "storage_failure", message: "The vault's index could not be read." }) : inner(name, args); });
  await page.locator(".lib .seg button", { hasText: "Unread" }).click();
  await page.waitForSelector(".lib .state[role=alert]");
  assert.match(await page.locator(".lib .state").textContent(), /Your clips could not be read.*The vault's index could not be read\./);
  await page.evaluate(() => { window.__failList = false; });
  await page.locator(".lib .state").getByRole("button", { name: "Try again" }).click();
  await page.waitForSelector(".lib .cards .card");
  // loading more fails: the list stays, with a way to try again
  await page.evaluate(() => { window.__failList = true; });
  await page.locator(".lib [data-list]").evaluate((el) => { el.scrollTop = el.scrollHeight; });
  await page.waitForSelector(".lib .more [role=alert]");
  assert.equal(await page.locator(".lib .cards .card").count(), 30);
  await page.evaluate(() => { window.__failList = false; });
  await page.locator(".lib .more").getByRole("button", { name: "Try again" }).click();
  await page.waitForFunction(() => document.querySelectorAll(".lib .cards .card").length === 60);
});

run("when a change fails the page says so and shows the truth again", async (open) => {
  const page = await open("?open=clips&mock=errors");
  await page.waitForSelector(".lib .cards .card");
  const card = page.locator(".lib .cards .card").first();
  const wasRead = await card.evaluate((el) => el.classList.contains("read"));
  await card.getByRole("button", { name: wasRead ? "Mark as unread" : "Mark as read" }).click();
  await page.waitForSelector(".toast.bad, .toast[role=alert]");
  await page.waitForFunction((was) => document.querySelector(".lib .cards .card").classList.contains("read") === was, wasRead);
  await card.getByRole("button", { name: "Move to another folder" }).click();
  await menu(page, "Inbox").click();
  await page.waitForFunction(() => document.querySelectorAll(".toast").length >= 1);
  assert.notEqual((await invoke(page, "clip_get", { id: await card.getAttribute("data-id") })).folder, "Inbox");
  // saving an edit fails: the text stays in the editor, still unsaved
  await card.click({ button: "right" });
  await menu(page, "Edit").click();
  await page.waitForSelector(".lib.editing .cm-content");
  await page.locator(".lib.editing .cm-content").click();
  await page.keyboard.type("kept after a failed save ");
  await page.keyboard.press("Control+s");
  await page.waitForFunction(() => document.querySelectorAll(".toast").length >= 1);
  assert.match(await page.locator(".lib.editing .cm-content").innerText(), /kept after a failed save/);
  assert.equal(await page.locator(".lib.editing .cfe-state").textContent(), "Edited, not saved");
});

run("a read-only vault can be read and searched; nothing that writes is offered", async (open) => {
  const page = await open("?open=clips&mock=readOnly");
  await page.waitForSelector(".lib .cards .card");
  assert.match(await page.locator(".lib .banner").textContent(), /This vault can only be read/);
  assert.equal(await page.locator(".lib .cards .card").first().getByRole("button", { name: "Move to another folder" }).count(), 0);
  assert.equal(await page.locator(".lib .vtabs").getByRole("button", { name: /New view/ }).count(), 0);
  assert.equal(await page.locator("#left").getByRole("button", { name: "New folder" }).count(), 0);
  assert.equal(await page.locator(".lib .cards .card").first().getAttribute("draggable"), "false");
  await page.locator(".lib .cards .card").first().click({ button: "right" });
  const names = await page.locator(".menu [role^=menuitem]").allTextContents();
  assert.ok(!names.some((n) => /Delete|Move to|^Edit|New canvas/.test(n)), names.join(" | "));
  await page.keyboard.press("Escape");
  await page.locator(".lib .base-f").getByRole("button", { name: "Select several" }).click();
  const bar = await page.locator(".lib .selbar button").allTextContents();
  assert.ok(!bar.some((n) => /Delete|Move|canvas/i.test(n)), bar.join(" | "));
  await page.locator(".lib .fsearch input").fill("plain text");
  await page.waitForFunction(() => /^\d+ of \d+$/.test(document.querySelector(".lib .base-f .count")?.textContent ?? "") && document.querySelector(".lib .base-f .count").textContent !== "30 of 465");
});

const LONG_AR = "ملفّاتك لك، فلا تتركها رهينة تطبيق واحد مهما بدا مريحًا، واحتفظ بنسخة يمكنك قراءتها بعد عشر سنين من دون أيّ برنامج خاص، لأنّ الشركات تتغيّر والصيغ تندثر والنصّ البسيط يبقى";
const MIXED = "Rust ملفات: why plain text يبقى longer than any app";
run("long Arabic titles and mixed ones fit every layout, the tree and the clip page", async (open) => {
  const page = await open();
  await page.waitForSelector(".lib .cards .card");
  const long = await invoke(page, "clip_create", { title: LONG_AR, markdown: LONG_AR + "\n\n" + LONG_AR + "\n", folder: "عربي" });
  const mixed = await invoke(page, "clip_create", { title: MIXED, markdown: "Short.\n", folder: "عربي" });
  await page.getByRole("tree", { name: "Clip folders" }).locator(".tr", { has: page.locator(".lbl", { hasText: /^عربي$/ }) }).click();
  await page.waitForFunction((t) => [...document.querySelectorAll(".lib .cards .card")].some((el) => el.getAttribute("aria-label") === t), LONG_AR);
  const noOverflow = async (what) => {
    const wide = await page.evaluate(() => { const out = []; for (const el of document.querySelectorAll(".lib .content, .lib, .lib [data-list], #left .side-body, .peek")) if (el.scrollWidth > el.clientWidth + 1) out.push(el.className + " " + el.scrollWidth + ">" + el.clientWidth); return out; });
    assert.deepEqual(wide, [], what);
  };
  // cards: the title is cut after three lines, right to left where the text is Arabic
  const card = page.locator(`.lib .cards .card[data-id="${long.id}"]`);
  const title = await card.locator("h3").evaluate((el) => ({ dir: getComputedStyle(el).direction, lines: Math.round(el.getBoundingClientRect().height / parseFloat(getComputedStyle(el).lineHeight)), inside: el.getBoundingClientRect().right <= el.closest(".card").getBoundingClientRect().right + 1 }));
  assert.equal(title.dir, "rtl"); assert.ok(title.lines <= 4, `lines ${title.lines}`); assert.ok(title.inside);
  assert.equal(await page.locator(`.lib .cards .card[data-id="${mixed.id}"] h3`).evaluate((el) => getComputedStyle(el).direction), "ltr", "a title that starts in Latin letters reads left to right");
  await noOverflow("cards");
  for (const [layout, row] of [["Table", ".tbl tbody tr"], ["Timeline", ".tl-item"], ["Board", ".bcard"]]) {
    await page.locator(".lib .tool[aria-label^='Layout']").click();
    await menu(page, layout).click();
    await page.waitForSelector(`.lib ${row}[data-id="${long.id}"]`);
    if (layout !== "Board") await noOverflow(layout);
    const fits = await page.locator(`.lib ${row}[data-id="${long.id}"]`).evaluate((el) => { const host = el.closest(".col, .tl, table").getBoundingClientRect(), box = el.getBoundingClientRect(); return box.left >= host.left - 1 && box.right <= host.right + 1; });
    assert.ok(fits, layout + " row stays inside");
  }
  // the tree: the file row shows the title cut, on the left as every row
  const tree = page.getByRole("tree", { name: "Clip folders" });
  assert.ok(tree, "opening the folder from the tree has unfolded it already");
  await page.waitForFunction((t) => [...document.querySelectorAll('[aria-label="Clip folders"] .tr.filerow .lbl')].some((el) => el.textContent === t), LONG_AR);
  await noOverflow("tree");
  // the clip itself: right to left, wrapped (the board scrolls sideways by design, so back to cards first)
  await page.locator(".lib .tool[aria-label^='Layout']").click();
  await menu(page, "Cards").click();
  await page.waitForSelector(`.lib .cards .card[data-id="${long.id}"]`);
  await page.locator(`.lib [data-id="${long.id}"]`).first().click();
  await page.waitForSelector(".peek .reader .title");
  const reader = await page.locator(".peek .reader").evaluate((el) => ({ dir: el.getAttribute("dir"), wide: el.scrollWidth > el.clientWidth + 1 }));
  assert.equal(reader.wide, false);
  await noOverflow("clip");
  assert.ok(["rtl", null].includes(reader.dir));
  assert.equal(await page.locator(".peek .reader .title").evaluate((el) => getComputedStyle(el).direction), "rtl");
});

run("narrow windows: tools wrap, nothing is cut off, and the side page takes the whole pane", async (open) => {
  const page = await open("?open=clips", { width: 1000, height: 700 });
  await page.waitForSelector(".lib .cards .card");
  const overflow = () => page.evaluate(() => [...document.querySelectorAll(".lib, .lib .base-f, .lib .base-h, .lib [data-list]")].filter((el) => el.scrollWidth > el.clientWidth + 1 && !el.classList.contains("vtabs")).map((el) => el.className));
  assert.deepEqual(await overflow(), []);
  assert.ok(await page.locator(".lib .cards .card").first().evaluate((el) => el.getBoundingClientRect().width >= 250));
  await page.setViewportSize({ width: 700, height: 700 });
  await page.waitForTimeout(200);
  assert.deepEqual(await overflow(), []);
  const tools = await page.locator(".lib .base-f > *").evaluateAll((els) => els.every((el) => { const box = el.getBoundingClientRect(), host = el.parentElement.getBoundingClientRect(); return box.width === 0 || (box.left >= host.left - 1 && box.right <= host.right + 1); }));
  assert.ok(tools, "every tool is inside the row");
  await page.locator(".lib .cards .card").first().click();
  await page.waitForSelector(".peek .reader .title");
  const peek = await page.evaluate(() => { const p = document.querySelector(".peek").getBoundingClientRect(), b = document.querySelector(".pane-body").getBoundingClientRect(); return Math.round(p.width) >= Math.round(b.width) - 1; });
  assert.ok(peek, "the side page fills the pane when there is no room for both");
  assert.equal(await page.locator(".peek .reader").evaluate((el) => el.scrollWidth > el.clientWidth + 1), false);
});

run("5,000 clips: loading, scrolling, marking and selecting stay quick in cards and in the table", async (open) => {
  const page = await open();
  await page.waitForSelector(".lib .cards .card");
  // The hub answers with 5,000 made-up clips, page by page, as the real one would.
  await page.evaluate(() => {
    const picture = "data:image/svg+xml," + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 160 90"><rect width="160" height="90" fill="#8aa"/><circle cx="60" cy="45" r="24" fill="#b97"/></svg>');
    const all = Array.from({ length: 5000 }, (_, i) => ({ id: "big-" + i, title: i % 9 === 0 ? `ملفّاتك لك، فلا تتركها رهينة تطبيق ${i}` : `Field test ${i}: plain text journals a year on`, folder: "Research/Archive",
      relativePath: `clips/Research/Archive/big-${i}.md`, excerpt: "Most apps ask you to trust them with your work. The better ones hand it back in a form you can read without them.", tags: ["reading", "files"],
      categoryId: null, suggestedCategoryId: null, site: "fieldnotes.example", feedTitle: null, savedAt: 1798102800 - i * 3600, minutes: 3 + (i % 9), read: i % 3 !== 0, rtl: i % 9 === 0, picture: i % 4 === 3 ? null : picture, own: false }));
    window.__big = all;
    const inner = window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke = (name, args) => {
      if (name === "clips_page" && !args.request.query.group && args.request.query.folder === undefined && !args.request.query.search) {
        const from = Number(args.request.cursor ?? 0), limit = args.request.limit ?? 30, items = all.slice(from, from + limit);
        return Promise.resolve({ items, nextCursor: from + limit < all.length ? String(from + limit) : null, total: all.length, counts: { unread: 1667, read: 3333, all: 5000 } });
      }
      if (name === "clips_mark") { for (const id of args.request.ids) all.find((c) => c.id === id).read = args.request.read; return Promise.resolve({ changed: args.request.ids }); }
      return inner(name, args);
    };
  });
  await page.locator(".lib .seg button", { hasText: "Read" }).first().click();
  await page.locator(".lib .seg button", { hasText: "All" }).click();
  await page.waitForFunction(() => document.querySelector(".lib .base-f .count")?.textContent === "30 of 5,000");
  // load everything by scrolling, as a reader would, and time each step
  const steps = await page.evaluate(async () => {
    const list = document.querySelector(".lib [data-list]"), times = [];
    // What is loaded is told by the count beside the tools; only the rows near the window are in the page.
    const cards = () => Number(document.querySelector(".lib .base-f .count").textContent.split(" of ")[0].replace(/,/g, ""));
    while (cards() < 5000) {
      const had = cards(), start = performance.now();
      list.scrollTop = list.scrollHeight;
      while (cards() === had) { await new Promise((done) => setTimeout(done, 4)); if (performance.now() - start > 8000) throw new Error("stuck at " + had); }
      times.push(performance.now() - start);
    }
    return times;
  });
  const last = steps.slice(-10), worst = Math.max(...last), mean = last.reduce((a, b) => a + b, 0) / last.length;
  assert.equal(await page.locator(".lib .base-f .count").textContent(), "5,000 of 5,000");
  const drawn = await page.locator(".lib [data-list] .card").count();
  assert.ok(drawn > 0 && drawn < 400, `only the cards near the window are drawn (${drawn} of 5,000)`);
  // scrolling through the full list: frames keep coming
  const frames = await page.evaluate(async () => {
    const list = document.querySelector(".lib [data-list]"), gaps = [];
    let before = performance.now();
    for (let i = 0; i < 40; i++) { list.scrollTop = (list.scrollHeight / 40) * i; await new Promise((done) => requestAnimationFrame(done)); const now = performance.now(); gaps.push(now - before); before = now; }
    return gaps;
  });
  const slowest = Math.max(...frames), usual = [...frames].sort((a, b) => a - b)[Math.floor(frames.length / 2)];
  // as a wheel does it: a notch a frame, from the middle of the list
  const wheelCards = await page.evaluate(async () => {
    const list = document.querySelector(".lib [data-list]"), out = [];
    list.scrollTop = list.scrollHeight / 2;
    await new Promise((done) => setTimeout(done, 300));
    let before = performance.now();
    for (let i = 0; i < 60; i++) { list.scrollTop += 120; await new Promise((done) => requestAnimationFrame(done)); const now = performance.now(); out.push(now - before); before = now; }
    return out.sort((a, b) => a - b)[30];
  });
  assert.ok(wheelCards < 34, `cards: a frame while scrolling takes ${wheelCards.toFixed(0)} ms`);
  // marking one clip in the middle of the list
  const mark = await page.evaluate(async () => {
    const list = document.querySelector(".lib [data-list]");
    list.scrollTop = list.scrollHeight / 2;
    let card = null;
    for (let i = 0; i < 60 && !card; i++) { await new Promise((done) => requestAnimationFrame(done)); const box = list.getBoundingClientRect(); card = document.elementFromPoint(box.left + 80, box.top + box.height / 2)?.closest(".card"); }
    if (!card) throw new Error("no card in the middle of the list");
    const was = card.classList.contains("read"), start = performance.now();
    card.querySelector('.cf button[aria-label^="Mark as"]').click();
    while (card.classList.contains("read") === was) { await new Promise((done) => setTimeout(done, 2)); if (performance.now() - start > 5000) throw new Error("never marked"); }
    return performance.now() - start;
  });
  // typing in the search field while 5,000 cards are on screen
  const typing = await page.evaluate(async () => {
    const input = document.querySelector(".lib .fsearch input"), setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set, times = [];
    for (const text of ["p", "pl", "pla"]) { const start = performance.now(); setter.call(input, text); input.dispatchEvent(new Event("input", { bubbles: true })); await new Promise((done) => requestAnimationFrame(done)); times.push(performance.now() - start); }
    setter.call(input, ""); input.dispatchEvent(new Event("input", { bubbles: true }));
    return Math.max(...times);
  });
  // the same 5,000 as a table and as a timeline: switching is quick, keeps the place, and scrolling stays quick
  const other = {};
  const topRow = () => page.evaluate(() => {
    const list = document.querySelector(".lib [data-list]"), box = list.getBoundingClientRect();
    for (const y of [60, 100, 160, 240, 320, 400]) { const row = document.elementFromPoint(box.left + box.width * 0.3, box.top + y)?.closest("[data-id]"); if (row) return row.dataset.id; }
    return null;
  });
  for (const [layout, row] of [["Table", ".tbl tbody tr"], ["Timeline", ".tl-item"], ["Cards", ".card"]]) {
    await page.evaluate(async () => { const list = document.querySelector(".lib [data-list]"); list.scrollTop = list.scrollHeight * 0.6; await new Promise((done) => setTimeout(done, 500)); });
    const at = await topRow();
    assert.ok(at, `${layout}: a row is at the top before switching`);
    await page.locator(".lib .tool[aria-label^='Layout']").click();
    await menu(page, layout).waitFor();
    // From the click to the frame that shows the row the reader was at, in the new layout.
    const shown = await page.evaluate(async ([name, sel, id]) => {
      const item = [...document.querySelectorAll("[role=menu] [role^=menuitem]")].find((el) => el.textContent.trim().startsWith(name));
      const list = () => document.querySelector(".lib [data-list]");
      const there = () => { const el = document.querySelector(`.lib ${sel}[data-id="${id}"]`); if (!el) return false; const a = el.getBoundingClientRect(), b = list().getBoundingClientRect(); return a.bottom > b.top && a.top < b.bottom; };
      const start = performance.now();
      item.click();
      while (!there()) { await new Promise((done) => requestAnimationFrame(done)); if (performance.now() - start > 10000) throw new Error(name + ": the row never came"); }
      return performance.now() - start;
    }, [layout, row, at]);
    await page.waitForTimeout(900); // the place settles
    const kept = await page.evaluate(([sel, id]) => { const el = document.querySelector(`.lib ${sel}[data-id="${id}"]`), box = document.querySelector(".lib [data-list]").getBoundingClientRect(); return el ? Math.round(el.getBoundingClientRect().top - box.top) : null; }, [row, at]);
    assert.ok(kept !== null && kept > -60 && kept < 320, `${layout}: the row the reader was at is still at the top (${kept}px)`);
    const rows = await page.locator(".lib " + row).count();
    assert.ok(rows < 700, `${layout}: only the rows near the window are drawn (${rows})`);
    assert.equal(await page.locator(".lib .base-f .count").textContent(), "5,000 of 5,000", `${layout}: the list stays loaded`);
    if (layout === "Cards") { other.Cards = { shown }; assert.ok(shown < 1000, `Cards: shown after ${shown.toFixed(0)} ms`); continue; }
    // as a wheel does it: a notch a frame, from the middle of the list
    const wheel = await page.evaluate(async () => {
      const list = document.querySelector(".lib [data-list]"), out = [];
      list.scrollTop = list.scrollHeight / 2;
      await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
      let before = performance.now();
      for (let i = 0; i < 60; i++) { list.scrollTop += 120; await new Promise((done) => requestAnimationFrame(done)); const now = performance.now(); out.push(now - before); before = now; }
      return out.sort((a, b) => a - b);
    });
    // as a drag of the scrollbar does it: a thirtieth of the list a frame, so everything on screen is new each time
    const jumps = await page.evaluate(async () => {
      const list = document.querySelector(".lib [data-list]"), out = [];
      let before = performance.now();
      for (let i = 0; i < 30; i++) { list.scrollTop = (list.scrollHeight / 30) * i; await new Promise((done) => requestAnimationFrame(done)); const now = performance.now(); out.push(now - before); before = now; }
      return out.sort((a, b) => a - b);
    });
    other[layout] = { shown, frame: wheel[Math.floor(wheel.length / 2)], jump: jumps[Math.floor(jumps.length / 2)] };
    assert.ok(other[layout].frame < 34, `${layout}: a frame while scrolling takes ${other[layout].frame.toFixed(0)} ms`);
    assert.ok(other[layout].jump < 120, `${layout}: a frame while dragging the scrollbar takes ${other[layout].jump.toFixed(0)} ms`);
    assert.ok(shown < 1000, `${layout}: shown after ${shown.toFixed(0)} ms`);
  }
  console.log(`      layout switch with 5,000 loaded: table ${other.Table.shown.toFixed(0)} ms, timeline ${other.Timeline.shown.toFixed(0)} ms, cards ${other.Cards.shown.toFixed(0)} ms; as a table: frame ${other.Table.frame.toFixed(0)} ms, scrollbar drag ${other.Table.jump.toFixed(0)} ms; as a timeline: frame ${other.Timeline.frame.toFixed(0)} ms, scrollbar drag ${other.Timeline.jump.toFixed(0)} ms`);
  console.log(`      5,000 clips: load step ${mean.toFixed(0)} ms (worst ${worst.toFixed(0)}), wheel frame ${wheelCards.toFixed(0)} ms, scrollbar drag ${usual.toFixed(0)} ms (slowest ${slowest.toFixed(0)}), mark ${mark.toFixed(0)} ms, key ${typing.toFixed(0)} ms`);
  assert.ok(mean < 400, `a load step takes ${mean.toFixed(0)} ms at the end of the list`);
  // every frame of that walk shows a part of the list that was not drawn before, as a drag of the scrollbar does
  assert.ok(usual < 120, `a frame while dragging the scrollbar takes ${usual.toFixed(0)} ms`);
  assert.ok(mark < 300, `marking takes ${mark.toFixed(0)} ms`);
  assert.ok(typing < 100, `a key in the search field takes ${typing.toFixed(0)} ms`);
});

test("no errors in the console", () => { assert.deepEqual(errors, []); });
