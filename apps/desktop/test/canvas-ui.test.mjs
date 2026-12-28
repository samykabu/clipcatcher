// The canvas in a real browser: headless Edge through playwright-core, on test-pages/library.html with
// the in-browser mock. It starts its own Vite server and closes everything it opened.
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
  server = await createServer({ root: resolve(here, ".."), cacheDir: "node_modules/.vite-canvas-ui-test", mode: "mock", logLevel: "silent", server: { port: 1461, strictPort: false, hmr: false } });
  await server.listen();
  base = `http://localhost:${server.config.server.port}`;
  browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
}, { timeout: 120_000 });
after(async () => { await browser?.close(); await server?.close(); });

async function open(query = "", size = { width: 1440, height: 900 }, wait = ".cv .cn") {
  const page = await browser.newPage({ viewport: size });
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => { if (message.type() === "error" && !/Failed to load resource/.test(message.text())) errors.push(message.text()); });
  await page.goto(`${base}/test-pages/library.html?open=canvas${query}`);
  if (wait) await page.waitForSelector(wait);
  await page.waitForTimeout(150);
  return page;
}
const run = (name, fn) => test(name, { timeout: 240000 }, () => twice(async () => { let page; const give = async (...args) => (page = await open(...args)); try { await fn(give); } finally { await page?.close(); } }, name));
const call = (page, name, input = {}) => page.evaluate(async ([command, request]) => {
  const tauri = window.__TAURI_INTERNALS__, session = await tauri.invoke("session_get", { request: {} });
  return tauri.invoke(command, { request: { vaultId: session.vault.id, ...request } });
}, [name, input]);
const groups = (page) => page.locator(".cg-t").evaluateAll((els) => els.map((el) => el.getAttribute("aria-label")));
const card = (page, title) => page.locator(`.cn[aria-label="Clip: ${title}"]`);
const toastText = (page) => page.locator(".toast").last().textContent();
const leftOf = (locator) => locator.evaluate((el) => parseFloat(el.style.left));
async function openMap(page) {
  await page.locator(".vh .acts button[aria-haspopup='menu']").first().click();
  await page.locator(".menu .mi", { hasText: "Local-first reading map" }).click();
  await page.waitForSelector(".cn.note");
  await page.waitForTimeout(150);
}
async function openWhole(page) {
  await page.locator(".vh .acts button[aria-haspopup='menu']").first().click();
  await page.locator(".menu .mi", { hasText: "Whole library" }).click();
  await page.waitForSelector(".cv-tag:has-text('follows your folders')");
  await page.waitForTimeout(150);
}
const saved = (page) => page.waitForFunction(() => /Canvas saved/.test(document.querySelector("#status")?.textContent ?? ""), null, { timeout: 8000 });

run("the whole library shows a group per folder with readable titles", async (open) => {
  const page = await open();
  const names = await groups(page);
  assert.ok(names.includes("Group Inbox, 6 items"), names.join(" | "));
  assert.ok(names.includes("Group Engineering / Local-first, 9 items"));
  assert.ok(names.includes("Group Research / Archive, 412 items"));
  assert.equal(await page.locator(".cv-tag").textContent(), "follows your folders");
  const titles = await page.locator(".cn .ct").allTextContents();
  assert.ok(titles.length >= 40 && titles.every((text) => text.trim().length > 2), "every card has its title");
  // Titles never shrink below the size of the interface's small text, here and in a narrow window.
  for (const size of [{ width: 1440, height: 900 }, { width: 1000, height: 700 }]) {
    await page.setViewportSize(size);
    await page.waitForTimeout(200);
    const look = await page.locator(".cn .ct").first().evaluate((el) => ({ shown: getComputedStyle(el).display, size: el.getBoundingClientRect().height / Math.max(1, Math.round(el.getBoundingClientRect().height / (parseFloat(getComputedStyle(el).lineHeight) * el.closest(".cv").style.getPropertyValue("--z")))),
      zoom: Number(el.closest(".cv").style.getPropertyValue("--z")), font: parseFloat(getComputedStyle(el).fontSize) }));
    assert.notEqual(look.shown, "none");
    assert.ok(look.zoom >= 0.52, "zoom " + look.zoom);
    assert.ok(look.font * look.zoom >= 12.4, `title drawn at ${look.font * look.zoom}px`);
  }
  // A big folder shows the first clips and says how many more there are; the note opens the folder.
  const more = page.locator(".cg", { has: page.locator(".cg-t[aria-label^='Group Research / Archive']") }).locator(".cg-more");
  assert.equal(await more.getAttribute("aria-label"), "406 more clips. Open the folder to see all 412.");
  // No save is ever tried for this canvas.
  assert.doesNotMatch(await page.locator("#status").textContent(), /Saving|not saved/);
});

