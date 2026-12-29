// The reader part in a real browser: headless Edge through playwright-core, on the page test-pages/reader.html,
// which runs the frame with the reader's pages against the mock backend (src/mock). It starts its own Vite
// server in mock mode and closes everything it opened. Scenarios are independent (each has its own browser
// context and its own mock), so four run at a time; the speed test runs alone at the end, so its numbers
// are not disturbed.
import assert from "node:assert/strict";
import { dirname, resolve } from "node:path";
import { after, before, describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { createServer } from "vite";
import { twice } from "./twice.mjs";

const here = dirname(fileURLToPath(import.meta.url));
let server, browser, base;

before(async () => {
  server = await createServer({ root: resolve(here, ".."), cacheDir: "node_modules/.vite-reader-test", mode: "mock", logLevel: "silent", server: { port: 1448, strictPort: false, hmr: false } });
  await server.listen();
  base = `http://localhost:${server.config.server.port}`;
  browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
  // The first load makes Vite prepare its modules; later ones are quick.
  const warm = await browser.newPage();
  await warm.goto(`${base}/test-pages/reader.html`, { timeout: 120_000 });
  await warm.waitForSelector("#app .tab", { timeout: 120_000 });
  await warm.close();
}, { timeout: 240_000 });
after(async () => { await browser?.close(); await server?.close(); });

async function open(errors, query = "", size = { width: 1280, height: 800 }) {
  const context = await browser.newContext({ viewport: size, permissions: ["clipboard-read", "clipboard-write"] });
  const page = await context.newPage();
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => { if (message.type() === "error" && !/Failed to load resource/.test(message.text())) errors.push(message.text()); });
  await page.goto(`${base}/test-pages/reader.html${query}`);
  await page.waitForSelector("#app .tab");
  await page.waitForTimeout(250);
  return page;
}
const together = [], alone = [];
/** A scenario. `alone` keeps it out of the group that runs four at a time. */
const run = (name, fn, timeout = 120_000, apart = false) => (apart ? alone : together).push([name, fn, timeout]);
function register([name, fn, timeout]) {
  it(name, { timeout: timeout * 2 }, () => twice(async () => {
    let page;
    const errors = [];
    const give = async (...args) => (page = await open(errors, ...args));
    try { await fn(give); assert.deepEqual(errors, [], "no errors in the page"); } finally { await page?.context().close().catch(() => {}); }
  }, name));
}
const hub = (page, cmd, request = {}) => page.evaluate(async ([c, r]) => { const vaultId = window.cfSession()?.vault?.id; return window.__TAURI_INTERNALS__.invoke(c, { request: { vaultId, ...r } }); }, [cmd, request]);
const seg = (page) => page.locator(".fd .feed-h .seg").innerText().then((text) => text.replace(/\s+/g, " ").trim());
const toastText = (page) => page.locator(".toasts").innerText();
const waitToast = (page, text) => page.locator(".toast", { hasText: text }).first().waitFor({ timeout: 8000 });
const menuItem = (page, name) => page.getByRole("menu").locator(".mi", { hasText: name }).first();
const rows = (page, selector) => page.locator(`.fd ${selector}`);
const key = async (page, ...keys) => { for (const k of keys) { await page.keyboard.press(k); await page.waitForTimeout(120); } };
const clearFocus = (page) => page.evaluate(() => document.activeElement?.blur?.());

run("articles show as cards; every button has a name; the list tells assistive technology what it is", async (open) => {
  const page = await open("?open=articles");
  await rows(page, ".card").first().waitFor();
  assert.equal(await seg(page), "Unread 18 Read 36 All 54");
  await page.waitForFunction(() => document.querySelectorAll(".fd .card").length >= 18);
  assert.equal(await rows(page, ".card").count(), 18);
  assert.deepEqual(await rows(page, ".card").first().evaluate((el) => [el.getAttribute("aria-posinset"), el.getAttribute("aria-setsize")]), ["1", "18"]);
  assert.deepEqual(await page.locator("button").evaluateAll((els) => els.filter((el) => !(el.getAttribute("aria-label") || el.textContent.trim())).map((el) => el.outerHTML.slice(0, 90))), []);
  assert.match(await page.getByRole("listbox").first().getAttribute("aria-label"), /All articles, 18 articles/);
  assert.equal(await page.getByRole("option").count(), 18);
  assert.equal(await page.locator('.fd [data-idx][tabindex="0"]').count(), 1, "the list is one tab stop");
  assert.match(await page.locator("#status").innerText(), /18 articles[\s\S]*1 feed needs a fix[\s\S]*18 unread, checked/);
  assert.match(await page.locator("#ribbon .ib[aria-current=page]").getAttribute("aria-label"), /Feeds, 18/);
  // Groups by date, as the vault's view says.
  assert.deepEqual((await rows(page, ".gh").allInnerTexts()).map((text) => text.replace(/\s+/g, " ")), ["Today 3", "Yesterday 5", "Earlier this week 10"]);
});

run("the five layouts: by key, from the View menu, and kept in the vault's view", async (open) => {
  const page = await open("?open=articles");
  await rows(page, ".card").first().waitFor();
  await clearFocus(page);
  await key(page, "1"); await rows(page, ".rw").first().waitFor();
  await page.waitForFunction(() => document.querySelectorAll(".fd .rw").length === 18);
  assert.equal(await rows(page, ".rw").count(), 18);
  assert.equal(await rows(page, ".rw").locator(".unread-tab").count(), 18);
  const arabic = page.locator('.fd .rw .rt[dir="rtl"]').first();
  const title = await arabic.locator("b").textContent();
  const preview = await arabic.locator(".rd").textContent();
  assert.ok(title.trim() && preview.trim());
  assert.equal(await arabic.textContent(), title.trimEnd() + " " + preview.trimStart());
  await key(page, "2"); await rows(page, ".ex").first().waitFor();
  await key(page, "5"); await rows(page, ".mg").first().waitFor();
  await key(page, "4"); await rows(page, ".card").first().waitFor();
  await page.locator(".feed-h .btn", { hasText: "View" }).click();
  assert.deepEqual(await page.getByRole("menu").locator(".mi").allInnerTexts().then((all) => all.slice(0, 5).map((text) => text.replace(/\s+/g, " ").trim())), ["List 1", "Expanded 2", "Column 3", "Card 4", "Magazine 5"]);
  assert.equal(await menuItem(page, "Card").getAttribute("aria-checked"), "true");
  await menuItem(page, "Magazine").click();
  await rows(page, ".mg").first().waitFor();
  await page.waitForTimeout(200);
  const views = await hub(page, "views_list", { kind: "articles" });
  assert.equal(views[0].layout, "magazine", "the layout is written to the vault's view of articles");
  // Column: the list becomes narrow and the first article opens beside it; closing it goes back to the list.
  await clearFocus(page);
  await key(page, "3");
  await page.locator(".peek .reader h1").waitFor();
  assert.ok((await page.locator(".content.fd").boundingBox()).width <= 361);
  assert.equal(await page.locator(".peek-h .pos").innerText(), "1 of 18");
  await page.getByRole("button", { name: "Close side page" }).click();
  await rows(page, ".rw").first().waitFor();
  assert.equal(await page.locator(".peek").count(), 0);
});

run("opening an article marks it read, and it stays in place under Unread until the filter changes", async (open) => {
  const page = await open("?open=articles");
  const first = rows(page, ".card").first();
  await first.waitFor();
  const title = await first.locator("h3").innerText();
  await first.click();
  await page.locator(".peek .reader h1").waitFor();
  assert.equal(await page.locator(".peek .reader h1").innerText(), title);
  await page.waitForFunction(() => document.querySelector(".fd .feed-h .seg").innerText.includes("17"));
  assert.equal(await seg(page), "Unread 17 Read 37 All 54");
  await page.waitForTimeout(400);
  assert.match(await page.getByRole("listbox").first().getAttribute("aria-label"), /All articles, 18 articles/, "the opened article still counts among the 18 shown");
  assert.equal(await first.locator("h3").innerText(), title, "the opened card is still there, in the same place");
  assert.match(await first.getAttribute("class"), /\bread\b/);
  assert.equal(await first.locator(".unread-tab").count(), 0);
  assert.match(await first.getAttribute("class"), /\bopen\b/);
  assert.equal(await page.locator(".peek-h .pos").innerText(), "1 of 18");
  // The end of the article offers the next one and "Keep unread".
  await page.locator(".peek .endbar .btn", { hasText: "Keep unread" }).click();
  await page.waitForFunction(() => document.querySelector(".fd .feed-h .seg").innerText.includes("18"));
  assert.doesNotMatch(await first.getAttribute("class"), /\bread\b/);
  assert.equal(await first.locator(".unread-tab").count(), 1);
  await page.locator(".peek .endbar .btn", { hasText: "Mark as read" }).click();
  await page.locator(".peek .endbar .nx").click();
  await page.waitForFunction(() => document.querySelector(".peek-h .pos").textContent === "2 of 18");
  await page.keyboard.press("Escape");
  await page.locator(".fd .seg button", { hasText: /^Read/ }).click();
  await page.waitForFunction(() => /All articles, 30 of 38 articles/.test(document.querySelector(".fd [role=listbox]")?.getAttribute("aria-label") ?? ""));
  await page.locator(".fd .seg button", { hasText: /^Unread/ }).click();
  await page.waitForFunction(() => /All articles, 16 articles/.test(document.querySelector(".fd [role=listbox]")?.getAttribute("aria-label") ?? ""));
  assert.ok(!(await rows(page, ".card h3").allInnerTexts()).includes(title), "gone from Unread after the filter changed");
});

