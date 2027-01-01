// The whole window in a real browser: headless Edge through playwright-core on `/`, the real entry
// (src/main.tsx: the vault gate around the frame with the pages of every part), against the mock
// backend (src/mock). The parts have their own tests on their own dev pages; this file proves the join:
// first run, the frame with every part in it, paths that cross parts, settings, lock, vault switch,
// theme and long Arabic names. It starts its own Vite server in mock mode and closes what it opened.
// Scenarios are independent (own browser context, own mock), so four run at a time.
//
// It also walks to every screen of the design (plan/design/obsidian-round-2/fable) the way the design
// reaches it and saves test/shots/reach-<screen>.png (light, 1440x900); test/REACH.md is the table.
//
// Errors: every scenario ends by asserting that the page threw nothing and logged no console error.
import assert from "node:assert/strict";
import { mkdirSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { after, before, describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { createServer } from "vite";
import { painted, preparing, slowPages } from "./sheets.mjs";
import { twice } from "./twice.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const shots = resolve(here, "shots");
const PASS = "correct horse battery staple notes";
const NEW_PASS = "four quiet sample words for testing";
const CLIP = "Your files should outlive the app";
const ARTICLE = "What borrow checking teaches about ownership";
let server, browser, base;

before(async () => {
  mkdirSync(shots, { recursive: true });
  server = await createServer({ root: resolve(here, ".."), mode: "mock", logLevel: "silent", cacheDir: "node_modules/.vite-app-ui-test", server: { port: 1466, strictPort: false, hmr: false } });
  await server.listen();
  base = `http://localhost:${server.config.server.port}`;
  browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
  // The first load makes Vite prepare its modules; later ones are quick.
  const warm = await browser.newPage();
  await warm.goto(`${base}/`, { timeout: 120_000 });
  await warm.waitForSelector("#app .tab", { timeout: 120_000 });
  await warm.close();
}, { timeout: 240_000 });
after(async () => { await browser?.close(); await server?.close(); });

/** Opens the app. `ready` is what must be there before the scenario starts: a tab, or the gate's own screen. */
async function open(errors, query = "", { size = { width: 1440, height: 900 }, ready = "#app .tab", init } = {}) {
  const context = await browser.newContext({ viewport: size, colorScheme: "light", permissions: ["clipboard-read", "clipboard-write"] });
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  // Loading the page from the unbundled dev server is setup, not what is tested: it keeps the usual limit.
  page.setDefaultNavigationTimeout(30_000);
  page.on("pageerror", (error) => errors.push("pageerror: " + String(error)));
  page.on("console", (message) => {
    if (message.type() !== "error") return;
    errors.push(`console: ${message.text()} (${message.location().url ?? ""})`);
  });
  if (init) await page.addInitScript(init);
  await page.goto(`${base}/${query}`);
  await page.waitForSelector(ready);
  await page.waitForTimeout(300);
  return page;
}
const scenarios = [];
const run = (name, fn, timeout = 120_000) => scenarios.push([name, fn, timeout]);
function register([name, fn, timeout]) {
  it(name, { timeout: timeout * 2 }, () => twice(async () => {
    let page;
    const errors = [];
    const give = async (...args) => (page = await open(errors, ...args));
    try { await fn(give); assert.deepEqual(errors, [], "no errors in the page"); } finally { await page?.context().close().catch(() => {}); }
  }, name));
}

/* ---------- small helpers ---------- */
/** A picture for test/REACH.md. Waits for dialogs to finish fading in. */
const shot = async (page, screen, settle = 400) => { await page.waitForTimeout(settle); await page.screenshot({ path: resolve(shots, `reach-${screen}.png`) }); };
const hub = (page, cmd, request = {}) => page.evaluate(async ([c, r]) => {
  const i = window.__TAURI_INTERNALS__, s = await i.invoke("session_get", { request: {} });
  return i.invoke(c, { request: { vaultId: s.vault?.id, ...r } });
}, [cmd, request]);
const view = (page) => page.locator("#work .pane:not(.unfocused) .pane-body, #work .pane-body").first().getAttribute("data-view");
const isView = (page, id) => page.locator(`#work .pane-body[data-view="${id}"]`).first().waitFor();
const tabs = async (page) => (await page.locator("#work .tab .t").allInnerTexts()).map((text) => text.trim());
const ribbon = (page, name) => page.locator(`#ribbon button[aria-label^="${name}"]`).first();
const dialog = (page, name) => page.getByRole("dialog", { name });
const menuItem = (page, name) => page.getByRole("menu").locator(".mi", { hasText: name }).first();
const waitToast = (page, text) => page.locator(".toast", { hasText: text }).first().waitFor();
const clean = (text) => text.replace(/\s+/g, " ").trim();
const text = async (page, selector) => clean(await page.locator(selector).first().innerText());
const button = (page, name) => page.getByRole("button", { name, exact: true });
const vaultMenu = async (page, name) => { await page.locator(".vaultsw").click(); await page.getByRole("menu").getByText(name, { exact: true }).click(); };
const vaultIs = (page, name) => page.locator(".vaultsw", { hasText: name }).waitFor();
const section = async (page, name) => {
  await page.locator(".pref-window nav button", { hasText: new RegExp(`^${name}$`) }).click();
  await page.locator(".pref-main h2", { hasText: new RegExp(`^${name}$`) }).waitFor();
};
const closeSettings = async (page) => { await button(page, "Close settings").click(); await dialog(page, "Settings").waitFor({ state: "detached" }); };
const openClipFromHome = async (page, title = CLIP) => {
  await page.locator(`#work .card[aria-label="${title}"]`).first().click();
  await isView(page, "clips.clip");
  await page.locator("#work .reader .title", { hasText: title }).waitFor();
};
const unlock = async (page, passphrase = PASS) => {
  if (await button(page, "Use the passphrase").isVisible()) await button(page, "Use the passphrase").click();
  await page.getByLabel("Passphrase", { exact: true }).fill(passphrase);
  await button(page, "Unlock").click();
};
/** Clips that waited behind the lock are shown after unlocking; this puts the list away. */
const closeWaiting = async (page) => {
  const waiting = dialog(page, "Clips saved while locked");
  if (await waiting.count()) { await waiting.getByRole("button", { name: "Close" }).click(); await waiting.waitFor({ state: "detached" }); }
};
/** Brightness of a colour of an element, 0 (black) to 1 (white). */
const tone = (page, selector, property) => page.locator(selector).first().evaluate((el, prop) => {
  let node = el, value = getComputedStyle(node)[prop];
  // A see-through background shows the one behind it.
  while (prop === "backgroundColor" && /rgba\(.*, 0\)|transparent/.test(value) && node.parentElement) { node = node.parentElement; value = getComputedStyle(node)[prop]; }
  const [r, g, b] = value.match(/[\d.]+/g).map(Number);
  return (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255;
}, property);

/* ---------- first run ---------- */
run("first run: setup shows before the frame and ends in an open encrypted vault on Home", async (open) => {
  const page = await open("?mock=firstRun", { ready: ".pref-wizard" });
  assert.equal(await page.locator("#app, #ribbon, #left, #status").count(), 0, "no frame behind the setup");
  assert.deepEqual((await page.locator(".pref-stage b").allInnerTexts()), ["Choose your vault", "Set a passphrase", "Save the recovery key", "Connect your browser", "Follow a site", "Make your first clip"]);
  assert.equal(await text(page, ".pref-step [role=status]"), "Step 1 of 6");
  assert.ok(await button(page, "Continue").isDisabled(), "a vault folder is required");
  await shot(page, "d-setup");
  await page.evaluate(() => window.__CF_MOCK__.pick({ folder: "D:/made-up/new" }));
  await button(page, "Create a new folder").click();
  await button(page, "Continue").click();
  await page.getByLabel("Passphrase", { exact: true }).fill(NEW_PASS);
  await page.getByLabel("Type it again", { exact: true }).fill(NEW_PASS);
  await page.getByRole("checkbox", { name: /understand/ }).click();
  await shot(page, "d-setup-2-passphrase");
  await button(page, "Create encrypted vault").click();
  const key = await page.locator(".pref-key code").innerText();
  assert.match(key, /^[A-Z0-9]{4}(-[A-Z0-9]{4}){5}$/);
  await page.getByRole("checkbox", { name: /I saved/ }).click();
  await page.getByLabel("Type the recovery key back", { exact: true }).fill(key);
  await shot(page, "d-setup-3-recovery-key");
  await button(page, "Confirm recovery key").click();
  await page.locator(".pref-key").waitFor({ state: "detached" });
  assert.equal(await page.locator("#app").count(), 0, "still no frame during the optional steps");
  await page.locator("h1", { hasText: "Put the clip button in your browser" }).waitFor();
  await shot(page, "d-setup-4-browser");
  await button(page, "Skip").click();
  await page.locator("h1", { hasText: "Follow a site" }).waitFor();
  await shot(page, "d-setup-5-feeds");
  await button(page, "Skip").click();
  await page.locator("h1", { hasText: "Make your first clip" }).waitFor();
  await shot(page, "d-setup-6-first-clip");
  await button(page, "Finish without clipping").click();
  await page.locator("#app .tab").first().waitFor();
  await isView(page, "home.home");
  await dialog(page, "Unlock faster next time?").waitFor();
  await button(page, "Not now").click();
  assert.deepEqual(await tabs(page), ["Home"]);
  assert.equal(await page.locator(".pref-wizard").count(), 0);
  assert.equal(await page.locator("#ribbon").count(), 1);
  const session = await hub(page, "session_get");
  assert.equal(session.state, "open");
  assert.equal(session.vault.encryption, "full");
  assert.match(await text(page, "#work .pane-body"), /0 clips in the Personal vault/);
  assert.match(await text(page, "#status"), /Personal encrypted/);
  assert.ok(!JSON.stringify(await page.evaluate(() => ({ ...localStorage, ...sessionStorage }))).includes(NEW_PASS), "the passphrase is kept nowhere in the page's storage");
});

/* ---------- the frame with every part ---------- */
run("the open sample vault: ribbon, left sidebar and status bar hold every part", async (open) => {
  const page = await open();
  assert.deepEqual(await tabs(page), ["Home"]);
  assert.equal(await view(page), "home.home");
  await ribbon(page, "Clip to PDF").waitFor();
  assert.deepEqual(await page.locator("#ribbon button").evaluateAll((all) => all.map((el) => el.getAttribute("aria-label"))),
    ["ClipCatcher, Home", "Home", "Clips", "Canvases", "Feeds, 18", "Search everything", "Command palette", "Clip to PDF", "AI agents", "Switch to dark", "Keyboard shortcuts", "Settings"]);
  assert.ok(await page.locator("#work .tab").first().evaluate((el) => el.classList.contains("pinned")), "Home is pinned");
  await shot(page, "d-home");
  // Every ribbon entry opens its own part.
  for (const [name, id, tab] of [["Clips", "clips.library", "Clips"], ["Canvases", "canvas.canvas", "Whole library"], ["Feeds", "feeds.articles", "All articles"], ["Search everything", "search.all", "Search"], ["Home", "home.home", "Home"]]) {
    await ribbon(page, name).click();
    await isView(page, id);
    assert.equal(await text(page, "#work .tab.active .t"), tab, `${name} opens ${id}`);
    assert.equal(await ribbon(page, name).getAttribute("aria-current"), "page");
    if (id === "clips.library") { await page.locator("#work .card").first().waitFor(); await shot(page, "d-library"); }
    if (id === "canvas.canvas") { await page.locator("#work .cv .cn").first().waitFor(); await shot(page, "d-canvas"); }
    if (id === "feeds.articles") { await page.locator("#work .fd .card").first().waitFor(); await shot(page, "d-browse"); }
  }
  assert.deepEqual(await tabs(page), ["Home", "Clips", "Whole library", "All articles", "Search"]);
  await ribbon(page, "ClipCatcher, Home").click();
  assert.equal(await text(page, "#work .tab.active .t"), "Home");
  await ribbon(page, "Command palette").click();
  await dialog(page, "Command palette").waitFor();
  await shot(page, "d-palette");
  await page.keyboard.press("Escape");
  await dialog(page, "Command palette").waitFor({ state: "detached" });
  await ribbon(page, "Switch to dark").click();
  await page.waitForSelector("html[data-theme=dark]");
  await ribbon(page, "Switch to light").click();
  await page.waitForSelector("html[data-theme=light]");
  // The ribbon's shortcuts and agents buttons open their sections of Settings.
  await ribbon(page, "Keyboard shortcuts").click();
  await dialog(page, "Settings").waitFor();
  assert.equal(await text(page, ".pref-main h2"), "Keyboard shortcuts");
  await closeSettings(page);
  await ribbon(page, "AI agents").click();
  await dialog(page, "Settings").waitFor();
  assert.equal(await text(page, ".pref-main h2"), "AI agents");
  await closeSettings(page);
  await ribbon(page, "Settings").click();
  await dialog(page, "Settings").waitFor();
  assert.equal(await text(page, ".pref-main h2"), "Vault and files");
  await shot(page, "d-settings");
  await closeSettings(page);

  // Left sidebar: the Library panel has the Home row, the library's Clips and the reader's Feeds.
  assert.deepEqual(await page.locator("#left .side-tabs button").evaluateAll((all) => all.map((el) => el.getAttribute("aria-label"))), ["Library", "Search", "Read later and starred", "Tags", "New"]);
  await page.getByRole("tree", { name: "Start" }).getByRole("treeitem", { name: "Home" }).waitFor();
  assert.deepEqual(await page.locator("#left .sec-t").allInnerTexts(), ["Clips", "Canvases", "Feeds"]);
  await page.getByRole("treeitem", { name: /^All clips/ }).waitFor();
  await page.getByRole("tree", { name: "Canvases" }).getByRole("treeitem", { name: "Local-first reading map" }).waitFor();
  await page.getByRole("treeitem", { name: /^Engineering/ }).first().waitFor();
  await page.getByRole("treeitem", { name: /^All articles/ }).waitFor();
  await page.getByRole("treeitem", { name: /^Rust Weekly/ }).waitFor();
  await page.locator('#left .side-tabs [aria-label="Search"]').click();
  await page.locator("#left").getByLabel("Search articles and clips").fill("outlive");
  await page.locator("#left .side-body", { hasText: CLIP }).waitFor();
  await page.locator('#left .side-tabs [aria-label="Read later and starred"]').click();
  assert.match(await text(page, "#left .side-body"), /Read later .*Starred /);
  await page.locator('#left .side-tabs [aria-label="Library"]').click();
  await page.locator('#left .side-tabs [aria-label="New"]').click();
  assert.deepEqual((await page.getByRole("menu").locator(".mi").allInnerTexts()).map(clean), ["Clip from an address", "New note", "New clip folder", "New canvas", "Follow a feed", "New view of clips"]);
  await page.keyboard.press("Escape");
  // The vault switcher and the status bar.
  assert.match(await text(page, ".vaultsw"), /Personal Encrypted, open now/);
  assert.match(await text(page, "#status"), /Personal encrypted Clips go to Engineering \/ Local-first.*1 feed needs a fix.*18 unread, checked.*Browser (not )?connected/);
  // The status bar's feed entry leads into the reader's own page.
  await page.locator("#status button", { hasText: "needs a fix" }).click();
  await isView(page, "feeds.manage");
  await page.locator("#work .fd", { hasText: "Use the new address" }).waitFor();
  await shot(page, "d-feeds");
});

run("the Home tab is pinned when a vault opens for the first time", async (open) => {
    const page = await open();
    assert.ok(await page.locator("#work .tab").first().evaluate((el) => el.classList.contains("pinned")), "the first tab is pinned");
  });

run("the left sidebar lists canvases and tags, and New offers a clip from an address, a canvas and a view", async (open) => {
    const page = await open();
    assert.deepEqual(await page.locator("#left .sec-t").allInnerTexts(), ["Clips", "Canvases", "Feeds"]);
    assert.ok(await page.locator('#left .side-tabs [aria-label="Tags"]').count(), "a Tags panel");
    await page.locator('#left .side-tabs [aria-label="New"]').click();
    assert.deepEqual((await page.getByRole("menu").locator(".mi").allInnerTexts()).map(clean), ["Clip from an address", "New note", "New clip folder", "New canvas", "Follow a feed", "New view of clips"]);
  });

run("the ribbon has Clip to PDF and AI agents as in the design", async (open) => {
    const page = await open();
    const names = await page.locator("#ribbon button").evaluateAll((all) => all.map((el) => el.getAttribute("aria-label")));
    assert.ok(names.includes("Clip to PDF"), "Clip to PDF: " + names.join(", "));
    assert.ok(names.includes("AI agents"), "AI agents: " + names.join(", "));
  });

run("Tags panel, the folder for the next clip, and every entry of the New menu act", async (open) => {
  const page = await open();
  // Tags: every tag of the vault with its count; a click shows the clips that carry it.
  await page.locator('#left .side-tabs [aria-label="Tags"]').click();
  const tag = page.getByRole("tree", { name: "Tags" }).getByRole("treeitem").first();
  await tag.waitFor();
  const name = clean(await tag.locator(".lbl").innerText());
  await tag.click();
  await isView(page, "clips.library");
  await page.locator("#work .card").first().waitFor();
  assert.match((await text(page, "#work .content")).slice(0, 400), new RegExp(`#${name} `));
  assert.doesNotMatch(await text(page, "#status"), /465 clips/);
  await page.locator('#left .side-tabs [aria-label="Library"]').click();
  // The status bar: where the next clip goes, and a menu to change it.
  const next = page.locator("#status-nextclip");
  assert.equal(clean(await next.innerText()), "Clips go to Engineering / Local-first");
  await next.click();
  assert.deepEqual(await page.getByRole("menu").locator(".mh").allInnerTexts(), ["Next clip goes to", "All folders"]);
  await page.getByRole("menu").locator(".mi", { hasText: /^\s*Rust$/ }).last().click();
  await waitToast(page, "The next clip goes to");
  await page.locator("#status-nextclip", { hasText: "Clips go to Engineering / Rust" }).waitFor();
  assert.equal((await hub(page, "folders_tree")).defaultFolder, "Engineering/Rust");
  // The same from the palette.
  await page.keyboard.press("Control+p");
  await page.keyboard.type("folder for the next clip");
  await page.keyboard.press("Enter");
  await page.getByRole("menu").locator(".mh", { hasText: "Next clip goes to" }).waitFor();
  await page.keyboard.press("Escape");
  // New: clip from an address goes to the field on Home.
  const fresh = async (label) => { await page.locator('#left .side-tabs [aria-label="New"]').click(); await menuItem(page, label).click(); };
  await fresh("Clip from an address");
  await isView(page, "home.home");
  await page.waitForFunction(() => document.activeElement?.getAttribute("aria-label") === "Page address to clip");
  // New view of clips: asks for a name over the list of clips.
  await fresh("New view of clips");
  await isView(page, "clips.library");
  await dialog(page, "New view").waitFor();
  await page.keyboard.press("Escape");
  await dialog(page, "New view").waitFor({ state: "detached" });
  // New canvas: made, opened, listed in the sidebar; renamed and deleted from there.
  await fresh("New canvas");
  await dialog(page, "New canvas").getByRole("textbox").fill("Trial map");
  await button(page, "Create canvas").click();
  await isView(page, "canvas.canvas");
  const row = page.getByRole("tree", { name: "Canvases" }).getByRole("treeitem", { name: "Trial map" });
  await row.waitFor();
  assert.equal(await row.getAttribute("aria-selected"), "true");
  await row.click({ button: "right" });
  await menuItem(page, "Rename").click();
  await dialog(page, "Rename canvas").getByRole("textbox").fill("Trial map 2");
  await button(page, "Rename").click();
  const renamed = page.getByRole("tree", { name: "Canvases" }).getByRole("treeitem", { name: "Trial map 2" });
  await renamed.waitFor();
  await renamed.click({ button: "right" });
  await menuItem(page, "Delete canvas").click();
  await button(page, "Delete canvas").click();
  await renamed.waitFor({ state: "detached" });
  // New note and New clip folder.
  await fresh("New clip folder");
  await page.getByRole("dialog").getByRole("textbox").fill("Trial folder");
  await page.getByRole("dialog").getByRole("button", { name: /Create/ }).click();
  await page.getByRole("treeitem", { name: /^Trial folder/ }).first().waitFor();
  await fresh("Follow a feed");
  await dialog(page, "Follow a feed").waitFor();
  await page.keyboard.press("Escape");
  await fresh("New note");
  await page.locator("#work .cfe .cm-content").waitFor();
});

run("Clip to PDF from the ribbon and the palette takes what is in front; 'Edit this clip' opens the editor with the keyboard in the text; an editor plugin command asks its options", async (open) => {
  const page = await open();
  // On Home nothing is chosen: the folder the next clip goes to.
  await ribbon(page, "Clip to PDF").click();
  let pdf = await toPdfWindow(page);
  assert.match(clean(await pdf.innerText()), /Clips and their order /);
  assert.deepEqual(await tabs(page), ["Home"], "over Home, no tab");
  await pdf.getByRole("button", { name: "Cancel" }).click();
  await pdf.waitFor({ state: "detached" });
  // With a clip in front: that clip.
  await openClipFromHome(page);
  await page.keyboard.press("Control+p");
  await page.keyboard.type("Save clips as one PDF");
  await page.locator('.palette .pal-i[aria-selected="true"]', { hasText: "Save clips as one PDF" }).waitFor();
  await page.keyboard.press("Enter");
  pdf = await toPdfWindow(page);
  assert.match(clean(await pdf.innerText()), new RegExp(`Clips and their order ${CLIP} `));
  await pdf.getByRole("button", { name: "Cancel" }).click();
  await pdf.waitFor({ state: "detached" });
  // The status bar tells how far the clip is read.
  assert.match(await text(page, "#status"), /\d+ min read, [\d,]+ words, (read|unread|\d+% read|read to the end)/);
  // Edit this clip, from the palette; typing goes into the text at once.
  await page.keyboard.press("Control+p");
  await page.keyboard.type("Edit this clip");
  await page.locator('.palette .pal-i[aria-selected="true"]', { hasText: "Edit this clip" }).waitFor();
  await page.keyboard.press("Enter");
  await page.locator("#work .cfe .cm-content").waitFor();
  await page.waitForFunction(() => document.activeElement?.closest(".cm-content"));
  await page.keyboard.type("Typed at once. ");
  await page.locator(".cfe-state", { hasText: /not saved/i }).waitFor();
  // The edit bar names the vault and has its own More menu.
  assert.equal(await text(page, "#work .savein"), "Personal");
  await page.locator('#work [aria-label="More editing options"]').click();
  assert.deepEqual((await page.getByRole("menu").locator(".mi").allInnerTexts()).map(clean), ["Copy Markdown", "Properties: as I left them"]);
  await menuItem(page, "Properties").click();
  await dialog(page, "Settings").waitFor();
  assert.equal(await text(page, ".pref-main h2"), "Editor and notes");
  await closeSettings(page);
  // A plugin command of the editor with options: its window with a preview, then the text is changed.
  await page.locator("#work .cfe .cm-content").click();
  await page.keyboard.press("Control+a");
  await page.locator('#work [data-tool="diagrams.make-diagram"]').click();
  const options = dialog(page, "Make a diagram");
  await options.waitFor();
  await options.locator("iframe").first().waitFor();
  await options.getByRole("button", { name: "Insert" }).click();
  await options.waitFor({ state: "detached", timeout: 20_000 });
  // While editing, the palette has the plugin's editor command too.
  await page.keyboard.press("Control+p");
  await page.keyboard.type("make a diagram");
  await page.locator(".palette .pal-i", { hasText: "Diagrams: make a diagram" }).waitFor();
  await page.keyboard.press("Escape");
  // The slash menu follows its switch in Settings → Editor and notes.
  const body = page.locator("#work .cfe .cm-content");
  await body.click();
  await page.keyboard.press("Control+End");
  await page.keyboard.press("Enter");
  await page.keyboard.type("/");
  await page.locator(".cfe-slash").waitFor();
  await page.keyboard.press("Escape");
  await page.keyboard.press("Backspace");
  await hub(page, "app_settings_set", { change: { slashMenu: false } });
  await page.waitForTimeout(300);
  await body.click();
  await page.keyboard.press("Control+End");
  await page.keyboard.type("/");
  await page.waitForTimeout(300);
  assert.equal(await page.locator(".cfe-slash").count(), 0, "no slash menu when it is turned off");
  await page.keyboard.press("Backspace");
  // Ctrl+S saves and stays in the editor.
  await page.locator("#work .cfe .cm-content").click();
  await page.keyboard.press("Control+s");
  await waitToast(page, "Saved.");
  await page.locator("#work .cfe .cm-content").waitFor();
  await page.locator(".cfe-state", { hasText: /No changes/i }).waitFor();
});

/* ---------- paths that cross parts ---------- */
run("Home → a clip → Edit → type → Save; the clip toolbar has the plugin commands", async (open) => {
  const page = await open();
  await openClipFromHome(page);
  assert.deepEqual(await tabs(page), ["Home", CLIP]);
  assert.equal(await text(page, "#work .vh .crumb"), `Clips Engineering / Local-first ${CLIP}`);
  // Plugin commands on the clip: the pinned one in the tool row, the rest in More.
  await page.locator('#work .acts [aria-label="Save as PDF (Clip to PDF)"]').waitFor();
  await page.locator('#work .acts [aria-label^="More"]').click();
  const more = (await page.getByRole("menu").locator(".mi").allInnerTexts()).map(clean);
  assert.ok(more.includes("Save as PDF") && more.includes("Reading list (text)"), "plugin commands in More: " + more.join(", "));
  await page.keyboard.press("Escape");
  // The plugin menu of the clip: what is not pinned, pinning, and the way to the list of plugins.
  await page.locator('#work .acts [aria-label="Plugins"]').click();
  assert.deepEqual(await page.getByRole("menu").locator(".mh").allInnerTexts(), ["Pin to the toolbar"]);
  await menuItem(page, "Save as PDF").click();
  await page.locator('#work .acts [aria-label="Save as PDF (Clip to PDF)"]').waitFor({ state: "detached" });
  await page.locator('#work .acts [aria-label="Plugins"]').click();
  assert.deepEqual(await page.getByRole("menu").locator(".mh").allInnerTexts(), ["Added by plugins", "Pin to the toolbar"]);
  await page.getByRole("menu").locator(".mi", { hasText: /^Save as PDF$/ }).click();
  await page.locator('#work .acts [aria-label="Save as PDF (Clip to PDF)"]').waitFor();
  await page.locator('#work .acts [aria-label="Plugins"]').click();
  await menuItem(page, "Manage plugins").click();
  await dialog(page, "Settings").waitFor();
  assert.equal(await text(page, ".pref-main h2"), "Plugins");
  await closeSettings(page);
  await page.locator('#work .acts [aria-label^="More"]').click();
  await page.evaluate(() => window.__CF_MOCK__.pick({ file: "D:/Exports/Reading list.txt" }));
  await menuItem(page, "Reading list (text)").click();
  await waitToast(page, "Citations saved");
  // Edit.
  await page.locator("#work .acts .btn", { hasText: "Edit" }).click();
  await page.locator("#work .cfe .cm-content").waitFor();
  assert.ok(await button(page, "Save").isDisabled(), "nothing to save yet");
  await page.locator("#work .cfe .cm-content").click();
  await page.keyboard.press("Control+End");
  await page.keyboard.type(" Joined app edit.");
  await page.locator(".cfe-state", { hasText: /not saved/i }).waitFor();
  await shot(page, "d-edit");
  // Save puts the text in the file and goes back to reading, as in the design. (Ctrl+S saves and stays.)
  await button(page, "Save").click();
  await waitToast(page, "Saved.");
  await page.locator("#work .reader .prose, #work .reader", { hasText: "Joined app edit." }).first().waitFor();
  const saved = await hub(page, "clip_get", { id: (await hub(page, "clip_by_title", { title: CLIP })).id }).catch(() => null);
  if (saved) assert.match(JSON.stringify(saved), /Joined app edit\./, "the hub has the saved text");
});

run("the right sidebar on a clip page has the design's two panels, Properties and Outline and links, both filled", async (open) => {
    const page = await open();
    await openClipFromHome(page);
    await page.keyboard.press("Control+Alt+b");
    await page.locator("#right .side-tabs button").first().waitFor();
    // The design's two panels, then one for each plugin that shows something beside a clip.
    assert.deepEqual(await page.locator("#right .side-tabs button").evaluateAll((all) => all.map((el) => el.getAttribute("aria-label"))), ["Properties", "Outline and links", "Related clips, from a plugin"]);
    assert.match(await text(page, "#right .side-body"), /Properties Folder Engineering \/ Local-first Source .*Saved .*Category .*Tags .*File .*Reading \d+ min/, "Properties shows the clip's properties");
    await page.locator('#right .side-tabs [aria-label="Outline and links"]').click();
    assert.match(await text(page, "#right .side-body"), /Outline .*Three checks.*Links to this clip .*Links from this clip .*Tags .*Attachments/);
    // A heading of the outline brings that part of the clip into view.
    await page.setViewportSize({ width: 1440, height: 420 });
    await page.locator("#right .ol button", { hasText: "Three checks" }).click();
    await page.waitForFunction(() => { const doc = document.querySelector("#work .doc"), head = [...doc.querySelectorAll("h2,h3")].find((el) => /Three checks/.test(el.textContent)), box = head?.getBoundingClientRect(), frame = doc.getBoundingClientRect();
      return box && doc.scrollTop > 0 && box.top >= frame.top - 2 && box.bottom <= frame.bottom + 2; });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.locator('#right .side-tabs [aria-label="Related clips, from a plugin"]').click();
    assert.match(await text(page, "#right .side-body"), /Related clips Drawn by the Related clips plugin/);
  });

run("the right sidebar keeps the outline while a clip is edited", async (open) => {
    const page = await open();
    await openClipFromHome(page);
    await page.locator("#work .acts .btn", { hasText: "Edit" }).click();
    await page.locator("#work .cfe .cm-content").waitFor();
    await page.keyboard.press("Control+Alt+b");
    await page.locator('#right .side-tabs [aria-label^="Outline"]').click();
    assert.match(await text(page, "#right .side-body"), /Three checks/, "the outline lists the clip's headings");
  });

run("Home 'From your feeds' → article → Clip → 'Open clip' is the library's clip page; 'Add to canvas' puts it on a canvas", async (open) => {
  const page = await open();
  await page.locator("#work .lrow", { hasText: ARTICLE }).click();
  await isView(page, "feeds.article");
  await page.locator("#work .reader .title", { hasText: ARTICLE }).waitFor();
  assert.deepEqual(await tabs(page), ["Home", ARTICLE]);
  // The right sidebar on an article: properties and outline of the article.
  await page.keyboard.press("Control+Alt+b");
  await page.locator("#right .side-body", { hasText: "Rust Weekly" }).waitFor();
  assert.match(await text(page, "#right .side-body"), /Properties Feed Rust Weekly Category Engineering/);
  await page.locator('#right .side-tabs [aria-label="Outline and links"]').click();
  assert.match(await text(page, "#right .side-body"), /Outline .*Clips from this article Not clipped yet/);
  await page.keyboard.press("Control+Alt+b");
  // Clip it, then follow the toast into the library.
  await page.locator("#work .vh .btn.pri", { hasText: /^Clip$/ }).click();
  await waitToast(page, "Saved a copy to Engineering / Local-first");
  await page.locator(".toast button", { hasText: "Open clip" }).click();
  await isView(page, "clips.clip");
  await page.locator("#work .reader .title", { hasText: ARTICLE }).waitFor();
  assert.deepEqual(await tabs(page), ["Home", ARTICLE, ARTICLE]);
  // The real clip page: its crumb, properties and Edit, not a stand-in.
  assert.equal(await text(page, "#work .vh .crumb"), `Clips Engineering / Local-first ${ARTICLE}`);
  assert.match(await text(page, "#work .props"), /Folder Engineering \/ Local-first Source rustweekly\.example/);
  await page.locator("#work .acts .btn", { hasText: "Edit" }).waitFor();
  assert.equal(await page.locator("#work .legacy, #work .standin").count(), 0);
  // Back on the article: the menu knows the canvases of the library.
  await page.locator("#work .tab", { hasText: ARTICLE }).first().click();
  await isView(page, "feeds.article");
  await page.locator("#work .vh .btn.pri", { hasText: "Clip again" }).waitFor();
  await page.locator('#work .vh [aria-label^="More"]').click();
  assert.ok((await page.getByRole("menu").locator(".mh").allInnerTexts()).includes("Add to canvas"), "the article menu has 'Add to canvas'");
  await menuItem(page, "Local-first reading map").click();
  await waitToast(page, "Added to Local-first reading map.");
  await page.locator(".toast button", { hasText: "Open canvas" }).click();
  await isView(page, "canvas.canvas");
  assert.equal(await text(page, "#work .tab.active .t"), "Local-first reading map");
  await page.locator(`#work .cv .cn.clip[aria-label="Clip: ${ARTICLE}"]`).waitFor();
  // Adding again says so and adds no second card.
  await page.locator("#work .tab", { hasText: ARTICLE }).first().click();
  await page.locator('#work .vh [aria-label^="More"]').click();
  await menuItem(page, "Local-first reading map").click();
  await waitToast(page, "Already on Local-first reading map.");
});

/** The Clip to PDF window, which opens over the page the PDF was asked on. */
async function toPdfWindow(page) {
  const pdf = dialog(page, "Clip to PDF");
  await pdf.waitFor();
  return pdf;
}
run("library selection → Save as PDF opens the Clip to PDF flow, which makes the file", async (open) => {
  const page = await open();
  await ribbon(page, "Clips").click();
  await isView(page, "clips.library");
  await page.locator("#work .card").first().waitFor();
  await page.locator('#work [aria-label="Select several"]').click();
  await page.locator("#work .card .chk").nth(0).click();
  await page.locator("#work .card .chk").nth(1).click();
  assert.equal(await text(page, "#work .selbar [role=status]"), "2 selected");
  assert.deepEqual((await page.locator("#work .selbar button").allInnerTexts()).map(clean), ["Move to…", "Mark…", "Save as…", "Add to canvas", "Delete", "Select all 465", "Clear"]);
  await page.locator("#work .selbar button", { hasText: "Save as…" }).click();
  // The preview is seen preparing its pages first (they take a moment here), then with painted sheets.
  await slowPages(page, 700);
  await menuItem(page, "Save as PDF").click();
  const pdf = await toPdfWindow(page);
  await preparing(pdf.locator(".pdf-preview"));
  assert.match(clean(await pdf.innerText()), new RegExp(`Clips and their order ${CLIP} .*Include Cover page .*Paper A4 Letter`));
  assert.match(clean(await pdf.innerText()), /This PDF is unencrypted\. Save it outside the vault\./, "the encrypted vault's warning");
  await painted(pdf.locator(".pdf-preview"), ["PDF cover", "PDF contents", "PDF clip"], "A4");
  await slowPages(page, 0);
  await shot(page, "d-pdf-options");
  await pdf.getByRole("button", { name: "Create PDF" }).click();
  await page.locator(".pdf-job").waitFor();
  await shot(page, "d-pdf-progress", 0);
  await page.locator(".pdf-job", { hasText: "is ready" }).waitFor({ timeout: 30_000 });
  assert.match(await text(page, "#status"), /PDF ready/);
  assert.match(await text(page, ".pdf-job"), /2 clips\.pdf is ready .*Open PDF Show in folder/);
  await shot(page, "d-pdf-done");
});

run("Save as PDF opens the Clip to PDF window at once, over the page it was asked on", async (open) => {
    const page = await open();
    await openClipFromHome(page);
    await page.locator('#work .acts [aria-label="Save as PDF (Clip to PDF)"]').click();
    await dialog(page, "Clip to PDF").waitFor({ timeout: 4000 });
    assert.deepEqual(await tabs(page), ["Home", CLIP], "no extra tab");
  });

run("palette (Ctrl+P) lists commands of every part and runs one; quick switcher (Ctrl+O) opens a clip, a folder and a feed", async (open) => {
  const page = await open();
  await page.keyboard.press("Control+p");
  await dialog(page, "Command palette").waitFor();
  const listed = (await page.locator(".palette .pal-i .pn").allInnerTexts()).map(clean);
  for (const [part, command] of [["frame", "New tab"], ["home", "Open Home"], ["library", "Open your clips"], ["library", "New note"], ["canvas", "New canvas"], ["canvas", "Open the whole library canvas"],
    ["reader", "Open all articles"], ["reader", "Manage feeds and categories"], ["search", "Search everything"], ["settings", "Open settings"], ["plugins", "Manage plugins"]])
    assert.ok(listed.includes(command), `${part}: "${command}" is in the palette`);
  assert.equal(new Set(listed).size, listed.length, "no command is listed twice");
  await page.keyboard.type("manage feeds");
  await page.locator('.palette .pal-i[aria-selected="true"]', { hasText: "Manage feeds and categories" }).waitFor();
  await page.keyboard.press("Enter");
  await isView(page, "feeds.manage");
  assert.equal(await dialog(page, "Command palette").count(), 0);
  // A command of another part, from inside the reader's page.
  await page.keyboard.press("Control+p");
  await page.keyboard.type("whole library");
  await page.locator('.palette .pal-i[aria-selected="true"]', { hasText: "Open the whole library canvas" }).waitFor();
  await page.keyboard.press("Enter");
  await isView(page, "canvas.canvas");
  // Quick switcher: a clip.
  await page.keyboard.press("Control+o");
  await dialog(page, "Quick switcher").waitFor();
  await page.keyboard.type("outlive");
  await page.locator('.palette .pal-i[aria-selected="true"]', { hasText: CLIP }).waitFor();
  assert.equal(await text(page, ".palette .pal-g"), "Clips");
  await page.keyboard.press("Enter");
  await isView(page, "clips.clip");
  await page.locator("#work .reader .title", { hasText: CLIP }).waitFor();
  // A folder.
  await page.keyboard.press("Control+o");
  await page.keyboard.type("Rust");
  await page.locator(".palette .pal-i", { hasText: "Engineering / Rust" }).waitFor();
  const groups = await page.locator(".palette .pal-g").allInnerTexts();
  assert.ok(groups.includes("Folders") && groups.includes("Feeds"), "folders of the library and feeds of the reader in one list: " + groups.join(", "));
  await page.locator(".palette .pal-i", { hasText: "Engineering / Rust" }).click();
  await isView(page, "clips.library");
  assert.equal(await text(page, "#work .tab.active .t"), "Rust");
  await page.locator("#work .card").first().waitFor();
  assert.match(await text(page, "#status"), /9 clips/);
  // A feed.
  await page.keyboard.press("Control+o");
  await page.keyboard.type("Rust Weekly");
  await page.locator(".palette .pal-i", { hasText: "Rust Weekly" }).first().click();
  await isView(page, "feeds.articles");
  assert.equal(await text(page, "#work .tab.active .t"), "Rust Weekly");
  await page.locator("#work .fd .card").first().waitFor();
  // Tab moves between the two.
  await page.keyboard.press("Control+o");
  await dialog(page, "Quick switcher").waitFor();
  await page.keyboard.press("Tab");
  await dialog(page, "Command palette").waitFor();
  await page.keyboard.press("Escape");
});

run("the palette has the vault commands, the settings pages and the plugin commands of the design", async (open) => {
    const page = await open();
    await page.keyboard.press("Control+p");
    await dialog(page, "Command palette").waitFor();
    const listed = (await page.locator(".palette .pal-i .pn").allInnerTexts()).map(clean).join(" | ");
    for (const wanted of [/Manage vaults/, /Switch to .*Company/, /Lock .*now/, /Encryption and lock/, /catalog/i, /AI agents/, /Clip from an address/, /PDF/]) assert.match(listed, wanted);
  });

run("palette: Browse the plugin catalog opens the catalog in Settings; Switch to a vault and Manage vaults act", async (open) => {
  const page = await open();
  const palette = async (words, title) => { await page.keyboard.press("Control+p"); await page.keyboard.type(words); await page.locator('.palette .pal-i[aria-selected="true"]', { hasText: title }).waitFor(); await page.keyboard.press("Enter"); };
  await palette("plugin catalog", "Browse the plugin catalog");
  await dialog(page, "Settings").waitFor();
  // The window takes the page's title once the plugin part has read its list.
  await page.locator(".pref-main > header h2", { hasText: /^Plugin catalog$/ }).waitFor();
  await page.locator(".pref-body", { hasText: "13 plugins" }).waitFor();
  await closeSettings(page);
  await palette("Encryption and lock", "Encryption and lock");
  await page.locator(".pref-main > header h2", { hasText: /^Encryption and lock$/ }).waitFor();
  await closeSettings(page);
  await palette("Manage vaults", "Manage vaults");
  await dialog(page, "Manage vaults").waitFor();
  await button(page, "Done").click();
  await palette("Switch to the Company", "Switch to the Company vault");
  await vaultIs(page, "Company");
  // The other vault's commands follow: now Personal can be switched to, and a plain vault has no Lock command.
  await page.keyboard.press("Control+p");
  await dialog(page, "Command palette").waitFor();
  const listed = (await page.locator(".palette .pal-i .pn").allInnerTexts()).map(clean);
  assert.ok(listed.includes("Switch to the Personal vault") && !listed.some((name) => /^Lock .* now$/.test(name)), listed.filter((name) => /vault|Lock/.test(name)).join(", "));
  await page.keyboard.press("Escape");
});

run("search page: a clip result opens the clip page, an article result the article page", async (open) => {
  const page = await open();
  await page.keyboard.press("Control+Shift+f");
  await isView(page, "search.all");
  await page.locator("#work").getByLabel("Search articles and clips").fill("notes");
  await page.keyboard.press("Enter");
  await page.locator("#work .sr-page .res").first().waitFor();
  assert.match(await text(page, "#work .res-count"), /^20 of \d+ results$/);
  assert.deepEqual((await page.locator("#work .sr-page .res-h").allInnerTexts()).map((t) => clean(t).replace(/\s*\d+$/, "")), ["Clips in your vault", "Articles from your feeds"]);
  await shot(page, "d-search");
  const clip = clean(await page.locator("#work .sr-page .res h3").first().innerText());
  await page.locator("#work .sr-page .res").first().click();
  await isView(page, "clips.clip");
  await page.locator("#work .reader .title", { hasText: clip }).waitFor();
  await page.locator("#work .tab", { hasText: "Search" }).click();
  await isView(page, "search.all");
  const row = page.locator("#work .sr-page .res-h", { hasText: "Articles from your feeds" }).locator("xpath=following::button[contains(@class,'res')][1]");
  const article = clean(await row.locator("h3").innerText());
  await row.click();
  await isView(page, "feeds.article");
  await page.locator("#work .reader .title", { hasText: article }).waitFor();
  assert.equal((await tabs(page)).length, 4, "Home, Search, the clip and the article");
});

/* ---------- settings ---------- */
const SECTIONS = [
  ["Vault and files", /Vault D:\\Notes .*465 clips in 17 folders, 6 feeds/],
  ["Encryption and lock", /Personal is encrypted and unlocked .*Lock now .*Change passphrase .*New recovery key/],
  ["Clipping", /Folder for the next clip .*What to save .*Article Page Selection/],
  ["Feeds and reading", /Show only unread .*Layout for articles .*Manage feeds/],
  ["Categories", /Engineering 23 clips · 2 feeds/],
  ["Suggestions", /Learn from reading activity .*Reset suggestions/],
  ["Vaults", /Personal D:\\Notes .*Company .*Archive .*Manage vaults/],
  ["Appearance and start", /Theme System Light Dark .*Open at startup/],
  ["Editor and notes", /Properties on a clip .*Always open Always closed As I left them .*Slash menu/],
  ["Browser", /Chrome .*Edge .*Extension settings/],
  ["Keyboard shortcuts", /New tab Ctrl T .*Command palette Ctrl P .*Open settings Ctrl ,/],
  ["Plugins", /Add from the catalog .*Clip to PDF .*Diagrams .*Related clips .*Word goals .*Citations .*Note templates/],
  ["AI agents", /Let agents connect .*Server address http:\/\/127\.0\.0\.1:\d+\/mcp .*New key/],
  ["About", /ClipCatcher Version \d+\.\d+\.\d+ What's new Updates .*Check now Check for updates automatically .*App data/],
];
run("settings: Ctrl+, and the ribbon open it; every section opens; plugins, catalog and 'Manage feeds' work; no shortcut conflicts", async (open) => {
  const page = await open();
  await page.keyboard.press("Control+,");
  await dialog(page, "Settings").waitFor();
  await page.keyboard.press("Escape");
  await dialog(page, "Settings").waitFor({ state: "detached" });
  await ribbon(page, "Settings").click();
  await dialog(page, "Settings").waitFor();
  assert.deepEqual((await page.locator(".pref-window nav h3").allInnerTexts()).map(clean), ["Vault · Personal", "This app, every vault", "Add-ons", "ClipCatcher"]);
  assert.deepEqual((await page.locator(".pref-window nav button").allInnerTexts()).map(clean), SECTIONS.map(([name]) => name));
  for (const [name, body] of SECTIONS) {
    await section(page, name);
    await page.locator(".pref-body", { hasText: body.source.includes("465") ? "465" : /\S/ }).waitFor();
    await page.waitForFunction((pattern) => new RegExp(pattern).test(document.querySelector(".pref-body").innerText.replace(/\s+/g, " ")), body.source).catch(() => {});
    assert.match(await text(page, ".pref-body"), body, name);
    if (name === "AI agents") await shot(page, "d-agents");
  }
  // Plugins sit under "Add-ons" with AI agents.
  assert.deepEqual((await page.locator(".pref-window nav section", { hasText: "Add-ons" }).locator("button").allInnerTexts()).map(clean), ["Plugins", "AI agents"]);
  await section(page, "Plugins");
  await page.locator(".pref-body .pp-open").first().waitFor();
  assert.deepEqual(await page.locator(".pref-body .pp-open:visible").evaluateAll((all) => all.map((el) => el.getAttribute("aria-label"))),
    ["Clip to PDF, details", "Diagrams, details", "Related clips, details", "Word goals, details", "Citations, details", "Note templates, details"]);
  await shot(page, "d-plugins");
  // A plugin's own page, with its fixed parts in order.
  await button(page, "Diagrams, details").click();
  await page.locator(".pref-body", { hasText: "What it may touch" }).waitFor();
  assert.equal(await text(page, ".pref-main > header h2"), "Diagrams", "the window's title is the plugin's name");
  assert.match(await text(page, ".pref-body"), /Installed plugins Mara Lindt .*Update needs your permission .*Overview .*What it may touch .*Options .*Settings .*Preview .*Where it appears .*Versions .*Remove plugin/);
  await shot(page, "d-plugin");
  await page.locator(".pref-body button:visible", { hasText: "Installed plugins" }).click();
  await page.locator(".pref-body .pp-open:visible").first().waitFor();
  // The catalog.
  await button(page, "Add from the catalog").click();
  await page.locator(".pref-body", { hasText: "13 plugins" }).waitFor();
  assert.equal(await text(page, ".pref-main > header h2"), "Plugin catalog");
  assert.match(await text(page, ".pref-body"), /Installed plugins .*13 plugins Highlighter Readwell .*Install/);
  await shot(page, "d-catalog");
  await page.locator(".pref-body button:visible", { hasText: "Installed plugins" }).click();
  // Shortcuts: the list of the settings page shows every command with keys once, and no two share a key.
  await section(page, "Keyboard shortcuts");
  const keys = await page.evaluate(async () => {
    const K = await import("/src/shell/keys.ts");
    return { conflicts: K.conflicts(), withKeys: K.listCommands().filter((command) => K.keysOf(command).length).map((command) => command.title), ids: K.listCommands().map((command) => command.id) };
  });
  assert.deepEqual(keys.conflicts, [], "no two commands share a shortcut with every part registered");
  for (const part of ["tabs.", "home.", "clips.", "canvas.", "feeds.", "search.", "settings.", "plugins."]) assert.ok(keys.ids.some((id) => id.startsWith(part)), `commands of ${part}* are registered in this window`);
  assert.deepEqual((await page.locator(".pref-body .pref-row").evaluateAll((rows) => rows.map((row) => row.firstElementChild.textContent.trim()))), keys.withKeys);
  const shown = await page.locator(".pref-body .pref-row").evaluateAll((rows) => rows.flatMap((row) => [...row.querySelectorAll(".keys, .kbd, kbd")].filter((el) => !el.querySelector("kbd")).length ? [[...row.querySelectorAll("kbd")].map((k) => k.textContent).join("+")] : []));
  assert.ok(shown.length >= 15, "the rows show their keys");
  // "Manage feeds" leaves settings for the reader's own page.
  await section(page, "Feeds and reading");
  await button(page, "Manage feeds").click();
  await dialog(page, "Settings").waitFor({ state: "detached" });
  await isView(page, "feeds.manage");
  assert.deepEqual((await page.locator("#work .fd .vtab").allInnerTexts()).map(clean), ["Feeds", "Categories", "Import and export"]);
  await page.locator("#work .fd", { hasText: "Rust Weekly" }).waitFor();
  // The palette's "Manage plugins" opens the same section of Settings: the list lives in one place.
  await page.keyboard.press("Control+p");
  await page.keyboard.type("Manage plugins");
  await page.locator('.palette .pal-i[aria-selected="true"]', { hasText: "Manage plugins" }).waitFor();
  await page.keyboard.press("Enter");
  await dialog(page, "Settings").waitFor();
  assert.equal(await text(page, ".pref-main h2"), "Plugins");
  await page.locator(".pref-body .pp-open").first().waitFor();
  assert.deepEqual(await tabs(page), ["Home", "Manage feeds"], "no tab for plugins");
});

run("Settings → Plugins: the catalog and a plugin's page have one title and no empty band above the list", async (open) => {
    const page = await open();
    await page.keyboard.press("Control+,");
    await section(page, "Plugins");
    await button(page, "Add from the catalog").click();
    await page.locator(".pref-body", { hasText: "13 plugins" }).waitFor();
    const band = await page.evaluate(() => { const body = document.querySelector(".pref-body").getBoundingClientRect(), first = document.querySelector(".pref-body .pp-list:not([hidden])").getBoundingClientRect(); return Math.round(first.top - body.top); });
    assert.ok(band < 120, `the catalog starts ${band}px below the top of the section`);
    assert.equal(await text(page, ".pref-main > header h2"), "Plugin catalog");
    assert.equal(await page.locator(".pref-body h2:visible").count(), 0, "no second title in the section");
  });

/* ---------- lock ---------- */
const SECRETS = [CLIP, "Merging edits without a server", "Rust Weekly", "Field Notes", "Engineering", "Local-first", "مدونة المدار", "465", "18 unread", "needs a fix", "fieldnotes.example"];
run("Lock now from the vault menu leaves nothing of the vault in the page; unlocking brings the tabs back", async (open) => {
  const page = await open();
  await ribbon(page, "Clips").click();
  await isView(page, "clips.library");
  await ribbon(page, "Home").click();
  await openClipFromHome(page);
  await ribbon(page, "Feeds").click();
  await isView(page, "feeds.articles");
  const before = await tabs(page);
  assert.deepEqual(before, ["Home", "Clips", CLIP, "All articles"]);
  await page.locator(".vaultsw").click();
  assert.deepEqual((await page.getByRole("menu").locator(".mi").allInnerTexts()).map(clean), ["Personal", "Company", "Archive", "Lock now Ctrl+Shift+L", "Waiting clips", "Encryption and lock", "Vault settings", "Manage vaults"]);
  await page.getByRole("menu").getByText("Lock now", { exact: true }).click();
  await page.locator(".pref-lock").waitFor();
  await page.locator("#app").waitFor({ state: "detached" });
  assert.equal(await page.locator("#app, #ribbon, #left, #work, #right, #status, .tab, .toast, [role=menu], [role=dialog]").count(), 0, "the frame is gone");
  assert.equal(await text(page, ".pref-lock h1"), "Personal is locked");
  const left = await page.evaluate(() => ({ text: document.body.innerText, html: document.documentElement.outerHTML, title: document.title }));
  for (const secret of SECRETS) {
    assert.ok(!left.text.includes(secret), `"${secret}" is not on the lock screen`);
    assert.ok(!left.html.includes(secret), `"${secret}" is nowhere in the document`);
  }
  assert.equal(left.title, "ClipCatcher");
  await shot(page, "d-lock");
  // Shortcuts of the frame do nothing while locked.
  await page.keyboard.press("Control+p");
  await page.keyboard.press("Control+,");
  await page.waitForTimeout(200);
  assert.equal(await page.locator("[role=dialog]").count(), 0);
  await unlock(page);
  await page.locator("#app .tab").first().waitFor();
  await closeWaiting(page);
  assert.deepEqual(await tabs(page), before, "the tabs came back");
  assert.equal(await text(page, "#work .tab.active .t"), "All articles");
  await page.locator("#work .fd .card").first().waitFor();
  await page.locator("#work .tab", { hasText: CLIP }).click();
  await page.locator("#work .reader .title", { hasText: CLIP }).waitFor();
});

for (const [reason, init] of [
  ["hidden", () => Object.defineProperty(document, "visibilityState", { value: "hidden" })],
  ["unfocused", () => document.hasFocus = () => false],
]) run("startup Hello stays quiet while " + reason, async open => {
  const page = await open("?mock=locked", { ready: ".pref-lock", init });
  assert.equal((await hub(page, "session_get")).state, "locked");
  assert.equal(await page.locator(".pref-lock [role=alert]").count(), 0);
});

run("startup Hello opens the vault once, Lock now stays locked", async open => {
  const page = await open("?mock=locked");
  await closeWaiting(page);
  await vaultMenu(page, "Lock now");
  await button(page, "Unlock with Windows Hello").waitFor();
  await shot(page, "unlock-light");
  assert.equal((await hub(page, "session_get")).state, "locked");
  await page.evaluate(() => document.documentElement.dataset.theme = "dark");
  await shot(page, "unlock-dark");
  await button(page, "Unlock with Windows Hello").click();
  await page.locator("#app").waitFor();
});

run("device unlock asks only for the passphrase and switching back removes it", async open => {
  const page = await open();
  await vaultMenu(page, "Encryption and lock");
  const start = page.getByLabel("Only when the app starts");
  await start.waitFor();
  assert(await start.isChecked());
  await shot(page, "unlock-settings");
  const form = dialog(page, "Never on this computer");
  for (const rejected of [false, true]) {
    await start.press("ArrowDown");
    await form.waitFor();
    if (rejected) {
      await form.getByLabel("Current passphrase", { exact: true }).fill("wrong");
      await page.keyboard.press("Enter");
      await waitToast(page, /did not match/);
    }
    await page.keyboard.press("Escape");
    await form.waitFor({ state: "detached" });
    assert(await start.isChecked());
    assert(await start.evaluate(el => el.matches(":focus")));
    await page.keyboard.press("Tab");
    await page.locator(".pref-window :focus").waitFor();
  }
  await start.press("ArrowDown");
  assert.equal(await form.getByText(/recovery key|Hello/).count(), 0);
  await form.getByLabel("Current passphrase", { exact: true }).fill(PASS);
  await page.keyboard.press("Enter");
  await form.waitFor({ state: "detached" });
  assert((await hub(page, "lock_settings_get")).deviceUnlock);
  const device = page.getByRole("radio", { name: /^Never on this computer/ });
  assert(await device.isChecked());
  assert(await device.evaluate(el => el.matches(":focus")));
  await page.keyboard.press("Tab");
  await page.locator(".pref-window :focus").waitFor();
  await start.click();
  await page.locator(".pref-ask label", { hasText: "Only when the app starts" }).locator("input:checked").waitFor();
  assert.equal((await hub(page, "lock_settings_get")).deviceUnlock, false);
});

run("the first passphrase unlock offers Hello once per vault", async open => {
  const page = await open();
  await hub(page, "hello_set", { enabled: false });
  for (let i = 0; i < 2; i++) {
    await vaultMenu(page, "Lock now");
    await page.locator(".pref-lock").waitFor();
    await unlock(page);
    await page.locator("#app").waitFor();
    await closeWaiting(page);
    const offer = dialog(page, "Unlock faster next time?");
    if (!i) {
      await offer.waitFor();
      await shot(page, "unlock-offer");
      await button(page, "Not now").click();
    } else {
      await page.waitForTimeout(300);
      assert.equal(await offer.count(), 0);
    }
  }
});

run("?mock=locked: wrong passphrase, recovery key and Windows Hello are offered; unlocking shows the clips that waited", async (open) => {
  const page = await open("?mock=locked,cancelHello", { ready: ".pref-lock" });
  assert.equal(await page.locator("#app").count(), 0);
  assert.match(await text(page, ".pref-lock"), /Personal is locked .*Clips wait encrypted until you unlock\./);
  assert.doesNotMatch(await text(page, ".pref-lock"), /\d+ waiting/, "no counts while locked");
  for (const secret of SECRETS) assert.ok(!(await page.evaluate(() => document.documentElement.outerHTML)).includes(secret), `"${secret}" is nowhere in the document`);
  await page.locator(".pref-lock [role=alert]").waitFor();
  assert.equal(await page.locator(".pref-lock input").count(), 0);
  await page.evaluate(() => {
    window.__CF_MOCK__.set({ cancelHello: false });
    window.dispatchEvent(new Event("focus"));
  });
  await shot(page, "unlock-cancelled");
  await unlock(page, "not the passphrase");
  await page.getByRole("alert").first().waitFor();
  assert.match(await text(page, ".pref-lock form [role=alert]"), /did not match/);
  await page.getByLabel("Passphrase", { exact: true }).fill("new attempt");
  assert.equal(await page.locator(".pref-lock form [role=alert]").count(), 1);
  await shot(page, "d-lock-wrong");
  await button(page, "Use the recovery key instead").click();
  await page.getByLabel("Recovery key", { exact: true }).waitFor();
  await shot(page, "d-lock-recovery");
  await button(page, "Back to the passphrase").click();
  await button(page, "Unlock with Windows Hello").waitFor();
  await unlock(page);
  await page.locator("#app .tab").first().waitFor();
  const waiting = dialog(page, "Clips saved while locked");
  await waiting.waitFor();
  assert.match(clean(await waiting.innerText()), /Why small tools last Filed in Inbox .*A checklist for moving notes Filed in Inbox .*Unknown origin/);
  await shot(page, "d-lock-waiting");
  await waiting.getByRole("button", { name: "Review" }).click();
  await button(page, "Accept").click();
  await page.getByText("Unknown origin").waitFor({ state: "detached" });
  await page.keyboard.press("Escape");
  await waiting.waitFor({ state: "detached" });
  assert.deepEqual(await tabs(page), ["Home"]);
  await isView(page, "home.home");
  // The clips that waited are in the library now.
  await page.locator("#work .card", { hasText: "Why small tools last" }).first().waitFor();
});

run("Ctrl+Shift+L locks the open vault, as in the design", async (open) => {
    const page = await open();
    await page.keyboard.press("Control+Shift+l");
    await page.locator(".pref-lock").waitFor({ timeout: 3000 });
  });

/* ---------- vaults ---------- */
run("switching Personal → Company changes tabs, sidebars and status; nothing of the first vault stays; switching back restores its tabs", async (open) => {
  const page = await open();
  await ribbon(page, "Clips").click();
  await isView(page, "clips.library");
  await openClipFromSidebarOrHome(page);
  const personal = await tabs(page);
  assert.deepEqual(personal, ["Home", "Clips", CLIP]);
  await page.keyboard.press("Control+Alt+b");
  await vaultMenu(page, "Company");
  await vaultIs(page, "Company");
  await page.locator("#app .tab").first().waitFor();
  await isView(page, "home.home");
  assert.deepEqual(await tabs(page), ["Home"], "the other vault opens with its own tabs");
  await page.locator("#work .pane-body", { hasText: "14 clips in the Company vault" }).waitFor();
  await page.getByRole("treeitem", { name: /^Clients/ }).first().waitFor();
  await page.getByRole("treeitem", { name: /^Industry Brief/ }).waitFor();
  assert.match(await text(page, "#status"), /Company not encrypted .*4 unread/);
  const company = await page.evaluate(() => document.querySelector("#app").innerText);
  for (const stale of [CLIP, "Rust Weekly", "Field Notes", "Engineering", "عربي", "465", "18 unread", "needs a fix", "Personal"]) assert.ok(!company.includes(stale), `"${stale}" of Personal is not shown in Company`);
  assert.equal(await ribbon(page, "Feeds").getAttribute("aria-label"), "Feeds, 4");
  await shot(page, "vault-company");
  // Company gets tabs of its own.
  await ribbon(page, "Canvases").click();
  await isView(page, "canvas.canvas");
  await ribbon(page, "Feeds").click();
  await isView(page, "feeds.articles");
  await page.locator("#work .fd .card").first().waitFor();
  assert.deepEqual(await tabs(page), ["Home", "Whole library", "All articles"]);
  await page.waitForTimeout(600); // the layout is written a moment after the last change
  // Back: Personal's tabs, with the clip in front, and nothing of Company.
  await vaultMenu(page, "Personal");
  await vaultIs(page, "Personal");
  await page.locator("#work .reader .title", { hasText: CLIP }).waitFor();
  assert.deepEqual(await tabs(page), personal);
  const back = await page.evaluate(() => document.querySelector("#app").innerText);
  for (const stale of ["Clients", "Industry Brief", "Standards Watch", "Company"]) assert.ok(!back.includes(stale), `"${stale}" of Company is not shown in Personal`);
  assert.match(await text(page, "#status"), /Personal encrypted .*18 unread/);
  // And Company kept its own.
  await vaultMenu(page, "Company");
  await vaultIs(page, "Company");
  await page.locator("#work .fd .card").first().waitFor();
  assert.deepEqual(await tabs(page), ["Home", "Whole library", "All articles"]);
  // Manage vaults, from the same menu.
  await vaultMenu(page, "Manage vaults");
  await dialog(page, "Manage vaults").waitFor();
  assert.match(clean(await dialog(page, "Manage vaults").innerText()), /Personal .*Encrypted.*Company Open now Not encrypted .*Archive Encrypted, locked .*Open folder as vault New vault Import from Obsidian Done/);
  await shot(page, "d-vaults");
  await button(page, "Done").click();
  // Encrypting a plain vault is its own step, from its settings.
  await page.keyboard.press("Control+,");
  await section(page, "Encryption and lock");
  await button(page, "Encrypt this vault").click();
  await dialog(page, "Encrypt existing files").or(page.locator(".dialog", { hasText: "Encrypt existing files" })).first().waitFor();
  await shot(page, "d-encrypt");
});
async function openClipFromSidebarOrHome(page) { await ribbon(page, "Home").click(); await isView(page, "home.home"); await openClipFromHome(page); }

/* ---------- theme ---------- */
run("the theme switch reaches every part: home, a clip page, an article, the canvas and settings", async (open) => {
  const page = await open();
  const places = [];
  const look = async (label, textSel, backSel) => places.push([label, await tone(page, textSel, "color"), await tone(page, backSel, "backgroundColor")]);
  /** No big bright surface is left in the dark window (a colour written by hand instead of a token would show here). */
  const bright = () => page.evaluate(() => [...document.querySelectorAll("#app *, #layer *")].filter((el) => {
    const box = el.getBoundingClientRect(); if (box.width * box.height < 6000) return false;
    const rgb = getComputedStyle(el).backgroundColor.match(/[\d.]+/g).map(Number); if (rgb.length === 4 && rgb[3] === 0) return false;
    return (0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]) / 255 > 0.7;
  }).map((el) => `${el.tagName.toLowerCase()}.${String(el.className).slice(0, 40)}`));
  async function walk(theme) {
    places.length = 0;
    const found = [];
    await ribbon(page, "Home").click(); await isView(page, "home.home");
    await look("home", "#work .content h1", "#work .content"); await look("home card", "#work .card h3", "#work .card");
    if (theme === "dark") found.push(...await bright());
    await page.locator(`#work .card[aria-label="${CLIP}"]`).first().click(); await isView(page, "clips.clip"); await page.locator("#work .reader .title").waitFor();
    await look("clip", "#work .reader .title", "#work .content"); await look("clip properties", "#work .props .k", "#work .props");
    if (theme === "dark") found.push(...await bright());
    await ribbon(page, "Feeds").click(); await isView(page, "feeds.articles"); await page.locator("#work .fd .card").first().click({ modifiers: ["Control"] }); await isView(page, "feeds.article"); await page.locator("#work .reader .title").waitFor();
    await look("article", "#work .reader .title", "#work .content"); await look("article text", "#work .reader .prose p", "#work .reader");
    if (theme === "dark") found.push(...await bright());
    await ribbon(page, "Canvases").click(); await isView(page, "canvas.canvas"); await page.locator("#work .cv .cn").first().waitFor();
    await look("canvas", "#work .cv .cg-t", "#work .cv");
    await ribbon(page, "Search everything").click(); await isView(page, "search.all");
    await look("search", "#work .sr-page .seg button", "#work .sr-page");
    await page.keyboard.press("Control+,"); await dialog(page, "Settings").waitFor();
    await look("settings", ".pref-main h2", ".pref-main"); await look("settings list", ".pref-window nav button", ".pref-window nav");
    await section(page, "Plugins"); await page.locator(".pref-body .pp-open").first().waitFor();
    await look("plugins", ".pref-body .pp-open:visible", ".pref-body");
    if (theme === "dark") found.push(...await bright());
    await closeSettings(page);
    await look("frame", "#left .tr .lbl", "#left"); await look("status bar", "#status .si", "#status"); await look("ribbon", "#ribbon .ib", "#ribbon");
    for (const [label, ink, paper] of places) {
      if (theme === "dark") { assert.ok(ink > 0.55, `${label}: light text in the dark theme (${ink.toFixed(2)})`); assert.ok(paper < 0.3, `${label}: dark surface in the dark theme (${paper.toFixed(2)})`); }
      else { assert.ok(ink < 0.5, `${label}: dark text in the light theme (${ink.toFixed(2)})`); assert.ok(paper > 0.8, `${label}: light surface in the light theme (${paper.toFixed(2)})`); }
    }
    assert.deepEqual([...new Set(found)], [], `no bright surface is left in the ${theme} window`);
    // Tabs opened by the walk are closed again, so both rounds see the same window.
    while ((await tabs(page)).length > 1) { await page.locator("#work .tab").last().locator(".x").click(); }
  }
  await walk("light");
  await ribbon(page, "Switch to dark").click();
  await page.waitForSelector("html[data-theme=dark]");
  await walk("dark");
  // The same choice from settings turns it back.
  await page.keyboard.press("Control+,");
  await section(page, "Appearance and start");
  await page.getByRole("radio", { name: "Light", exact: true }).click();
  await page.waitForSelector("html[data-theme=light]");
});

run("the ribbon's theme button changes the app's setting, so Settings shows it and the next start keeps it", async (open) => {
    const page = await open();
    await ribbon(page, "Switch to dark").click();
    await page.waitForSelector("html[data-theme=dark]");
    assert.equal((await hub(page, "app_settings_get")).theme, "dark", "the app setting follows the ribbon");
    await page.keyboard.press("Control+,");
    await section(page, "Appearance and start");
    assert.equal(await page.getByRole("radio", { name: "Dark", exact: true }).getAttribute("aria-checked"), "true", "Settings marks Dark");
  });

/* ---------- long Arabic names ---------- */
const LONG = "ملاحظات المشروع الطويلة جداً التي لا تنتهي أبداً وتستمر في الكتابة بلا توقف حتى آخر السطر وما بعده";
const LONG_VAULT = "خزنة الملاحظات الشخصية الطويلة جداً التي لا تنتهي أبداً"; // a vault's name holds 60 characters
run("a long Arabic vault, folder and clip title keep the layout whole at 1280 and at 820 wide", async (open) => {
  const page = await open("", { size: { width: 1280, height: 800 } });
  // The vault's name, through Manage vaults.
  await vaultMenu(page, "Manage vaults");
  await button(page, "Manage Personal").click();
  await page.getByRole("menuitem", { name: "Rename", exact: true }).click();
  await dialog(page, "Rename vault").getByRole("textbox").fill(LONG_VAULT);
  await button(page, "Rename").click();
  await dialog(page, "Rename vault").waitFor({ state: "detached" });
  await button(page, "Done").click();
  // The lock screen with the long name. (Locking also draws the frame anew: see the known defect about renaming below.)
  await vaultMenu(page, "Lock now");
  await page.locator(".pref-lock h1", { hasText: LONG_VAULT }).waitFor();
  assert.ok(await page.evaluate(() => document.scrollingElement.scrollWidth <= innerWidth && document.querySelector(".pref-lock").getBoundingClientRect().right <= innerWidth), "the lock screen keeps its width");
  await page.screenshot({ path: resolve(shots, "arabic-1280-lock.png") });
  await unlock(page);
  await page.locator("#app .tab").first().waitFor();
  await closeWaiting(page);
  await vaultIs(page, LONG_VAULT);
  assert.ok((await text(page, "#status")).includes(LONG_VAULT), "the status bar names the vault");
  // A folder and a note in it, through the hub, as the browser extension or a sync would bring them.
  await hub(page, "folder_add", { path: LONG });
  const note = await hub(page, "clip_create", { folder: LONG, title: `Rust ${LONG}`, markdown: `# ${LONG}\n\n${LONG} ${LONG}\n` });
  await ribbon(page, "Clips").click();
  await isView(page, "clips.library");
  await page.keyboard.press("Control+o");
  await page.keyboard.type("ملاحظات المشروع");
  await page.locator(".palette .pal-g", { hasText: "Folders" }).waitFor();
  await page.locator(".palette .pal-i", { hasText: LONG }).first().click();
  await page.locator(`#work .tab.active .t`, { hasText: "ملاحظات" }).waitFor();
  await page.locator("#work .card, #work .row, #work [data-id]", { hasText: LONG }).first().waitFor();
  await page.locator(`#work [data-id="${note.id}"]`).first().click();
  // It opens in the side page; make it a tab of its own too.
  await page.locator("#work .peek .reader .title", { hasText: LONG }).waitFor();
  const check = async (label) => {
    const problems = await page.evaluate((label) => {
      const wide = innerWidth, out = [];
      const box = (sel) => document.querySelector(sel)?.getBoundingClientRect();
      if (document.scrollingElement.scrollWidth > wide) out.push(`${label}: the window scrolls sideways (${document.scrollingElement.scrollWidth} > ${wide})`);
      for (const sel of ["#ribbon", "#left", "#work", "#status", ".vaultsw", "#work .tabbar", "#work .vh", "#work .peek", "#work .peek .reader .title", "#work .tab.active"]) {
        const b = box(sel); if (!b) continue;
        if (b.right > wide + 1 || b.left < -1) out.push(`${label}: ${sel} leaves the window (${Math.round(b.left)}..${Math.round(b.right)} of ${wide})`);
      }
      const status = box("#status"), left = box("#left"), ribbon = box("#ribbon"), tabbar = box("#work .tabbar");
      if (status && status.height > 34) out.push(`${label}: the status bar grew to ${Math.round(status.height)}px`);
      if (tabbar && tabbar.height > 44) out.push(`${label}: the tab bar grew to ${Math.round(tabbar.height)}px`);
      if (ribbon && ribbon.width > 60) out.push(`${label}: the ribbon grew to ${Math.round(ribbon.width)}px`);
      // Rows of the sidebar and the tabs stay one line high and inside their column.
      if (left && left.width > 0) for (const row of document.querySelectorAll("#left .tr, #left .vaultsw")) {
        const b = row.getBoundingClientRect();
        if (b.right > left.right + 1) out.push(`${label}: a sidebar row is wider than the sidebar: ${row.textContent.slice(0, 30)}`);
        if (row.matches(".tr") && b.height > 40) out.push(`${label}: a sidebar row wraps: ${row.textContent.slice(0, 30)}`);
      }
      for (const tab of document.querySelectorAll("#work .tab")) if (tab.getBoundingClientRect().width > 260) out.push(`${label}: a tab is ${Math.round(tab.getBoundingClientRect().width)}px wide`);
      // Nothing that can be clicked lies outside the window or under the status bar.
      for (const el of document.querySelectorAll("#status .si, #work .vh .acts > *, #work .peek-h button")) {
        const b = el.getBoundingClientRect(); if (b.width && (b.right > wide + 1 || b.left < -1)) out.push(`${label}: ${el.getAttribute("aria-label") ?? el.textContent.slice(0, 20)} is outside the window`);
      }
      return out;
    }, label);
    assert.deepEqual(problems, [], label);
  };
  await check("1280, clip in the side page");
  assert.equal(await page.locator("#left .tr .lbl", { hasText: LONG }).first().evaluate((el) => getComputedStyle(el).direction), "rtl", "the Arabic folder reads right to left in the tree");
  await page.screenshot({ path: resolve(shots, "arabic-1280-peek.png") });
  await page.locator('#work .peek-h [aria-label="Open as a full tab"]').click();
  await isView(page, "clips.clip");
  await page.locator("#work .reader .title", { hasText: LONG }).waitFor();
  await check("1280, clip as a tab");
  assert.match(await text(page, "#work .vh .crumb"), /ملاحظات/);
  await page.screenshot({ path: resolve(shots, "arabic-1280-tab.png") });
  // The vault's name in the status bar, the switcher, settings and the vault window.
  await page.keyboard.press("Control+,");
  await dialog(page, "Settings").waitFor();
  assert.ok(await page.locator(".dialog").first().evaluate((el) => el.getBoundingClientRect().right <= innerWidth && el.scrollWidth <= el.clientWidth + 1), "settings keeps its width with the long vault name");
  await closeSettings(page);
  await page.setViewportSize({ width: 820, height: 700 });
  await page.waitForTimeout(400);
  await check("820, clip as a tab");
  await page.screenshot({ path: resolve(shots, "arabic-820-tab.png") });
  await page.keyboard.press("Control+,");
  await dialog(page, "Settings").waitFor();
  assert.ok(await page.locator(".dialog").first().evaluate((el) => el.getBoundingClientRect().right <= innerWidth + 1 && el.getBoundingClientRect().left >= -1), "settings fits the narrow window");
  await page.screenshot({ path: resolve(shots, "arabic-820-settings.png") });
  await closeSettings(page);
  await ribbon(page, "Home").click();
  await isView(page, "home.home");
  await check("820, home");
  await page.screenshot({ path: resolve(shots, "arabic-820-home.png") });
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(300);
  await check("1280, home");
  await page.screenshot({ path: resolve(shots, "arabic-1280-home.png") });
});

run("long Arabic names: the folder title keeps inside its header beside the side page, the select box does not cover a card's title, a file path reads left to right", async (open) => {
    const page = await open("", { size: { width: 1280, height: 800 } });
    await hub(page, "folder_add", { path: LONG });
    const note = await hub(page, "clip_create", { folder: LONG, title: LONG, markdown: `${LONG}\n` });
    await page.keyboard.press("Control+o");
    await page.keyboard.type("ملاحظات المشروع");
    await page.locator(".palette .pal-i", { hasText: LONG }).first().click();
    await page.locator(`#work [data-id="${note.id}"]`).first().click();
    await page.locator("#work .peek .reader .title", { hasText: LONG }).waitFor();
    const found = await page.evaluate(() => {
      const box = (el) => el.getBoundingClientRect(), out = [];
      const h1 = document.querySelector("#work .base-h h1"), list = document.querySelector("#work .base-h"), peek = document.querySelector("#work .peek");
      if (box(h1).right > Math.min(box(list).right, box(peek).left) + 1) out.push(`the folder title runs ${Math.round(box(h1).right - box(peek).left)}px under the side page`);
      const card = document.querySelector("#work .card"), pick = box(card.querySelector(".pick")), title = box(card.querySelector("h3"));
      if (pick.right > title.left && pick.left < title.right && pick.bottom > title.top && pick.top < title.bottom) out.push("the select box lies on the card's title");
      const file = [...document.querySelectorAll("#work .peek .prop")].find((row) => row.querySelector(".k")?.textContent === "File")?.querySelector(".mono");
      if (!file || !file.querySelector("bdi")) out.push("the parts of the file path are not isolated from each other");
      return out;
    });
    assert.deepEqual(found, []);
  });

run("renaming the open vault shows the new name in the vault switcher and the status bar at once", async (open) => {
    const page = await open();
    await vaultMenu(page, "Manage vaults");
    await button(page, "Manage Personal").click();
    await page.getByRole("menuitem", { name: "Rename", exact: true }).click();
    await dialog(page, "Rename vault").getByRole("textbox").fill("Private");
    await button(page, "Rename").click();
    await dialog(page, "Rename vault").waitFor({ state: "detached" });
    await button(page, "Done").click();
    await page.locator("#work .pane-body", { hasText: "in the Private vault" }).waitFor();
    await page.locator(".vaultsw", { hasText: "Private" }).waitFor({ timeout: 3000 });
    assert.match(await text(page, "#status"), /^Private /);
  });

/* ---------- the rest of the design's screens, reached the way the design reaches them ---------- */
run("design screens: article and clip in the side page, the Arabic article, PDF from a canvas group", async (open) => {
  const page = await open();
  // d-read: an article of the list opens beside the list.
  await ribbon(page, "Feeds").click();
  await isView(page, "feeds.articles");
  await page.locator("#work .fd .card").first().click();
  await page.locator("#work .peek .reader .title").waitFor();
  assert.deepEqual(await tabs(page), ["Home", "All articles"], "the list stays; no new tab");
  assert.match(await text(page, "#work .peek-h"), /1 of 18/);
  await shot(page, "d-read");
  await page.keyboard.press("Escape");
  await page.locator("#work .peek").waitFor({ state: "detached" });
  // d-arabic: an Arabic article as a full tab.
  await page.getByRole("treeitem", { name: /^مدونة المدار/ }).click();
  await page.locator("#work .fd .card").first().waitFor();
  await page.locator("#work .fd .card").first().click({ modifiers: ["Control"] });
  await isView(page, "feeds.article");
  assert.equal(await page.locator("#work .reader [dir=rtl], #work .reader[dir=rtl]").first().getAttribute("lang"), "ar");
  await shot(page, "d-arabic");
  // d-clip: a clip of the list opens beside the list.
  await ribbon(page, "Clips").click();
  await isView(page, "clips.library");
  await page.locator(`#work .card[aria-label="${CLIP}"] h3`).click();
  await page.locator("#work .peek .reader .title", { hasText: CLIP }).waitFor();
  await page.locator("#work .peek .acts .btn, #work .peek-h .btn", { hasText: "Edit" }).first().waitFor();
  await shot(page, "d-clip");
  await page.keyboard.press("Escape");
  // d-pdf-*: Canvases → the reading map → a group → Save as → PDF.
  await ribbon(page, "Canvases").click();
  await isView(page, "canvas.canvas");
  await page.locator("#work .vh .crumb button", { hasText: "Canvases" }).click();
  await menuItem(page, "Local-first reading map").click();
  await page.locator('#work .cv .cg-t[aria-label^="Group Exit before entry"]').click();
  assert.deepEqual((await page.locator("#work .cv-bar button").allInnerTexts()).map(clean), ["Turn into folder", "Colour", "Tie to folder", "Save as", "Ungroup"]);
  await page.locator("#work .cv-bar button", { hasText: "Save as" }).click();
  await menuItem(page, "Save as PDF").click();
  const pdf = await toPdfWindow(page);
  assert.match(clean(await pdf.innerText()), /Clips and their order The exit comes before the entrance/);
  await shot(page, "d-pdf-options-canvas");
  await pdf.getByRole("button", { name: "Cancel" }).click();
});

run("the PDF permission is asked in its own window ('Let Clip to PDF draw pages?') with Not now, Allow this time, Always allow in this vault", async (open) => {
    const page = await open();
    await page.keyboard.press("Control+,");
    await section(page, "Plugins");
    await button(page, "Clip to PDF, details").click();
    await page.locator(".pref-body button:visible", { hasText: "Take back" }).click();
    await page.locator(".pref-body button:visible", { hasText: "Always allow in this vault" }).waitFor();
    await closeSettings(page);
    await openClipFromHome(page);
    await page.locator('#work .acts [aria-label^="More"]').click();
    await page.getByRole("menu").locator(".mi", { hasText: "Save as PDF" }).click();
    const ask = dialog(page, "Let Clip to PDF draw pages?");
    await ask.waitFor({ timeout: 4000 });
    assert.deepEqual((await ask.getByRole("button").allInnerTexts()).map(clean).filter(Boolean), ["Not now", "Allow this time", "Always allow in this vault"]);
    assert.deepEqual(await tabs(page), ["Home", CLIP], "asked over the clip, no extra tab");
    await shot(page, "d-pdf-allow");
    await ask.getByRole("button", { name: /Always allow/ }).click();
    await dialog(page, "Clip to PDF").waitFor({ timeout: 4000 });
    assert.deepEqual(await tabs(page), ["Home", CLIP]);
  });

run("turning a plugin on asks for the vault's permission first, as the hub requires", async (open) => {
  const page = await open();
  await page.keyboard.press("Control+,");
  await section(page, "Plugins");
  await button(page, "Clip to PDF, details").click();
  await page.locator(".pref-body button:visible", { hasText: "Take back" }).click();
  await page.locator(".pref-body button:visible", { hasText: "Always allow in this vault" }).waitFor();
  await page.locator(".pref-body button:visible", { hasText: "Installed plugins" }).click();
  const sw = (name) => page.locator(".pref-body").getByRole("switch", { name });
  await sw("Turn Clip to PDF off").click();
  await waitToast(page, "Plugin turned off.");
  await sw("Turn Clip to PDF on").click();
  const ask = dialog(page, "Allow Clip to PDF in this vault?");
  await ask.waitFor();
  assert.match(clean(await ask.innerText()), /This applies only to Personal.*It can /);
  // Saying no leaves it off and asks the hub for nothing.
  await ask.getByRole("button", { name: "Cancel" }).click();
  await ask.waitFor({ state: "detached" });
  await sw("Turn Clip to PDF on").waitFor();
  await sw("Turn Clip to PDF on").click();
  await ask.getByRole("button", { name: "Allow and turn on" }).click();
  await waitToast(page, "Plugin turned on.");
  await sw("Turn Clip to PDF off").waitFor();
  const plugin = (await hub(page, "plugins_list")).find((item) => item.id === "clip-to-pdf");
  assert.ok(plugin.enabled && plugin.allowedHere, "on and allowed in the open vault");
  // The hub itself refuses to turn a plugin on that the vault has not allowed.
  await hub(page, "plugin_take_back", { pluginId: "clip-to-pdf" });
  await hub(page, "plugin_set_enabled", { pluginId: "clip-to-pdf", enabled: false });
  const refused = await page.evaluate(() => window.__TAURI_INTERNALS__.invoke("plugin_set_enabled", { request: { pluginId: "clip-to-pdf", enabled: true } }).then(() => "turned on", (error) => error.code));
  assert.equal(refused, "not_allowed");
});

/** The buttons, links and fields a click can reach now that lie under the toasts and cannot be scrolled or panned away. */
const underToasts = (page) => page.evaluate(() => {
  const stack = document.querySelector(".toasts"), mine = stack.getBoundingClientRect();
  const moves = (el) => { for (let at = el.parentElement; at && at !== document.body; at = at.parentElement) {
    const style = getComputedStyle(at);
    if (at.hasAttribute("data-pans") || (at.scrollHeight > at.clientHeight + 1 && /auto|scroll/.test(style.overflowY)) || (at.scrollWidth > at.clientWidth + 1 && /auto|scroll/.test(style.overflowX))) return true;
  } return false; };
  return [...document.querySelectorAll("button, a[href], input, select, [role=button], [role=tab], [role=switch], [role=checkbox], [role=toolbar], .dialog .df")].filter((el) => {
    if (stack.contains(el) || moves(el)) return false;
    const box = el.getBoundingClientRect();
    if (!box.width || box.right <= mine.left || box.left >= mine.right || box.bottom <= mine.top || box.top >= mine.bottom) return false;
    const hit = document.elementsFromPoint((box.left + box.right) / 2, (box.top + box.bottom) / 2).find((other) => !stack.contains(other));
    return !!hit && el.contains(hit);
  }).map((el) => (el.getAttribute("aria-label") || el.textContent || el.tagName).trim().slice(0, 40));
});
/** Shows toasts through the app's own kit, as any part would. */
const showToasts = async (page, count = 1) => {
  await page.evaluate(async (n) => { const kit = await import("/src/ui/index.ts"); kit.resetOverlays?.call(null);
    for (let i = 0; i < n; i++) kit.toast("Moved 3 clips to Engineering / Local-first.", { undo: () => {} }); }, count);
  await page.locator(".toast").first().waitFor();
  await page.waitForTimeout(400);
};

run("no button is ever under a toast: a dialog's foot, the canvas tool bar, the wizard's foot and the status bar stay clear", async (open) => {
  // A small window, so the windows over the page reach into the corner where toasts usually sit.
  const page = await open("", { size: { width: 900, height: 560 } });
  const corner = async () => { const box = await page.locator(".toasts").boundingBox(); return [Math.round(900 - box.x - box.width), Math.round(560 - box.y - box.height)]; };
  await showToasts(page, 2);
  assert.deepEqual(await underToasts(page), [], "on Home");
  // The Clip to PDF window (or its permission question) has its main button at the lower right.
  await ribbon(page, "Clip to PDF").click();
  await page.getByRole("dialog").first().waitFor();
  await page.waitForTimeout(700);
  assert.deepEqual(await underToasts(page), [], "over the Clip to PDF window");
  const foot = await page.getByRole("dialog").first().locator(".df .btn").last().boundingBox(), stack = await page.locator(".toasts").boundingBox();
  assert.ok(foot && (stack.y + stack.height <= foot.y || stack.x >= foot.x + foot.width || stack.x + stack.width <= foot.x || stack.y >= foot.y + foot.height), "the window's main button is free");
  await page.keyboard.press("Escape");
  await page.getByRole("dialog").first().waitFor({ state: "detached" });
  await page.waitForTimeout(600);
  assert.deepEqual(await corner(), [16, 38], "back in the usual corner once nothing is in the way");
  // A canvas has its tool bar at the bottom.
  await ribbon(page, "Canvases").click();
  await page.locator("#work .cv .cv-bar").waitFor();
  await showToasts(page, 3);
  await page.waitForTimeout(400);
  assert.deepEqual(await underToasts(page), [], "on a canvas");
  // A question in a window far smaller than the app allows (its least size is 960 by 600).
  await page.setViewportSize({ width: 640, height: 380 });
  await page.evaluate(async () => { const kit = await import("/src/ui/index.ts"); void kit.confirm({ title: "Delete 30 clips?", body: "They are kept for 30 days and can be brought back with Undo.", action: "Continue", danger: true }); });
  await dialog(page, "Delete 30 clips?").waitFor();
  await page.waitForTimeout(700);
  assert.deepEqual(await underToasts(page), [], "over a question");
  await page.keyboard.press("Escape");
});

run("no button is under a toast in first run, where the wizard fills a small window", async (open) => {
  const page = await open("?mock=firstRun", { ready: ".pref-wizard", size: { width: 760, height: 520 } });
  await page.evaluate(() => window.__CF_MOCK__.pick({ folder: "D:/made-up/new" }));
  await button(page, "Create a new folder").click();
  await button(page, "Continue").click();
  await page.getByLabel("Passphrase", { exact: true }).fill(PASS);
  const repeat = page.getByLabel("Type it again", { exact: true });
  await repeat.fill(PASS + " x");
  assert.equal(await page.locator("form [role=alert]").count(), 0);
  await repeat.blur();
  await page.getByRole("checkbox", { name: /I understand/ }).click();
  await button(page, "Create encrypted vault").waitFor();
  assert.equal(await button(page, "Create encrypted vault").isDisabled(), true);
  assert.equal(await repeat.getAttribute("aria-invalid"), "true");
  assert.equal(await repeat.evaluate(el => document.getElementById(el.getAttribute("aria-describedby")).innerText), "The two passphrases do not match.");
  await repeat.fill(PASS);
  await page.waitForFunction(() => !document.querySelector(".pref-step button[type=submit]")?.disabled);
  await page.waitForTimeout(400);
  assert.deepEqual(await underToasts(page), [], "the wizard's Back and Create buttons stay free");
  // The foot is the design's: Back at the left, the main button at the right, both on the card's bottom line.
  const back = await button(page, "Back").boundingBox(), main = await button(page, "Create encrypted vault").boundingBox(), card = await page.locator(".pref-step").boundingBox();
  assert.ok(back.x < card.x + 60 && main.x + main.width > card.x + card.width - 60, "Back left, main action right");
  assert.ok(Math.abs((back.y + back.height / 2) - (main.y + main.height / 2)) < 4, "on one line");
});

run("design screens: states the mock can show (offline, read-only vault, partly encrypted, no catalog)", async (open) => {
  let page = await open("?mock=offline");
  await ribbon(page, "Feeds").click();
  await isView(page, "feeds.articles");
  await page.locator('#work [aria-label="Check feeds now"]').click();
  await page.locator("#work .fd", { hasText: "You are offline" }).waitFor();
  assert.match(await text(page, "#status"), /18 unread, offline/);
  await shot(page, "d-states-offline");
  await page.keyboard.press("Control+,");
  await section(page, "Plugins");
  await button(page, "Add from the catalog").click();
  await page.locator(".pref-body", { hasText: "The catalog cannot be reached" }).waitFor();
  await shot(page, "d-catalog-offline");
  await page.context().close();
  page = await open("?mock=readOnly");
  await ribbon(page, "Clips").click();
  await isView(page, "clips.library");
  await page.locator("#work .card").first().waitFor();
  await shot(page, "d-states-read-only");
  assert.match(await page.evaluate(() => document.querySelector("#app").innerText), /read.only|only be read/i, "the window says the vault is read-only");
  await page.context().close();
  page = await open("?mock=partial");
  assert.match(await text(page, ".vaultsw") + await text(page, "#status"), /62 ?%|partly/i);
  await page.keyboard.press("Control+,");
  await section(page, "Encryption and lock");
  await button(page, "Continue encrypting").click();
  await page.locator(".dialog", { hasText: /62 ?%|Paused|Resume/ }).first().waitFor();
  await shot(page, "d-encrypt-paused");
});

run("review: dangerous questions start on Cancel", async open => {
  const page = await open();
  await page.evaluate(async () => { void (await import("/src/ui/overlays.tsx")).confirm({ title: "Remove?", action: "Delete", danger: true }); });
  await dialog(page, "Remove?").waitFor();
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "Cancel");
});

run("review: mixed article blocks retain safe language and direction", async open => {
  const page = await open();
  assert.equal(await page.evaluate(async () => (await import("/src/views/feeds/clean.ts")).cleanArticle(
    '<p dir="rtl" lang="ar-SA" onclick="x">ملفات 5</p><span dir="bad" lang="a b">x</span>', "", document).html),
    '<p dir="rtl" lang="ar-SA">ملفات 5</p><span>x</span>');
});

run("review: a changed query disarms old results", async open => {
  const page = await open();
  await page.keyboard.press("Control+o");
  const input = page.getByRole("combobox", { name: "Go to" });
  await input.fill("outlive");
  await page.locator(".pal-i", { hasText: CLIP }).waitFor();
  await input.fill("no matches here");
  await page.keyboard.press("Enter");
  assert.equal(await dialog(page, "Quick switcher").count(), 1);
});

run("review: lock clears detached windows, layout and lists", async open => {
  const page = await open();
  await openClipFromHome(page);
  await page.evaluate(async () => {
    const { startDrag, toast } = await import("/src/ui/index.ts");
    startDrag({ dataTransfer: new DataTransfer() }, "clip:old");
    toast("Private toast");
    const lists = await import("/src/views/feeds/lists.ts");
    lists.peekLists.set("old", {});
    lists.listFor("old", () => ({}));
    (await import("/src/views/clips/place.ts")).keepPlace("private", { id: "old", offset: 1 });
  });
  await page.keyboard.press("Control+o");
  await page.keyboard.type("outlive");
  await page.locator(".pal-i", { hasText: CLIP }).waitFor();
  await hub(page, "vault_lock");
  await page.waitForSelector(".pref-lock");
  assert.deepEqual(await page.evaluate(async title => [
    !!document.querySelector(".palette"),
    JSON.stringify((await import("/src/shell/api.ts")).shell.layout()).includes(title),
    !!(await import("/src/views/clips/place.ts")).placeOf("private"),
    !!(await import("/src/views/feeds/data.ts")).getLib().feeds,
    !!(await import("/src/views/clips/vault.ts")).currentVault(),
    !!(await import("/src/ui/Tree.tsx")).currentDrag(),
    document.body.innerText.includes("Private toast"),
    !!(await import("/src/views/feeds/lists.ts")).peekLists.size,
    !!(await import("/src/views/feeds/lists.ts")).openLists().length,
  ], CLIP), Array(9).fill(false));
});

run("review: every module cache retires on same-vault reopen, switch and lock", async open => {
  const page = await open();
  // Expose the private caches only in this browser context.
  const stores = {
    "shell/Shell.tsx": "captions", "ui/InfiniteList.tsx": "places",
    "views/clips/list.ts": "lengths", "views/clips/place.ts": "kept", "views/canvas/CanvasPage.tsx": "kept",
    "views/feeds/parts.tsx": "heights, seen", "views/feeds/lists.ts": "cache, peekLists",
    "views/search/SearchPage.tsx": "cache", "views/clips/vault.ts": "vaultSettings, categoryList, treeOf, tagsOf, canvasesOf",
  };
  await page.route(url => url.pathname.slice(5) in stores, async route => {
    const key = new URL(route.request().url()).pathname.slice(5);
    const response = await route.fetch();
    await route.fulfill({ response, body: await response.text() + '\nwindow.stores["' + key + '"] = {' + stores[key] + '};' });
  });
  await page.addInitScript(() => { window.stores = {}; });
  await page.reload();
  await page.waitForSelector("#app .tab");
  assert.deepEqual(await page.evaluate(() => Object.keys(window.stores).sort()), Object.keys(stores).sort());
  const stale = await page.evaluate(async () => {
    const { acceptSession, getSession } = await import("/src/api/session.ts");
    const clips = window.stores["views/clips/vault.ts"];
    const maps = Object.values(window.stores).flatMap(Object.values).filter(v => v instanceof Map);
    const shared = [clips.treeOf, clips.tagsOf, clips.canvasesOf];
    const id = getSession().vault.id;
    const result = [];
    for (const state of ["open", "open", "locked"]) {
      const s = getSession();
      maps.forEach(map => map.set("private", true));
      const old = shared.map(load => load(id, -1));
      acceptSession({ ...s, state, generation: s.generation + 1, vault: { ...s.vault, id: s.generation === 1 ? id : "other" } });
      result.push(maps.some(map => map.has("private")), !!clips.vaultSettings.get(), !!clips.categoryList.get(),
        shared.some((load, i) => load(id, -1) === old[i]));
    }
    return result;
  });
  assert.deepEqual(stale, Array(12).fill(false));
});

run("review: delayed reading settings cannot replace a newer generation", async open => {
  const page = await open();
  await page.keyboard.press("Control+,");
  await section(page, "Feeds and reading");
  await page.evaluate(() => {
    const api = window.__TAURI_INTERNALS__, real = api.invoke;
    api.invoke = async (name, args) => {
      const result = await real(name, args);
      if (name === "view_save") {
        await new Promise(resolve => { window.release = resolve; });
        return { ...result, name: "old reply" };
      }
      return result;
    };
  });
  await page.getByRole("switch", { name: "Show only unread" }).click();
  await page.waitForFunction(() => !!window.release);
  await hub(page, "vault_lock");
  await page.waitForSelector(".pref-lock");
  await page.evaluate(() => window.release());
  assert.equal(await page.evaluate(async () => (await import("/src/views/feeds/data.ts")).getLib().view), null);
});

run("review: article focus follows its id after refresh", async open => {
  const page = await open();
  await ribbon(page, "Feeds").click();
  const row = page.locator(".fd [data-idx='0']");
  await row.focus();
  const id = await row.getAttribute("data-id");
  await page.evaluate(async () => {
    const [list] = (await import("/src/views/feeds/lists.ts")).openLists();
    list.rows = [list.rows[1], list.rows[0], ...list.rows.slice(2)];
    list.patch(list.rows[0].card.id, {});
  });
  await page.waitForSelector(".fd [data-idx='1'][data-id='" + id + "']");
  assert.equal(await page.locator(".fd .cur").getAttribute("data-id"), id);
});

run("review: duplicate titles resolve by encrypted logical path", async open => {
  const page = await open();
  const title = "Same name";
  const a = await hub(page, "clip_create", { title, folder: "Inbox" });
  const b = await hub(page, "clip_create", { title, folder: "Engineering/Rust" });
  const result = await page.evaluate(async ([a, b]) => {
    const { resolveNote } = await import("/src/views/clips/ClipPage.tsx");
    const { relativeLink } = await import("/src/views/clips/words.ts");
    const s = await window.__TAURI_INTERNALS__.invoke("session_get", { request: {} });
    return resolveNote(s.vault.id, relativeLink(a.relativePath, b.relativePath), a);
  }, [a, b]);
  assert.equal(result, b.id);
  assert.match(b.relativePath, /\.md\.age$/);
});

run("review: a malformed image cannot break reading", async open => {
  const page = await open();
  const doc = await hub(page, "clip_by_title", { title: CLIP });
  const { revision } = await hub(page, "clip_get", { id: doc.id });
  await hub(page, "clip_save", { id: doc.id, expectedRevision: revision, markdown: "![diagram](diagram-100%.png)\n\nStill readable" });
  await page.locator('#work .card[aria-label="' + CLIP + '"]').first().click();
  await isView(page, "clips.clip");
  await page.locator(".prose, .state").first().waitFor();
  assert.match(await page.locator("#work").innerText(), /Still readable/);
});

run("last round: missing explicit paths never use titles or outgoing links", async open => {
  const page = await open();
  const doc = await hub(page, "clip_create", { title: "Report", folder: "Inbox" });
  const result = await page.evaluate(async doc => {
    const { resolveNote } = await import("/src/views/clips/ClipPage.tsx");
    const s = await window.__TAURI_INTERNALS__.invoke("session_get", { request: {} });
    const source = { ...doc, links: { from: [{ title: "Other", id: "wrong" }] } };
    return Promise.all(["Report", "../Work/Report.md", "../Work/Other.md"].map(t => resolveNote(s.vault.id, t, source)));
  }, doc);
  assert.deepEqual(result, [doc.id, null, null]);
});

run("last round: article shortcuts follow row focus with a side page", async open => {
  const page = await open();
  await ribbon(page, "Feeds").click();
  const rows = page.locator(".fd [data-idx]");
  await rows.first().click();
  await page.locator(".fd-doc .reader").waitFor();
  const a = await rows.first().getAttribute("data-id"), b = await rows.nth(1).getAttribute("data-id");
  const starred = async id => (await hub(page, "article_get", { id, markRead: false })).card.starred;
  const before = [await starred(a), await starred(b)];
  await rows.nth(1).focus();
  await page.keyboard.press("s");
  assert.deepEqual([await starred(a), await starred(b)], [before[0], !before[1]]);
  await page.locator(".fd-doc .reader").evaluate(el => { el.tabIndex = -1; el.focus(); });
  await page.keyboard.press("s");
  assert.deepEqual([await starred(a), await starred(b)], [!before[0], !before[1]]);
});

run("last round: diagram command edits the focused split", async open => {
  const page = await open();
  const editors = page.locator("#work .cfe .cm-content");
  for (const i of [0, 1]) {
    const doc = await hub(page, "clip_create", { title: "Pane " + i, folder: "Inbox" });
    await page.evaluate(async ([id, pane]) => {
      const { shell } = await import("/src/shell/api.ts");
      if (pane) shell.split();
      shell.navigate("clips.clip", { id, edit: true });
    }, [doc.id, i]);
    await editors.nth(i).click();
    await page.keyboard.type("Selection " + i);
    await page.keyboard.press("Control+a");
  }
  await editors.first().click();
  await page.keyboard.press("Control+a");
  await page.keyboard.press("Control+p");
  await page.keyboard.type("make a diagram");
  await page.locator(".palette .pal-i", { hasText: "Diagrams: make a diagram" }).click();
  const options = dialog(page, "Make a diagram");
  await options.locator("iframe").first().waitFor();
  await options.getByRole("button", { name: "Insert" }).click();
  await options.waitFor({ state: "detached" });
  assert.match(await editors.nth(1).innerText(), /Selection 1/);
  assert.doesNotMatch(await editors.first().innerText(), /Selection 0/);
});

run("visual review: article tools leave room for the title and empty feeds cannot refresh", async open => {
  const page = await open("", { size: {width:1280,height:800} });
  await ribbon(page, "Feeds").click();
  await page.evaluate(async () => (await import("/src/views/feeds/data.ts")).setLook({ layout: "list" }));
  const row = page.locator(".fd .rw").first();
  await row.click();
  await page.locator(".fd-doc .reader").waitFor();
  await row.hover();
  const title = await row.locator(".rt").boundingBox(), actions = await row.locator(".ra").boundingBox();
  const visible = title.width > 60 && title.x + title.width <= actions.x;
  const clipped = page.locator(".fd .rw").nth(1);
  await clipped.hover();
  await clipped.getByRole("button", { name: "Clip", exact: true }).click();
  await clipped.locator(".fa.done").waitFor();
  const box = await clipped.boundingBox();
  assert.ok((await clipped.locator(".ra").boundingBox()).x > box.x + box.width / 2, "center click still opens the article");
  await page.evaluate(async () => (await import("/src/views/feeds/data.ts")).patchLib({ feeds: [] }));
  assert.deepEqual([visible, await page.getByRole("button", {name:"Check feeds now"}).isDisabled()], [true,true]);
});

run("visual review: Arabic emphasis stays upright in reading and visual editing", async open => {
  const page = await open();
  const doc = await hub(page, "clip_create", { title: "الخصوصية", folder: "Inbox", markdown: "هذه *كلمات عربية* للتجربة.\n\n> هذا اقتباس عربي.\n" });
  for (const edit of [false, true]) {
    await page.evaluate(async params => (await import("/src/shell/api.ts")).shell.navigate("clips.clip", params), {id: doc.id, edit});
    const emphasis = page.locator(edit ? ".cfe .cfe-em" : ".lib .prose em").first();
    await emphasis.waitFor();
    assert.deepEqual(await emphasis.evaluate(el => [getComputedStyle(el).fontStyle, getComputedStyle(el).fontWeight]), ["normal","600"]);
  }
});

const folderShot = async (page, name) => {
  if (!process.env.FOLDER_SHOTS) return;
  for (const theme of ["light", "dark"]) {
    await page.evaluate(theme => document.documentElement.dataset.theme = theme, theme);
    await page.waitForTimeout(300);
    await page.screenshot({ path: resolve(here, "../../../test_evidence/screens/folder-" + name + "-" + theme + ".png"),
      mask: [page.locator(".pref-key code")] });
  }
};

run("protected folders preserve the rest of the window and hide locked content", async open => {
  const page = await open();
  const tree = page.getByRole("tree", { name: "Clip folders" });
  const row = name => tree.locator(".tr").filter({ has: page.getByText(name, { exact: true }) }).first();
  const item = async (folder, label) => {
    await row(folder).focus();
    await page.keyboard.press("Shift+F10");
    await page.getByRole("menu").getByText(label, { exact: true }).click();
  };
  const snap = name => folderShot(page, name);
  const fill = (name, value) => page.getByLabel(name, { exact: true }).fill(value);
  await vaultMenu(page, "Waiting clips");
  await page.getByText("Clips are waiting in Private.", { exact: false }).waitFor();
  await snap("waiting");
  await page.keyboard.press("Escape");
  await row("Private").click();
  await page.getByText("Clips are waiting in Private.", { exact: false }).waitFor();
  assert.equal(await row("Private").locator(".n").innerText(), "Locked");
  await snap("locked");
  await button(page, "Use recovery key instead").click();
  await snap("recovery-unlock");
  await fill("Recovery key", "P4TX-9LQA-6MRD-HK2V-W8NC-Y3EJ");
  await page.keyboard.press("Enter");
  await page.locator(".card [aria-label='Protected folder']").first().waitFor();
  await snap("open");
  await row("Private").click({ button: "right" });
  await page.getByRole("menu").getByText("Change password", { exact: true }).waitFor();
  await snap("menu");
  await page.keyboard.press("Escape");
  const card = page.locator(".lib .card").first();
  const id = await card.getAttribute("data-id");
  await card.click();
  await page.locator(".reader [aria-label='Protected folder']").first().waitFor();
  await snap("clip");
  await item("Private", "Lock");
  await page.locator(".folder-gate").waitFor();
  assert.equal(await page.locator(".reader").count(), 0);
  assert.ok(id && !JSON.stringify(await hub(page, "layout_get")).includes(id));
  await item("Engineering", "Protect");
  await page.getByLabel("Folder password", { exact: true }).waitFor();
  await snap("protect");
  await fill("Folder password", NEW_PASS);
  await fill("Type it again", NEW_PASS);
  await page.getByText("Also unlock with Windows Hello on this computer", { exact: true }).click();
  await button(page, "Protect folder").and(page.locator(":enabled")).press("Enter");
  const key = await page.locator(".pref-key code").innerText();
  await page.locator(".pref-key button:focus").waitFor();
  await snap("key");
  await page.keyboard.press("Tab"); // Save as a file
  await page.keyboard.press("Tab"); // Print
  await page.keyboard.press("Tab");
  await page.locator('[role="checkbox"]:focus').waitFor();
  await page.keyboard.press("Space");
  await page.keyboard.press("Tab");
  await page.locator(".pref-verify:focus").waitFor();
  await fill("Type the recovery key back", key);
  await page.keyboard.press("Enter");
  await page.locator(".dialog b:focus", { hasText: "Protecting folder" }).waitFor();
  await page.keyboard.press("Tab");
  await button(page, "Pause").and(page.locator(":focus")).press("Enter");
  await button(page, "Resume").waitFor();
  await snap("progress");
  await button(page, "Resume").click();
  await button(page, "Pause").focus();
  await button(page, "Done").waitFor({ timeout: 30000 });
  await snap("result");
  await page.getByRole("heading", { name: "Some files failed" }).and(page.locator(":focus")).waitFor();
  await page.keyboard.press("Escape");
  await page.getByRole("dialog").waitFor({ state: "detached" });
  await row("Engineering").click();
  await item("Engineering", "Lock");
  await button(page, "Unlock with Windows Hello").waitFor();
  await snap("hello");
  await button(page, "Unlock with Windows Hello").click();
  await page.locator(".lib .card").first().waitFor();
  await page.setViewportSize({ width: 810, height: 640 });
  for (const label of ["Change password", "New recovery key", "Windows Hello", "Remove protection"]) {
    await item("Engineering", label);
    await page.locator(".dialog button").last().waitFor();
    await snap(label.toLowerCase().replaceAll(" ", "-"));
    assert.ok(await page.locator(".dialog").evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    if (label !== "Remove protection") await page.keyboard.press("Escape");
  }
  await fill("Current folder password", NEW_PASS);
  await button(page, "Remove protection").click();
  await page.getByText("Protection removed.", { exact: false }).waitFor({ timeout: 30000 });
  await snap("removed");
  await button(page, "Done").click();
  assert.ok(!(await hub(page, "folders_tree")).folders.find(f => f.path === "Engineering").protection);
});

run("a locked canvas card survives saving and resolves again on unlock", async open => {
  const page = await open();
  const unlock = () => hub(page, "folder_unlock", { path: "Private", with: { kind: "passphrase", passphrase: "seven quiet lamps guard this drawer" } });
  await unlock();
  const [clip] = (await hub(page, "clips_page", { query: { folder: "Private" } })).items;
  const { id } = await hub(page, "canvas_create", { name: "Card retention", clipIds: [clip.id] });
  await hub(page, "folder_lock", { path: "Private" });
  await page.waitForTimeout(450);
  await page.evaluate(async id => (await import("/src/shell/api.ts")).shell.navigate("canvas.canvas", { id }), id);
  await page.getByRole("button", { name: "Clip: Not available" }).waitFor();
  await folderShot(page, "canvas");
  await button(page, "Add note").click();
  await page.locator(".cn-edit").fill("New note");
  await page.keyboard.press("Control+Enter");
  await page.waitForFunction(() => /Canvas saved/.test(document.querySelector("#status")?.textContent ?? ""));
  const saved = await hub(page, "canvas_get", { id });
  assert.ok(saved.nodes.some(n => n.ref === clip.id) && saved.cards[clip.id].missing);
  await unlock();
  await page.waitForFunction(() => document.querySelector(".cn.clip:not(.gone)"));
  assert.ok((await hub(page, "canvas_get", { id })).cards[clip.id].title === clip.title);
});

run("protected folders guard moves and restore the selection and scroll offset", async open => {
  const page = await open();
  const row = name => page.getByRole("tree", { name: "Clip folders" }).getByText(name, { exact: true });
  await row("Research").click();
  await page.locator(".lib .card").first().waitFor();
  const card = page.locator(".lib .card").first();
  const id = await card.getAttribute("data-id");
  await card.click({ button: "right" });
  await menuItem(page, "Move to").click();
  await menuItem(page, "Private").click();
  await dialog(page, "Unlock folder").waitFor();
  await folderShot(page, "target");
  await page.getByLabel("Current folder password", { exact: true }).fill("seven quiet lamps guard this drawer");
  await button(page, "Unlock folder").click();
  await waitToast(page, "Moved");
  assert.equal((await hub(page, "clip_get", { id })).folder, "Private");
  await row("Private").click();
  await page.locator('.lib [data-id="' + id + '"]').click({ button: "right" });
  await menuItem(page, "Move to").click();
  await menuItem(page, "Inbox").click();
  await dialog(page, "Move out of the protected folder?").waitFor();
  await folderShot(page, "move");
  await page.keyboard.press("Escape");
  assert.equal((await hub(page, "clip_get", { id })).folder, "Private");
  await row("Research").click();
  await page.locator(".lib .card").nth(12).focus();
  await page.keyboard.press("x");
  await page.locator(".selbar").waitFor();
  const list = page.locator(".lib [data-list]").first();
  const top = await list.evaluate(el => el.scrollTop = 440);
  await page.waitForTimeout(300);
  await row("Private").click({ button: "right" });
  await page.getByRole("menu").getByText("Lock", { exact: true }).click();
  await row("Private").locator("..").getByText("Locked", { exact: true }).waitFor();
  await page.locator(".selbar").waitFor();
  await page.waitForFunction(top => Math.abs(document.querySelector(".lib [data-list]")?.scrollTop - top) < 3, top);
  assert.equal(await page.locator(".lib .card.picked").count(), 1);
});

describe("the whole app on the mock", { concurrency: 4 }, () => { scenarios.forEach(register); });
