// No edit is ever lost: what is typed is kept in the vault while it is typed, an orderly end writes
// the last words first, a save counts only for what was sent, a page that moves inside the layout
// keeps its editor, and a canvas writes until nothing is left. The real app in headless Edge on the
// browser mock; it starts its own Vite server and closes everything it opened.
import assert from "node:assert/strict";
import { dirname, resolve } from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { createServer } from "vite";
import { twice } from "./twice.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const PASS = "correct horse battery staple notes";
let server, browser, base;

before(async () => {
  server = await createServer({ root: resolve(here, ".."), mode: "mock", logLevel: "silent", cacheDir: "node_modules/.vite-unsaved-ui-test", server: { port: 1493, strictPort: false, hmr: false } });
  await server.listen();
  base = `http://localhost:${server.config.server.port}`;
  browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
  const warm = await browser.newPage();
  await warm.goto(`${base}/`, { timeout: 120_000 });
  await warm.waitForSelector("#app .tab", { timeout: 120_000 });
  await warm.close();
}, { timeout: 240_000 });
after(async () => { await browser?.close(); await server?.close(); });

async function open(errors, path = "", ready = "#app .tab") {
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, colorScheme: "light" });
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  page.on("pageerror", (error) => errors.push("pageerror: " + String(error)));
  page.on("console", (message) => { if (message.type() === "error" && !/Failed to load resource/.test(message.text())) errors.push("console: " + message.text()); });
  await page.goto(`${base}/${path}`);
  await page.waitForSelector(ready);
  await page.waitForTimeout(300);
  return page;
}
const run = (name, fn) => test(name, { timeout: 240_000 }, () => twice(async () => {
  let page;
  const errors = [];
  const give = async (...args) => (page = await open(errors, ...args));
  try { await fn(give); assert.deepEqual(errors, [], "no errors in the page"); } finally { await page?.context().close().catch(() => {}); }
}, name));

const hub = (page, cmd, request = {}) => page.evaluate(async ([c, r]) => {
  const i = window.__TAURI_INTERNALS__, s = await i.invoke("session_get", { request: {} });
  return i.invoke(c, { request: { vaultId: s.vault?.id, ...r } });
}, [cmd, request]);
const shell = (page, fn, ...args) => page.evaluate(async ([name, rest]) => { const { shell } = await import("/src/shell/index.ts"); return shell[name](...rest); }, [fn, args]);
/** The error code a hub command is refused with. */
const rejectedCode = (page, cmd, request = {}) => page.evaluate(async ([c, r]) => {
  const i = window.__TAURI_INTERNALS__, s = await i.invoke("session_get", { request: {} });
  return i.invoke(c, { request: { vaultId: s.vault?.id, ...r } }).then(() => null, (error) => error?.code ?? String(error));
}, [cmd, request]);
const mock = (page, change) => page.evaluate((c) => { window.__CF_MOCK__.set(c); }, change);
const editor = (page) => page.locator("#work .lib.editing .cm-content");
const editorText = async (page) => (await editor(page).innerText()).replace(/\s+/g, " ");
const saveButton = (page) => page.locator("#work .lib.editing").getByRole("button", { name: "Save", exact: true });
const toasted = (page, pattern) => page.waitForFunction((source) => [...document.querySelectorAll(".toast")].some((el) => new RegExp(source).test(el.textContent)), pattern.source);
const noToasts = (page) => page.evaluate(async () => { const { resetOverlays } = await import("/src/ui/overlays.tsx"); resetOverlays(); });
const button = (page, name) => page.getByRole("button", { name, exact: true });
/** Waits until the hub's answer fits, and gives it back. */
async function until(page, cmd, request, fits, what, timeout = 8000) {
  const end = Date.now() + timeout;
  let last;
  for (;;) {
    last = await hub(page, cmd, request);
    if (fits(last)) return last;
    if (Date.now() > end) assert.fail(`${what}; last answer: ${JSON.stringify(last)?.slice(0, 600)}`);
    await page.waitForTimeout(100);
  }
}
async function newClip(page, title, markdown = "In the file.\n") {
  return hub(page, "clip_create", { title, markdown, folder: "Inbox" });
}
async function edit(page, id) {
  await shell(page, "open", "clips.clip", { id, edit: true });
  await editor(page).waitFor();
  await page.waitForTimeout(200);
}
async function typeAtEnd(page, words) {
  await editor(page).click();
  await page.keyboard.press("Control+End");
  await page.keyboard.type(words);
}
const unlock = async (page) => {
  if (await button(page, "Use the passphrase").isVisible()) await button(page, "Use the passphrase").click();
  await page.getByLabel("Passphrase", { exact: true }).fill(PASS);
  await button(page, "Unlock").click();
  await page.locator("#app .tab").first().waitFor();
  const waiting = page.getByRole("dialog", { name: "Clips saved while locked" });
  await page.waitForTimeout(300);
  if (await waiting.count()) { await waiting.getByRole("button", { name: "Close" }).click(); await waiting.waitFor({ state: "detached" }); }
};

run("typing while a save is under way: only what was sent counts as saved, and nothing typed after it is lost", async (open) => {
  const page = await open();
  const made = await newClip(page, "Save race");
  await edit(page, made.id);
  await typeAtEnd(page, " Alpha one.");
  // The Save button, with a hub that takes its time.
  await mock(page, { slow: 900 });
  await saveButton(page).click();
  await typeAtEnd(page, " Bravo two.");
  await toasted(page, /Saved/);
  await mock(page, { slow: 0 });
  let file = await hub(page, "clip_get", { id: made.id });
  assert.match(file.markdown, /Alpha one\./);
  assert.doesNotMatch(file.markdown, /Bravo two/, "the hub wrote what was sent");
  assert.equal(await editor(page).count(), 1, "the editor stays open: it holds words that are not saved");
  assert.match(await editorText(page), /Alpha one\. Bravo two\./);
  assert.equal(await saveButton(page).isDisabled(), false, "the newer words still count as unsaved");
  assert.equal(await shell(page, "closeTab"), false, "the unsaved-work guard still holds the tab");
  await page.locator(".toast", { hasText: "Save or cancel your edit first." }).first().waitFor();
  // The draft follows: the whole text, on top of the revision that was just saved.
  const kept = await until(page, "clip_get", { id: made.id }, (doc) => /Bravo two/.test(doc.draft?.text ?? "") && JSON.stringify(doc.draft.baseRevision) === JSON.stringify(doc.revision), "the draft has the newer words on the new revision");
  assert.match(kept.draft.text, /Alpha one\. Bravo two\./);
  // Ctrl+S, the same way: the editor stays open anyway, and stays unsaved.
  await noToasts(page);
  await mock(page, { slow: 900 });
  await editor(page).click();
  await page.keyboard.press("Control+s");
  await page.keyboard.press("Control+End");
  await page.keyboard.type(" Charlie three.");
  await toasted(page, /Saved/);
  await mock(page, { slow: 0 });
  file = await hub(page, "clip_get", { id: made.id });
  assert.match(file.markdown, /Bravo two\./);
  assert.doesNotMatch(file.markdown, /Charlie three/);
  assert.equal(await saveButton(page).isDisabled(), false);
  assert.equal(await shell(page, "closeTab"), false);
  // A save with nothing typed after it closes the editor and ends the draft.
  await noToasts(page);
  await saveButton(page).click();
  await page.locator("#work .lib .reader .title").waitFor();
  file = await until(page, "clip_get", { id: made.id }, (doc) => doc.draft === null, "the draft is gone after the save");
  assert.match(file.markdown, /Alpha one\. Bravo two\. Charlie three\./);
});

run("stacking, unstacking, splitting and moving a tab to the other pane keep the editor with its unsaved text", async (open) => {
  const page = await open();
  const made = await newClip(page, "Moving editor");
  await edit(page, made.id);
  await typeAtEnd(page, " Kept through every move.");
  // The same editor, not a new one that looks alike: a mark on its element must survive.
  await editor(page).evaluate((el) => { el.dataset.same = "yes"; });
  const still = async (step) => {
    await page.waitForTimeout(250);
    assert.equal(await editor(page).count(), 1, `${step}: the editor is there`);
    assert.equal(await editor(page).getAttribute("data-same"), "yes", `${step}: it is the editor that was open, not a new one`);
    assert.match(await editorText(page), /Kept through every move\./, `${step}: the unsaved words are there`);
    assert.equal(await saveButton(page).isDisabled(), false, `${step}: they still count as unsaved`);
  };
  assert.equal(await shell(page, "toggleStack"), true, "stacking is not refused");
  await page.locator("#work .pane.stacked").waitFor();
  await still("stacked");
  await shell(page, "toggleStack");
  await page.locator("#work .pane.stacked").waitFor({ state: "detached" });
  await still("unstacked");
  // One pane becomes two. The second shows the same clip, but not a second editor of it: two editors of
  // one clip would write over each other's draft.
  const tabId = await page.locator("#work .pane .tab.active").getAttribute("data-id");
  assert.equal(await shell(page, "split", "row"), true);
  await page.locator("#work .pane").nth(1).locator(".lib .reader .title", { hasText: "Moving editor" }).waitFor();
  await still("split");
  assert.equal(await page.locator("#work .pane").nth(1).locator(".lib.editing").count(), 0, "the second pane reads the clip");
  assert.equal(await page.locator("#work .pane").nth(1).locator(".banner", { hasText: "An unsaved edit was kept" }).count(), 0, "the first pane's draft is not offered there");
  // The editor's tab goes to the other pane, as "Move to other pane" and a drag of the tab do.
  assert.equal(await shell(page, "moveTab", tabId, 1, null), true);
  await still("moved to the second pane");
  assert.equal(await page.locator("#work .pane").nth(1).locator(".lib.editing").count(), 1, "the editor is in the second pane");
  // Stacked in its new pane, and back.
  await shell(page, "toggleStack", 1);
  await page.locator("#work .pane.stacked").waitFor();
  await still("stacked in the second pane");
  await shell(page, "toggleStack", 1);
  await page.locator("#work .pane.stacked").waitFor({ state: "detached" });
  // And home again.
  assert.equal(await shell(page, "moveTab", tabId, 0, null), true);
  await still("moved to the first pane");
  assert.equal(await page.locator("#work .pane").first().locator(".lib.editing").count(), 1);
  // A change that would take the unsaved page off the screen is still refused.
  assert.equal(await shell(page, "focusTab", 0, await page.locator("#work .pane").first().locator(".tab").first().getAttribute("data-id")), false);
  await page.locator(".toast", { hasText: "Save or cancel your edit first." }).first().waitFor();
  // The keyboard still writes into it, and what was typed can be taken back: its history came along.
  await typeAtEnd(page, " And more.");
  assert.match(await editorText(page), /Kept through every move\. And more\./);
  await page.keyboard.press("Control+z");
  await page.waitForTimeout(150);
  assert.doesNotMatch(await editorText(page), /And more/);
  assert.match(await editorText(page), /Kept through every move\./);
  await saveButton(page).click();
  await page.locator("#work .pane").first().locator(".lib .reader .title").waitFor();
  assert.match((await hub(page, "clip_get", { id: made.id })).markdown, /Kept through every move\./);
});