run("keyboard only: J and K, Enter, M, S, L, Shift+A with undo, slash for the search, Escape", async (open) => {
  const page = await open("?open=articles");
  await rows(page, ".card").first().waitFor();
  await clearFocus(page);
  await key(page, "1");
  await rows(page, ".rw").first().waitFor();
  await key(page, "j");
  assert.equal(await page.evaluate(() => document.activeElement.dataset.idx), "0");
  await key(page, "j", "j", "j", "j", "k");
  assert.equal(await page.evaluate(() => document.activeElement.dataset.idx), "3");
  const title = await page.evaluate(() => document.activeElement.querySelector(".rt b").textContent);
  await key(page, "s");
  await page.waitForFunction(() => document.activeElement.querySelector('[aria-label="Starred"]'));
  await key(page, "l");
  await waitToast(page, "Kept for later.");
  await key(page, "m");
  await page.waitForFunction(() => document.activeElement.classList.contains("read"));
  await key(page, "m");
  await page.waitForFunction(() => !document.activeElement.classList.contains("read"));
  await key(page, "Enter");
  await page.locator(".peek .reader h1").waitFor();
  assert.equal(await page.locator(".peek .reader h1").innerText(), title);
  await key(page, "j");
  await page.waitForFunction(() => document.querySelector(".peek-h .pos").textContent === "5 of 18");
  await key(page, "k", "k");
  await page.waitForFunction(() => document.querySelector(".peek-h .pos").textContent === "3 of 18");
  await key(page, "Escape");
  assert.equal(await page.locator(".peek").count(), 0);
  await key(page, "/");
  assert.equal(await page.evaluate(() => document.activeElement.getAttribute("aria-label")), "Search in these articles");
  await page.keyboard.type("borrow");
  await page.waitForFunction(() => document.querySelectorAll(".fd .rw").length > 0 && [...document.querySelectorAll(".fd .rw")].every((el) => /borrow/i.test(el.textContent)));
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => document.querySelectorAll(".fd .rw").length > 10);
  await clearFocus(page);
  await page.keyboard.press("Shift+A");
  await waitToast(page, "as read.");
  await page.locator(".fd .state h2", { hasText: "You are all caught up" }).waitFor();
  assert.equal(await seg(page), "Unread 0 Read 54 All 54");
  await page.locator(".toast", { hasText: "as read." }).getByRole("button", { name: "Undo" }).focus();
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => document.querySelectorAll(".fd .rw").length > 10);
  assert.match(await seg(page), /Unread 1[0-9]/);
});

run("clip an article: to the next-clip folder, to a chosen folder, by a digit key, each with undo", async (open) => {
  const page = await open("?open=articles");
  await rows(page, ".card").first().waitFor();
  await rows(page, ".card").first().click();
  await page.locator(".peek .reader h1").waitFor();
  const clip = page.locator(".peek-h .split .btn").first();
  assert.equal((await clip.innerText()).trim(), "Clip");
  await clip.click();
  await waitToast(page, "Saved a copy to");
  await page.waitForFunction(() => document.querySelector(".peek-h .split .btn").textContent.trim() === "Clip again");
  await rows(page, ".card").first().locator(".fa.done").waitFor();
  const before = (await hub(page, "folders_tree")).clips;
  await page.locator(".toast", { hasText: "Saved a copy to" }).getByRole("button", { name: "Undo" }).click();
  await page.waitForFunction(() => document.querySelector(".peek-h .split .btn").textContent.trim() === "Clip");
  assert.equal((await hub(page, "folders_tree")).clips, before - 1, "the copy was taken back in the vault");
  // Another folder from the menu.
  await page.getByRole("button", { name: "Clip to another folder" }).click();
  const items = await page.getByRole("menu").locator(".mi").allInnerTexts();
  assert.ok(items.length > 9, "nine quick folders and the rest");
  const target = items[2].replace(/\s*\d$/, "").trim();
  await page.getByRole("menu").locator(".mi").nth(2).click();
  await waitToast(page, "The next clip goes there too.");
  assert.ok((await toastText(page)).includes(target));
  assert.equal((await hub(page, "folders_tree")).defaultFolder.split("/").join(" / "), target);
  // A digit files a copy in that folder of the list.
  await page.locator(".peek .doc").focus();
  await page.keyboard.press("2");
  await page.waitForFunction(() => document.querySelectorAll(".toast").length >= 2);
  assert.equal((await hub(page, "folders_tree")).clips, before + 1);
  // "Open clip" on the message leads to the clip that was made.
  await page.locator(".toast").last().getByRole("button", { name: "Open clip" }).click();
  await page.locator("[data-clip-id]").waitFor();
  assert.ok((await hub(page, "clip_get", { id: await page.locator("[data-clip-id]").getAttribute("data-clip-id") })).properties, "the clip that opens exists in the vault");
  await page.locator(".tab", { hasText: "All articles" }).click();
  await page.locator(".peek .reader h1").waitFor();
  // Properties: closed by default, with the suggested folder; "File a copy there" files it.
  await page.locator(".peek .props-h").click();
  await page.locator(".peek .suggest").waitFor();
  assert.match(await page.locator(".peek .suggest").innerText(), /Suggested folder:[\s\S]*Nothing is saved until you choose/);
  await page.locator(".peek .suggest .btn", { hasText: "File a copy there" }).click();
  await page.waitForFunction((n) => window.__last !== n, 0);
  await page.waitForTimeout(300);
  assert.equal((await hub(page, "folders_tree")).clips, before + 2);
});

run("read later and star from the card, the article and the menu; they show in their shelves", async (open) => {
  const page = await open("?open=articles&status=all");
  await rows(page, ".card").first().waitFor();
  const plain = await page.evaluate(() => [...document.querySelectorAll(".fd .card")].findIndex((el) => !el.querySelector('[aria-label="Starred"]') && el.querySelector('[aria-label="Read later"]')));
  const card = rows(page, ".card").nth(plain);
  const title = await card.locator("h3").innerText();
  const laterBefore = (await hub(page, "feeds_counts")).later;
  await card.getByRole("button", { name: "Read later" }).click();
  await waitToast(page, "Kept for later.");
  await card.getByRole("button", { name: "Remove from read later" }).waitFor();
  assert.equal((await hub(page, "feeds_counts")).later, laterBefore + 1);
  await card.getByRole("button", { name: "More" }).click();
  await menuItem(page, "Star").click();
  await card.locator('[aria-label="Starred"]').waitFor();
  await page.getByRole("tree", { name: "Shelves" }).getByText("Starred").click();
  await page.waitForFunction(() => document.querySelector(".fd .scope h1").textContent === "Starred");
  await page.waitForFunction((t) => [...document.querySelectorAll(".fd .card h3")].some((el) => el.textContent === t), title);
  assert.match(await seg(page), /All \d+/);
  await page.locator(".fd .card", { hasText: title }).click({ button: "right" });
  await menuItem(page, "Remove star").click();
  await page.waitForFunction((t) => ![...document.querySelectorAll(".fd .card h3")].some((el) => el.textContent === t), title);
});

run("a row of the List layout shows a small preview after the pointer rests on it; its tools come with the pointer", async (open) => {
  const page = await open("?open=articles");
  await rows(page, ".card").first().waitFor();
  await clearFocus(page);
  await key(page, "1");
  const row = rows(page, ".rw").nth(4);
  await row.waitFor();
  assert.equal(await row.locator(".ra").count(), 0, "a row carries no tools until it is pointed at");
  const title = await row.locator(".rt b").innerText();
  await row.hover({ position: { x: 30, y: 12 } });
  await row.getByRole("button", { name: "Mark as read" }).waitFor();
  await page.locator(".fd-hover").waitFor();
  assert.equal(await page.locator(".fd-hover h4").innerText(), title);
  assert.equal(await page.locator(".fd-hover").getAttribute("aria-hidden"), "true");
  await page.mouse.move(700, 20);
  await page.waitForFunction(() => !document.querySelector(".fd-hover"));
  // The tools of the row work from there.
  await row.hover({ position: { x: 30, y: 12 } });
  await row.getByRole("button", { name: "Mark as read" }).click();
  await page.waitForFunction(() => /Unread 17/.test(document.querySelector(".fd .feed-h .seg").innerText.replace(/\s+/g, " ")));
  assert.match(await row.getAttribute("class"), /\bread\b/);
});

