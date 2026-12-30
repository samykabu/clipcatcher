// The clip page in a real browser: reading, properties, links, pictures, and editing with the note
// editor (save, conflict, kept draft). Headless Edge through playwright-core on the browser mock.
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
  server = await createServer({ root: resolve(here, ".."), cacheDir: "node_modules/.vite-clip-ui-test", mode: "mock", logLevel: "silent", server: { port: 1482, strictPort: false, hmr: false } });
  await server.listen();
  base = `http://localhost:${server.config.server.port}`;
  browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
}, { timeout: 120_000 });
after(async () => { await browser?.close(); await server?.close(); });

async function open(query = "?open=clips", size = { width: 1440, height: 900 }) {
  const context = await browser.newContext({ viewport: size, permissions: ["clipboard-read", "clipboard-write"] });
  const page = await context.newPage();
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => { if (message.type() === "error" && !/Failed to load resource/.test(message.text())) errors.push(message.text()); });
  // These scenarios exercise the whole library, including previously read clips.
  await page.goto(`${base}/test-pages/library.html${query}&allClips`);
  await page.waitForSelector("#app .tab");
  return page;
}
const invoke = (page, name, request = {}) => page.evaluate(async ([n, r]) => {
  const i = window.__TAURI_INTERNALS__, s = await i.invoke("session_get", { request: {} });
  return i.invoke(n, { request: { vaultId: s.vault.id, ...r } });
}, [name, request]);
const idOf = async (page, title) => (await invoke(page, "clip_by_title", { title })).id;
/** Opens a clip as a full tab through the frame, as a click on a link would. */
async function openClip(page, id, edit = false) {
  await page.waitForSelector(".content");
  await page.evaluate(async ([clipId, e]) => { const { shell } = await import("/src/shell/index.ts"); shell.open("clips.clip", e ? { id: clipId, edit: true } : { id: clipId }); }, [id, edit]);
  await page.waitForSelector(edit ? ".lib.editing .cm-content" : ".lib .reader .title");
}
const toast = (page) => page.locator(".toast").last();
const toasted = (page, pattern) => page.waitForFunction((source) => [...document.querySelectorAll(".toast")].some((el) => new RegExp(source).test(el.textContent)), pattern.source);
const menu = (page, name) => page.getByRole("menuitem", { name }).or(page.getByRole("menuitemcheckbox", { name })).or(page.getByRole("menuitemradio", { name })).first();
const settle = (page, ms = 250) => page.waitForTimeout(ms);
const run = (name, fn) => test(name, { timeout: 240000 }, () => twice(async () => { let page; const give = async (...args) => (page = await open(...args)); try { await fn(give); } finally { await page?.context().close(); } }, name));
const MAIN = "Your files should outlive the app";

run("a clip opens beside the list with its title, source line, properties and text; it becomes a full tab", async (open) => {
  const page = await open();
  await page.waitForSelector(".lib .cards .card");
  await page.locator(".lib .cards .card", { hasText: MAIN }).first().click();
  await page.waitForSelector(".peek .reader .title");
  assert.equal(await page.locator(".peek .reader .title").textContent(), MAIN);
  assert.match(await page.locator(".peek .kicker").textContent(), /Field Notes·Ines Calder·saved .+·3 min read/);
  const props = page.locator(".peek .props");
  assert.equal(await props.locator(".props-h").getAttribute("aria-expanded"), "true");
  assert.deepEqual(await props.locator(".prop .k").allTextContents(), ["Folder", "Source", "Author", "Published", "Saved", "Category", "Tags", "File"]);
  assert.equal(await props.locator(".prop", { hasText: "Folder" }).locator(".pv").textContent(), "Engineering / Local-first");
  assert.equal(await props.locator(".prop", { hasText: "Source" }).locator(".pv").textContent(), "fieldnotes.example");
  assert.equal(await props.locator(".prop", { hasText: "Category" }).locator(".chip").textContent(), "Engineering");
  assert.ok(await page.locator(".peek .prose p").count() >= 3);
  assert.ok(await page.locator(".peek .prose h2, .peek .prose h3").count() >= 1, "headings of the page are headings here");
  assert.match(await page.locator(".status").textContent(), /3 min read, 660 words/);
  // closed: one line that says the most
  await props.locator(".props-h").click();
  assert.equal(await props.locator(".props-h").getAttribute("aria-expanded"), "false");
  assert.match(await props.locator(".sum").textContent(), /Engineering \/ Local-first.*#local-first/);
  await props.locator(".props-h").click();
  // as a full tab
  await page.locator(".peek").getByRole("button", { name: "Open as a full tab" }).click();
  await page.waitForFunction((t) => document.querySelector(".tab.active .t")?.textContent === t && !document.querySelector(".peek"), MAIN);
  assert.equal(await page.locator(".vh .crumb").first().textContent(), "ClipsEngineering / Local-first" + MAIN);
});

run("the setting decides whether properties start open or closed", async (open) => {
  const page = await open();
  const id = await idOf(page, MAIN);
  await page.evaluate(() => window.__TAURI_INTERNALS__.invoke("app_settings_set", { request: { change: { propertiesDefault: "closed" } } }));
  await openClip(page, id);
  await page.waitForFunction(() => document.querySelector(".lib .props-h")?.getAttribute("aria-expanded") === "false");
  await page.evaluate(() => window.__TAURI_INTERNALS__.invoke("app_settings_set", { request: { change: { propertiesDefault: "open" } } }));
  await page.waitForFunction(() => document.querySelector(".lib .props-h")?.getAttribute("aria-expanded") === "true");
});

run("category, tags and folder can be changed from the properties, with Undo", async (open) => {
  const page = await open();
  const id = await idOf(page, MAIN);
  await openClip(page, id);
  const props = page.locator(".lib .props");
  const get = () => invoke(page, "clip_get", { id });
  // category
  await props.locator(".prop", { hasText: "Category" }).locator("button").click();
  await menu(page, "Research").click();
  await toasted(page, /Category set to Research/);
  const cats = await invoke(page, "categories_list");
  assert.equal((await get()).properties.categoryId, cats.find((c) => c.name === "Research").id);
  await toast(page).getByRole("button", { name: "Undo" }).click();
  await page.waitForFunction(() => document.querySelector(".lib .props .chip.cat")?.textContent === "Engineering");
  // tags: add by typing, remove from the tag's menu
  await props.getByRole("button", { name: "Add a tag" }).click();
  await page.keyboard.type("Deep Work");
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => [...document.querySelectorAll(".lib .props .tag")].some((el) => el.textContent === "#deep-work"));
  assert.ok((await get()).properties.tags.includes("deep-work"));
  await props.locator("button.tag", { hasText: "#deep-work" }).click();
  await menu(page, "Remove tag").click();
  await page.waitForFunction(() => ![...document.querySelectorAll(".lib .props .tag")].some((el) => el.textContent === "#deep-work"));
  assert.ok(!(await get()).properties.tags.includes("deep-work"));
  // a tag leads to every clip that has it
  await props.locator("button.tag", { hasText: "#local-first" }).click();
  await menu(page, "Show all clips tagged #local-first").click();
  await page.waitForSelector(".lib .base-f .chip.on");
  assert.equal(await page.locator(".lib .base-f .chip.on").textContent(), "#local-first");
  // folder: the move menu, and back
  await openClip(page, id);
  await page.locator(".lib .props .prop", { hasText: "Folder" }).locator("button").click();
  await menu(page, "Inbox").click();
  await toasted(page, /Moved 1 clip to Inbox/);
  assert.equal((await get()).folder, "Inbox");
  await toast(page).getByRole("button", { name: "Undo" }).click();
  await page.waitForFunction(() => /Local-first/.test(document.querySelector(".lib .props .prop .pv")?.textContent ?? ""));
});