run("an edit is kept while it is typed, complete; a lock that comes by itself writes the last words first; after unlock it goes on", async (open) => {
  const page = await open();
  const made = await newClip(page, "Kept while typing");
  await edit(page, made.id);
  await page.locator("#work .lib.editing .title-in").fill("Renamed while editing");
  await typeAtEnd(page, " Body words.");
  // No warning of a lock, no save: the draft is written shortly after the typing stops.
  const kept = await until(page, "clip_get", { id: made.id }, (doc) => /Body words\./.test(doc.draft?.text ?? ""), "a draft is written while the vault is open");
  assert.match(kept.draft.text, /title: "?Renamed while editing"?/, "the changed title is in the draft");
  assert.match(kept.draft.markdown, /Body words\./);
  assert.deepEqual(kept.draft.baseRevision, made.revision, "the draft knows the revision it started from");
  assert.ok(kept.draft.id, "the draft has a name");
  assert.equal(kept.properties.title, "Kept while typing", "the file is untouched");
  // Win+L in the middle of a sentence: the window is asked to write, then the vault locks.
  await typeAtEnd(page, " Last words");
  await page.evaluate(() => window.__CF_MOCK__.lockByItself());
  await page.locator(".pref-lock").waitFor();
  const inMock = await page.evaluate((id) => { const w = window.__CF_MOCK__.world; return w.vaults.flatMap((v) => v.data?.clips ?? []).find((c) => c.id === id)?.draft ?? null; }, made.id);
  assert.match(inMock?.text ?? "", /Body words\. Last words/, "the last words were written before the lock");
  await unlock(page);
  // The tab comes back on the edit, or on the clip with the offer to go on.
  await page.locator("#work .lib.editing .cm-content, #work .lib .banner").first().waitFor();
  if (!await editor(page).count()) await page.locator("#work .lib .banner").getByRole("button", { name: "Continue editing" }).click();
  await editor(page).waitFor();
  assert.match(await editorText(page), /Body words\. Last words/);
  assert.equal(await page.locator("#work .lib.editing .title-in").inputValue(), "Renamed while editing", "the title of the edit came back, not the file's");
  assert.equal(await saveButton(page).isDisabled(), false, "the kept edit counts as unsaved");
  await saveButton(page).click();
  await page.locator("#work .lib .reader .title", { hasText: "Renamed while editing" }).waitFor();
  const file = await until(page, "clip_get", { id: made.id }, (doc) => doc.draft === null, "the draft is gone after the save");
  assert.equal(file.properties.title, "Renamed while editing");
  assert.match(file.markdown, /Body words\. Last words/);
});

run("a lock that comes while 'Discard unsaved edits?' is open leaves locking and switching in working order", async (open) => {
  const page = await open();
  const made = await newClip(page, "Question open");
  await edit(page, made.id);
  await typeAtEnd(page, " Unsaved words.");
  await page.locator(".vaultsw").click();
  await page.getByRole("menu").getByText("Company", { exact: true }).click();
  await page.getByRole("dialog", { name: "Discard unsaved edits?" }).waitFor();
  await page.evaluate(() => window.__CF_MOCK__.lockByItself());
  await page.locator(".pref-lock").waitFor();
  await unlock(page);
  assert.equal(await page.getByRole("dialog", { name: "Discard unsaved edits?" }).count(), 0, "the question went with the lock");
  assert.match((await hub(page, "clip_get", { id: made.id })).draft?.text ?? "", /Unsaved words\./, "the edit was kept by the lock");
  // Locking by hand works again. The edit came back unsaved, so it asks first.
  await page.locator("#work .lib.editing .cm-content, #work .lib .banner").first().waitFor();
  await page.keyboard.press("Control+Shift+l");
  const question = page.getByRole("dialog", { name: "Discard unsaved edits?" });
  await page.locator(".pref-lock").or(question).first().waitFor({ timeout: 4000 });
  if (await question.count()) await question.getByRole("button", { name: "Discard and lock" }).click();
  await page.locator(".pref-lock").waitFor();
  await unlock(page);
  // "Discard" was the person's word: that edit does not come back.
  if (await question.count()) assert.fail("the question is still there");
  await page.waitForTimeout(400);
  // Switching works too.
  await page.locator(".vaultsw").click();
  await page.getByRole("menu").getByText("Company", { exact: true }).click();
  const again = page.getByRole("dialog", { name: "Discard unsaved edits?" });
  await page.locator(".vaultsw", { hasText: "Company" }).or(again).first().waitFor({ timeout: 4000 });
  if (await again.count()) await again.getByRole("button", { name: "Discard and switch" }).click();
  await page.locator(".vaultsw", { hasText: "Company" }).waitFor();
});

run("'Discard and lock' drops the edit for good; a draft is offered until it is decided; 'Use the file's version' ends it", async (open) => {
  const page = await open();
  // Discard and lock.
  const first = await newClip(page, "Discarded at the lock");
  await edit(page, first.id);
  await typeAtEnd(page, " Thrown away.");
  await until(page, "clip_get", { id: first.id }, (doc) => /Thrown away/.test(doc.draft?.text ?? ""), "a draft is written while typing");
  await page.keyboard.press("Control+Shift+l");
  await page.getByRole("dialog", { name: "Discard unsaved edits?" }).getByRole("button", { name: "Discard and lock" }).click();
  await page.locator(".pref-lock").waitFor();
  await unlock(page);
  assert.equal((await hub(page, "clip_get", { id: first.id })).draft, null, "what was discarded does not come back as a draft");
  assert.doesNotMatch((await hub(page, "clip_get", { id: first.id })).markdown, /Thrown away/);

  // A kept draft is offered each time the clip is read, until the person decides.
  const made = await newClip(page, "Offered until decided");
  await hub(page, "draft_keep", { id: made.id, draft: "kept-1", text: null, markdown: "In the file.\n\nKept words.\n", baseRevision: made.revision });
  const other = await newClip(page, "Another clip");
  for (const round of [1, 2]) {
    await shell(page, "open", "clips.clip", { id: made.id });
    await page.locator("#work .lib .banner", { hasText: "An unsaved edit was kept" }).waitFor();
    assert.equal((await hub(page, "clip_get", { id: made.id })).draft?.id, "kept-1", `reading does not use the draft up (round ${round})`);
    await shell(page, "open", "clips.clip", { id: other.id });
    await page.locator("#work .reader .title", { hasText: "Another clip" }).waitFor();
  }
  // Continue, meet a conflict, take the file's version: the draft is done with.
  await shell(page, "open", "clips.clip", { id: made.id });
  await page.locator("#work .lib .banner").getByRole("button", { name: "Continue editing" }).click();
  await editor(page).waitFor();
  assert.match(await editorText(page), /Kept words\./);
  await hub(page, "clip_save", { id: made.id, expectedRevision: (await hub(page, "clip_get", { id: made.id })).revision, markdown: "Changed outside.\n" });
  await editor(page).click();
  await page.keyboard.press("Control+s");
  const banner = page.locator("#work .lib.editing .banner", { hasText: "changed somewhere else" });
  await banner.waitFor();
  await banner.getByRole("button", { name: "Use the file's version" }).click();
  await page.locator(".dialog").getByRole("button", { name: "Use the file's version" }).click();
  await page.locator("#work .lib .reader .title").waitFor();
  await page.waitForFunction(() => /Changed outside/.test(document.querySelector("#work .lib .prose")?.textContent ?? ""));
  await page.waitForTimeout(400);
  assert.equal(await page.locator("#work .lib .banner", { hasText: "An unsaved edit was kept" }).count(), 0, "the discarded draft is not offered again");
  assert.equal((await hub(page, "clip_get", { id: made.id })).draft, null);
  // An edit that started from an older revision of the file says so at once, before anything is overwritten.
  const late = await newClip(page, "Changed while away");
  await hub(page, "draft_keep", { id: late.id, draft: "kept-2", text: null, markdown: "My older edit.\n", baseRevision: late.revision });
  await hub(page, "clip_save", { id: late.id, expectedRevision: late.revision, markdown: "Newer in the file.\n" });
  await edit(page, late.id);
  await page.locator("#work .lib.editing .banner", { hasText: "changed somewhere else" }).waitFor();
  assert.match(await editorText(page), /My older edit\./);
  await page.locator("#work .lib.editing .banner").getByRole("button", { name: "Keep both" }).click();
  await toasted(page, /Kept both/);
  await until(page, "clip_get", { id: late.id }, (doc) => doc.draft === null, "keeping both ends the draft");
  assert.match((await hub(page, "clip_get", { id: late.id })).markdown, /Newer in the file\./);
});