run("the whole article from its menu: Copy as Markdown, Print on a page of its own, Save as PDF through Clip to PDF", async (open) => {
  const page = await open("?open=articles");
  await rows(page, ".card").first().waitFor();
  // The converter, on markup of every kind an article may hold.
  const md = await page.evaluate(async () => {
    const { cleanArticle } = await import("/src/views/feeds/clean.ts");
    const { articleMarkdown } = await import("/src/views/feeds/markdown.ts");
    const html = `<h1>Files first</h1><p>Plain <b>bold</b> and <em>slanted</em> with a <a href="https://ok.example/a b">link</a>, <code>code</code> and a star * sign.</p><h2>Part one</h2>
      <ul><li>First</li><li>Second<ol start="3"><li>Deep</li></ol></li></ul><blockquote><p>Quoted line.</p><p>Second line.</p></blockquote><pre><code>let a = 1;\nlet b = [2];</code></pre>
      <table><tr><th>Name</th><th>Size</th></tr><tr><td>a|b</td><td>3</td></tr></table><figure><img src="data:image/png;base64,AAAA" alt="A chart"><figcaption>What it shows</figcaption></figure><hr><p dir="rtl">ملفّاتك لك</p><script>bad()</script>`;
    return articleMarkdown({ title: "Files [first]", url: "https://ok.example/files", feedTitle: "Field Notes", authors: ["Ines Calder"], publishedAt: 1798156800 }, cleanArticle(html, "Files first", document, location.origin).html, document);
  });
  assert.equal(md, [`---`, `title: "Files [first]"`, `source: "https://ok.example/files"`, `feed: "Field Notes"`, `author: "Ines Calder"`, `published: 2026-12-25`, `---`, ``, `# Files \\[first\\]`, ``,
    `Plain **bold** and *slanted* with a [link](https://ok.example/a%20b), \`code\` and a star \\* sign.`, ``, `## Part one`, ``, `- First`, `- Second`, `  3. Deep`, ``, `> Quoted line.`, `>`, `> Second line.`, ``,
    "```", `let a = 1;`, `let b = [2];`, "```", ``, `| Name | Size |`, `| --- | --- |`, `| a\\|b | 3 |`, ``, `*A chart*`, ``, `*What it shows*`, ``, `---`, ``, `ملفّاتك لك`, ``].join("\n"));
  // From the article's menu.
  await rows(page, ".card").first().click();
  await page.locator(".peek .reader h1").waitFor();
  const title = await page.locator(".peek .reader h1").innerText();
  const more = page.getByRole("button", { name: "More: copy, PDF, print, open original" });
  await more.click();
  const items = (await page.getByRole("menu").locator(".mi").allInnerTexts()).map((text) => text.replace(/\s+/g, " ").trim());
  for (const name of ["Copy address", "Copy as Markdown link", "Copy as Markdown", "Save as PDF", "Print", "Open original O"]) assert.ok(items.includes(name), name);
  await page.getByRole("menu").locator(".mi", { hasText: /^Copy as Markdown$/ }).click();
  await waitToast(page, "Copied the article as Markdown.");
  const copied = (await page.evaluate(() => navigator.clipboard.readText())).replace(/\r\n/g, "\n");
  assert.ok(copied.startsWith(`---\ntitle: ${JSON.stringify(title)}\nsource: "https://`), copied.slice(0, 120));
  assert.ok(copied.includes(`\n# ${title}\n\n`) && copied.split("\n").length > 10, "title and text follow the properties");
  // Print: a page of its own that holds the article and nothing of the app, and cannot run anything.
  await more.click();
  await menuItem(page, "Print").click();
  const frame = page.locator("iframe[data-print]");
  await frame.waitFor({ state: "attached" });
  const sheet = await frame.getAttribute("srcdoc");
  assert.ok(sheet.includes(`<h1>${title}</h1>`) && sheet.includes("@page"));
  assert.doesNotMatch(sheet, /<script|class="app"|Mark all read|Feeds<\/|href="\/src/);
  assert.equal(await frame.getAttribute("sandbox"), "allow-same-origin allow-modals");
  // Save as PDF: the article is clipped first, then Clip to PDF takes over with its own questions and its warning for an encrypted vault.
  const clips = (await hub(page, "folders_tree")).clips;
  await more.click();
  await menuItem(page, "Save as PDF").click();
  await waitToast(page, "Saved a copy to");
  assert.equal((await hub(page, "folders_tree")).clips, clips + 1);
  const dialog = page.getByRole("dialog").last();
  await dialog.waitFor();
  assert.match(await dialog.innerText(), /PDF/);
  const allow = dialog.getByRole("button", { name: /Allow|Continue/ });
  if (await allow.count()) { await allow.first().click(); await page.waitForTimeout(600); }
  await page.locator(".pdf-warning").waitFor();
  assert.match(await page.locator(".pdf-warning").innerText(), /This PDF is unencrypted\. Save it outside the vault\./);
  // A second Save as PDF uses the clip that is there instead of making another.
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !document.querySelector("[role=dialog]"));
  await more.click();
  await menuItem(page, "Save as PDF").click();
  await page.getByRole("dialog").last().waitFor();
  assert.equal((await hub(page, "folders_tree")).clips, clips + 1);
});

run("grouping by feed and by date, sorting, and the scope menu", async (open) => {
  const page = await open("?open=articles&status=all");
  await rows(page, ".card").first().waitFor();
  const view = async (name) => { await page.locator(".feed-h .btn", { hasText: "View" }).click(); await menuItem(page, name).click(); await page.waitForTimeout(450); };
  await view("By feed");
  const heads = (await rows(page, ".gh").allInnerTexts()).map((text) => text.replace(/\s+/g, " "));
  assert.equal(heads[0], "F Field Notes 9");
  // Walk down the whole list: one block per feed, feed after feed, each with its number.
  const all = await page.evaluate(async () => {
    const list = document.querySelector(".fd [data-list]"), found = [];
    for (let i = 0; i < 200; i++) {
      for (const el of document.querySelectorAll(".fd .gh")) { const text = el.innerText.replace(/\s+/g, " "); if (!found.includes(text)) found.push(text); }
      if (document.querySelector(".fd .more.end") && list.scrollTop + list.clientHeight >= list.scrollHeight - 2) break;
      list.scrollTop += 500;
      // The list draws what is near after it has moved: give it two frames and a breath, also on a busy machine.
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(resolve, 120))));
    }
    return found;
  });
  assert.deepEqual(all, ["F Field Notes 9", "R Rust Weekly 9", "S Small Databases 9", "Q Quiet Interfaces 9", "م مدونة المدار 9", "S Sync Papers 9"]);
  await page.locator(".fd [data-list]").evaluate((el) => { el.scrollTop = 0; });
  await view("None");
  assert.equal(await rows(page, ".gh").count(), 0);
  const newest = await rows(page, ".card h3").first().innerText();
  await view("Oldest first");
  await page.waitForFunction((t) => document.querySelector(".fd .card h3").textContent !== t, newest);
  await view("Newest first");
  await page.waitForFunction((t) => document.querySelector(".fd .card h3").textContent === t, newest);
  await page.locator(".fd .scope").click();
  const menu = (await page.getByRole("menu").locator(".mi").allInnerTexts()).map((text) => text.replace(/\s+/g, " ").trim());
  assert.deepEqual(menu.slice(0, 3).map((text) => text.replace(/ \d+$/, "")), ["All articles", "Read later", "Starred"]);
  assert.ok(menu.some((text) => text.startsWith("Sync Papers (needs a fix)")));
  await menuItem(page, "Rust Weekly").click();
  await page.waitForFunction(() => document.querySelector(".fd .scope h1").textContent === "Rust Weekly");
  assert.equal(await seg(page), "Unread 3 Read 6 All 9");
  // A feed that needs a fix says so above its articles.
  await page.locator(".fd .scope").click();
  await menuItem(page, "Sync Papers").click();
  await page.locator(".fd .banner", { hasText: "The feed moved" }).waitFor();
  await page.locator(".fd .banner .btn", { hasText: "Show the fix" }).click();
  await page.locator(".fd-manage .feedrow-fix").waitFor();
});

run("the list loads more while scrolling without a jump, and the place is kept on return", async (open) => {
  const page = await open("?open=articles&status=all");
  await rows(page, ".card").first().waitFor();
  await clearFocus(page);
  await key(page, "1");
  await rows(page, ".rw").first().waitFor();
  const view = async (name) => { await page.locator(".feed-h .btn", { hasText: "View" }).click(); await menuItem(page, name).click(); await page.waitForTimeout(400); };
  await view("None");
  assert.equal(await rows(page, ".rw").count(), 30);
  assert.match(await page.locator(".fd .more").innerText(), /Showing 30 of 54 articles/);
  const scroller = page.locator(".fd [data-list]");
  await scroller.evaluate((el) => { el.scrollTop = el.scrollHeight; });
  await page.waitForFunction(() => document.querySelectorAll(".fd .rw").length === 54);
  const at = await page.evaluate(() => { const el = document.querySelector('.fd .rw[data-idx="28"]'); return { top: Math.round(el.getBoundingClientRect().top), scroll: document.querySelector(".fd [data-list]").scrollTop }; });
  assert.ok(at.scroll > 0, "the list did not go back to the top");
  await page.waitForTimeout(300);
  assert.equal(await page.evaluate(() => Math.round(document.querySelector('.fd .rw[data-idx="28"]').getBoundingClientRect().top)), at.top, "rows on screen did not move when more came");
  assert.match(await page.locator(".fd .more").innerText(), /End of the list. All 54 articles are shown/);
  // Go to another tab and come back: same rows, same place.
  await scroller.evaluate((el) => { el.scrollTop = 600; });
  await page.waitForTimeout(150);
  await page.getByRole("button", { name: "Manage feeds" }).click();
  await page.locator(".fd-manage").waitFor();
  await page.locator(".tab", { hasText: "All articles" }).click();
  await rows(page, ".rw").first().waitFor();
  assert.equal(await rows(page, ".rw").count(), 54);
  assert.equal(await scroller.evaluate((el) => el.scrollTop), 600);
  // "Back to top" appears far down and brings the keyboard along.
  await page.getByRole("button", { name: "Back to top" }).first().click();
  assert.equal(await scroller.evaluate((el) => el.scrollTop), 0);
});