run("links between clips lead on, the outline jumps, and reading progress is remembered", async (open) => {
  const page = await open();
  const id = await idOf(page, MAIN);
  await openClip(page, id);
  const doc = await invoke(page, "clip_get", { id });
  const links = page.locator(".lib .reader .doclinks");
  assert.match(await links.locator("h3").first().textContent(), new RegExp(`Links to this clip ${doc.links.to.length}`));
  assert.equal(await links.locator(".linkrow").count(), doc.links.to.length + doc.links.from.length);
  // the right sidebar: Properties first, then Outline and links (outline, links, tags, attachments)
  await page.locator("#app").getByRole("button", { name: /right sidebar/i }).first().click();
  await page.waitForSelector(".side.right .rprop");
  assert.match(await page.locator(".side.right .side-body").textContent(), /On diskEncrypted/);
  await page.locator('#right .side-tabs [aria-label="Outline and links"]').click();
  await page.waitForSelector(".side.right .ol");
  const outline = page.locator(".side.right .ol button");
  assert.ok(await outline.count() >= 1);
  await outline.first().click();
  assert.equal(await page.locator(".side.right .linkrow").count(), doc.links.to.length + doc.links.from.length);
  assert.match(await page.locator(".side.right .side-body").textContent(), /Tags.*Attachments/);
  // a link in the text opens the other clip
  const target = doc.links.from[0];
  await page.locator(".lib .prose .wl, .lib .prose a").filter({ hasText: target.title }).first().click();
  await page.waitForFunction((t) => document.querySelector(".tab.active .t")?.textContent === t, target.title);
  // scrolling a long clip is remembered and found again
  const long = (await invoke(page, "clips_page", { query: { sort: "minutes" }, limit: 200 })).items.sort((a, b) => b.minutes - a.minutes)[0];
  await openClip(page, long.id);
  await page.waitForFunction((t) => document.querySelector(".lib .reader .title")?.textContent === t, long.title);
  const room = await page.locator(".lib .doc").evaluate((el) => el.scrollHeight - el.clientHeight);
  if (room > 200) {
    await page.locator(".lib .doc").evaluate((el) => { el.scrollTop = Math.round((el.scrollHeight - el.clientHeight) / 2); });
    await page.waitForTimeout(1300);
    const kept = (await invoke(page, "clip_get", { id: long.id })).progress;
    assert.ok(kept > 30 && kept < 70, `progress ${kept}`);
    await openClip(page, id);
    await page.waitForFunction((t) => document.querySelector(".lib .reader .title")?.textContent === t, MAIN);
    await openClip(page, long.id);
    await page.waitForFunction((t) => document.querySelector(".lib .reader .title")?.textContent === t, long.title);
    await settle(page, 300);
    const top = await page.locator(".lib .doc").evaluate((el) => el.scrollTop / (el.scrollHeight - el.clientHeight));
    assert.ok(top > 0.3 && top < 0.7, `opened at ${top}`);
  }
});