run("a clip moves to another folder by keyboard, and Undo puts it back", async (open) => {
  const page = await open();
  const clip = card(page, "Notes on keeping a reading inbox small");
  await clip.focus();
  await page.keyboard.press("m");
  await page.locator(".menu .mi", { hasText: "Typography" }).click();
  await page.waitForFunction(() => [...document.querySelectorAll(".cg-t")].some((el) => el.getAttribute("aria-label") === "Group Inbox, 5 items"));
  assert.match(await toastText(page), /Moved 1 clip to Design \/ Typography/);
  assert.ok((await groups(page)).includes("Group Design / Typography, 5 items"));
  await page.locator(".toast button", { hasText: "Undo" }).click();
  await page.waitForFunction(() => [...document.querySelectorAll(".cg-t")].some((el) => el.getAttribute("aria-label") === "Group Inbox, 6 items"));
  assert.ok((await groups(page)).includes("Group Design / Typography, 4 items"));
});

run("dragging a clip onto another folder moves its file; the menu does the same", async (open) => {
  const page = await open();
  const from = await card(page, "Why I stopped starring things").boundingBox();
  const to = await page.locator(".cg", { has: page.locator(".cg-t[aria-label^='Group Engineering / Rust']") }).boundingBox();
  await page.mouse.move(from.x + 20, from.y + 20);
  await page.mouse.down();
  await page.mouse.move(to.x + to.width / 2, to.y + to.height / 2, { steps: 8 });
  assert.equal(await page.locator(".cg.drop").count(), 1, "the folder under the pointer lights up");
  await page.mouse.up();
  await page.waitForFunction(() => [...document.querySelectorAll(".cg-t")].some((el) => el.getAttribute("aria-label") === "Group Engineering / Rust, 10 items"));
  assert.match(await toastText(page), /Moved 1 clip to Engineering \/ Rust/);
  // The context menu offers the same move, and what else can be done with the card.
  await card(page, "A calmer way to follow the news").click({ button: "right" });
  const items = await page.locator(".menu .mi").allTextContents();
  assert.ok(items.some((text) => text.startsWith("Open in side page")) && items.some((text) => text.startsWith("Move to folder")), items.join(" | "));
  assert.ok(!items.some((text) => /Remove from canvas/.test(text)), "nothing can be removed from the generated canvas");
  await page.keyboard.press("Escape");
  // Shift and click selects several; the bar then acts on all of them.
  await card(page, "A calmer way to follow the news").click();
  await card(page, "The case for boring file names").click({ modifiers: ["Shift"] });
  assert.equal(await page.locator(".cv-bar .cv-what").textContent(), "2 selected");
  await page.keyboard.press("Escape");
  assert.equal(await page.locator(".cn.sel").count(), 0);
});