run("the Feeds part of the sidebar: counts, open, rename with F2, move by menu with undo, only unread", async (open) => {
  const page = await open("?open=articles");
  const tree = page.getByRole("tree", { name: "Feeds by category" });
  await tree.getByText("Rust Weekly").waitFor();
  const text = (await page.locator("#left .side-body").innerText()).replace(/\s+/g, " ");
  assert.match(text, /All articles 18 Read later 2 Starred 3 Engineering 6 R Rust Weekly 3 S Small Databases 3 Design 6/);
  assert.match(text, /Sync Papers needs a fix 3/);
  await tree.getByText("Small Databases").click();
  await page.waitForFunction(() => document.querySelector(".fd .scope h1").textContent === "Small Databases");
  assert.equal(await tree.locator(".tr.sel").innerText().then((t) => t.replace(/\s+/g, " ").trim()), "S Small Databases 3");
  await page.keyboard.press("F2");
  await tree.locator("input.rename").fill("Tiny Databases");
  await page.keyboard.press("Enter");
  await tree.getByText("Tiny Databases").waitFor();
  await page.waitForFunction(() => document.querySelector(".fd .scope h1").textContent === "Tiny Databases");
  // Move to another category from the menu (the same as dragging it there), then undo.
  await tree.getByText("Tiny Databases").click({ button: "right" });
  await page.getByRole("menu").locator(".mi", { hasText: "Research" }).click();
  await waitToast(page, "Tiny Databases is now in Research.");
  assert.equal((await hub(page, "categories_list")).find((c) => c.name === "Research").feeds, 2);
  await page.locator(".toast", { hasText: "is now in Research" }).getByRole("button", { name: "Undo" }).click();
  await page.waitForFunction(async () => true);
  await page.waitForTimeout(300);
  assert.equal((await hub(page, "categories_list")).find((c) => c.name === "Research").feeds, 1);
  // Only feeds with unread articles.
  await hub(page, "articles_mark_all", { scope: { kind: "feed", id: (await hub(page, "feeds_list")).find((f) => f.title === "Rust Weekly").id } });
  await page.getByRole("button", { name: "Show only feeds with unread articles" }).click();
  await page.waitForFunction(() => !document.querySelector("#left .side-body").innerText.includes("Rust Weekly"));
  await page.getByRole("button", { name: "Show all feeds" }).click();
  await tree.getByText("Rust Weekly").waitFor();
  // A new category from the heading.
  await page.getByRole("button", { name: "New category" }).click();
  await page.getByRole("dialog").locator("input").fill("Weekend");
  await page.keyboard.press("Enter");
  await waitToast(page, "Added the category Weekend.");
  assert.ok((await hub(page, "categories_list")).some((c) => c.name === "Weekend"));
});

run("manage feeds: interval, suggest first, the fix for a moved feed, unfollow with undo", async (open) => {
  const page = await open("?open=manage");
  await page.locator(".fd-manage .tbl").waitFor();
  const row = (name) => page.locator(".fd-manage .tbl tr", { hasText: name }).first();
  assert.equal(await page.locator(".fd-manage .tbl tbody tr:not(.feedrow-fix)").count(), 6);
  await row("Rust Weekly").getByRole("button", { name: /Check every/ }).click();
  await menuItem(page, "1 day").click();
  await page.waitForFunction(() => [...document.querySelectorAll(".fd-manage .tbl tr")].find((tr) => tr.textContent.includes("Rust Weekly")).textContent.includes("1 day"));
  assert.equal((await hub(page, "feeds_list")).find((f) => f.title === "Rust Weekly").everyMinutes, 1440);
  await row("Rust Weekly").getByRole("switch").click();
  await page.waitForTimeout(250);
  assert.equal((await hub(page, "feeds_list")).find((f) => f.title === "Rust Weekly").suggestFirst, true);
  await row("Rust Weekly").getByRole("button", { name: /Category:/ }).click();
  await menuItem(page, "Research").click();
  await waitToast(page, "Rust Weekly is now in Research.");
  // The moved feed.
  const fix = page.locator(".fd-manage .feedrow-fix");
  assert.match(await fix.innerText(), /The feed moved[\s\S]*now publishes at[\s\S]*Your 9 articles and what you have read stay as they are/);
  await fix.getByRole("button", { name: "Use the new address" }).click();
  await waitToast(page, "Sync Papers now uses the new address.");
  await page.waitForFunction(() => !document.querySelector(".fd-manage .feedrow-fix"));
  assert.equal((await hub(page, "feeds_list")).find((f) => f.title === "Sync Papers").problem, null);
  // Unfollow asks first, then offers undo.
  await row("Quiet Interfaces").getByRole("button", { name: "More for Quiet Interfaces" }).click();
  await menuItem(page, "Unfollow").click();
  assert.match(await page.getByRole("dialog").innerText(), /Unfollow Quiet Interfaces\?[\s\S]*Clips you made from them stay/);
  await page.getByRole("dialog").getByRole("button", { name: "Unfollow" }).click();
  await waitToast(page, "Unfollowed");
  await page.waitForFunction(() => document.querySelectorAll(".fd-manage .tbl tbody tr:not(.feedrow-fix)").length === 5);
  await page.locator(".toast", { hasText: "Unfollowed" }).getByRole("button", { name: "Undo" }).click();
  await page.waitForFunction(() => document.querySelectorAll(".fd-manage .tbl tbody tr:not(.feedrow-fix)").length === 6);
  assert.equal((await hub(page, "feeds_list")).length, 6);
});

run("manage feeds: categories, and import and export as OPML", async (open) => {
  const page = await open("?open=manage");
  await page.locator(".fd-manage .tbl").waitFor();
  await page.getByRole("tab", { name: "Categories" }).click();
  const panel = page.locator(".fd-manage .panel");
  await panel.locator('input[aria-label="New category name"]').fill("Long reads");
  await page.keyboard.press("Enter");
  await waitToast(page, "Added the category");
  const name = panel.locator('input[aria-label="Name of the category Long reads"]');
  await name.fill("Weekend reads");
  await name.press("Enter");
  await page.waitForFunction(() => !!document.querySelector('input[aria-label="Name of the category Weekend reads"]'));
  assert.ok((await hub(page, "categories_list")).some((c) => c.name === "Weekend reads"));
  await panel.getByRole("button", { name: "Delete category Research" }).click();
  assert.match(await page.getByRole("dialog").innerText(), /Its feed moves to Engineering. No feed, article or clip is deleted/);
  await page.getByRole("dialog").getByRole("button", { name: "Delete category" }).click();
  await waitToast(page, "Deleted");
  assert.ok(!(await hub(page, "categories_list")).some((c) => c.name === "Research"));
  // Import: the app reads the file and asks before it follows anything.
  await page.getByRole("tab", { name: "Import and export" }).focus();
  await page.keyboard.press("Enter");
  await page.evaluate(() => window.__CF_MOCK__.pick({ file: "C:\\Users\\me\\Documents\\reading-list.opml" }));
  await page.getByRole("button", { name: "Choose a file" }).click();
  await page.locator(".mf-note").waitFor();
  assert.match((await page.locator(".mf-note").innerText()).replace(/\s+/g, " "), /reading-list\.opml 5 feeds found\. 3 are new: Paperweight, Sidelines, Tiny Tools\. 1 you already follow\. 1 cannot be followed/);
  assert.equal((await hub(page, "feeds_list")).length, 6, "nothing followed before the question is answered");
  await page.getByRole("button", { name: "Follow the 3 new feeds" }).click();
  await waitToast(page, "Following 3 new feeds from the file.");
  assert.equal((await hub(page, "feeds_list")).length, 9);
  await page.evaluate(() => window.__CF_MOCK__.pick({ file: "C:\\Users\\me\\Documents\\clipcatcher-feeds.opml" }));
  await page.getByRole("button", { name: "Export OPML" }).click();
  await waitToast(page, "That file is not encrypted.");
  assert.match(await toastText(page), /Saved 9 feeds to clipcatcher-feeds\.opml/);
  // Cancelling the file chooser changes nothing and says nothing.
  await page.evaluate(() => window.__CF_MOCK__.pick({ file: null }));
  const toasts = await page.locator(".toast").count();
  await page.getByRole("button", { name: "Choose a file" }).click();
  await page.waitForTimeout(300);
  assert.equal(await page.locator(".toast").count(), toasts);
});