run("a clipped page keeps its shape: headings, pictures, code, tables, quotes, lists, and Arabic reads right to left", async (open) => {
  const page = await open();
  const markdown = ["Opening paragraph with **bold**, *italic*, ==marked== and `inline code`.", "", "## Second level", "", "### Third level", "", "> A quote from the page.", "",
    "> [!warning] Careful", "> This is a callout.", "", "```rust", "fn main() {", "    println!(\"hi\");", "}", "```", "", "| Name | Size |", "| :--- | ---: |", "| a.md | 12 |", "| b.md | 7 |", "",
    "1. First", "2. Second", "", "- [x] Done", "- [ ] Open", "", "![A mat](picture-01.png)", "*A caption under the picture*", "", "---", "", "A [link](https://example.org/page) and a [[Merging edits without a server]]."].join("\n");
  const made = await invoke(page, "clip_create", { title: "Shape of a page", markdown, folder: "Inbox" });
  const png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
  const added = await invoke(page, "clip_picture_add", { id: made.id, name: "picture-01.png", data: png });
  await invoke(page, "clip_save", { id: made.id, expectedRevision: (await invoke(page, "clip_get", { id: made.id })).revision, markdown: markdown.replace("picture-01.png", added.target) });
  await openClip(page, made.id);
  const prose = page.locator(".lib .prose");
  assert.equal(await prose.locator("h2").textContent(), "Second level");
  assert.equal(await prose.locator("h3").textContent(), "Third level");
  assert.equal(await prose.locator("strong").textContent(), "bold");
  assert.equal(await prose.locator("mark").textContent(), "marked");
  assert.equal(await prose.locator("blockquote").textContent(), "A quote from the page.");
  assert.equal(await prose.locator(".callout").getAttribute("data-kind"), "warning");
  assert.equal(await prose.locator(".callout-title").textContent(), "Careful");
  assert.equal(await prose.locator(".codeblock .code-h span").textContent(), "rust");
  assert.match(await prose.locator(".codeblock pre").textContent(), /fn main\(\) \{\n {4}println!/);
  assert.deepEqual(await prose.locator("table th").allTextContents(), ["Name", "Size"]);
  assert.equal(await prose.locator("table tbody tr").count(), 2);
  assert.equal(await prose.locator("table td").nth(1).evaluate((el) => getComputedStyle(el).textAlign), "right");
  assert.equal(await prose.locator("ol li").count(), 2);
  assert.deepEqual(await prose.locator("li.task").evaluateAll((els) => els.map((el) => el.dataset.done)), ["true", "false"]);
  assert.equal(await prose.locator("figure img").getAttribute("alt"), "A mat");
  assert.equal(await prose.locator("figure figcaption").textContent(), "A caption under the picture");
  assert.equal(await prose.locator("hr").count(), 1);
  // code can be copied; a web link goes to the browser, never into the window
  await prose.locator(".codeblock").getByRole("button", { name: "Copy" }).click();
  assert.match(await page.evaluate(() => navigator.clipboard.readText()), /^fn main/);
  await page.evaluate(() => { window.__opened = []; const inner = window.__TAURI_INTERNALS__.invoke; window.__TAURI_INTERNALS__.invoke = (name, args) => { if (name === "app_open_address") window.__opened.push(args.request.url); return inner(name, args); }; });
  await prose.locator("a", { hasText: "link" }).click();
  await page.waitForFunction(() => window.__opened.length === 1);
  assert.deepEqual(await page.evaluate(() => window.__opened), ["https://example.org/page"]);
  assert.equal(page.url().includes("example.org"), false);
  // Arabic
  const arabic = (await invoke(page, "clips_page", { query: { folder: "عربي" }, limit: 5 })).items[0];
  await openClip(page, arabic.id);
  await page.waitForFunction((t) => document.querySelector(".lib .reader .title")?.textContent === t, arabic.title);
  assert.equal(await page.locator(".lib .reader").getAttribute("dir"), "rtl");
  assert.equal(await page.locator(".lib .reader").getAttribute("lang"), "ar");
  assert.equal(await page.locator(".lib .reader .props").evaluate((el) => getComputedStyle(el).direction), "ltr", "properties stay left to right");
  assert.equal(await page.locator(".lib .prose p").first().evaluate((el) => getComputedStyle(el).textAlign), "start");
});

// The app's picture service as the hub answers it: addresses with "good" in them are pictures, the rest cannot
// be had. "slow" ones wait until `release()`.
const PNG = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==", "base64");
async function pictureService(page) {
  const asked = [], elsewhere = [];
  let release;
  const held = new Promise((done) => { release = done; });
  page.on("request", (request) => { const host = new URL(request.url()).host; if (host !== new URL(base).host && host !== "picture.localhost" && !request.url().startsWith("data:")) elsewhere.push(request.url()); });
  await page.route("http://picture.localhost/**", async (route) => {
    const target = decodeURIComponent(new URL(route.request().url()).pathname.slice(1));
    asked.push(target);
    if (/slow/.test(target)) await held;
    await route.fulfill(/good/.test(target) ? { status: 200, contentType: "image/png", body: PNG } : { status: 404, body: "" });
  });
  return { asked, elsewhere, release };
}
const shown = (img) => img.evaluate((el) => el.complete && el.naturalWidth > 0);
const moreMenu = async (page) => { await page.locator(".vh").getByRole("button", { name: /^More: move/ }).click(); await page.waitForSelector("[role=menu]"); };

run("a clip shows the pictures it names on the web, through the app, although the vault keeps none; one that cannot be had is a link", async (open) => {
  const page = await open();
  const web = await pictureService(page);
  await invoke(page, "vault_settings_set", { change: { keepPictures: false } });
  const markdown = ["Before.", "", "![A chart](https://pics.example/good-chart.png)", "*Seen from above*", "", "Text with ![icon](https://pics.example/good-icon.png) inside.", "",
    "[![Stars](https://pics.example/good-stars.svg)](https://example.org/stars) [![License](https://pics.example/good-license.svg)](https://example.org/license)", "",
    "[![Linked](https://pics.example/good-linked.png)](https://example.org/full)", "", "Press enter or click to view image in full size", "", "  [1\\*Ab\\_C(x).png](https://miro.medium.com/v2/resize:fit:1400/format:webp/good/1*Ab_C\\(x\\).png)", "", "Image: [Mistral AI](https://lab.example/news)", "",
    "![Escaped](https://pics.example/good-a\\(b\\).png?q=1&amp;w=2)", "", "![Lost view](https://gone.example/lost.png)", "", "![](https://gone.example/nameless.png)", "",
    "![Slow one](https://pics.example/good-slow.png)", "", "After."].join("\n");
  const made = await invoke(page, "clip_create", { title: "Pictures on the web", markdown, folder: "Inbox" });
  await openClip(page, made.id);
  const prose = page.locator(".lib .prose");
  // the picture alone in its paragraph is a figure with its caption
  const chart = prose.locator("figure img.webpic[alt='A chart']");
  await page.waitForFunction(() => document.querySelector(".lib .prose figure img.webpic[alt='A chart']")?.naturalWidth > 0);
  assert.equal(await chart.getAttribute("src"), "http://picture.localhost/" + encodeURIComponent("clip:https://pics.example/good-chart.png"));
  await page.waitForFunction(() => document.querySelector(".lib .prose img[alt='A chart']").dataset.state === "shown");
  assert.equal(await prose.locator("figure", { has: page.locator("img[alt='A chart']") }).locator("figcaption").textContent(), "Seen from above");
  // inside a line, inside a link, and a link that only names a picture file
  for (const alt of ["icon", "Linked"]) { const img = prose.locator(`img[alt='${alt}']`); await page.waitForFunction((a) => document.querySelector(`.lib .prose img[alt='${a}']`)?.naturalWidth > 0, alt); assert.ok(await shown(img), alt); }
  assert.equal(await prose.locator("p > img[alt='icon']").count(), 1, "a picture inside a line stays in the line");
  assert.equal(await prose.locator("p > a > img[alt='Linked'][data-alone]").count(), 1, "a picture that is all its link holds stands alone");
  const badges = prose.locator("p > a > img:not([data-alone])[alt='Stars'], p > a > img:not([data-alone])[alt='License']");
  await badges.last().waitFor();
  assert.equal(await badges.count(), 2);
  assert.equal((await badges.first().boundingBox()).y, (await badges.last().boundingBox()).y);
  // a Medium picture as version 0.1.0 of the extension wrote it: a link named after the file. It was the nameless chip before.
  const old = prose.locator("img.webpic[src='" + "http://picture.localhost/" + encodeURIComponent("clip:https://miro.medium.com/v2/resize:fit:1400/format:webp/good/1*Ab_C(x).png") + "']");
  await old.waitFor();
  await page.waitForFunction((src) => [...document.querySelectorAll(".lib .prose img.webpic")].find((img) => img.src === src)?.naturalWidth > 0, await old.getAttribute("src"));
  assert.ok(web.asked.includes("clip:https://miro.medium.com/v2/resize:fit:1400/format:webp/good/1*Ab_C(x).png"), "a link that names a picture file is shown as the picture");
  assert.equal(await prose.getByText("Press enter or click").count(), 0);
  // the address asked for is the one the text stands for, not the way it is written
  await page.waitForFunction(() => document.querySelector(".lib .prose img[alt='Escaped']")?.naturalWidth > 0);
  assert.ok(web.asked.includes("clip:https://pics.example/good-a(b).png?q=1&w=2"), web.asked.join(" "));
  // one that cannot be had: today's chip, with the alt text and the link to the picture
  const lost = prose.getByRole("button", { name: "Picture: Lost view" }), nameless = prose.getByRole("button", { name: "Picture on the web" });
  await lost.waitFor(); await nameless.waitFor();
  assert.equal(await prose.locator("img[alt='Lost view']").count(), 0);
  await page.evaluate(() => { window.__opened = []; const inner = window.__TAURI_INTERNALS__.invoke; window.__TAURI_INTERNALS__.invoke = (name, args) => { if (name === "app_open_address") window.__opened.push(args.request.url); return inner(name, args); }; });
  await lost.click();
  await page.waitForFunction(() => window.__opened.length === 1);
  assert.deepEqual(await page.evaluate(() => window.__opened), ["https://gone.example/lost.png"]);
  // one that is still loading holds room, so the text under it moves once at most
  const slow = prose.locator("img.webpic[alt='Slow one']");
  assert.equal(await slow.getAttribute("data-state"), "wait");
  assert.ok((await slow.boundingBox()).height >= 100, "a loading picture holds room");
  web.release();
  await page.waitForFunction(() => document.querySelector(".lib .prose img[alt='Slow one']")?.dataset.state === "shown");
  // every picture came through the app; the window asked no other site
  assert.ok(web.asked.every((target) => target.startsWith("clip:https://")), web.asked.join(" "));
  assert.deepEqual(web.elsewhere, []);
  // the pictures of this clip are still on the web: nothing was written
  assert.equal((await invoke(page, "clip_get", { id: made.id })).markdown.trim(), markdown);
  // leaving the clip takes the pictures with it
  await openClip(page, await idOf(page, MAIN));
  await page.waitForFunction((t) => document.querySelector(".lib .reader .title")?.textContent === t, MAIN);
  assert.equal(await page.locator(".lib .prose img.webpic").count(), 0);
});

run("with pictures switched off for the app the reader asks for none and keeps the link; Settings says so", async (open) => {
  const page = await open();
  const web = await pictureService(page);
  await invoke(page, "app_settings_set", { change: { pictures: false } });
  const made = await invoke(page, "clip_create", { title: "No pictures please", markdown: "![A chart](https://pics.example/good-chart.png)\n\n![](https://pics.example/good-other.png)\n\nText.", folder: "Inbox" });
  await openClip(page, made.id);
  const prose = page.locator(".lib .prose");
  await prose.getByRole("button", { name: "Picture: A chart" }).waitFor();
  await prose.getByRole("button", { name: "Picture on the web" }).waitFor();
  assert.equal(await prose.locator("img").count(), 0);
  await moreMenu(page);
  assert.equal(await menu(page, "Get pictures").count(), 0, "nothing is fetched from the web, by this way either");
  await page.keyboard.press("Escape");
  await settle(page, 400);
  assert.deepEqual(web.asked, []);
  // switched on again, the same page shows them
  await invoke(page, "app_settings_set", { change: { pictures: true } });
  await page.waitForFunction(() => document.querySelector(".lib .prose figure img.webpic[alt='A chart']")?.naturalWidth > 0);
  assert.deepEqual(web.elsewhere, []);
});

run("Get pictures copies the web pictures of a clip into the vault and says what happened", async (open) => {
  const page = await open();
  await pictureService(page);
  await invoke(page, "vault_settings_set", { change: { keepPictures: false } });
  const text = "![One](https://pics.example/good-1.png)\n\n![Two](https://pics.example/good-2.png)\n\n![Gone](https://gone.invalid/lost.png)\n\nText.";
  const made = await invoke(page, "clip_create", { title: "Bring them in", markdown: text, folder: "Inbox" });
  await openClip(page, made.id);
  await moreMenu(page);
  await menu(page, "Get pictures").click();
  await toasted(page, /2 pictures kept in the vault\. 1 picture could not be fetched and stays on the web\./);
  let now = await invoke(page, "clip_get", { id: made.id });
  assert.match(now.markdown, /^!\[One\]\(picture-\d+\.png\)\n\n!\[Two\]\(picture-\d+\.png\)\n\n!\[Gone\]\(https:\/\/gone\.invalid\/lost\.png\)/);
  // the reader follows: two pictures of the vault, and the one left on the web
  await page.waitForFunction(() => [...document.querySelectorAll(".lib .prose figure img")].filter((img) => img.src.startsWith("data:")).length === 2);
  assert.equal(now.attachments.filter((item) => item.remote).length, 1);
  // again: only the one that cannot be had is left, and the clip is not written
  await moreMenu(page);
  await menu(page, "Get pictures").click();
  await toasted(page, /No picture was kept\. 1 picture could not be fetched and stays on the web\./);
  assert.deepEqual((await invoke(page, "clip_get", { id: made.id })).revision, now.revision);
  // a clip that changed meanwhile is left alone
  const other = await invoke(page, "clip_create", { title: "Changed meanwhile", markdown: "![One](https://pics.example/good-1.png)", folder: "Inbox" });
  await openClip(page, other.id);
  await page.waitForFunction((t) => document.querySelector(".lib .reader .title")?.textContent === t, "Changed meanwhile");
  await page.evaluate(() => { const inner = window.__TAURI_INTERNALS__.invoke; window.__TAURI_INTERNALS__.invoke = async (name, args) => {
    if (name === "clip_pictures_get" && !window.__raced) { window.__raced = true; await inner("clip_save", { request: { vaultId: args.request.vaultId, id: args.request.id, expectedRevision: args.request.expectedRevision, markdown: "Edited elsewhere ![One](https://pics.example/good-1.png)" } }); }
    return inner(name, args); }; });
  await moreMenu(page);
  await menu(page, "Get pictures").click();
  await toasted(page, /This clip changed meanwhile, so its pictures were left as they are/);
  assert.equal((await invoke(page, "clip_get", { id: other.id })).markdown, "Edited elsewhere ![One](https://pics.example/good-1.png)");
  // an unsaved edit that was kept comes first
  await invoke(page, "draft_keep", { id: other.id, markdown: "Typed and not saved ![One](https://pics.example/good-1.png)" });
  await openClip(page, made.id);
  await page.waitForFunction((t) => document.querySelector(".lib .reader .title")?.textContent === t, "Bring them in");
  await openClip(page, other.id);
  await page.getByText("An unsaved edit was kept").waitFor();
  await moreMenu(page);
  await menu(page, "Get pictures").click();
  await toasted(page, /Save or discard your unsaved edit of this clip first/);
  assert.equal((await invoke(page, "clip_get", { id: other.id })).markdown, "Edited elsewhere ![One](https://pics.example/good-1.png)");
  // a clip without pictures on the web does not offer it
  await openClip(page, await idOf(page, MAIN));
  await page.waitForFunction((t) => document.querySelector(".lib .reader .title")?.textContent === t, MAIN);
  await moreMenu(page);
  assert.equal(await menu(page, "Get pictures").count(), 0);
});

run("editing: the editor opens with title and properties, saves text, title and tags, and Markdown source shows the same file", async (open) => {
  const page = await open();
  const made = await invoke(page, "clip_create", { title: "Edit me", markdown: "First line.\n\nSecond line.\n", folder: "Inbox", properties: { tags: ["one"] } });
  await openClip(page, made.id);
  await page.locator(".vh").getByRole("button", { name: "Edit" }).click();
  await page.waitForSelector(".lib.editing .cm-content");
  assert.equal(await page.locator(".lib.editing .title-in").inputValue(), "Edit me");
  assert.equal(await page.locator(".lib.editing .cfe-state").textContent(), "No changes yet");
  assert.equal(await page.locator(".lib.editing").getByRole("button", { name: "Save" }).isDisabled(), true, "nothing to save yet");
  // type in the text
  await page.locator(".lib.editing .cm-content").click();
  await page.keyboard.press("Control+End");
  await page.keyboard.type("\nA line typed in the editor.");
  await page.waitForFunction(() => document.querySelector(".lib.editing .cfe-state")?.textContent === "Edited, not saved");
  // leaving is held back while there is unsaved work
  await page.keyboard.press("Control+w");
  await toasted(page, /Save or cancel your edit first/);
  assert.ok(await page.locator(".lib.editing").count());
  // title and a tag, through the header
  await page.locator(".lib.editing .title-in").fill("Edited title");
  await page.locator(".lib.editing .props").getByRole("button", { name: "Add a tag" }).click();
  await page.keyboard.type("two");
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => [...document.querySelectorAll(".lib.editing .props .tag")].some((el) => el.textContent.startsWith("#two")));
  await page.locator(".lib.editing .props input[aria-label='Author']").fill("Sam Writer");
  assert.deepEqual((await invoke(page, "clip_get", { id: made.id })).properties.tags, ["one"], "nothing is written before Save");
  // Markdown source shows the same file, properties on top
  await page.locator(".lib.editing").getByRole("button", { name: "Markdown source" }).click();
  await page.waitForFunction(() => /^---\ntitle: Edited title/.test(document.querySelector(".lib.editing .cm-content")?.innerText ?? ""));
  const source = await page.locator(".lib.editing .cm-content").innerText();
  assert.match(source, /author: Sam Writer/);
  assert.match(source, /tags: \[one, two\]/);
  assert.match(source, /A line typed in the editor\./);
  await page.locator(".lib.editing").getByRole("button", { name: "Visual" }).click();
  // save with the keyboard
  await page.locator(".lib.editing .cm-content").click();
  await page.keyboard.press("Control+s");
  await toasted(page, /Saved\./);
  const saved = await invoke(page, "clip_get", { id: made.id });
  assert.equal(saved.properties.title, "Edited title");
  assert.equal(saved.properties.author, "Sam Writer");
  assert.deepEqual(saved.properties.tags, ["one", "two"]);
  assert.match(saved.markdown, /First line\.\n\nSecond line\.\n[\s\S]*A line typed in the editor\./);
  assert.equal(await page.locator(".lib.editing").getByRole("button", { name: "Save" }).isDisabled(), true);
  // close: back to reading, with what was saved
  await page.locator(".lib.editing").getByRole("button", { name: "Close" }).click();
  await page.waitForSelector(".lib .reader .title");
  assert.equal(await page.locator(".lib .reader .title").textContent(), "Edited title");
  assert.match(await page.locator(".lib .prose").textContent(), /A line typed in the editor\./);
  // E starts editing again; Cancel with changes asks first and drops them
  await page.locator(".lib .doc").focus();
  await page.keyboard.press("e");
  await page.waitForSelector(".lib.editing .cm-content");
  await page.locator(".lib.editing .cm-content").click();
  await page.keyboard.type("to be dropped ");
  await page.locator(".lib.editing").getByRole("button", { name: "Cancel" }).click();
  await page.locator(".dialog").getByRole("button", { name: "Drop changes" }).click();
  await page.waitForSelector(".lib .reader .title");
  assert.doesNotMatch((await invoke(page, "clip_get", { id: made.id })).markdown, /to be dropped/);
});