run("a free canvas: notes, moving, arrows and groups are saved and come back", async (open) => {
  const page = await open();
  await openMap(page);
  assert.equal(await page.locator(".cv-tag").textContent(), "13 items");
  // A note.
  await page.getByRole("button", { name: "Add note" }).click();
  await page.locator(".cn-edit").fill("Read this first");
  await page.keyboard.press("Control+Enter");
  const note = page.locator(".cn.note", { hasText: "Read this first" });
  await note.waitFor();
  assert.equal(await page.evaluate(() => document.activeElement.getAttribute("aria-label")), "Note: Read this first", "the keyboard goes on from the note");
  // Move it with Alt and the arrow keys.
  const before = await leftOf(note);
  await page.keyboard.press("Alt+ArrowRight");
  await page.keyboard.press("Alt+Shift+ArrowRight");
  assert.equal(await leftOf(note), before + 60);
  // Connect it to a clip: Space selects both, the bar connects, the label is typed.
  const edgesBefore = await page.locator(".edges g").count();
  assert.equal(await note.getAttribute("aria-pressed"), "true", "the new note is selected");
  await card(page, "Your files should outlive the app").focus();
  await page.keyboard.press("Space");
  await page.getByRole("button", { name: "Connect" }).click();
  await page.locator("[data-edgelabel]").fill("then this");
  await page.keyboard.press("Enter");
  assert.equal(await page.locator(".edges g").count(), edgesBefore + 1);
  assert.ok((await page.locator(".edges text").allTextContents()).includes("then this"));
  // Group two clips and name the group.
  await page.keyboard.press("Escape");
  await card(page, "Local-first, five years on").click();
  await card(page, "Sync over a folder").or(page.locator('.cn[aria-label="Article: Sync over a folder"]')).first().click({ modifiers: ["Shift"] });
  await page.getByRole("button", { name: "Group", exact: true }).click();
  await page.locator("[data-groupname]").fill("Later this week");
  await page.keyboard.press("Enter");
  assert.ok((await groups(page)).some((name) => name.startsWith("Group Later this week, 2 items")));
  // Colour by category.
  await page.locator(".cv-bar button", { hasText: "Colour" }).click();
  await page.locator(".menu .mi", { hasText: "Design" }).click();
  assert.match(await page.locator(".cg", { has: page.locator(".cg-t[aria-label^='Group Later this week']") }).getAttribute("class"), /cat-des/);
  await saved(page);
  // Away and back: the tab is unmounted in between, so this is what the hub holds.
  await openWhole(page);
  await openMap(page);
  assert.equal(await page.locator(".cn.note", { hasText: "Read this first" }).count(), 1);
  assert.equal(await leftOf(page.locator(".cn.note", { hasText: "Read this first" })), before + 60);
  assert.ok((await page.locator(".edges text").allTextContents()).includes("then this"));
  assert.ok((await groups(page)).some((name) => name.startsWith("Group Later this week, 2 items")));
  const kept = await call(page, "canvases_list");
  assert.equal(kept.find((item) => item.name === "Local-first reading map").nodes, 14);
});

run("a change made just before leaving the tab is not lost", async (open) => {
  const page = await open();
  await openMap(page);
  const clip = card(page, "Your files should outlive the app");
  await clip.focus();
  const before = await leftOf(clip);
  await page.keyboard.press("Alt+ArrowLeft");
  await openWhole(page); // at once, before the save timer
  await page.waitForTimeout(300);
  await openMap(page);
  assert.equal(await leftOf(card(page, "Your files should outlive the app")), before - 12);
});

run("review: undo preserves a note added after removal", async (open) => {
  const page = await open();
  await openMap(page);
  await card(page, "Plain folders as an API").focus();
  await page.keyboard.press("Delete");
  await page.getByRole("button", { name: "Add note" }).click();
  await page.locator(".cn-edit").fill("Keep this note");
  await page.keyboard.press("Control+Enter");
  await page.locator(".toast button", { hasText: "Undo" }).click();
  assert.equal(await card(page, "Plain folders as an API").count(), 1);
  assert.equal(await page.locator(".cn.note", { hasText: "Keep this note" }).count(), 1);
});

run("cards come off the canvas with Undo, clips are found and added, and nothing deletes a clip", async (open) => {
  const page = await open();
  await openMap(page);
  const total = (await call(page, "clips_page", { query: {}, limit: 1 })).total;
  await card(page, "Plain folders as an API").focus();
  await page.keyboard.press("Delete");
  assert.match(await toastText(page), /Took 1 card off the canvas\. The files are untouched\./);
  assert.equal(await card(page, "Plain folders as an API").count(), 0);
  await page.locator(".toast button", { hasText: "Undo" }).click();
  assert.equal(await card(page, "Plain folders as an API").count(), 1);
  await card(page, "Plain folders as an API").focus();
  await page.keyboard.press("Delete");
  // Add it again through the window that finds clips.
  await page.getByRole("button", { name: "Add card" }).click();
  await page.getByLabel("Find a clip by its title").fill("plain folders");
  await page.locator(".cv-pick .lrow", { hasText: "Plain folders as an API" }).click();
  assert.equal(await card(page, "Plain folders as an API").count(), 1);
  assert.equal(await page.locator(".cv-pick .lrow", { hasText: "Plain folders as an API" }).isDisabled(), true, "a clip that is on the canvas cannot be added twice");
  await page.keyboard.press("Escape");
  await saved(page);
  assert.equal((await call(page, "clips_page", { query: {}, limit: 1 })).total, total);
});