run("follow a feed: find, choose, follow, undo; an address without a feed says so", async (open) => {
  const page = await open("?open=articles");
  await rows(page, ".card").first().waitFor();
  await page.getByRole("button", { name: "Follow a feed" }).first().click();
  const dialog = page.getByRole("dialog", { name: "Follow a feed" });
  assert.equal(await page.evaluate(() => document.activeElement.getAttribute("aria-label")), "Site or feed address");
  assert.ok(await dialog.getByRole("button", { name: "Follow", exact: true }).isDisabled());
  await page.keyboard.type("nofeed.example");
  await page.keyboard.press("Enter");
  await dialog.locator(".af-none").waitFor();
  assert.match(await dialog.locator(".af-none").innerText(), /No feed was found at that address/);
  await dialog.locator("input").first().fill("fieldnotes.example");
  await page.keyboard.press("Enter");
  await dialog.getByRole("radio").first().waitFor();
  assert.match(await dialog.getByRole("radio").first().innerText(), /You follow this already/);
  assert.equal(await dialog.getByRole("radio").nth(1).getAttribute("aria-checked"), "true", "the first feed not followed yet is chosen");
  await dialog.locator("#af-cat").selectOption({ label: "Design" });
  await dialog.locator("#af-every").selectOption({ label: "1 hour" });
  await dialog.getByRole("switch").click();
  await dialog.getByRole("button", { name: "Follow", exact: true }).click();
  await waitToast(page, "Following");
  await page.waitForFunction(() => /essays/.test(document.querySelector(".fd .scope h1").textContent));
  const feed = (await hub(page, "feeds_list")).find((f) => /essays/.test(f.title));
  assert.equal(feed.everyMinutes, 60); assert.equal(feed.suggestFirst, true);
  assert.equal((await hub(page, "categories_list")).find((c) => c.id === feed.categoryId).name, "Design");
  assert.equal(await rows(page, ".card").count(), 3, "its articles show, read or not");
  await page.locator(".toast", { hasText: "Following" }).getByRole("button", { name: "Undo" }).click();
  await waitToast(page, "Unfollowed again.");
  assert.equal((await hub(page, "feeds_list")).length, 6);
});

run("search: words, where to look, how it was read, more while scrolling, saved searches, opening a result", async (open) => {
  const page = await open("?open=search");
  const input = page.locator(".sr-page .search-top input");
  await input.waitFor();
  assert.match(await page.locator(".sr-page .empty-s").innerText(), /Type a word to search every article and every clip in the Personal vault/);
  await input.fill("file");
  await page.locator(".sr-page .res").first().waitFor();
  const count = await page.locator(".sr-page .res-count").innerText();
  assert.match(count, /^20 of \d+ results$/);
  const total = Number(count.match(/of (\d+)/)[1]);
  assert.ok(await page.locator(".sr-page .res mark").count() > 0, "matches are marked");
  assert.match(await page.locator(".sr-page .res-h").first().innerText(), /Clips in your vault\s*\d+/);
  // More load while scrolling; the place stays.
  const scroller = page.locator(".sr-page [data-list]");
  await scroller.evaluate((el) => { el.scrollTop = el.scrollHeight; });
  await page.waitForFunction(() => document.querySelectorAll(".sr-page .res").length >= 40);
  assert.ok(await scroller.evaluate((el) => el.scrollTop) > 500);
  // Only articles.
  await page.locator(".sr-page .seg button", { hasText: "Articles" }).click();
  await page.waitForFunction(() => document.querySelectorAll(".sr-page .res-h").length === 1 && /Articles from your feeds/.test(document.querySelector(".sr-page .res-h").textContent));
  await page.locator(".sr-page .seg button", { hasText: "Everything" }).click();
  // A chip adds a search word; the hub says how it read the search, and a word it ignored is marked.
  await page.locator(".sr-page .ops button.chip", { hasText: "is:unread" }).click();
  assert.deepEqual(await page.getByRole("menu").locator(".mi").allInnerTexts(), ["read", "unread", "own", "later", "starred"]);
  await menuItem(page, "unread").click();
  await page.waitForFunction(() => document.querySelector(".sr-page .search-top input").value === "file is:unread");
  await page.locator(".sr-page .ops.read").waitFor();
  assert.match(await page.locator(".sr-page .ops.read").innerText(), /is:unread/);
  await input.fill("file is:blue");
  await page.locator(".sr-page .ops.read .chip.warn").waitFor();
  assert.match(await page.locator(".sr-page .ops.read .chip.warn").innerText(), /is:blue\s*ignored/);
  await page.locator(".sr-page .ops.read .chip.warn").getByRole("button", { name: "Remove is:blue" }).click();
  await page.waitForFunction(() => document.querySelector(".sr-page .search-top input").value === "file");
  // A value menu for tags.
  await page.locator(".sr-page .ops button.chip", { hasText: "tag:" }).click();
  await page.getByRole("menu").locator(".mi").first().click();
  await page.waitForFunction(() => /^file tag:/.test(document.querySelector(".sr-page .search-top input").value));
  // Save it; it shows as a chip and brings the search back.
  await page.getByRole("button", { name: "Save search" }).click();
  await page.locator(".sr-page .ops.saved .chip").waitFor();
  const saved = await input.inputValue();
  await input.fill("nothing-like-this-zz");
  await page.locator(".sr-page .state h2", { hasText: "Nothing matches" }).waitFor();
  await page.locator(".sr-page .ops.saved .chip button").first().click();
  await page.waitForFunction((value) => document.querySelector(".sr-page .search-top input").value === value, saved);
  assert.deepEqual((await hub(page, "searches_list")).map((item) => [item.text, item.scope]), [[saved, "everything"]], "the search is kept in the vault");
  assert.equal(await page.evaluate(() => Object.keys(localStorage).filter((k) => /searches/.test(k)).length), 0, "nothing of it is written to the PC's plain storage");
  // Remove it from its chip, keep another from the button, and take that back with the same button.
  await page.locator(".sr-page .ops.saved .chip").getByRole("button", { name: /Remove the saved search/ }).click();
  await waitToast(page, "Removed the saved search.");
  assert.deepEqual(await hub(page, "searches_list"), []);
  await page.getByRole("button", { name: "Save search" }).click();
  await page.getByRole("button", { name: "Saved", exact: true }).waitFor();
  await page.getByRole("button", { name: "Saved", exact: true }).click();
  await page.getByRole("button", { name: "Save search" }).waitFor();
  assert.deepEqual(await hub(page, "searches_list"), []);
  await page.getByRole("button", { name: "Save search" }).click();
  await page.locator(".sr-page .ops.saved .chip").waitFor();
  // Keyboard: down from the field into the results, Enter opens the article in its own tab; the search stays as it was.
  await input.fill("borrow in:articles");
  await page.waitForFunction(() => document.querySelectorAll(".sr-page .res-h").length === 1 && /Articles from your feeds/.test(document.querySelector(".sr-page .res-h").textContent)
    && [...document.querySelectorAll(".sr-page .res h3")].every((el) => /borrow/i.test(el.textContent)));
  await input.press("ArrowDown");
  const title = await page.evaluate(() => document.activeElement.querySelector("h3").textContent);
  await page.keyboard.press("Enter");
  await page.locator(".fd-doc .reader h1").waitFor();
  assert.equal(await page.locator(".fd-doc .reader h1").innerText(), title);
  assert.equal(total > 20, true);
  await page.locator(".tab", { hasText: "Search" }).click();
  await page.locator(".sr-page .res").first().waitFor();
  assert.equal(await input.inputValue(), "borrow in:articles");
});