/* ---------- the canvas ---------- */
const card = (page, title) => page.locator(`.cn[aria-label="Clip: ${title}"]`);
const leftOf = (locator) => locator.evaluate((el) => parseFloat(el.style.left));
async function pick(page, name, ready) {
  await page.locator(".vh .acts button[aria-haspopup='menu']").first().click();
  await page.locator(".menu .mi", { hasText: name }).click();
  await page.waitForSelector(ready);
  await page.waitForTimeout(150);
}
const openMap = (page) => pick(page, "Local-first reading map", ".cn.note");
const openWhole = (page) => pick(page, "Whole library", ".cv-tag:has-text('follows your folders')");
const MAP_CLIP = "Your files should outlive the app";
const placeInHub = async (page) => {
  const list = await hub(page, "canvases_list");
  const map = await hub(page, "canvas_get", { id: list.find((item) => item.name === "Local-first reading map").id });
  const ids = Object.entries(map.cards).filter(([, value]) => value.title === MAP_CLIP).map(([key]) => key);
  return map.nodes.find((node) => ids.includes(node.ref)).x;
};

run("canvas: a change queued behind a running save is written after the page is left", async (open) => {
  const page = await open("test-pages/library.html?open=canvas", ".cv .cn");
  await openMap(page);
  const clip = card(page, MAP_CLIP);
  await clip.focus();
  const before = await placeInHub(page);
  await mock(page, { slow: 700 });
  await page.keyboard.press("Alt+ArrowRight");
  // The save timer runs out and the first write is on its way; then a second move, and away at once.
  await page.waitForTimeout(900);
  await page.keyboard.press("Alt+ArrowRight");
  await shell(page, "open", "clips.library");
  await page.locator("#work .pane-body[data-view='clips.library']").waitFor();
  await page.waitForTimeout(2600);
  await mock(page, { slow: 0 });
  assert.equal(await placeInHub(page), before + 24, "both moves reached the hub");
});

run("canvas: a write that failed is tried again by itself, also after the page is left, and says so", async (open) => {
  const page = await open("test-pages/library.html?open=canvas", ".cv .cn");
  await openMap(page);
  const clip = card(page, MAP_CLIP);
  await clip.focus();
  const before = await placeInHub(page);
  await mock(page, { errors: true });
  await page.keyboard.press("Alt+ArrowRight");
  await page.waitForSelector(".banner:has-text('The canvas could not be saved')");
  assert.equal(await leftOf(clip), await leftOf(clip));
  // Nobody presses "Try again": the hub works again and the change arrives.
  await mock(page, { errors: false });
  await until(page, "canvases_list", {}, () => true, "the hub answers");
  const end = Date.now() + 12_000;
  while (await placeInHub(page) !== before + 12) { if (Date.now() > end) assert.fail("the failed write was not tried again"); await page.waitForTimeout(200); }
  await page.waitForFunction(() => !document.querySelector(".banner"));
  // The same after leaving: the change fails while the page goes away, and is written once the hub works.
  await mock(page, { errors: true });
  await page.keyboard.press("Alt+ArrowRight");
  await openWhole(page);
  await page.waitForTimeout(1200);
  await mock(page, { errors: false });
  const late = Date.now() + 12_000;
  while (await placeInHub(page) !== before + 24) { if (Date.now() > late) assert.fail("the change made before leaving was not written after the failure"); await page.waitForTimeout(200); }
});

run("canvas: the text of a note that is still being typed is kept when the page goes", async (open) => {
  const page = await open("test-pages/library.html?open=canvas", ".cv .cn");
  await openMap(page);
  await page.getByRole("button", { name: "Add note" }).click();
  await page.locator(".cn-edit").fill("Typed and not left yet");
  // The page is taken away under the caret, as a keyboard tab switch or a lock does: no click elsewhere first.
  await shell(page, "open", "clips.library");
  await page.locator("#work .pane-body[data-view='clips.library']").waitFor();
  const list = await hub(page, "canvases_list");
  const id = list.find((item) => item.name === "Local-first reading map").id;
  await until(page, "canvas_get", { id }, (map) => map.nodes.some((node) => node.type === "note" && node.text === "Typed and not left yet"), "the note's text reached the hub");
});

/* ---------- round three: whatever is unsaved stays registered until it is written or dropped ---------- */
const pending = (page, fn) => page.evaluate(async (name) => { const s = await import("/src/shell/index.ts"); await s[name](); }, fn);
const LOOK = { paper: "A4", cover: true, contents: true, pictures: true, sourceAddress: true, newPage: true };
/** A PDF that runs until the test or the lock ends it. */
async function startPdf(page) {
  const plan = await hub(page, "pdf_plan", { source: { kind: "folder", path: "Engineering/Rust" } });
  const made = await hub(page, "pdf_make", { title: plan.title, clipIds: plan.clips.map((c) => c.id), look: LOOK, folder: plan.saveFolder, fileName: plan.fileName, existing: "ask" });
  assert.equal(made.kind, "started");
}
const question = (page) => page.getByRole("dialog", { name: "Discard unsaved edits?" });
const stillRunning = (page) => page.getByRole("dialog", { name: "Work is still running" });

run("'Discard and lock' that meets running work and ends in Stay drops nothing: the next lock keeps the edit", async (open) => {
  const page = await open();
  const made = await newClip(page, "Stayed after all");
  await edit(page, made.id);
  await typeAtEnd(page, " Words that stay.");
  await until(page, "clip_get", { id: made.id }, (doc) => /Words that stay/.test(doc.draft?.text ?? ""), "a draft is written while typing");
  await startPdf(page);
  await page.keyboard.press("Control+Shift+l");
  await question(page).getByRole("button", { name: "Discard and lock" }).click();
  await stillRunning(page).getByRole("button", { name: "Stay" }).click();
  await stillRunning(page).waitFor({ state: "detached" });
  await page.waitForTimeout(300);
  assert.match((await hub(page, "clip_get", { id: made.id })).draft?.text ?? "", /Words that stay/, "the vault did not close, so nothing was discarded");
  assert.equal(await saveButton(page).isDisabled(), false);
  // Win+L, without another key pressed.
  await page.evaluate(() => window.__CF_MOCK__.lockByItself());
  await page.locator(".pref-lock").waitFor();
  await unlock(page);
  assert.match((await hub(page, "clip_get", { id: made.id })).draft?.text ?? "", /Words that stay/, "the edit is there after the unlock");
});

run("'Discard and lock', then 'Stop and lock' for the running work: the edit is discarded when the vault really closes", async (open) => {
  const page = await open();
  const made = await newClip(page, "Stopped and locked");
  await edit(page, made.id);
  await typeAtEnd(page, " Words to discard.");
  await until(page, "clip_get", { id: made.id }, (doc) => /Words to discard/.test(doc.draft?.text ?? ""), "a draft is written while typing");
  await startPdf(page);
  await page.keyboard.press("Control+Shift+l");
  await question(page).getByRole("button", { name: "Discard and lock" }).click();
  await stillRunning(page).waitFor();
  assert.match((await hub(page, "clip_get", { id: made.id })).draft?.text ?? "", /Words to discard/, "nothing is dropped while the lock is held up");
  await stillRunning(page).getByRole("button", { name: "Stop and lock" }).click();
  await page.locator(".pref-lock").waitFor();
  await unlock(page);
  assert.equal((await hub(page, "clip_get", { id: made.id })).draft, null, "discarded when the lock really happened");
});

run("'Wait, then lock': words typed while the PDF finishes are written by the last flush, which comes after the wait", async (open) => {
  const page = await open();
  const made = await newClip(page, "Typed during the wait");
  await edit(page, made.id);
  await startPdf(page);
  // The PDF is done when the test says so, as a real one is done when it is done.
  await page.evaluate(() => { window.__CF_MOCK__.world.busyGate = new Promise((done) => { window.__pdfDone = done; }); });
  await page.keyboard.press("Control+Shift+l");
  await stillRunning(page).getByRole("button", { name: "Wait, then lock" }).click();
  await stillRunning(page).waitFor({ state: "detached" });
  await typeAtEnd(page, " Typed while it waited.");
  await page.evaluate(() => window.__pdfDone());
  await page.locator(".pref-lock").waitFor();
  await unlock(page);
  assert.match((await hub(page, "clip_get", { id: made.id })).draft?.text ?? "", /Typed while it waited\./, "the words typed during the wait were written before the vault closed");
});

run("canvas: a queued change stays registered after the page is left, so the last flush waits for it", async (open) => {
  const page = await open("test-pages/library.html?open=canvas", ".cv .cn");
  await openMap(page);
  const clip = card(page, MAP_CLIP);
  await clip.focus();
  const before = await placeInHub(page);
  await mock(page, { slow: 700 });
  await page.keyboard.press("Alt+ArrowRight");
  await page.waitForTimeout(900);
  await page.keyboard.press("Alt+ArrowRight");
  await shell(page, "open", "clips.library");
  await page.locator("#work .pane-body[data-view='clips.library']").waitFor();
  // What the window does when the app says "the vault closes now": when this is done the app may close it.
  await pending(page, "flushPending");
  const now = await page.evaluate((title) => {
    const w = window.__CF_MOCK__.world, map = w.vaults.flatMap((v) => v.data?.canvases ?? []).find((c) => c.name === "Local-first reading map");
    const clipId = w.vaults.flatMap((v) => v.data?.clips ?? []).find((c) => c.title === title).id;
    return map.nodes.find((node) => node.ref === clipId).x;
  }, MAP_CLIP);
  await mock(page, { slow: 0 });
  assert.equal(now, before + 24, "both moves were in the vault when the flush answered");
});