run("a group becomes a folder: the folder is made, the clips move, the group is tied to it", async (open) => {
  const page = await open();
  await openMap(page);
  await page.locator(".cg-t[aria-label^='Group Exit before entry']").focus();
  await page.keyboard.press("Enter");
  assert.equal(await page.locator("[data-groupname]").inputValue(), "Exit before entry");
  await page.getByRole("button", { name: "Turn into folder" }).click();
  await page.locator(".dialog input").fill("Exit plans");
  await page.locator(".dialog .btn.pri").click();
  await page.waitForFunction(() => [...document.querySelectorAll(".cg-t")].some((el) => /tied to the folder Exit plans/.test(el.getAttribute("aria-label"))));
  await page.waitForFunction(() => [...document.querySelectorAll(".toast")].some((el) => /Moved .* to Exit plans/.test(el.textContent)));
  const tree = await call(page, "folders_tree");
  const made = tree.folders.find((folder) => folder.path === "Exit plans");
  assert.ok(made && made.direct >= 4, JSON.stringify(made));
  // The bar now offers the folder instead of making one.
  assert.equal(await page.getByRole("button", { name: "Open folder" }).count(), 1);
  assert.equal(await page.getByRole("button", { name: "Turn into folder" }).count(), 0);
});

run("dropping a card into a group that is tied to a folder moves the file", async (open) => {
  const page = await open();
  await openMap(page);
  // A clip of the left group that lives in another folder than the one the right group is tied to.
  const map = (await call(page, "canvases_list")).find((item) => !item.generated), doc = await call(page, "canvas_get", { id: map.id });
  let title = null;
  for (const node of doc.nodes.filter((one) => one.type === "clip")) {
    const clip = await call(page, "clip_get", { id: node.ref, markRead: false });
    if (clip.folder !== "Engineering/Local-first") { title = clip.properties.title; break; }
  }
  assert.ok(title, "a clip from another folder is on the canvas");
  const clip = card(page, title);
  const group = page.locator(".cg", { has: page.locator(".cg-t[aria-label*='tied to the folder Engineering / Local-first']") });
  const drag = async (x, y) => { const at = await clip.boundingBox(); await page.mouse.move(at.x + 30, at.y + 30); await page.mouse.down(); await page.mouse.move(x, y, { steps: 8 }); };
  // It sits in the tied group already: out of it first (no file moves), then back in.
  let to = await group.boundingBox();
  await drag(to.x + 140, to.y + to.height + 110);
  await page.mouse.up();
  assert.equal(await page.locator(".toast").count(), 0, "leaving a group moves no file");
  to = await group.boundingBox();
  await drag(to.x + to.width / 2 + 30, to.y + to.height / 2 + 30);
  assert.equal(await page.locator(".cg.drop").count(), 1);
  await page.mouse.up();
  await page.waitForSelector(".toast");
  assert.match(await toastText(page), /Moved 1 clip to Engineering \/ Local-first/, title);
  assert.equal(await page.locator(".toast button", { hasText: "Undo" }).count(), 1);
});