run("command palette and quick switcher: every command of the registry, plugin commands, Tab between the two", async (open) => {
  const page = await open("?open=articles");
  await rows(page, ".card").first().waitFor();
  await clearFocus(page);
  await page.keyboard.press("Control+p");
  const palette = page.getByRole("dialog", { name: "Command palette" });
  await palette.waitFor();
  const input = palette.getByRole("combobox");
  assert.equal(await input.getAttribute("aria-activedescendant"), "pal-0");
  const groups = await palette.locator(".pal-g").allInnerTexts();
  for (const group of ["Go to", "Feeds", "Window", "Tabs and panes"]) assert.ok(groups.includes(group), group);
  assert.ok(!groups.some((group) => group.endsWith(" plugin")), "a plugin command that needs a clip is not offered while no clip is in front");
  const names = await palette.locator(".pal-i .pn").allInnerTexts();
  const registered = await page.evaluate(async () => { const keys = await import("/src/shell/keys.ts"); return keys.listCommands().filter((c) => !c.hidden && c.when?.() !== false).map((c) => c.title); });
  assert.deepEqual([...names].sort(), [...registered].sort(), "the palette shows exactly the commands of the shell's registry");
  for (const name of ["Follow a feed", "Check feeds now", "Mark all articles as read", "Article layout: Magazine", "Import or export feeds as OPML", "Search everything", "New tab", "Switch between light and dark"]) assert.ok(names.includes(name), name);
  // Type, move, run.
  await page.keyboard.type("layout mag");
  assert.equal((await palette.locator('.pal-i[aria-selected="true"] .pn').innerText()).trim(), "Article layout: Magazine");
  await page.keyboard.press("Enter");
  await rows(page, ".mg").first().waitFor();
  assert.equal(await page.getByRole("dialog").count(), 0);
  // Ctrl+P again closes it; focus goes back to where it was.
  await rows(page, ".mg").first().focus();
  await page.keyboard.press("Control+p");
  await palette.waitFor();
  await page.keyboard.press("ArrowDown"); await page.keyboard.press("ArrowDown"); await page.keyboard.press("ArrowUp");
  assert.equal(await input.getAttribute("aria-activedescendant"), "pal-1");
  await page.keyboard.press("Control+p");
  await page.waitForFunction(() => !document.querySelector(".palette"));
  assert.equal(await page.evaluate(() => document.activeElement.dataset.idx), "0");
  // Nothing matches.
  await page.keyboard.press("Control+p");
  await page.keyboard.type("qqqzzz");
  assert.match(await palette.locator(".pal-none").innerText(), /Nothing matches/);
  // Tab goes to the quick switcher.
  await page.keyboard.press("Tab");
  const switcher = page.getByRole("dialog", { name: "Quick switcher" });
  await switcher.waitFor();
  await switcher.getByRole("combobox").fill("rust week");
  await switcher.locator(".pal-i", { hasText: "Rust Weekly" }).first().waitFor();
  assert.ok((await switcher.locator(".pal-g").allInnerTexts()).includes("Feeds"));
  await switcher.getByRole("combobox").fill("Rust Weekly");
  await page.waitForFunction(() => /Rust Weekly/.test(document.querySelector('.pal-i[aria-selected="true"]')?.textContent ?? ""));
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => document.querySelector(".fd .scope h1")?.textContent === "Rust Weekly");
  // Ctrl+O opens it directly; an article opens in its own tab; Escape closes.
  await clearFocus(page);
  await page.keyboard.press("Control+o");
  await switcher.waitFor();
  await switcher.getByRole("combobox").fill("borrow");
  await switcher.locator(".pal-i", { hasText: /borrow/i }).first().waitFor();
  assert.ok((await switcher.locator(".pal-g").allInnerTexts()).includes("Articles"));
  await switcher.locator(".pal-i", { hasText: /borrow/i }).last().click();
  await page.locator(".fd-doc .reader h1").waitFor();
  await page.keyboard.press("Control+o");
  await switcher.waitFor();
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !document.querySelector(".palette"));
  // With a clip in front, the plugin commands for a clip are in the palette, under the plugin's name, and run through the hub.
  const clipId = (await hub(page, "clips_page", { query: {}, limit: 1 })).items[0].id;
  await page.evaluate(async (id) => { const m = await import("/src/shell/index.ts"); m.shell.open("clips.clip", { id });
    const real = window.__TAURI_INTERNALS__.invoke; window.__calls = []; window.__TAURI_INTERNALS__.invoke = (cmd, ...rest) => { window.__calls.push(cmd); return real(cmd, ...rest); }; }, clipId);
  await page.locator("[data-clip-id]").waitFor();
  await page.keyboard.press("Control+p");
  await palette.locator(".pal-g", { hasText: "Related clips plugin" }).waitFor();
  await page.keyboard.type("related clips");
  assert.equal((await palette.locator('.pal-i[aria-selected="true"] .pn').innerText()).trim(), "Related clips: find");
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => window.__calls.includes("plugin_run") || window.__calls.includes("plugin_get") || document.querySelector("[role=dialog]"));
  await page.waitForTimeout(400);
  await page.keyboard.press("Escape");
  assert.equal(await page.evaluate(async () => (await import("/src/shell/keys.ts")).conflicts().length), 0, "no two commands share a shortcut");
});

run("the sidebar's Search and Read later panels", async (open) => {
  const page = await open("?open=articles");
  await rows(page, ".card").first().waitFor();
  await page.getByRole("toolbar", { name: "Sidebar panels" }).getByRole("button", { name: "Read later and starred" }).click();
  await page.getByRole("tree", { name: "Read later" }).locator(".tr").first().waitFor();
  assert.equal(await page.getByRole("tree", { name: "Read later" }).locator(".tr").count(), 2);
  assert.equal(await page.getByRole("tree", { name: "Starred" }).locator(".tr").count(), 3);
  const title = await page.getByRole("tree", { name: "Starred" }).locator(".tr .lbl").first().innerText();
  await page.getByRole("tree", { name: "Starred" }).locator(".tr").first().click();
  await page.locator(".fd-doc .reader h1").waitFor();
  assert.equal(await page.locator(".fd-doc .reader h1").innerText(), title);
  await page.getByRole("toolbar", { name: "Sidebar panels" }).getByRole("button", { name: "Search" }).click();
  await page.locator("#left .sp-find input").fill("borrow");
  await page.getByRole("tree", { name: "Results" }).locator(".tr").first().waitFor();
  await page.locator("#left .sp-find input").press("Enter");
  await page.locator(".sr-page .res").first().waitFor();
  assert.equal(await page.locator(".sr-page .search-top input").inputValue(), "borrow");
});

run("a locked vault shows nothing of its content; unlocking brings it back; locking takes it away again", async (open) => {
  const page = await open("?open=articles&mock=locked");
  await page.locator(".fd .state h2", { hasText: "This vault is locked" }).waitFor();
  const all = await page.evaluate(() => document.body.innerText);
  assert.doesNotMatch(all, /Rust Weekly|Field Notes|borrow checking|unread, checked/);
  assert.match(await page.locator("#left .side-body").innerText(), /Locked\. Feeds show when the vault is unlocked/);
  assert.equal(await page.locator("#ribbon .ib .badge").count(), 0, "no number of unread articles");
  await page.keyboard.press("Control+p");
  const names = await page.locator(".palette .pal-i .pn").allInnerTexts();
  assert.ok(!names.includes("Follow a feed") && !names.includes("Check feeds now"), "feed commands are not offered while locked");
  assert.ok(names.includes("Search everything") && names.includes("New tab"));
  await page.keyboard.press("Escape");
  await page.keyboard.press("Control+o");
  await waitToast(page, "Open a vault first.");
  await hub(page, "vault_unlock", { with: { kind: "passphrase", passphrase: "correct horse battery staple notes" } });
  await rows(page, ".card").first().waitFor();
  await page.getByRole("tree", { name: "Feeds by category" }).getByText("Rust Weekly").waitFor();
  await rows(page, ".card").first().click();
  await page.locator(".peek .reader h1").waitFor();
  await hub(page, "vault_lock", {});
  await page.locator(".fd .state h2", { hasText: "This vault is locked" }).first().waitFor();
  await page.waitForFunction(() => !/Rust Weekly|Field Notes|borrow checking/.test(document.body.innerText));
  assert.equal(await page.locator(".peek .reader").count(), 0, "the open article is gone too");
});

run("offline, failing writes, a slow hub and an article that is gone each have their own plain state", async (open) => {
  let page = await open("?open=articles&mock=offline");
  await rows(page, ".card").first().waitFor();
  await page.getByRole("button", { name: "Check feeds now" }).click();
  await page.locator(".toast.bad").waitFor();
  assert.equal(await rows(page, ".card").count(), 18, "reading still works offline");
  await page.getByRole("button", { name: "Follow a feed" }).first().click();
  await page.keyboard.type("fieldnotes.example");
  await page.keyboard.press("Enter");
  await page.locator(".dialog .af-none").waitFor();
  assert.match(await page.locator(".dialog .af-none").innerText(), /offline/);
  await page.context().close();

  page = await open("?open=articles&mock=errors");
  await rows(page, ".card").first().waitFor();
  const card = rows(page, ".card").first();
  await card.getByRole("button", { name: "Mark as read" }).click();
  await page.locator(".toast.bad").waitFor();
  await card.getByRole("button", { name: "Mark as read" }).waitFor();
  assert.doesNotMatch(await card.getAttribute("class"), /\bread\b/, "the card is unread again after the hub refused");
  assert.equal(await seg(page), "Unread 18 Read 36 All 54");
  await page.context().close();

  page = await open("?open=articles&mock=slow:700");
  assert.equal(await page.locator('.fd [aria-busy="true"]').count() > 0, true, "grey shapes while the first page loads");
  await rows(page, ".card").first().waitFor({ timeout: 15_000 });
  await page.context().close();

  page = await open("?open=articles");
  await rows(page, ".card").first().waitFor();
  await page.evaluate(async () => { const m = await import("/src/shell/index.ts"); m.shell.open("feeds.article", { id: "no-such-article" }); });
  await page.locator(".fd-doc .state h2", { hasText: "This article is gone" }).waitFor();
  await page.locator(".fd-doc .state .btn", { hasText: "All articles" }).click();
  await rows(page, ".card").first().waitFor();
});