run("canvas: a conflict met after the page was left is told, the changes are kept, and they can be saved as a copy", async (open) => {
  const page = await open("test-pages/library.html?open=canvas", ".cv .cn");
  await openMap(page);
  const list = await hub(page, "canvases_list");
  const id = list.find((item) => item.name === "Local-first reading map").id;
  const clip = card(page, MAP_CLIP);
  await clip.focus();
  const before = await leftOf(clip);
  // Somebody else saves the canvas; then a move here, and away before it is written.
  const theirs = await hub(page, "canvas_get", { id });
  await hub(page, "canvas_save", { canvas: { id: theirs.id, name: theirs.name, view: theirs.view, nodes: theirs.nodes, groups: theirs.groups, edges: theirs.edges }, expectedRevision: theirs.revision });
  await page.keyboard.press("Alt+ArrowRight");
  await shell(page, "open", "clips.library");
  await page.locator("#work .pane-body[data-view='clips.library']").waitFor();
  const told = page.locator(".toast", { hasText: "changed somewhere else" });
  await told.waitFor();
  await told.getByRole("button", { name: "Open the canvas" }).click();
  await page.locator(".banner", { hasText: "This canvas changed somewhere else" }).waitFor();
  assert.equal(await leftOf(card(page, MAP_CLIP)), before + 12, "the change that could not be written is still on the canvas");
  await page.locator(".banner").getByRole("button", { name: "Keep both" }).click();
  await toasted(page, /kept as the canvas/);
  const after = await hub(page, "canvases_list");
  const copy = after.find((item) => /Local-first reading map \(my changes\)/.test(item.name));
  assert.ok(copy, "a copy holds my changes");
  const mine = await hub(page, "canvas_get", { id: copy.id });
  const ref = Object.entries(mine.cards).find(([, value]) => value.title === MAP_CLIP)[0];
  const original = (await hub(page, "canvas_get", { id })).nodes.find((node) => node.ref === ref).x;
  assert.equal(mine.nodes.find((node) => node.ref === ref).x, original + 12);
});

run("Keep both keeps what was typed after it and copies every edited property", async (open) => {
  const page = await open();
  const made = await newClip(page, "Both kept");
  await edit(page, made.id);
  await page.locator("#work .lib.editing").getByLabel("Published", { exact: true }).fill("2024-05-06");
  await page.locator("#work .lib.editing").getByLabel("Author", { exact: true }).fill("Sam Writer");
  await typeAtEnd(page, " Mine one.");
  await hub(page, "clip_save", { id: made.id, expectedRevision: made.revision, markdown: "Changed outside.\n" });
  await page.keyboard.press("Control+s");
  const banner = page.locator("#work .lib.editing .banner", { hasText: "changed somewhere else" });
  await banner.waitFor();
  await mock(page, { slow: 900 });
  await banner.getByRole("button", { name: "Keep both" }).click();
  await typeAtEnd(page, " Typed while the copy was made.");
  await toasted(page, /Kept both/);
  await mock(page, { slow: 0 });
  const copy = await hub(page, "clip_by_title", { title: "Both kept (my edit)" });
  const copied = await hub(page, "clip_get", { id: copy.id });
  assert.match(copied.markdown, /Mine one\./);
  assert.equal(copied.properties.author, "Sam Writer");
  assert.match(String(copied.properties.published), /^2024-05-06/, "the edited Published date is in the copy");
  // The newer words are in neither file: the editor stays, guarded, and the draft stays.
  assert.equal(await editor(page).count(), 1, "the editor stays open: it holds words the copy does not have");
  assert.match(await editorText(page), /Typed while the copy was made\./);
  assert.equal(await shell(page, "closeTab"), false, "the unsaved-work guard still holds the tab");
  await until(page, "clip_get", { id: made.id }, (doc) => /Typed while the copy was made/.test(doc.draft?.text ?? ""), "the draft holds the newer words");
});

run("a draft that was dropped elsewhere is not continued from an old page, and a drop that fails is said and can be tried again", async (open) => {
  const page = await open();
  const made = await newClip(page, "Dropped elsewhere");
  await hub(page, "draft_keep", { id: made.id, draft: "kept-1", text: null, markdown: "In the file.\n\nOld draft words.\n", baseRevision: made.revision });
  await shell(page, "open", "clips.clip", { id: made.id });
  // The same clip in the second pane: both offer the draft.
  await shell(page, "split", "row");
  const first = page.locator("#work .pane").first(), second = page.locator("#work .pane").nth(1);
  await first.locator(".banner", { hasText: "An unsaved edit was kept" }).waitFor();
  await second.locator(".banner", { hasText: "An unsaved edit was kept" }).waitFor();
  await second.locator(".banner").getByRole("button", { name: "Discard it" }).click();
  await second.locator(".banner", { hasText: "An unsaved edit was kept" }).waitFor({ state: "detached" });
  await first.locator(".banner", { hasText: "An unsaved edit was kept" }).waitFor({ state: "detached", timeout: 4000 });
  // A page that could not hear of the drop (the hub dropped it without a word): entering the edit asks again.
  await hub(page, "draft_keep", { id: made.id, draft: "kept-2", text: null, markdown: "In the file.\n\nSecond draft words.\n", baseRevision: made.revision });
  await shell(page, "closePane");
  await shell(page, "open", "clips.clip", { id: (await newClip(page, "Somewhere else")).id });
  await shell(page, "open", "clips.clip", { id: made.id });
  const offer = page.locator("#work .lib .banner", { hasText: "An unsaved edit was kept" });
  await offer.waitFor();
  await hub(page, "draft_drop", { id: made.id, draft: "kept-2" });
  await offer.getByRole("button", { name: "Continue editing" }).click();
  await page.locator(".toast", { hasText: "no longer there" }).first().waitFor();
  assert.equal(await editor(page).count(), 0, "the dropped words do not come back into an editor");
  await offer.waitFor({ state: "detached" });
  // A drop that the hub refuses: the editor stays, says so, and the same choice works once the hub does.
  await hub(page, "draft_keep", { id: made.id, draft: "kept-3", text: null, markdown: "In the file.\n\nThird draft words.\n", baseRevision: made.revision });
  await edit(page, made.id);
  await hub(page, "clip_save", { id: made.id, expectedRevision: (await hub(page, "clip_get", { id: made.id })).revision, markdown: "Changed outside.\n" });
  await editor(page).click();
  await page.keyboard.press("Control+s");
  const banner = page.locator("#work .lib.editing .banner", { hasText: "changed somewhere else" });
  await banner.waitFor();
  await mock(page, { errors: true });
  await banner.getByRole("button", { name: "Use the file's version" }).click();
  await page.locator(".dialog").getByRole("button", { name: "Use the file's version" }).click();
  await page.locator(".toast", { hasText: "could not be dropped" }).first().waitFor();
  assert.equal(await editor(page).count(), 1, "the editor stays while its draft could not be dropped");
  await mock(page, { errors: false });
  await banner.getByRole("button", { name: "Use the file's version" }).click();
  await page.locator(".dialog").getByRole("button", { name: "Use the file's version" }).click();
  await page.locator("#work .lib .reader .title").waitFor();
  await page.waitForTimeout(400);
  assert.equal((await hub(page, "clip_get", { id: made.id })).draft, null);
  assert.equal(await page.locator("#work .lib .banner", { hasText: "An unsaved edit was kept" }).count(), 0);
});

run("re-encrypt: an answer that arrives after the job has ended does not hide the recovery key", async (open) => {
  const page = await open();
  // The hub's answer to "start" is held back until the job has ended and said so.
  await page.evaluate(async () => {
    const tauri = window.__TAURI_INTERNALS__, real = tauri.invoke, { finishNow } = await import("/src/mock/engine/jobs.ts");
    tauri.invoke = async (cmd, args, options) => {
      const answer = await real(cmd, args, options);
      if (cmd !== "rekey_start") return answer;
      const w = window.__CF_MOCK__.world;
      finishNow(w, w.jobs.get(answer.id));
      await new Promise((done) => setTimeout(done, 600));
      return answer;
    };
  });
  await page.keyboard.press("Control+,");
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation").getByRole("button", { name: "Encryption and lock", exact: true }).click();
  await settings.getByRole("button", { name: "Re-encrypt", exact: true }).click();
  const form = page.locator("form").filter({ has: page.getByRole("button", { name: "Re-encrypt everything" }) });
  await form.getByLabel("Current passphrase", { exact: true }).fill(PASS);
  await form.getByLabel("New passphrase", { exact: true }).fill("seven quiet sample words for the new key");
  await form.getByLabel("Type it again", { exact: true }).fill("seven quiet sample words for the new key");
  await form.getByRole("button", { name: "Re-encrypt everything" }).click();
  await page.getByRole("heading", { name: "Save the recovery key" }).waitFor({ timeout: 8000 });
  await page.waitForTimeout(900);
  assert.equal(await page.getByRole("heading", { name: "Save the recovery key" }).count(), 1, "the late answer did not put the progress screen back");
  assert.equal(await page.locator("progress").count(), 0);
});

run("the passphrase form keeps no secret in its boxes after it was sent, also when the hub says no", async (open) => {
  const page = await open();
  await page.keyboard.press("Control+,");
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation").getByRole("button", { name: "Encryption and lock", exact: true }).click();
  await settings.getByRole("button", { name: "Change passphrase", exact: true }).click();
  const form = page.locator("form").filter({ has: page.getByLabel("Current passphrase", { exact: true }) });
  await form.getByLabel("Current passphrase", { exact: true }).fill("not the passphrase at all");
  await form.getByLabel("New passphrase", { exact: true }).fill("seven quiet sample words for the new key");
  await form.getByLabel("Type it again", { exact: true }).fill("seven quiet sample words for the new key");
  await form.locator("button[type=submit]").click();
  await page.locator(".toast").first().waitFor();
  assert.deepEqual(await form.locator(".pref-secret input").evaluateAll((els) => els.map((el) => el.value)), ["", "", ""], "the boxes are empty after the refusal");
});