run("the canvas works from the keyboard alone", async (open) => {
  const page = await open();
  assert.equal(await page.locator(".cv-world [tabindex='0']").count(), 1, "one tab stop for all cards");
  await page.locator(".cv-world [tabindex='0']").focus();
  assert.equal(await page.evaluate(() => document.activeElement.getAttribute("aria-label")), "Group Inbox, 6 items");
  await page.keyboard.press("ArrowDown");
  assert.equal(await page.evaluate(() => document.activeElement.getAttribute("aria-label")), "Clip: Notes on keeping a reading inbox small");
  await page.keyboard.press("ArrowRight");
  assert.equal(await page.evaluate(() => document.activeElement.getAttribute("aria-label")), "Clip: Why I stopped starring things");
  assert.equal(await page.locator(".cv-world [tabindex='0']").count(), 1);
  // Walking far brings the card into view.
  for (let i = 0; i < 12; i++) await page.keyboard.press("ArrowDown");
  const seen = await page.evaluate(() => { const r = document.activeElement.getBoundingClientRect(), c = document.querySelector(".cv").getBoundingClientRect(); return r.top >= c.top && r.bottom <= c.bottom && r.left >= c.left && r.right <= c.right; });
  assert.equal(seen, true, "the focused card is inside the window");
  // The menu key, zoom keys, and Enter for the side page.
  await page.keyboard.press("Shift+F10");
  assert.ok((await page.locator(".menu .mi").allTextContents()).some((text) => text.startsWith("Move to folder")));
  await page.keyboard.press("Escape");
  const zoom = () => page.locator(".cv-zoom .zv").textContent();
  const start = await zoom();
  await page.keyboard.press("+");
  assert.notEqual(await zoom(), start);
  await page.keyboard.press("0");
  assert.equal(await zoom(), start);
  await page.keyboard.press("Shift+ArrowRight");
  await page.keyboard.press("Enter");
  await page.waitForSelector(".peek");
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !document.querySelector(".peek"));
  // Free canvas: a note is written, moved and removed without the mouse.
  await openMap(page);
  await page.locator(".cv-world [tabindex='0']").focus();
  await page.keyboard.press("Tab"); // leaves the cards in one step, to the tools
  assert.ok(await page.evaluate(() => !!document.activeElement.closest(".cv-zoom, .cv-bar")), "Tab leaves the cards");
  await page.getByRole("button", { name: "Add note" }).focus();
  await page.keyboard.press("Enter");
  await page.keyboard.type("By keys");
  await page.keyboard.press("Control+Enter");
  await page.keyboard.press("Alt+ArrowDown");
  await page.keyboard.press("Enter");
  await page.keyboard.type(" only");
  await page.keyboard.press("Control+Enter");
  await page.waitForTimeout(100);
  assert.equal(await page.locator(".cn.note", { hasText: "By keys only" }).count() + await page.locator(".cn.note", { hasText: "only" }).count() > 0, true);
  await page.keyboard.press("Delete");
  assert.equal(await page.locator(".cn.note", { hasText: "only" }).count(), 0);
});

run("names and roles are there for assistive technology", async (open) => {
  const page = await open();
  assert.match(await page.locator(".cv").getAttribute("aria-label"), /^Canvas Whole library\. Arrow keys move between cards/);
  assert.equal(await page.locator(".cv-bar").getAttribute("role"), "toolbar");
  assert.deepEqual(await page.locator(".cv-zoom button").evaluateAll((els) => els.map((el) => el.getAttribute("aria-label"))), ["Zoom in", "Zoom out", "Fit everything"]);
  assert.equal(await page.locator(".cn:not([aria-label])").count(), 0);
  await card(page, "Why I stopped starring things").focus();
  await page.keyboard.press("Space");
  assert.equal(await card(page, "Why I stopped starring things").getAttribute("aria-pressed"), "true");
});

run("Arabic titles read right to left and wrap inside their cards", async (open) => {
  const page = await open();
  const arabic = page.locator(".cn .ct[lang='ar']");
  assert.ok(await arabic.count() >= 4);
  assert.equal(await arabic.first().getAttribute("dir"), "rtl");
  const fits = await arabic.evaluateAll((els) => els.every((el) => { const card = el.closest(".cn").getBoundingClientRect(), text = el.getBoundingClientRect(); return text.left >= card.left - 1 && text.right <= card.right + 1 && getComputedStyle(el).textAlign !== "left"; }));
  assert.equal(fits, true);
  assert.equal(await page.locator(".cg-t span[dir='auto']", { hasText: "عربي" }).count(), 1);
});

run("locked: no titles, no cards", async (open) => {
  const page = await open("&mock=locked", undefined, ".state");
  await page.waitForSelector("text=This vault is locked");
  assert.equal(await page.locator(".cn").count(), 0);
  assert.equal(await page.locator(".cg").count(), 0);
  assert.doesNotMatch(await page.locator(".pane-body").first().textContent(), /Inbox|Engineering|reading map/);
});

run("slow: a waiting state first, then the canvas", async (open) => {
  const page = await open("&mock=slow:700", undefined, null);
  await page.waitForSelector(".cv-wait, .state[aria-busy]");
  await page.waitForSelector(".cv .cn", { timeout: 20_000 });
  assert.ok(await page.locator(".cn").count() > 10);
});