run("article text from a feed cannot run anything, load from the network or leave the page on its own", async (open) => {
  const page = await open("?open=articles");
  await rows(page, ".card").first().waitFor();
  const out = await page.evaluate(async () => {
    const { cleanArticle } = await import("/src/views/feeds/clean.ts");
    const dirty = `<h1>The title</h1><p onclick="alert(1)" style="position:fixed">Hello <b>there</b><script>window.__hit = 1</script></p><img src="https://tracker.example/p.png" onerror="window.__hit = 2">
      <img src="data:image/png;base64,AAAA" alt="ok"><a href="javascript:alert(1)">bad</a><a href="https://ok.example/x" target="_top">good</a><iframe src="https://evil.example"></iframe>
      <svg><script>window.__hit = 3</script></svg><form action="/x"><input name="a"><button>Send</button></form><h2>Part one</h2><style>body{display:none}</style><object data="x"></object><h3>Deeper</h3>`;
    const cleaned = cleanArticle(dirty, "The title", document, location.origin);
    const host = document.createElement("div");
    host.innerHTML = cleaned.html;
    document.body.appendChild(host);
    await new Promise((resolve) => setTimeout(resolve, 200));
    return { html: cleaned.html, headings: cleaned.headings, hit: window.__hit ?? null, imgs: [...host.querySelectorAll("img")].map((img) => img.getAttribute("src")) };
  });
  assert.equal(out.hit, null, "nothing ran");
  assert.doesNotMatch(out.html, /script|onclick|onerror|style=|javascript:|iframe|<form|<input|<button|<svg|<object|tracker\.example|target=/i);
  assert.deepEqual(out.imgs, ["data:image/png;base64,AAAA"]);
  assert.match(out.html, /<a href="https:\/\/ok\.example\/x" rel="noopener noreferrer">good<\/a>/);
  assert.deepEqual(out.headings.map((h) => [h.level, h.text]), [[2, "Part one"], [3, "Deeper"]], "the repeated title is dropped; the rest makes the outline");
  // Pictures of an article come through the hub's guarded picture address, and only through exactly that.
  const pictures = await page.evaluate(async () => {
    const { cleanArticle } = await import("/src/views/feeds/clean.ts");
    const guarded = "http://picture.localhost/https%3A%2F%2Fexample.org%2Fp.png";
    const html = `<p>x</p><img src="${guarded}"><img src="http://picture.localhost.example/https%3A%2F%2Fexample.org%2Fp.png"><img src="http://evil.example/picture.localhost/p.png"><img src="https://example.org/raw.png"><img src="//example.org/raw2.png">`;
    const srcs = (origin) => { const host = document.createElement("div"); host.innerHTML = cleanArticle(html, "", document, origin).html; return [...host.querySelectorAll("img")].map((img) => img.getAttribute("src")); };
    return { browser: srcs("http://localhost:1"), app: srcs("http://tauri.localhost") };
  });
  assert.deepEqual(pictures.browser, ["http://picture.localhost/https%3A%2F%2Fexample.org%2Fp.png"], "the guarded address stays; lookalikes and raw web pictures go");
  assert.ok(pictures.app.every((src) => src.startsWith("http://picture.localhost/")), "in the app a web picture is asked of the guarded service, never of the site: " + pictures.app.join(", "));
  assert.equal(pictures.app[0], "http://picture.localhost/https%3A%2F%2Fexample.org%2Fp.png");
  // A link in an article goes to the browser through the hub, never inside the window.
  const before = page.url();
  await rows(page, ".card").first().click();
  await page.locator(".peek .prose").waitFor();
  await page.evaluate(() => { const a = document.createElement("a"); a.href = "https://ok.example/x"; a.textContent = "link"; a.id = "t-link"; document.querySelector(".peek .prose").appendChild(a); });
  await page.locator("#t-link").click();
  await page.waitForTimeout(200);
  assert.equal(page.url(), before);
});

run("long Arabic and mixed titles fit every layout, the article page and search, at a narrow width too", async (open) => {
  for (const size of [{ width: 1280, height: 800 }, { width: 760, height: 640 }]) {
    const page = await open("?open=articles&big=300&status=all", size);
    await rows(page, ".card").first().waitFor();
    for (const [k, selector] of [["4", ".card"], ["1", ".rw"], ["2", ".ex"], ["5", ".mg"]]) {
      await clearFocus(page);
      await key(page, k);
      await rows(page, selector).first().waitFor();
      const bad = await page.evaluate((sel) => {
        const list = document.querySelector(".fd [data-list]"), out = [];
        if (list.scrollWidth > list.clientWidth + 1) out.push("the list scrolls sideways: " + list.scrollWidth + " > " + list.clientWidth);
        for (const el of document.querySelectorAll(".fd " + sel)) { const r = el.getBoundingClientRect(), l = list.getBoundingClientRect(); if (r.right > l.right + 1 || r.left < l.left - 1) out.push("an item sticks out: " + el.textContent.slice(0, 30)); }
        return out.slice(0, 3);
      }, selector);
      assert.deepEqual(bad, [], `${selector} at ${size.width}`);
      assert.ok(await rows(page, `${selector}[dir="rtl"], ${selector} [dir="rtl"]`).count() > 0, "Arabic items are right to left");
    }
    // The Arabic article: reading column right to left, the line of dates left to right, nothing wider than the page.
    await clearFocus(page);
    await key(page, "1");
    await page.locator('.fd .rw:has([dir="rtl"])').first().click({ position: { x: 14, y: 12 } });
    await page.locator(".peek .reader h1").waitFor();
    assert.equal(await page.locator(".peek .reader").getAttribute("dir"), "rtl");
    assert.equal(await page.locator(".peek .reader .kicker").getAttribute("dir"), "ltr");
    assert.ok(await page.locator(".peek .doc").evaluate((el) => el.scrollWidth <= el.clientWidth + 1), "the article does not scroll sideways");
    assert.ok(await page.locator(".peek-h").evaluate((el) => el.scrollWidth <= el.clientWidth + 1), "the tools of the side page fit");
    await page.context().close();
  }
  const page = await open("?open=search&big=300&q=ملف", { width: 760, height: 640 });
  await page.locator(".sr-page .res").first().waitFor();
  assert.ok(await page.locator('.sr-page .res[dir="rtl"]').count() > 0);
  assert.ok(await page.locator(".sr-page [data-list]").evaluate((el) => el.scrollWidth <= el.clientWidth + 1));
});

run("5,000 articles and 5,000 search results: loading all of them, moving and typing stay quick", async (open) => {
  const page = await open("?open=articles&big=5000&status=all");
  await rows(page, ".card").first().waitFor();
  await clearFocus(page);
  await key(page, "1");
  await rows(page, ".rw").first().waitFor();
  // Load everything by scrolling to the end again and again, as a reader would.
  const started = Date.now();
  await page.evaluate(async () => {
    const list = document.querySelector(".fd [data-list]");
    for (let i = 0; i < 600 && !document.querySelector(".fd .more.end"); i++) { list.scrollTop = list.scrollHeight; await new Promise((resolve) => setTimeout(resolve, 25)); }
  });
  const loadMs = Date.now() - started;
  assert.match(await page.locator(".fd .more").innerText(), /All 5,000 articles are shown/);
  assert.match(await page.locator("#status").innerText(), /5,000 articles/);
  const drawn = await rows(page, ".rw").count();
  assert.ok(drawn > 0 && drawn <= 600, `only the rows near the screen are in the page (${drawn})`);
  assert.equal(await page.locator(".fd .win-piece").count(), 84, "5,000 rows in blocks of sixty");
  // Frames while scrolling: as a wheel does (a few rows per frame), and in great leaps across the whole list (a dragged scroll bar).
  const frames = await page.evaluate(async () => {
    const list = document.querySelector(".fd [data-list]");
    const walk = async (count, place) => { const gaps = []; let last = performance.now();
      for (let i = 0; i < count; i++) { list.scrollTop = place(i); await new Promise((resolve) => requestAnimationFrame(resolve)); const now = performance.now(); gaps.push(now - last); last = now; }
      gaps.sort((a, b) => a - b); return gaps; };
    const from = list.scrollHeight / 3, wheel = await walk(150, (i) => from + i * 110), leaps = await walk(60, (i) => (list.scrollHeight / 60) * i);
    return { median: wheel[75], worst: wheel[wheel.length - 1], leapMedian: leaps[30], leapWorst: leaps[leaps.length - 1] };
  });
  // A key press: from the key to the next painted frame.
  // The scroll bar is true to the whole list: the middle of it is row 2,500, give or take what was never measured.
  await page.locator(".fd [data-list]").evaluate((el) => { el.scrollTop = el.scrollHeight / 2; });
  await page.waitForFunction(() => { const list = document.querySelector(".fd [data-list]").getBoundingClientRect(); return [...document.querySelectorAll(".fd .rw")].some((el) => { const { top } = el.getBoundingClientRect(); return top >= list.top && top < list.bottom; }); });
  const middle = await page.evaluate(() => { const list = document.querySelector(".fd [data-list]").getBoundingClientRect(); return Number([...document.querySelectorAll(".fd .rw")].find((el) => el.getBoundingClientRect().top >= list.top).dataset.idx); });
  assert.ok(Math.abs(middle - 2500) < 60, `the middle of the scroll bar is the middle of the list (row ${middle})`);
  await page.locator(".fd [data-list]").evaluate((el) => { el.scrollTop = 2500 * 34; });
  await page.locator('.fd .rw[data-idx="2500"]').waitFor();
  await page.locator('.fd .rw[data-idx="2500"]').focus();
  const keyMs = await page.evaluate(async () => {
    const times = [];
    for (let i = 0; i < 12; i++) {
      const from = performance.now();
      document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: "j", bubbles: true }));
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      times.push(performance.now() - from);
    }
    times.sort((a, b) => a - b);
    return { median: times[6], worst: times[11], at: document.activeElement.dataset.idx };
  });
  assert.equal(keyMs.at, "2512", "J moved twelve rows");
  // Opening an article from the middle of the list, and typing in the list's search.
  const openFrom = Date.now();
  await page.keyboard.press("Enter");
  await page.locator(".peek .reader h1").waitFor();
  const openMs = Date.now() - openFrom;
  await page.keyboard.press("Escape");
  console.log(`      5,000 articles: all loaded in ${loadMs} ms; scrolling frame median ${frames.median.toFixed(1)} ms, worst ${frames.worst.toFixed(1)} ms (leaps across the list: median ${frames.leapMedian.toFixed(1)} ms, worst ${frames.leapWorst.toFixed(1)} ms); J key median ${keyMs.median.toFixed(1)} ms, worst ${keyMs.worst.toFixed(1)} ms; article opened in ${openMs} ms`);
  assert.ok(frames.median < 34, `scrolling stays smooth (median frame ${frames.median.toFixed(1)} ms)`);
  assert.ok(frames.worst < 250 && frames.leapWorst < 400, `no long stall while scrolling (worst ${frames.worst.toFixed(1)} ms, in leaps ${frames.leapWorst.toFixed(1)} ms)`);
  assert.ok(keyMs.median < 100, `a key is answered at once (median ${keyMs.median.toFixed(1)} ms)`);
  assert.ok(openMs < 1500, `an article opens quickly (${openMs} ms)`);
  await page.context().close();

  const search = await open("?open=search&big=5000&q=article");
  await search.locator(".sr-page .res").first().waitFor();
  assert.match(await search.locator(".sr-page .res-count").innerText(), /20 of [\d,]+ results/);
  await search.evaluate(async () => {
    const list = document.querySelector(".sr-page [data-list]");
    for (let i = 0; i < 400 && !/^2,0\d\d of/.test(document.querySelector(".sr-page .res-count").textContent); i++) { list.scrollTop = list.scrollHeight; await new Promise((resolve) => setTimeout(resolve, 25)); }
  });
  assert.match(await search.locator(".sr-page .res-count").innerText(), /^2,0\d\d of [\d,]+ results$/);
  assert.ok(await search.locator(".sr-page .res").count() <= 400, "only the results near the screen are in the page");
  const typing = await search.evaluate(async () => {
    const input = document.querySelector(".sr-page .search-top input"), times = [];
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
    for (const ch of "s 12") {
      const from = performance.now();
      set.call(input, input.value + ch);
      input.dispatchEvent(new Event("input", { bubbles: true }));
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      times.push(performance.now() - from);
    }
    return Math.max(...times);
  });
  console.log(`      2,000 of 5,000 results loaded: a typed letter shows within ${typing.toFixed(1)} ms`);
  assert.ok(typing < 150, `typing stays quick with 2,000 results loaded (${typing.toFixed(1)} ms)`);
  await search.keyboard.press("Control+o");
  await search.getByRole("dialog", { name: "Quick switcher" }).getByRole("combobox").fill("article number 49");
  await search.locator(".pal-i").first().waitFor();
  assert.ok(await search.locator(".pal-i").count() <= 40, "the switcher shows a screenful, not thousands");
  await search.context().close();
}, 300_000, true);