run("a file that changed elsewhere is never overwritten silently: keep mine, the file's, or both", async (open) => {
  const page = await open();
  const made = await invoke(page, "clip_create", { title: "Conflict note", markdown: "Original text.\n", folder: "Inbox" });
  const outside = async (text) => invoke(page, "clip_save", { id: made.id, expectedRevision: (await invoke(page, "clip_get", { id: made.id })).revision, markdown: text });
  const edit = async (typed) => { await openClip(page, made.id, true); await page.locator(".lib.editing .cm-content").click(); await page.keyboard.press("Control+End"); await page.keyboard.type(typed); };
  // keep mine
  await edit(" Mine one.");
  await outside("Changed outside, first.\n");
  await page.keyboard.press("Control+s");
  await page.waitForSelector(".lib.editing .banner");
  assert.match(await page.locator(".lib.editing .banner").textContent(), /changed somewhere else while you were editing/);
  assert.match((await invoke(page, "clip_get", { id: made.id })).markdown, /Changed outside, first/, "nothing was overwritten");
  assert.equal(await page.locator(".lib.editing .banner .pri").innerText(), "Keep both");
  const replace = page.locator(".lib.editing .banner").getByText("Replace the file with my edit");
  await outside("Changed since the banner.");
  await replace.click();
  const confirm = page.locator(".dialog").getByRole("button", { name: "Replace the file", exact: true });
  await confirm.click();
  await page.locator(".lib.editing .banner").getByText(/changed again/).waitFor();
  assert.match((await invoke(page, "clip_get", { id: made.id })).markdown, /Changed since the banner/);
  await replace.click();
  await confirm.waitFor();
  await outside("Changed during confirmation.");
  await confirm.click();
  await page.locator(".lib.editing .banner").getByText(/changed again/).waitFor();
  assert.match((await invoke(page, "clip_get", { id: made.id })).markdown, /Changed during confirmation/);
  await replace.click();
  await confirm.click();
  await toasted(page, /Saved\./);
  assert.match((await invoke(page, "clip_get", { id: made.id })).markdown, /Original text\.\s+Mine one\./);
  await page.locator(".lib.editing").getByRole("button", { name: "Close" }).click();
  await page.waitForSelector(".lib .reader .title");
  // the file's version
  await edit(" Mine two.");
  await outside("Changed outside, second.\n");
  await page.keyboard.press("Control+s");
  await page.waitForSelector(".lib.editing .banner");
  await page.locator(".lib.editing .banner").getByRole("button", { name: "Use the file's version" }).click();
  await page.locator(".dialog").getByRole("button", { name: "Use the file's version" }).click();
  await page.waitForSelector(".lib .reader .title");
  await page.waitForFunction(() => /Changed outside, second/.test(document.querySelector(".lib .prose")?.textContent ?? ""));
  // both
  await edit(" Mine three.");
  await outside("Changed outside, third.\n");
  await page.keyboard.press("Control+s");
  await page.waitForSelector(".lib.editing .banner");
  await page.locator(".lib.editing .banner").getByRole("button", { name: "Keep both" }).click();
  await toasted(page, /Kept both/);
  assert.match((await invoke(page, "clip_get", { id: made.id })).markdown, /Changed outside, third/);
  const copy = await invoke(page, "clip_by_title", { title: "Conflict note (my edit)" });
  assert.match((await invoke(page, "clip_get", { id: copy.id })).markdown, /Mine three\./);
  // the hub can also say so before Save is pressed
  await edit(" Mine four.");
  await page.evaluate(async (id) => { const s = await window.__TAURI_INTERNALS__.invoke("session_get", { request: {} }); window.__CF_MOCK__.emit("clip-changed-outside", { vaultId: s.vault.id, id }); }, made.id);
  await page.waitForSelector(".lib.editing .banner");
});