run("errors: a failed save says so and keeps the change; a failed move says so", async (open) => {
  const page = await open();
  await openMap(page);
  await page.evaluate(() => window.__CF_MOCK__.set({ errors: true }));
  const clip = card(page, "Your files should outlive the app");
  await clip.focus();
  const before = await leftOf(clip);
  await page.keyboard.press("Alt+ArrowRight");
  await page.waitForSelector(".banner:has-text('The canvas could not be saved')");
  assert.equal(await leftOf(clip), before + 12, "the change is still on the screen");
  // The hub works again and the button is pressed in one step: the canvas also tries again by itself
  // after a while (test/unsaved-ui.test.mjs), and this is about the button.
  await page.evaluate(() => {
    window.__CF_MOCK__.set({ errors: false });
    [...document.querySelectorAll(".banner button")].find((button) => /Try again/.test(button.textContent)).click();
  });
  await saved(page);
  assert.equal(await page.locator(".banner").count(), 0);
});

run("a canvas that cannot be read offers to try again", async (open) => {
  const page = await open();
  await page.evaluate(() => { const tauri = window.__TAURI_INTERNALS__, real = tauri.invoke; window.__fail = true;
    tauri.invoke = (name, args) => name === "canvas_get" && window.__fail ? Promise.reject({ code: "storage_failure", message: "The canvas could not be read." }) : real(name, args); });
  await page.locator(".vh .acts button[aria-haspopup='menu']").first().click();
  await page.locator(".menu .mi", { hasText: "Local-first reading map" }).click();
  await page.waitForSelector("text=The canvas could not be shown");
  assert.match(await page.locator(".state").textContent(), /The canvas could not be read\./);
  await page.evaluate(() => { window.__fail = false; });
  await page.getByRole("button", { name: "Try again" }).click();
  await page.waitForSelector(".cn.note");
});

run("read-only: the canvas can be looked at, nothing can be changed or moved", async (open) => {
  const page = await open("&mock=readOnly");
  assert.match(await page.locator(".cv-bar").textContent(), /read-only/);
  const clip = card(page, "Why I stopped starring things");
  const from = await clip.boundingBox(), left = await leftOf(clip);
  await page.mouse.move(from.x + 20, from.y + 20);
  await page.mouse.down();
  await page.mouse.move(from.x + 400, from.y + 20, { steps: 5 });
  await page.mouse.up();
  assert.equal(await leftOf(clip), left);
  assert.equal(await page.locator(".toast").count(), 0);
  await openMap(page);
  assert.equal(await page.getByRole("button", { name: "Add note" }).count(), 0);
  assert.match(await page.locator(".cv-bar").textContent(), /read-only/);
  await card(page, "Your files should outlive the app").focus();
  await page.keyboard.press("Delete");
  assert.equal(await card(page, "Your files should outlive the app").count(), 1);
  await page.keyboard.press("Shift+F10");
  assert.ok(!(await page.locator(".menu .mi").allTextContents()).some((text) => /Remove|Move to folder|group/i.test(text)));
});

run("a canvas changed elsewhere is not overwritten: the newer one can be loaded", async (open) => {
  const page = await open();
  await openMap(page);
  const map = (await call(page, "canvases_list")).find((item) => !item.generated);
  await page.evaluate(async (id) => {
    // "Another window" saves the canvas, and the news of it has not reached this window yet.
    const tauri = window.__TAURI_INTERNALS__, session = await tauri.invoke("session_get", { request: {} }), vaultId = session.vault.id;
    const real = tauri.invoke;
    let first = true;
    tauri.invoke = async (name, args) => {
      if (name === "canvas_save" && first) {
        first = false;
        const doc = await real("canvas_get", { request: { vaultId, id } });
        await real("canvas_save", { request: { vaultId, expectedRevision: doc.revision, canvas: { id: doc.id, name: doc.name, view: doc.view, groups: doc.groups, edges: doc.edges,
          nodes: [...doc.nodes, { id: "elsewhere", type: "note", ref: null, x: 0, y: 700, w: 230, h: 120, text: "Written elsewhere" }] } } });
      }
      return real(name, args);
    };
  }, map.id);
  await card(page, "Your files should outlive the app").focus();
  await page.keyboard.press("Alt+ArrowUp");
  await page.waitForSelector(".banner:has-text('This canvas changed somewhere else')");
  assert.equal(await page.locator(".cn.note", { hasText: "Written elsewhere" }).count(), 0, "nothing is swapped under the person");
  assert.match(await page.locator("#status").textContent(), /Canvas not saved/);
  await page.locator(".banner button", { hasText: "Load the newer one" }).click();
  await page.waitForSelector(".cn.note:has-text('Written elsewhere')");
  assert.equal(await page.locator(".banner").count(), 0);
});