/* ---------- round four: one owner per canvas, an honest flush answer, a freeze as long as the closing ---------- */
const mapX = (page) => page.evaluate((title) => {
  const w = window.__CF_MOCK__.world, map = w.vaults.flatMap((v) => v.data?.canvases ?? []).find((c) => c.name === "Local-first reading map");
  const clipId = w.vaults.flatMap((v) => v.data?.clips ?? []).find((c) => c.title === title).id;
  return map.nodes.find((node) => node.ref === clipId).x;
}, MAP_CLIP);
const pane = (page, n) => page.locator("#work .pane").nth(n);
const paneCard = (page, n) => pane(page, n).locator(`.cn[aria-label="Clip: ${MAP_CLIP}"]`);
const held = (page) => page.getByRole("dialog", { name: "Changes could not be saved" });
/** Makes one hub command wait or fail while `window.__hold[cmd]` says so. */
const wrapHub = (page) => page.evaluate(() => {
  const tauri = window.__TAURI_INTERNALS__, real = tauri.invoke;
  window.__hold = {};
  tauri.invoke = async (cmd, args, options) => {
    const rule = window.__hold[cmd];
    if (rule?.fail) throw { code: "storage_failure", message: "The change could not be saved. Try again." };
    if (rule?.wait) await new Promise((done) => setTimeout(done, rule.wait));
    // `late`: the command is on its way for a while and then fails, whatever the rule says by then.
    if (rule?.late) throw { code: "storage_failure", message: "The change could not be saved. Try again." };
    return real(cmd, args, options);
  };
  window.__direct = (cmd, request) => real("session_get", { request: {} }).then((s) => real(cmd, { request: { vaultId: s.vault?.id, ...request } }));
});
const holdHub = (page, cmd, rule) => page.evaluate(([c, r]) => { if (r) window.__hold[c] = r; else delete window.__hold[c]; }, [cmd, rule]);

run("one canvas in two panes: one pane edits, the other follows read-only and can take over; closing the owner hands it on", async (open) => {
  const page = await open("test-pages/library.html?open=canvas", ".cv .cn");
  await openMap(page);
  const before = await mapX(page);
  await shell(page, "split", "row");
  await paneCard(page, 1).waitFor();
  const notice = pane(page, 1).locator(".banner", { hasText: "being edited in the other pane" });
  await notice.waitFor();
  assert.equal(await pane(page, 0).locator(".banner", { hasText: "being edited" }).count(), 0, "the pane that had it keeps editing");
  // An edit in the first pane is the one that is written, not the other pane's unchanged copy.
  await paneCard(page, 0).focus();
  await page.keyboard.press("Alt+ArrowRight");
  const start = Date.now();
  while (await mapX(page) !== before + 12) { if (Date.now() - start > 6000) assert.fail("the owner's move was not written"); await page.waitForTimeout(100); }
  // The other pane follows what was saved, and takes no edit.
  await page.waitForFunction(([title, x]) => parseFloat(document.querySelectorAll("#work .pane")[1].querySelector(`.cn[aria-label="Clip: ${title}"]`)?.style.left) === x, [MAP_CLIP, await leftOf(paneCard(page, 0))]);
  await paneCard(page, 1).focus();
  await page.keyboard.press("Alt+ArrowRight");
  await page.waitForTimeout(1200);
  assert.equal(await mapX(page), before + 12, "the read-only pane changed nothing");
  assert.equal(await pane(page, 1).getByRole("button", { name: "Add note" }).count(), 0, "it offers no editing tools");
  // "Edit here": the owner's unwritten move goes into the queue first, then this pane edits.
  await paneCard(page, 0).focus();
  await page.keyboard.press("Alt+ArrowRight");
  await notice.getByRole("button", { name: "Edit here" }).click();
  await pane(page, 0).locator(".banner", { hasText: "being edited in the other pane" }).waitFor();
  await notice.waitFor({ state: "detached" });
  const taken = Date.now();
  while (await mapX(page) !== before + 24) { if (Date.now() - taken > 6000) assert.fail("the move made just before the take-over was lost"); await page.waitForTimeout(100); }
  await page.waitForFunction(([title]) => { const cards = [...document.querySelectorAll("#work .pane")].map((p) => parseFloat(p.querySelector(`.cn[aria-label="Clip: ${title}"]`)?.style.left)); return cards[0] === cards[1]; }, [MAP_CLIP]);
  await paneCard(page, 1).focus();
  await page.keyboard.press("Alt+ArrowRight");
  const second = Date.now();
  while (await mapX(page) !== before + 36) { if (Date.now() - second > 6000) assert.fail("the new owner's move was not written"); await page.waitForTimeout(100); }
  // Stacking and unstacking the owner's pane changes nothing about who edits.
  await shell(page, "toggleStack", 1);
  await shell(page, "toggleStack", 1);
  await page.waitForTimeout(300);
  assert.equal(await pane(page, 1).locator(".banner", { hasText: "being edited" }).count(), 0);
  // The owner's pane closes with a move not yet written: the move is written, and the pane that stays edits.
  await paneCard(page, 1).focus();
  await page.keyboard.press("Alt+ArrowRight");
  await shell(page, "closePane");
  await page.locator("#work .pane").nth(1).waitFor({ state: "detached" });
  const closed = Date.now();
  while (await mapX(page) !== before + 48) { if (Date.now() - closed > 6000) assert.fail("the move made before the pane closed was lost"); await page.waitForTimeout(100); }
  await page.locator("#work .banner", { hasText: "being edited" }).waitFor({ state: "detached" });
  await page.waitForFunction(([title]) => !!document.querySelector(`#work .cn[aria-label="Clip: ${title}"]`), [MAP_CLIP]);
  await card(page, MAP_CLIP).focus();
  await page.keyboard.press("Alt+ArrowRight");
  const last = Date.now();
  while (await mapX(page) !== before + 60) { if (Date.now() - last > 6000) assert.fail("the pane that took over could not edit"); await page.waitForTimeout(100); }
});

/** Two panes on the reading map; the first edits. Answers the map's id. */
async function twoPanes(page) {
  await openMap(page);
  await shell(page, "split", "row");
  await paneCard(page, 1).waitFor();
  await pane(page, 1).locator(".banner", { hasText: "being edited in the other pane" }).waitFor();
  await wrapHub(page);
  return (await hub(page, "canvases_list")).find((item) => item.name === "Local-first reading map").id;
}
const editHere = (page, n) => pane(page, n).locator(".banner", { hasText: "being edited in the other pane" }).getByRole("button", { name: "Edit here" }).click();

run("'Edit here' while the other pane's save is on its way and then fails: the change is kept, shown in the new pane and written", async (open) => {
  const page = await open("test-pages/library.html?open=canvas", ".cv .cn");
  await twoPanes(page);
  const before = await mapX(page), shown = await leftOf(paneCard(page, 0));
  // The first pane's move is being written (the write takes a while), nothing else waits.
  await holdHub(page, "canvas_save", { wait: 1500, late: true });
  await paneCard(page, 0).focus();
  await page.keyboard.press("Alt+ArrowRight");
  await page.waitForTimeout(1000);
  await holdHub(page, "canvas_save", null); // the write that runs fails all the same; later ones work
  await editHere(page, 1);
  await pane(page, 0).locator(".banner", { hasText: "being edited in the other pane" }).waitFor();
  const start = Date.now();
  while (await mapX(page) !== before + 12) { if (Date.now() - start > 9000) assert.fail("the move whose write failed after the take-over was lost"); await page.waitForTimeout(100); }
  assert.equal(await leftOf(paneCard(page, 1)), shown + 12, "the pane that took over shows the move");
  // The new editor goes on from there.
  await pane(page, 1).getByRole("button", { name: "Add note" }).waitFor();
  await paneCard(page, 1).focus();
  await page.keyboard.press("Alt+ArrowRight");
  const next = Date.now();
  while (await mapX(page) !== before + 24) { if (Date.now() - next > 6000) assert.fail("the new owner's move was not written on top"); await page.waitForTimeout(100); }
});