run("an edit that was kept is offered until it is decided, and can be continued or discarded", async (open) => {
  const page = await open();
  const made = await invoke(page, "clip_create", { title: "Draft note", markdown: "In the file.\n", folder: "Inbox" });
  await invoke(page, "draft_keep", { id: made.id, markdown: "In the file.\n\nTyped before the lock.\n" });
  await openClip(page, made.id);
  await page.waitForSelector(".lib .banner");
  assert.match(await page.locator(".lib .banner").textContent(), /An unsaved edit was kept/);
  await page.locator(".lib .banner").getByRole("button", { name: "Continue editing" }).click();
  await page.waitForSelector(".lib.editing .cm-content");
  assert.match(await page.locator(".lib.editing .cm-content").innerText(), /Typed before the lock\./);
  assert.equal(await page.locator(".lib.editing").getByRole("button", { name: "Save" }).isDisabled(), false, "the kept edit counts as unsaved");
  await page.locator(".lib.editing").getByRole("button", { name: "Save" }).click();
  await toasted(page, /Saved\./);
  assert.match((await invoke(page, "clip_get", { id: made.id })).markdown, /Typed before the lock\./);
  // discard
  // Save returns to reading. A draft kept after that is offered when the clip is read again.
  await page.waitForSelector(".lib .reader .title");
  await invoke(page, "draft_keep", { id: made.id, markdown: "Something else.\n" });
  await openClip(page, await idOf(page, MAIN));
  await page.waitForFunction((t) => document.querySelector(".lib .reader .title")?.textContent === t, MAIN);
  await openClip(page, made.id);
  await page.waitForSelector(".lib .banner");
  await page.locator(".lib .banner").getByRole("button", { name: "Discard it" }).click();
  await page.waitForFunction(() => !document.querySelector(".lib .banner"));
  assert.equal((await invoke(page, "clip_get", { id: made.id })).draft, null);
  assert.doesNotMatch((await invoke(page, "clip_get", { id: made.id })).markdown, /Something else/);
});