run("canvases can be made, renamed and deleted; the library can add clips to one", async (open) => {
  const page = await open();
  await page.locator(".vh .acts button", { hasText: "Local-first reading map" }).click();
  await page.locator(".menu .mi", { hasText: "New canvas" }).click();
  await page.locator(".dialog input").fill("Winter reading");
  await page.locator(".dialog .btn.pri").click();
  await page.waitForSelector("text=Nothing on this canvas yet");
  assert.equal(await page.locator(".cv-tag").textContent(), "0 items");
  // The library's "Add to canvas".
  const made = (await call(page, "canvases_list")).find((item) => item.name === "Winter reading");
  const clipIds = (await call(page, "clips_page", { query: {}, limit: 3 })).items.map((item) => item.id);
  const added = await page.evaluate(async ([id, ids]) => {
    const { addClipsToCanvas } = await import("/src/views/canvas/add.ts");
    const session = await window.__TAURI_INTERNALS__.invoke("session_get", { request: {} });
    return [await addClipsToCanvas(session.vault.id, id, ids), await addClipsToCanvas(session.vault.id, id, ids)];
  }, [made.id, clipIds]);
  assert.deepEqual(added, [3, 0], "three added, then none twice");
  await page.waitForFunction(() => document.querySelectorAll(".cn").length === 3);
  const boxes = await page.locator(".cn").evaluateAll((els) => els.map((el) => [parseFloat(el.style.left), parseFloat(el.style.top)].join()));
  assert.equal(new Set(boxes).size, 3, "no card on top of another");
  // Rename, then delete: the clips stay.
  await page.getByRole("button", { name: "Rename or delete this canvas" }).click();
  await page.locator(".menu .mi", { hasText: "Rename canvas" }).click();
  await page.locator(".dialog input").fill("Winter list");
  await page.locator(".dialog .btn.pri").click();
  await page.waitForFunction(() => document.querySelector(".vh .crumb b")?.textContent === "Winter list");
  const total = (await call(page, "clips_page", { query: {}, limit: 1 })).total;
  await page.getByRole("button", { name: "Rename or delete this canvas" }).click();
  await page.locator(".menu .mi", { hasText: "Delete canvas" }).click();
  assert.match(await page.locator(".dialog").textContent(), /Every clip on it stays/);
  await page.locator(".dialog .btn.danger, .dialog .btn.pri").last().click();
  await page.waitForSelector(".cv-tag:has-text('follows your folders')");
  assert.ok(!(await call(page, "canvases_list")).some((item) => item.name === "Winter list"));
  assert.equal((await call(page, "clips_page", { query: {}, limit: 1 })).total, total);
});

run("a card whose clip is gone stays, greyed, and can be taken off", async (open) => {
  const page = await open();
  await openMap(page);
  const id = (await call(page, "clips_page", { query: { search: "Plain folders as an API" }, limit: 1 })).items[0].id;
  await call(page, "clips_remove", { ids: [id] });
  await page.waitForSelector(".cn.gone");
  assert.equal(await page.locator(".cn.gone").getAttribute("aria-label"), "Clip: Not available");
  await page.locator(".cn.gone").focus();
  await page.keyboard.press("Enter");
  assert.match(await toastText(page), /Not available/);
  assert.equal(await page.locator(".peek").count(), 0);
  await page.keyboard.press("Shift+F10");
  await page.locator(".menu .mi", { hasText: "Remove from canvas" }).click();
  assert.equal(await page.locator(".cn.gone").count(), 0);
});