run("text of the reader's screens meets WCAG AA contrast in both themes", async (open) => {
  const check = async (page, selectors) => page.evaluate((list) => {
    const parse = (text) => { const m = text.match(/rgba?\(([^)]+)\)/); if (!m) return null; const p = m[1].split(/[ ,/]+/).map(Number); return { r: p[0], g: p[1], b: p[2], a: p[3] ?? 1 }; };
    const lum = (c) => { const f = (v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; }; return 0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b); };
    const over = (top, under) => ({ r: top.r * top.a + under.r * (1 - top.a), g: top.g * top.a + under.g * (1 - top.a), b: top.b * top.a + under.b * (1 - top.a), a: 1 });
    const backOf = (el) => { const layers = []; for (let at = el; at; at = at.parentElement) { const c = parse(getComputedStyle(at).backgroundColor); if (c && c.a > 0) { layers.push(c); if (c.a === 1) break; } }
      let color = { r: 255, g: 255, b: 255, a: 1 }; for (const layer of layers.reverse()) color = over(layer, color); return color; };
    const out = [];
    for (const selector of list) for (const el of [...document.querySelectorAll(selector)].slice(0, 6)) {
      if (!el.textContent.trim() || !el.getClientRects().length) continue;
      const style = getComputedStyle(el), back = backOf(el), fore = over(parse(style.color), back);
      const a = lum(fore), b = lum(back), ratio = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
      const large = parseFloat(style.fontSize) >= 24 || (parseFloat(style.fontSize) >= 18.66 && Number(style.fontWeight) >= 700);
      if (ratio < (large ? 3 : 4.5)) out.push(`${selector}: ${ratio.toFixed(2)} "${el.textContent.trim().slice(0, 24)}"`);
    }
    return [...new Set(out)];
  }, selectors);
  for (const theme of ["light", "dark"]) {
    let page = await open(`?open=articles&status=all&theme=${theme}`);
    await rows(page, ".card").first().waitFor();
    const list = [".fd .scope h1", ".fd .seg button", ".fd .seg .muted", ".fd .gh", ".fd .gh small", ".fd .card h3", ".fd .card p", ".fd .card.read h3", ".fd .card.read p", ".fd .src", ".fd .cf .age", ".fd .fa", ".fd .fa.done",
      ".fd .more", "#left .tr .lbl", "#left .tr .n", "#left .tr .chip.warn", "#status .si", "#status .si.warn", ".fd .fsearch input"];
    assert.deepEqual(await check(page, list), [], `cards, ${theme}`);
    await clearFocus(page);
    for (const [k, more] of [["1", [".fd .rw .rs", ".fd .rw .rt b", ".fd .rw .rd", ".fd .rw.read .rt b", ".fd .rw .rg"]], ["2", [".fd .ex h2", ".fd .ex.read h2", ".fd .ex .prose", ".fd .ex .src"]], ["5", [".fd .mg h3", ".fd .mg.read h3", ".fd .mg p"]]]) {
      await clearFocus(page); await key(page, k); await page.waitForTimeout(250);
      assert.deepEqual(await check(page, more), [], `layout ${k}, ${theme}`);
    }
    await key(page, "3");
    await page.locator(".peek .reader h1").waitFor();
    await page.locator(".peek .props-h").click();
    assert.deepEqual(await check(page, [".fd .crow h3", ".fd .crow.read h3", ".fd .crow.open h3", ".fd .crow .src", ".peek .reader .title", ".peek .kicker", ".peek .props-h", ".peek .prop .k", ".peek .prop .v", ".peek .suggest", ".peek .suggest .why",
      ".peek .prose p", ".peek .endbar .nx small", ".peek .endbar .nx b", ".peek-h .pos", ".peek-h .btn.pri", ".peek .chip"]), [], `article, ${theme}`);
    await page.context().close();
    page = await open(`?open=manage&theme=${theme}`);
    await page.locator(".fd-manage .tbl").waitFor();
    assert.deepEqual(await check(page, [".fd .base-h h1", ".fd .vtab", ".fd .tbl th", ".fd .tbl td", ".fd .tbl td .mono", ".fd .tbl .chip", ".fd .tbl .tool", ".fd .fix .ft", ".fd .fix .ft b", ".fd .fix .addr", ".fd .more", ".fd .mf-add .btn"]), [], `manage, ${theme}`);
    await page.getByRole("button", { name: "Follow a feed" }).first().click();
    await page.keyboard.type("paperweight.example"); await page.keyboard.press("Enter");
    await page.locator(".dialog .found").first().waitFor();
    assert.deepEqual(await check(page, [".dialog h2", ".dialog .db p", ".dialog .af-lab", ".dialog .found b", ".dialog .found .muted", ".dialog .af-form label", ".dialog .df .muted", ".dialog .df .btn"]), [], `follow a feed, ${theme}`);
    await page.context().close();
    page = await open(`?open=search&q=file&theme=${theme}`);
    await page.locator(".sr-page .res").first().waitFor();
    await page.getByRole("button", { name: "Save search" }).click();
    assert.deepEqual(await check(page, [".sr-page .ops .chip", ".sr-page .ops .muted", ".sr-page .res-count", ".sr-page .res-h", ".sr-page .res h3", ".sr-page .res p", ".sr-page .res mark", ".sr-page .res .meta", ".sr-page .res .tag", ".sr-page .seg button"]), [], `search, ${theme}`);
    await page.keyboard.press("Control+p");
    await page.locator(".palette .pal-i").first().waitFor();
    assert.deepEqual(await check(page, [".palette .pal-g", ".palette .pal-i .pn", ".palette .pal-i .ph", ".palette .pal-i kbd", ".palette .pal-f", ".palette .pal-in .seg button"]), [], `palette, ${theme}`);
    await page.keyboard.type("che");
    assert.deepEqual(await check(page, [".palette .pal-i .pn b", '.palette .pal-i[aria-selected="true"] .pn']), [], `palette match, ${theme}`);
  }
});

describe("the reader in the browser", { concurrency: 4 }, () => { together.forEach(register); });
describe("the reader with thousands of items", () => { alone.forEach(register); });