run("plugins: a pinned command runs from the clip's tools, and the editor offers plugin commands and pictures", async (open) => {
  const page = await open();
  const id = await idOf(page, MAIN);
  await openClip(page, id);
  await page.locator(".vh").getByRole("button", { name: /Save as PDF \(Clip to PDF\)/ }).click();
  await page.waitForFunction(() => document.querySelectorAll(".toast").length > 0);
  assert.match(await toast(page).textContent(), /saved|Saved|PDF|done/i);
  // in the editor: the slash menu lists the plugin's command under its name
  const made = await invoke(page, "clip_create", { title: "Plugin note", markdown: "Start\n", folder: "Inbox" });
  await openClip(page, made.id, true);
  await page.locator(".lib.editing .cm-content").click();
  await page.keyboard.press("Control+End");
  await page.keyboard.press("Enter");
  await page.keyboard.type("/diag");
  await page.waitForSelector(".cfe-layer [role=option], .cfe-layer [role=menuitem]");
  assert.match(await page.locator(".cfe-layer").textContent(), /Diagrams/);
  await page.keyboard.press("Escape");
  // a pasted picture is stored beside the clip and written into the text
  await page.evaluate(async () => {
    const bytes = Uint8Array.from(atob("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=="), (c) => c.charCodeAt(0));
    const data = new DataTransfer();
    data.items.add(new File([bytes], "pasted.png", { type: "image/png" }));
    document.querySelector(".lib.editing .cm-content").dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
  });
  await page.waitForFunction(() => /!\[[^\]]*\]\([^)]*pasted[^)]*\)/.test(document.querySelector(".lib.editing .cm-content")?.innerText ?? "") || !!document.querySelector(".lib.editing .cm-content img"));
  assert.equal((await invoke(page, "clip_get", { id: made.id })).attachments.length, 1);
});