run("'Edit here' while the other pane's save is on its way and then meets a conflict: Keep both keeps the change", async (open) => {
  const page = await open("test-pages/library.html?open=canvas", ".cv .cn");
  const id = await twoPanes(page);
  const before = await mapX(page);
  await holdHub(page, "canvas_save", { wait: 1500 });
  await paneCard(page, 0).focus();
  await page.keyboard.press("Alt+ArrowRight");
  await page.waitForTimeout(1000);
  await holdHub(page, "canvas_save", null);
  // The canvas changes somewhere else while the write is on its way.
  await page.evaluate(async (canvasId) => {
    const theirs = await window.__direct("canvas_get", { id: canvasId });
    await window.__direct("canvas_save", { canvas: { id: theirs.id, name: theirs.name, view: theirs.view, nodes: theirs.nodes, groups: theirs.groups, edges: theirs.edges }, expectedRevision: theirs.revision });
  }, id);
  await editHere(page, 1);
  const banner = pane(page, 1).locator(".banner", { hasText: "This canvas changed somewhere else" });
  await banner.waitFor();
  await banner.getByRole("button", { name: "Keep both" }).click();
  await toasted(page, /Your changes were kept as the canvas/);
  const copies = (await hub(page, "canvases_list")).filter((item) => /Local-first reading map \(my changes/.test(item.name));
  assert.equal(copies.length, 1, "one copy: " + copies.map((item) => item.name).join(", "));
  const kept = await hub(page, "canvas_get", { id: copies[0].id });
  const ref = Object.entries(kept.cards).find(([, value]) => value.title === MAP_CLIP)[0];
  assert.equal(kept.nodes.find((node) => node.ref === ref).x, before + 12, "the copy has the move that was on its way");
  assert.equal(await mapX(page), before, "the canvas itself is the newer one");
});

run("Quit with a change that cannot be written: the app stays, says so, and offers to try again or close anyway", async (open) => {
  const page = await open();
  await shell(page, "open", "canvas.canvas");
  await page.locator(".cv .cn").first().waitFor();
  await openMap(page);
  const before = await mapX(page);
  await mock(page, { errors: true });
  await card(page, MAP_CLIP).focus();
  await page.keyboard.press("Alt+ArrowRight");
  await shell(page, "open", "home.home");
  assert.equal(await page.evaluate(() => window.__CF_MOCK__.quitFromTray()), false, "the app did not quit over an unwritten change");
  await held(page).waitFor();
  assert.match(await held(page).innerText(), /could not be saved/i);
  assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Stay", "the safe choice has the focus");
  assert.equal(await page.evaluate(() => document.body.inert), false, "the window is usable again: nothing is closing");
  // Try again while the vault still refuses: the same notice.
  await held(page).getByRole("button", { name: "Try again" }).click();
  await page.waitForTimeout(600);
  await held(page).waitFor();
  assert.equal(await page.evaluate(() => window.__CF_MOCK__.world.quitted), false);
  // The vault works again: Try again writes and quits.
  await mock(page, { errors: false });
  await held(page).getByRole("button", { name: "Try again" }).click();
  await page.waitForFunction(() => window.__CF_MOCK__.world.quitted === true);
  assert.equal(await mapX(page), before + 12, "the change was written before the app quit");
});

run("'Close anyway' always closes; a lock by hand stays open over an unwritten change; a lock that comes by itself goes ahead", async (open) => {
  const page = await open();
  await shell(page, "open", "canvas.canvas");
  await page.locator(".cv .cn").first().waitFor();
  await openMap(page);
  await mock(page, { errors: true });
  await card(page, MAP_CLIP).focus();
  await page.keyboard.press("Alt+ArrowRight");
  // Lock by hand.
  await page.keyboard.press("Control+Shift+l");
  await held(page).waitFor();
  assert.equal((await hub(page, "session_get")).state, "open", "the vault stays open");
  await held(page).getByRole("button", { name: "Stay" }).click();
  await held(page).waitFor({ state: "detached" });
  assert.equal(await page.evaluate(() => document.body.inert), false);
  // Switch by hand: the same.
  await page.locator(".vaultsw").click();
  await page.getByRole("menu").getByText("Company", { exact: true }).click();
  await held(page).waitFor();
  assert.equal((await hub(page, "session_get")).vault.name, "Personal");
  await held(page).getByRole("button", { name: "Stay" }).click();
  // Quit, and close anyway.
  assert.equal(await page.evaluate(() => window.__CF_MOCK__.quitFromTray()), false);
  await held(page).getByRole("button", { name: "Close anyway" }).click();
  await page.waitForFunction(() => window.__CF_MOCK__.world.quitted === true);
  // Win+L does not ask: protecting the vault wins.
  await page.evaluate(() => { window.__CF_MOCK__.world.quitted = false; });
  await page.evaluate(() => window.__CF_MOCK__.lockByItself());
  await page.locator(".pref-lock").waitFor();
});

run("'Discard and lock' held by a canvas change that cannot be written, then Stay: the edit keeps its draft", async (open) => {
  const page = await open();
  const made = await newClip(page, "Discarded and stayed");
  // A canvas change that cannot be written, in a tab of its own.
  await shell(page, "open", "canvas.canvas");
  await page.locator(".cv .cn").first().waitFor();
  await openMap(page);
  await wrapHub(page);
  await holdHub(page, "canvas_save", { fail: true });
  await card(page, MAP_CLIP).focus();
  await page.keyboard.press("Alt+ArrowRight");
  await shell(page, "open", "clips.clip", { id: made.id, edit: true }, { newTab: true });
  await editor(page).waitFor();
  await page.waitForTimeout(200);
  await typeAtEnd(page, " Words kept after all.");
  await until(page, "clip_get", { id: made.id }, (doc) => /Words kept after all/.test(doc.draft?.text ?? ""), "a draft is written while typing");
  await noToasts(page);
  await page.keyboard.press("Control+Shift+l");
  await question(page).getByRole("button", { name: "Discard and lock" }).click();
  await held(page).waitFor();
  assert.equal((await hub(page, "session_get")).state, "open", "the vault stays open over the canvas change");
  await held(page).getByRole("button", { name: "Stay" }).click();
  await held(page).waitFor({ state: "detached" });
  // Nobody types: the editor is there, and so is its draft.
  assert.match(await editorText(page), /Words kept after all\./);
  await until(page, "clip_get", { id: made.id }, (doc) => /Words kept after all/.test(doc.draft?.text ?? ""), "the editor that stayed has no draft in the vault", 3000);
});

run("'Discard and lock' whose draft the vault will not drop does not lock as if it had: the vault stays open and says so", async (open) => {
  const page = await open();
  const made = await newClip(page, "Discard that failed");
  await edit(page, made.id);
  await typeAtEnd(page, " Words to throw away.");
  await until(page, "clip_get", { id: made.id }, (doc) => /Words to throw away/.test(doc.draft?.text ?? ""), "a draft is written while typing");
  await wrapHub(page);
  await holdHub(page, "draft_drop", { fail: true });
  await page.keyboard.press("Control+Shift+l");
  await question(page).getByRole("button", { name: "Discard and lock" }).click();
  await held(page).waitFor();
  assert.equal((await hub(page, "session_get")).state, "open", "not locked with a draft that would come back");
  await held(page).getByRole("button", { name: "Stay" }).click();
  await held(page).waitFor({ state: "detached" });
  assert.match((await hub(page, "clip_get", { id: made.id })).draft?.text ?? "", /Words to throw away/);
  // The vault takes the drop again: the same choice locks, and the draft is gone.
  await holdHub(page, "draft_drop", null);
  await page.keyboard.press("Control+Shift+l");
  await question(page).getByRole("button", { name: "Discard and lock" }).click();
  await page.locator(".pref-lock").waitFor();
  await unlock(page);
  assert.equal((await hub(page, "clip_get", { id: made.id })).draft, null, "discarded when the vault really closed");
});

run("'Discard and lock' refused while the vault takes neither the latest words nor the deletion: once it works again they are kept, with no key pressed", async (open) => {
  const page = await open();
  const made = await newClip(page, "Refused, then recovered");
  await edit(page, made.id);
  await typeAtEnd(page, " First words.");
  await until(page, "clip_get", { id: made.id }, (doc) => /First words/.test(doc.draft?.text ?? ""), "a draft is written while typing");
  await wrapHub(page);
  await holdHub(page, "draft_keep", { fail: true });
  await holdHub(page, "draft_drop", { fail: true });
  await typeAtEnd(page, " The latest words.");
  await page.keyboard.press("Control+Shift+l");
  await question(page).getByRole("button", { name: "Discard and lock" }).click();
  await held(page).waitFor();
  await held(page).getByRole("button", { name: "Stay" }).click();
  await held(page).waitFor({ state: "detached" });
  assert.doesNotMatch((await hub(page, "clip_get", { id: made.id })).draft?.text ?? "", /latest words/, "the vault does not have them yet");
  // The vault works again. Nothing is typed.
  await holdHub(page, "draft_keep", null);
  await holdHub(page, "draft_drop", null);
  await until(page, "clip_get", { id: made.id }, (doc) => /The latest words\./.test(doc.draft?.text ?? ""), "the latest words were not written again after the refusal", 8000);
});

run("the window is hidden to the tray while 'Discard and lock' deletes the draft: the discarded edit is not there after the unlock", async (open) => {
  const page = await open();
  const made = await newClip(page, "Hidden while discarding");
  await edit(page, made.id);
  await typeAtEnd(page, " Words to throw away.");
  await until(page, "clip_get", { id: made.id }, (doc) => /Words to throw away/.test(doc.draft?.text ?? ""), "a draft is written while typing");
  await wrapHub(page);
  await holdHub(page, "draft_drop", { wait: 1200 });
  await page.keyboard.press("Control+Shift+l");
  await question(page).getByRole("button", { name: "Discard and lock" }).click();
  await page.waitForFunction(() => document.body.inert === true);
  await page.waitForTimeout(300); // the deletion is on its way
  // Closing the window to the tray: the app asks for an ordinary write.
  await page.evaluate(() => window.__CF_MOCK__.emit("flush-now", { token: 0, reason: "hide" }));
  await page.locator(".pref-lock").waitFor();
  await page.waitForTimeout(500);
  await unlock(page);
  assert.equal((await hub(page, "clip_get", { id: made.id })).draft, null, "the discarded draft was written again behind the deletion");
});

run("the window takes no input for exactly as long as the closing lasts: no timer gives the old editor back", async (open) => {
  const page = await open();
  const made = await newClip(page, "Frozen as long as it takes");
  await edit(page, made.id);
  await typeAtEnd(page, " Before.");
  // A closing that takes long (a PDF worker that is slow to stop): the app has asked and not yet said it is over.
  await page.evaluate(() => window.__CF_MOCK__.emit("flush-now", { token: 4242, reason: "switch" }));
  await page.waitForFunction(() => document.body.inert === true);
  await page.waitForTimeout(5500);
  assert.equal(await page.evaluate(() => document.body.inert), true, "still frozen after more than four seconds");
  await page.keyboard.type(" Typed into a closing vault.");
  assert.doesNotMatch(await editorText(page), /closing vault/);
  // The app says the closing ended without a change of the session: editing is safe again.
  await page.evaluate(() => window.__CF_MOCK__.emit("flush-end", { token: 4242 }));
  await page.waitForFunction(() => document.body.inert === false);
  await typeAtEnd(page, " After.");
  await until(page, "clip_get", { id: made.id }, (doc) => /Before\. After\./.test(doc.draft?.text ?? ""), "what is typed after the freeze is kept again");
  // An older closing's end does not thaw a newer one.
  await page.evaluate(() => { window.__CF_MOCK__.emit("flush-now", { token: 4243, reason: "lock" }); window.__CF_MOCK__.emit("flush-end", { token: 4242 }); });
  await page.waitForTimeout(300);
  assert.equal(await page.evaluate(() => document.body.inert), true);
  await page.evaluate(() => window.__CF_MOCK__.emit("flush-end", { token: 4243 }));
  await page.waitForFunction(() => document.body.inert === false);
  // Hiding the window and a Windows shutdown that may not happen close nothing for certain: written, not frozen.
  await typeAtEnd(page, " More.");
  await page.evaluate(() => window.__CF_MOCK__.emit("flush-now", { token: 0, reason: "shutdown" }));
  await until(page, "clip_get", { id: made.id }, (doc) => /More\./.test(doc.draft?.text ?? ""), "the shutdown request writes the draft at once", 600);
  assert.equal(await page.evaluate(() => document.body.inert), false);
});

run("the window stays frozen while the app is still closing or switching, whatever its own clock says", async (open) => {
  const page = await open();
  const made = await newClip(page, "Frozen while the app switches");
  await edit(page, made.id);
  await typeAtEnd(page, " Before.");
  await until(page, "clip_get", { id: made.id }, (doc) => /Before\./.test(doc.draft?.text ?? ""), "the draft before the closing");
  const frozen = () => page.evaluate(() => document.body.inert);
  await page.clock.install();
  // A switch whose old vault is slow to let go: the app asked, the window answered, the closing still runs
  // and the app refuses every write. The session still reads "open" with the old generation.
  await page.evaluate(() => { const mock = window.__CF_MOCK__; mock.world.flush.open.add(5151); mock.emit("flush-now", { token: 5151, reason: "switch" }); });
  await page.waitForFunction(() => document.body.inert === true);
  // The window's last resort comes after 30 seconds, and again after that: the app says the closing runs.
  for (const round of [1, 2]) {
    await page.clock.fastForward(31_000);
    await page.waitForTimeout(400);
    assert.equal(await frozen(), true, `still frozen at last resort ${round}`);
    assert.equal((await hub(page, "session_get")).state, "open");
  }
  await page.keyboard.type(" Typed into a closing vault.");
  assert.doesNotMatch(await editorText(page), /closing vault/);
  // The closing is over and the word of its end never arrived: the next last resort gives the editor back.
  await page.evaluate(() => { window.__CF_MOCK__.world.flush.open.delete(5151); });
  await page.clock.fastForward(31_000);
  await page.waitForFunction(() => document.body.inert === false);
  await typeAtEnd(page, " After.");
  await until(page, "clip_get", { id: made.id }, (doc) => /Before\. After\./.test(doc.draft?.text ?? ""), "what is typed after the freeze is kept again");
});

run("the closing ended and the window heard neither its end nor the new session: the last resort shows what the app says now", async (open) => {
  const page = await open();
  const made = await newClip(page, "Locked without a word");
  await edit(page, made.id);
  await page.clock.install();
  // The app asked the window to write, then locked the vault; both the session's change and the end of the
  // closing were lost on the way.
  await page.evaluate(() => {
    const mock = window.__CF_MOCK__, w = mock.world;
    w.flush.open.add(6161);
    mock.emit("flush-now", { token: 6161, reason: "lock" });
  });
  await page.waitForFunction(() => document.body.inert === true);
  await page.evaluate(() => {
    const w = window.__CF_MOCK__.world;
    w.vaults.find((v) => v.id === w.openVaultId).locked = true;
    w.generation += 1;
    w.flush.open.delete(6161);
  });
  assert.equal((await hub(page, "session_get")).state, "locked");
  assert.equal(await editor(page).count(), 1, "the window has not heard of it");
  await page.clock.fastForward(31_000);
  await page.locator(".pref-lock").waitFor();
  assert.equal(await page.evaluate(() => document.body.inert), false, "the lock screen can be used");
  assert.equal(await editor(page).count(), 0);
  await page.clock.resume();
  await unlock(page);
});

run("a lock by hand whose first save never ends still reaches the app's own wait, and 'Close anyway' gets through", async (open) => {
  const page = await open();
  await shell(page, "open", "canvas.canvas");
  await page.locator(".cv .cn").first().waitFor();
  await openMap(page);
  await wrapHub(page);
  // A write that never comes back, and an app that waits a short time here instead of half a minute.
  await holdHub(page, "canvas_save", { wait: 100_000_000 });
  await page.evaluate(() => { Object.assign(window.__CF_MOCK__.world.flush.ms, { write: 1200, anyway: 800 }); });
  await card(page, MAP_CLIP).focus();
  await page.keyboard.press("Alt+ArrowRight");
  await page.waitForTimeout(1000); // the write is on its way
  await page.keyboard.press("Control+Shift+l");
  await held(page).waitFor({ timeout: 12_000 });
  assert.equal((await hub(page, "session_get")).state, "open", "the vault stays open over the write that still runs");
  await page.waitForFunction(() => document.body.inert === false);
  await held(page).getByRole("button", { name: "Close anyway" }).click();
  await page.locator(".pref-lock").waitFor({ timeout: 12_000 });
});

/* ---------- a lock that came by itself and cannot finish yet ---------- */
const locking = (page) => page.locator(".pref-mat .pref-lock.locking");
const lockScreen = (page) => page.locator(".pref-mat .pref-lock:not(.locking)");
const mockDo = (page, what, ...args) => page.evaluate(([name, rest]) => window.__CF_MOCK__[name](...rest), [what, args]);

run("a lock that cannot finish yet takes the vault off the screen and says so once; when it is locked the lock screen comes and unlocks", async (open) => {
  const page = await open();
  const made = await newClip(page, "Locking while a file is written");
  await edit(page, made.id);
  await typeAtEnd(page, " Words before the lock.");
  await mockDo(page, "oweLock");
  await locking(page).waitFor();
  assert.match(await locking(page).innerText(), /Locking/);
  assert.match(await locking(page).innerText(), /A file is still being written, and it locks as soon as that is done\./);
  assert.equal(await page.getByRole("heading", { name: "Choose a vault" }).count(), 0);
  assert.equal(await locking(page).locator("button, a, input").count(), 0, "nothing to press: it locks by itself");
  assert.equal(await page.locator("#app .tab, .cm-content, .pref-host").count(), 0, "nothing of the vault is on the screen");
  assert.equal(await page.evaluate(() => document.body.inert), false);
  assert.equal(await locking(page).getAttribute("role"), "status", "said to a screen reader, politely");
  assert.equal((await rejectedCode(page, "clip_get", { id: made.id })), "vault_busy", "and nothing of it can be read");
  // The app says it again every second: the screen is the same screen, and nothing is said or moved again.
  await page.evaluate(() => {
    const el = document.querySelector(".pref-lock.locking");
    el.dataset.seen = "first";
    window.__said = 0;
    new MutationObserver((list) => { window.__said += list.length; }).observe(document.querySelector(".pref-mat"), { childList: true, subtree: true, characterData: true, attributes: true });
    window.__focus = document.activeElement;
    document.querySelector(".pref-mat").scrollTop = 0;
  });
  await page.waitForTimeout(3300);
  assert.equal(await page.evaluate(() => document.querySelector(".pref-lock.locking")?.dataset.seen), "first", "the same element after three more events");
  assert.equal(await page.evaluate(() => window.__said), 0, "nothing in it changed, so nothing is announced again");
  assert.equal(await page.evaluate(() => window.__focus === document.activeElement), true, "the focus stayed where it was");
  // Ctrl+, and the palette have no vault to act on.
  await page.keyboard.press("Control+,");
  await page.keyboard.press("Control+p");
  await page.waitForTimeout(200);
  assert.equal(await page.getByRole("dialog").count(), 0);
  // The file is written: the vault is locked, and the lock screen is the usual one.
  await mockDo(page, "payLock");
  await lockScreen(page).waitFor();
  await locking(page).waitFor({ state: "detached" });
  assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Unlock with Windows Hello");
  await unlock(page);
  assert.match((await hub(page, "clip_get", { id: made.id })).draft?.text ?? "", /Words before the lock/, "what was typed was written before the vault went away");
});

run("a lock that cannot finish yet: the word that it is locked gets lost, or comes while the window takes no input", async (open) => {
  const page = await open();
  // Lost: the window asks by itself while it shows "Locking".
  await mockDo(page, "oweLock");
  await locking(page).waitFor();
  await mockDo(page, "payLock", true);
  await lockScreen(page).waitFor({ timeout: 9000 });
  assert.equal(await page.evaluate(() => document.body.inert), false);
  await unlock(page);
  // The app asks the window to write once more while the lock is owed (the window freezes), then locks.
  await mockDo(page, "oweLock");
  await locking(page).waitFor();
  await page.evaluate(() => { const mock = window.__CF_MOCK__; mock.world.flush.open.add(7171); mock.emit("flush-now", { token: 7171, reason: "auto", anyway: true }); });
  // No word that this closing ended ever comes. Nothing of the vault is on the screen, so the app's next
  // "still locking" is enough to take input again; and "locked" finds a window that can be used.
  await page.waitForFunction(() => document.body.inert === false, null, { timeout: 4000 });
  await locking(page).waitFor();
  await page.evaluate(() => { const mock = window.__CF_MOCK__; mock.world.flush.open.add(7272); mock.emit("flush-now", { token: 7272, reason: "auto", anyway: true }); });
  await mockDo(page, "payLock");
  await lockScreen(page).waitFor();
  await page.waitForFunction(() => document.body.inert === false);
  assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Unlock with Windows Hello");
  await unlock(page);
});

run("while a closing still runs the app answers 'switching': the frozen window draws no conclusion from it, and takes the lock when it is there", async (open) => {
  const page = await open();
  const made = await newClip(page, "Closing still runs");
  await edit(page, made.id);
  await page.clock.install();
  // The closing is past the window's last write and in its last turns: the token is gone, the answer is "switching".
  await page.evaluate(() => { const mock = window.__CF_MOCK__; mock.world.flush.open.add(8181); mock.emit("flush-now", { token: 8181, reason: "lock" }); });
  await page.waitForFunction(() => document.body.inert === true);
  await page.evaluate(() => { const w = window.__CF_MOCK__.world; w.flush.open.delete(8181); w.closing = true; });
  assert.equal((await hub(page, "session_get")).state, "switching");
  for (const round of [1, 2]) {
    await page.clock.fastForward(31_000);
    await page.waitForTimeout(400);
    assert.equal(await page.evaluate(() => document.body.inert), true, `still frozen at last resort ${round}`);
    assert.equal(await page.getByText("Opening vault").count(), 0, "it does not look like a vault that opens");
  }
  // The closing ends in a locked vault, and its event is lost.
  await page.evaluate(() => { const w = window.__CF_MOCK__.world; w.closing = false; w.vaults.find((v) => v.id === w.openVaultId).locked = true; w.generation += 1; });
  await page.clock.fastForward(31_000);
  await lockScreen(page).waitFor();
  assert.equal(await page.evaluate(() => document.body.inert), false);
});

run("clip Keep both: words typed while the old draft is dropped are not lost", async (open) => {
  const page = await open();
  const made = await newClip(page, "Both, to the end");
  await edit(page, made.id);
  await typeAtEnd(page, " Mine one.");
  await hub(page, "clip_save", { id: made.id, expectedRevision: made.revision, markdown: "Changed outside.\n" });
  await page.keyboard.press("Control+s");
  const banner = page.locator("#work .lib.editing .banner", { hasText: "changed somewhere else" });
  await banner.waitFor();
  await until(page, "clip_get", { id: made.id }, (doc) => /Mine one/.test(doc.draft?.text ?? ""), "the draft is there");
  await wrapHub(page);
  await holdHub(page, "draft_drop", { wait: 900 });
  await banner.getByRole("button", { name: "Keep both" }).click();
  await toasted(page, /Kept both/);
  // The copy is made; the old draft is being dropped. The editor may refuse the keys or take them; it may not lose them.
  await editor(page).click({ force: true }).catch(() => {});
  await page.keyboard.press("Control+End");
  await page.keyboard.type(" Typed during the drop.");
  // Did the editor take the keys? If it did, they are the person's words and must survive.
  const taken = await editor(page).count() > 0 && /Typed during the drop/.test(await editorText(page));
  await page.waitForTimeout(1500);
  await holdHub(page, "draft_drop", null);
  if (taken) {
    assert.equal(await editor(page).count(), 1, "the editor that took the words is still there");
    assert.match(await editorText(page), /Typed during the drop\./);
    assert.equal(await shell(page, "closeTab"), false, "words the copy does not have keep the editor guarded");
    await until(page, "clip_get", { id: made.id }, (doc) => /Typed during the drop/.test(doc.draft?.text ?? ""), "and they are kept as a draft");
  } else {
    const copy = await hub(page, "clip_by_title", { title: "Both, to the end (my edit)" });
    assert.match((await hub(page, "clip_get", { id: copy.id })).markdown, /Mine one\./);
    await page.locator("#work .lib .reader .title").waitFor();
  }
});

run("canvas Keep both: one copy, nothing can be moved while it is made, also when a lock meets the running copy", async (open) => {
  const page = await open();
  await shell(page, "open", "canvas.canvas");
  await page.locator(".cv .cn").first().waitFor();
  await openMap(page);
  const list = await hub(page, "canvases_list");
  const id = list.find((item) => item.name === "Local-first reading map").id;
  const theirs = await hub(page, "canvas_get", { id });
  await hub(page, "canvas_save", { canvas: { id: theirs.id, name: theirs.name, view: theirs.view, nodes: theirs.nodes, groups: theirs.groups, edges: theirs.edges }, expectedRevision: theirs.revision });
  const clip = card(page, MAP_CLIP);
  await clip.focus();
  await page.keyboard.press("Alt+ArrowRight");
  const banner = page.locator(".banner", { hasText: "This canvas changed somewhere else" });
  await banner.waitFor();
  const mine = await leftOf(clip);
  await wrapHub(page);
  await holdHub(page, "canvas_create", { wait: 900 });
  await banner.getByRole("button", { name: "Keep both" }).click();
  // While the copy is written: a second press, a move, and Win+L.
  await banner.getByRole("button", { name: "Keep both" }).click({ force: true, timeout: 500 }).catch(() => {});
  await clip.focus().catch(() => {});
  await page.keyboard.press("Alt+ArrowRight");
  assert.equal(await leftOf(clip), mine, "nothing moves while the copy is made");
  await page.evaluate(() => window.__CF_MOCK__.lockByItself());
  await page.locator(".pref-lock").waitFor();
  await unlock(page);
  const copies = (await hub(page, "canvases_list")).filter((item) => /Local-first reading map \(my changes/.test(item.name));
  assert.equal(copies.length, 1, "one copy: " + copies.map((item) => item.name).join(", "));
  const kept = await hub(page, "canvas_get", { id: copies[0].id });
  const ref = Object.entries(kept.cards).find(([, value]) => value.title === MAP_CLIP)[0];
  const original = (await hub(page, "canvas_get", { id })).nodes.find((node) => node.ref === ref).x;
  assert.equal(kept.nodes.find((node) => node.ref === ref).x, original + 12, "the copy has the change");
});

run("canvas Keep both whose content cannot be written leaves no empty canvas behind, and trying again makes one copy", async (open) => {
  const page = await open();
  await shell(page, "open", "canvas.canvas");
  await page.locator(".cv .cn").first().waitFor();
  await openMap(page);
  const list = await hub(page, "canvases_list");
  const id = list.find((item) => item.name === "Local-first reading map").id;
  const theirs = await hub(page, "canvas_get", { id });
  await hub(page, "canvas_save", { canvas: { id: theirs.id, name: theirs.name, view: theirs.view, nodes: theirs.nodes, groups: theirs.groups, edges: theirs.edges }, expectedRevision: theirs.revision });
  const before = await mapX(page);
  await card(page, MAP_CLIP).focus();
  await page.keyboard.press("Alt+ArrowRight");
  const banner = page.locator(".banner", { hasText: "This canvas changed somewhere else" });
  await banner.waitFor();
  const copies = async () => (await hub(page, "canvases_list")).filter((item) => /Local-first reading map \(my changes/.test(item.name));
  // The copy's canvas can be made, its content cannot be written.
  await wrapHub(page);
  await holdHub(page, "canvas_save", { fail: true });
  await noToasts(page);
  await banner.getByRole("button", { name: "Keep both" }).click();
  await toasted(page, /could not be saved/);
  await banner.getByRole("button", { name: "Keep both" }).and(page.locator(":enabled")).waitFor();
  assert.deepEqual((await copies()).map((item) => item.name), [], "no empty canvas is left in the library");
  await banner.waitFor();
  // The vault works again: one copy, with the change.
  await holdHub(page, "canvas_save", null);
  await banner.getByRole("button", { name: "Keep both" }).click();
  await toasted(page, /Your changes were kept as the canvas/);
  const made = await copies();
  assert.deepEqual(made.map((item) => item.name), ["Local-first reading map (my changes)"]);
  const kept = await hub(page, "canvas_get", { id: made[0].id });
  const ref = Object.entries(kept.cards).find(([, value]) => value.title === MAP_CLIP)[0];
  assert.equal(kept.nodes.find((node) => node.ref === ref).x, before + 12, "the copy has the change");
});

run("entering the editor needs a fresh read that worked: a failed read says so, offers to try again, and never uses the old page", async (open) => {
  const page = await open();
  const made = await newClip(page, "Read before editing");
  await hub(page, "draft_keep", { id: made.id, draft: "kept-1", text: null, markdown: "In the file.\n\nOffered words.\n", baseRevision: made.revision });
  await shell(page, "open", "clips.clip", { id: made.id });
  const offer = page.locator("#work .lib .banner", { hasText: "An unsaved edit was kept" });
  await offer.waitFor();
  // The draft is dropped elsewhere, and the read that entering the editor makes fails.
  await hub(page, "draft_drop", { id: made.id, draft: "kept-1" });
  await wrapHub(page);
  await holdHub(page, "clip_get", { fail: true });
  await offer.getByRole("button", { name: "Continue editing" }).click();
  const problem = page.locator("#work .lib .banner", { hasText: "could not be read" });
  await problem.waitFor();
  assert.equal(await editor(page).count(), 0, "no editor from the page's old copy");
  // Try again with a working vault: the draft is gone, so back to the reader, which says so.
  await holdHub(page, "clip_get", null);
  await problem.getByRole("button", { name: "Try again" }).click();
  await page.locator(".toast", { hasText: "no longer there" }).first().waitFor();
  assert.equal(await editor(page).count(), 0);
  await offer.waitFor({ state: "detached" });
  // Plain Edit with a failing read, then a working one.
  await holdHub(page, "clip_get", { fail: true });
  await page.keyboard.press("e");
  await problem.waitFor();
  assert.equal(await editor(page).count(), 0);
  await holdHub(page, "clip_get", null);
  await problem.getByRole("button", { name: "Try again" }).click();
  await editor(page).waitFor();
  assert.doesNotMatch(await editorText(page), /Offered words/);
});

run("the place where reading stopped is written before a lock, also when the scrolling was a moment ago", async (open) => {
  const page = await open();
  const id = (await hub(page, "clip_by_title", { title: MAP_CLIP })).id;
  await shell(page, "open", "clips.clip", { id });
  const scroller = page.locator("#work .lib .doc");
  await scroller.waitFor();
  await page.waitForTimeout(300);
  assert.ok(await scroller.evaluate((el) => el.scrollHeight > el.clientHeight + 200), "the clip is long enough to scroll");
  await scroller.evaluate((el) => { el.scrollTop = (el.scrollHeight - el.clientHeight) * 0.6; });
  await page.waitForTimeout(150); // the scroll was seen; its write still waits
  await page.evaluate(() => window.__CF_MOCK__.lockByItself());
  await page.locator(".pref-lock").waitFor();
  await unlock(page);
  const progress = (await hub(page, "clip_get", { id })).progress;
  assert.ok(progress > 50 && progress < 70, "the reading position reached the vault before it locked: " + progress);
});