run("text on the canvas meets WCAG AA in both themes", async (open) => {
  for (const theme of ["light", "dark"]) {
    const page = await open("&theme=" + theme);
    await openMap(page);
    await page.locator(".cg-t").first().focus();
    const pairs = await page.evaluate(() => {
      const paint = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
      // What a colour looks like on top of others: painted, then read back.
      const over = (...colours) => { paint.clearRect(0, 0, 1, 1); for (const colour of colours) { paint.fillStyle = colour; paint.fillRect(0, 0, 1, 1); } return [...paint.getImageData(0, 0, 1, 1).data].slice(0, 3); };
      const lum = ([r, g, b]) => { const f = (v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; }; return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b); };
      const ratio = (a, b) => { const x = lum(a), y = lum(b); return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };
      const css = (el, prop) => getComputedStyle(el)[prop];
      const mat = css(document.querySelector(".cv"), "backgroundColor"), out = [];
      const add = (name, el, ...behind) => { if (el) out.push([name, ratio(over(...behind, css(el, "color")), over(...behind))]); };
      add("card title", document.querySelector(".cn.clip .ct"), css(document.querySelector(".cn.clip"), "backgroundColor"));
      add("note", document.querySelector(".cn.note"), css(document.querySelector(".cn.note"), "backgroundColor"));
      add("group name", document.querySelector(".cg-t span"), mat);
      add("group name, focused or hovered", document.querySelector(".cg-t span"), mat, getComputedStyle(document.documentElement).getPropertyValue("--hover"));
      add("group count", document.querySelector(".cg-t .n"), mat);
      add("hint in the bar", document.querySelector(".cv-bar .cv-hintline"), css(document.querySelector(".cv-bar"), "backgroundColor"));
      add("zoom", document.querySelector(".cv-zoom .zv"), css(document.querySelector(".cv-zoom"), "backgroundColor"));
      add("items chip", document.querySelector(".cv-tag"), css(document.querySelector(".cv-tag").closest(".pane"), "backgroundColor"));
      const label = document.querySelector(".edges text");
      if (label) out.push(["arrow label", ratio(over(mat, css(label, "fill")), over(mat))]);
      // Text that sits on a group's tint, for every category colour.
      for (const tone of ["eng", "des", "res", "ar", "none"]) {
        const group = document.createElement("div"), line = document.createElement("button");
        group.className = "cg cat-" + tone; line.className = "cg-more"; group.appendChild(line);
        document.querySelector(".cv-world").appendChild(group);
        out.push(["more line on " + tone, ratio(over(mat, css(group, "backgroundColor"), css(line, "color")), over(mat, css(group, "backgroundColor")))]);
        group.remove();
      }
      return out;
    });
    for (const [name, value] of pairs) assert.ok(value >= 4.5, `${theme}: ${name} has contrast ${value.toFixed(2)}`);
    assert.ok(pairs.length >= 12);
    await page.close();
  }
});

run("panning and zooming a full canvas stays quick, and touches one element", async (open) => {
  const page = await open();
  const took = await page.evaluate(async () => {
    const el = document.querySelector(".cv"), world = document.querySelector(".cv-world");
    let changes = 0;
    const watch = new MutationObserver((list) => { changes += list.filter((item) => item.target !== world && item.target !== el && !item.target.closest?.(".cv-zoom")).length; });
    watch.observe(el, { attributes: true, subtree: true, childList: true, characterData: true });
    const start = performance.now();
    for (let i = 0; i < 120; i++) {
      el.dispatchEvent(new WheelEvent("wheel", { deltaY: i % 2 ? 40 : -25, deltaX: 12, bubbles: true, cancelable: true, ctrlKey: i % 5 === 0, clientX: 700, clientY: 400 }));
      if (i % 20 === 0) await new Promise((done) => requestAnimationFrame(done));
    }
    await new Promise((done) => requestAnimationFrame(done));
    watch.disconnect();
    return { ms: performance.now() - start, changes, cards: document.querySelectorAll(".cn").length };
  });
  assert.ok(took.ms < 1500, `120 wheel steps took ${took.ms.toFixed(0)} ms`);
  assert.equal(took.changes, 0, "no card or group is touched while panning");
  assert.ok(took.cards <= 60, "only what the hub gives is drawn");
});

test("no errors in the console", () => { assert.deepEqual(errors, []); });