run("what cannot be done is not offered: a read-only vault, a clip that is gone, a note the app did not make", async (open) => {
  let page = await open("?open=clips&mock=readOnly");
  const id = await idOf(page, MAIN);
  await openClip(page, id);
  assert.equal(await page.locator(".vh").getByRole("button", { name: "Edit" }).count(), 0);
  assert.equal(await page.locator(".lib .props").getByRole("button", { name: "Add a tag" }).count(), 0);
  assert.equal(await page.locator(".lib .props .prop", { hasText: "Folder" }).locator("button").count(), 0);
  await page.locator(".vh").getByRole("button", { name: /^More/ }).click();
  const names = await page.locator(".menu [role^=menuitem]").allTextContents();
  assert.ok(!names.some((n) => /Delete|Move to/.test(n)), names.join(" | "));
  await page.keyboard.press("Escape");
  // gone
  await openClipLoose(page, "00000000-0000-4000-8000-000000000000");
  await page.waitForSelector(".lib .state");
  assert.match(await page.locator(".lib .state h2").textContent(), /This clip is not here any more/);
  await page.context().close();
  // other notes
  page = await open();
  await page.waitForSelector(".lib .cards .card");
  await page.getByRole("tree", { name: "Clip views" }).getByText("Other notes").click();
  await page.waitForSelector(".lib .others .lrow");
  assert.equal(await page.locator(".lib .others .lrow").count(), 4);
  await page.locator(".lib .others .lrow").first().click();
  await page.waitForSelector(".peek .reader .title");
  assert.match(await page.locator(".peek .banner").textContent(), /Not made by ClipCatcher/);
  assert.equal(await page.locator(".peek").getByRole("button", { name: "Edit" }).count(), 0);
});
async function openClipLoose(page, id) {
  await page.evaluate(async (clipId) => { const { shell } = await import("/src/shell/index.ts"); shell.open("clips.clip", { id: clipId }, { newTab: true }); }, id);
}

run("the editor's heading entries have a drawing each, and a table cell keeps its typeface when it has the focus", async (open) => {
  const page = await open();
  const made = await invoke(page, "clip_create", { title: "Editor faults", markdown: "Text\n\n| A | B |\n| --- | --- |\n| one | two |\n", folder: "Inbox" });
  await openClip(page, made.id, true);
  const cell = page.locator(".lib.editing .cfe-table td").first();
  await cell.waitFor();
  const face = () => cell.evaluate((el) => getComputedStyle(el).fontFamily);
  const before = await face();
  await cell.click();
  await page.waitForFunction(() => document.activeElement?.closest(".cfe-table"));
  assert.equal(await face(), before, "same typeface with the focus");
  await page.keyboard.press("Escape");
  // the slash menu: Heading 1, 2 and 3 show three different drawings
  await page.locator(".lib.editing .cm-content .cm-line").first().click();
  await page.keyboard.press("Control+Home");
  await page.keyboard.press("End");
  await page.keyboard.press("Enter");
  await page.keyboard.type("/heading");
  await page.waitForFunction(() => [...document.querySelectorAll(".cfe-layer .cfe-slash [role=option], .cfe-layer .cfe-slash .cfe-mi")].filter((el) => /Heading/.test(el.textContent)).length >= 3);
  const drawings = await page.locator(".cfe-layer .cfe-slash [role=option], .cfe-layer .cfe-slash .cfe-mi").evaluateAll((els) => els.filter((el) => /Heading/.test(el.textContent)).map((el) => el.querySelector("svg path")?.getAttribute("d")));
  assert.ok(drawings.length >= 3);
  assert.equal(new Set(drawings).size, drawings.length, "one drawing per heading level");
  await page.keyboard.press("Escape");
  // the block menu of the toolbar too
  await page.locator(".lib.editing .cfe-toolbar button").first().click();
  await page.waitForSelector(".cfe-layer .cfe-mi, .cfe-layer [role^=menuitem]");
  // this menu has names and a tick, no drawings: the names tell the levels apart
  const inMenu = await page.locator(".cfe-layer .cfe-mi, .cfe-layer [role^=menuitem]").evaluateAll((els) => els.map((el) => el.textContent).filter((text) => /Heading/.test(text)));
  assert.equal(inMenu.length, 4);
  assert.equal(new Set(inMenu).size, 4);
});

test("no errors in the console", () => { assert.deepEqual(errors, []); });
