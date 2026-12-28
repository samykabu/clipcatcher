// The frame in a real browser: headless Edge through playwright-core, against the demo page
// (test-pages/shell.html). The whole app on the mocked hub is in test/app-ui.test.mjs.
// It starts its own Vite server and closes everything it opened.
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
  server = await createServer({ root: resolve(here, ".."), cacheDir: "node_modules/.vite-shell-test", logLevel: "silent", server: { port: 1437, strictPort: false, hmr: false } });
  await server.listen();
  base = `http://localhost:${server.config.server.port}`;
  browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
}, { timeout: 120_000 });
after(async () => { await browser?.close(); await server?.close(); });

async function open(query = "", size = { width: 1280, height: 800 }, context) {
  const page = await (context ?? browser).newPage(context ? {} : { viewport: size });
  if (context) await page.setViewportSize(size);
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => { if (message.type() === "error" && !/Failed to load resource/.test(message.text())) errors.push(message.text()); });
  page.on("response", (response) => { if (response.status() >= 400 && !response.url().endsWith("/favicon.ico")) errors.push(response.status() + " " + new URL(response.url()).pathname); });
  await page.goto(`${base}/test-pages/shell.html${query}`);
  await page.waitForSelector("#app .tab");
  await page.waitForTimeout(150);
  return page;
}
const tabs = (page, pane = 0) => page.locator(`[data-pane="${pane}"] .tab`).evaluateAll((els) => els.map((el) => el.querySelector(".t").textContent + (el.classList.contains("pinned") ? "*" : "") + (el.classList.contains("active") ? "!" : "")));
const folders = (page) => page.getByRole("tree", { name: "Clip folders" });
const run = (name, fn) => test(name, { timeout: 180000 }, () => twice(async () => { let page; const give = async (...args) => (page = await open(...args)); try { await fn(give); } finally { await page?.close(); } }, name));

run("the frame shows its parts, with names for assistive technology", async (open) => {
  const page = await open();
  assert.deepEqual(await tabs(page), ["Home*!", "Clips", "Whole library", "All articles"]);
  for (const name of ["Main", "Left sidebar", "Status"]) assert.equal(await page.locator(`[aria-label="${name}"]`).count(), 1, name);
  assert.deepEqual(await page.locator("#ribbon .ib").evaluateAll((els) => els.map((el) => el.getAttribute("aria-label"))),
    ["Home", "Clips", "Canvases", "Feeds, 18", "States", "Command palette", "Clip to PDF", "AI agents", "Switch to dark", "Keyboard shortcuts", "Settings"]);
  assert.equal(await page.locator("#ribbon .ib[aria-current=page]").getAttribute("aria-label"), "Home");
  assert.match(await page.locator("#status").innerText(), /Personal\s*encrypted[\s\S]*Clips go to Engineering \/ Local-first[\s\S]*4 demo cards[\s\S]*1 feed needs a fix[\s\S]*Browser connected/);
  assert.match(await page.locator(".vaultsw").innerText(), /Personal\s*Encrypted, unlocked/);
  // Every button has a name.
  assert.deepEqual(await page.locator("button").evaluateAll((els) => els.filter((el) => !(el.getAttribute("aria-label") || el.textContent.trim())).map((el) => el.outerHTML.slice(0, 80))), []);
  // The grid of the design: ribbon 44, left 268, status 26.
  const box = async (sel) => page.locator(sel).boundingBox();
  assert.equal((await box("#ribbon")).width, 44);
  assert.equal((await box("#left")).width, 268);
  assert.equal((await box("#status")).height, 26);
  assert.equal((await box(".tabbar")).height, 38);
});

run("tabs open, close, pin and keep the last one", async (open) => {
  const page = await open();
  await page.keyboard.press("Control+t");
  assert.deepEqual(await tabs(page), ["Home*", "Clips", "Whole library", "All articles", "New tab!"]);
  await page.getByRole("button", { name: "Open your clips" }).click();
  assert.deepEqual(await tabs(page), ["Home*", "Clips", "Whole library", "All articles", "Clips!"]);
  await page.keyboard.press("Control+w");
  assert.deepEqual(await tabs(page), ["Home*", "Clips", "Whole library", "All articles!"]);
  // The ribbon brings the open tab forward instead of opening another.
  await page.locator("#ribbon").getByRole("button", { name: "Clips" }).click();
  assert.deepEqual(await tabs(page), ["Home*", "Clips!", "Whole library", "All articles"]);
  await page.getByRole("button", { name: "Close Whole library" }).click({ force: true });
  await page.locator(".tab", { hasText: "All articles" }).click({ button: "middle" });
  assert.deepEqual(await tabs(page), ["Home*", "Clips!"]);
  // A pinned tab says why it stays.
  await page.locator(".tab", { hasText: "Home" }).click();
  await page.keyboard.press("Control+w");
  await page.getByText("This tab is pinned. Unpin it to close.").waitFor();
  assert.equal((await tabs(page)).length, 2);
  // Pin from the menu, then unpin and close down to the last tab.
  await page.locator(".tab", { hasText: "Clips" }).click({ button: "right" });
  await page.getByRole("menuitem", { name: "Pin", exact: true }).click();
  assert.deepEqual(await tabs(page), ["Home*", "Clips*!"]);
  await page.getByRole("button", { name: "Clips is pinned. Tab options" }).click();
  await page.getByRole("menuitem", { name: "Unpin" }).click();
  await page.keyboard.press("Control+w");
  await page.locator(".tab", { hasText: "Home" }).click({ button: "right" });
  await page.getByRole("menuitem", { name: "Unpin" }).click();
  await page.keyboard.press("Control+w");
  assert.deepEqual(await tabs(page), ["New tab!"]);
});

run("tabs work from the keyboard and can be reordered by key and by drag", async (open) => {
  const page = await open();
  await page.locator(".tab.active").focus();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowRight");
  assert.deepEqual(await tabs(page), ["Home*", "Clips", "Whole library!", "All articles"]);
  assert.equal(await page.evaluate(() => document.activeElement.querySelector(".t")?.textContent), "Whole library");
  await page.keyboard.press("Control+Shift+ArrowLeft");
  assert.deepEqual(await tabs(page), ["Home*", "Whole library!", "Clips", "All articles"]);
  await page.keyboard.press("Control+Shift+PageDown");
  await page.keyboard.press("Control+Shift+PageDown");
  assert.deepEqual(await tabs(page), ["Home*", "Clips", "All articles", "Whole library!"]);
  await page.keyboard.press("Control+Tab");
  assert.deepEqual(await tabs(page), ["Home*!", "Clips", "All articles", "Whole library"]);
  await page.keyboard.press("Control+Shift+Tab");
  await page.locator(".tab.active").focus();
  await page.keyboard.press("Delete");
  assert.deepEqual(await tabs(page), ["Home*", "Clips", "All articles!"]);
  await page.locator(".tab", { hasText: "All articles" }).dragTo(page.locator(".tab", { hasText: "Clips" }));
  assert.deepEqual(await tabs(page), ["Home*", "All articles!", "Clips"]);
});

run("back and forward belong to each tab", async (open) => {
  const page = await open();
  await page.locator(".tab", { hasText: "Clips" }).click();
  const back = page.getByRole("button", { name: "Back" }), forward = page.getByRole("button", { name: "Forward" });
  assert.ok(await back.isDisabled());
  await folders(page).getByRole("treeitem", { name: /^Design/ }).click();
  assert.deepEqual(await tabs(page), ["Home*", "Design!", "Whole library", "All articles"]);
  assert.match(await page.locator(".vh .crumb").first().innerText(), /Clips\s*Design/);
  await page.keyboard.press("Alt+ArrowLeft");
  assert.deepEqual(await tabs(page), ["Home*", "Clips!", "Whole library", "All articles"]);
  assert.ok(await back.isDisabled());
  await forward.click();
  assert.equal((await tabs(page))[1], "Design!");
  // Another tab has its own history.
  await page.locator(".tab", { hasText: "Whole library" }).click();
  assert.ok(await back.isDisabled() && await forward.isDisabled());
});

run("panes split right and down, take tabs from each other, stack and close", async (open) => {
  const page = await open();
  await page.locator(".tab", { hasText: "Clips" }).click();
  await page.keyboard.press("Control+\\");
  assert.equal(await page.locator(".pane").count(), 2);
  assert.deepEqual(await tabs(page, 1), ["Clips!"]);
  assert.ok(await page.locator('[data-pane="0"]').evaluate((el) => el.classList.contains("unfocused")));
  // With two panes the same key sends the tab over; the only tab of a pane stays.
  await page.keyboard.press("Control+\\");
  await page.getByText("This is the only tab in the pane.").waitFor();
  await page.locator('[data-pane="0"] .tab', { hasText: "Whole library" }).click();
  await page.keyboard.press("Control+\\");
  assert.deepEqual(await tabs(page, 1), ["Clips", "Whole library!"]);
  // Resize with the keyboard.
  const before = (await page.locator('[data-pane="0"]').boundingBox()).width;
  await page.getByRole("separator", { name: "Resize panes" }).focus();
  await page.keyboard.press("ArrowLeft");
  assert.ok((await page.locator('[data-pane="0"]').boundingBox()).width < before);
  // Drag a tab into the other pane.
  await page.locator('[data-pane="1"] .tab', { hasText: "Clips" }).dragTo(page.locator('[data-pane="0"] .tab', { hasText: "All articles" }));
  assert.deepEqual(await tabs(page, 0), ["Home*", "Clips", "Clips!", "All articles"]);
  // Stack: the other tabs become spines.
  await page.locator('[data-pane="0"]').getByRole("button", { name: "Pane options: split, stack" }).click();
  await page.getByRole("menuitem", { name: "Stack tabs" }).click();
  assert.deepEqual(await page.locator('[data-pane="0"] .spine').evaluateAll((els) => els.map((el) => el.getAttribute("aria-label"))), ["Home", "Clips", "All articles"]);
  await page.locator('[data-pane="0"] .spine', { hasText: "All articles" }).click();
  assert.match(await page.locator('[data-pane="0"] .tabbar').innerText(), /4 stacked/);
  assert.equal(await page.locator('[data-pane="0"] .spine').count(), 3);
  // Close the pane: its tabs join the other.
  await page.locator('[data-pane="0"]').getByRole("button", { name: "Pane options: split, stack" }).click();
  await page.getByRole("menuitem", { name: "Close this pane" }).click();
  assert.equal(await page.locator(".pane").count(), 1);
  assert.equal((await tabs(page)).length, 5);
  // Split down from the menu.
  await page.getByRole("button", { name: "Pane options: split, stack" }).click();
  await page.getByRole("menuitem", { name: "Split down" }).click();
  assert.ok(await page.locator("#work").evaluate((el) => el.classList.contains("col")));
  const [a, b] = [await page.locator('[data-pane="0"]').boundingBox(), await page.locator('[data-pane="1"]').boundingBox()];
  assert.ok(b.y > a.y && Math.abs(a.width - b.width) < 2);
});

run("sidebars close, open, resize and switch panels", async (open) => {
  const page = await open("?demo=right");
  assert.equal((await page.locator("#right").boundingBox()).width, 288);
  assert.match(await page.locator("#right").innerText(), /Properties\s*Folder\s*Engineering \/ Local-first/);
  await page.getByRole("button", { name: "Outline and links" }).click();
  assert.match(await page.locator("#right").innerText(), /Outline[\s\S]*What it means/);
  // A page with nothing for the panel leaves the panel's own note.
  await page.locator(".tab", { hasText: "Home" }).click();
  assert.match(await page.locator("#right").innerText(), /Open an article or a clip to see its outline and links here\./);
  await page.getByRole("separator", { name: "Resize right sidebar" }).focus();
  await page.keyboard.press("ArrowLeft");
  assert.equal((await page.locator("#right").boundingBox()).width, 304);
  await page.getByRole("button", { name: "Hide right sidebar" }).click();
  assert.equal(await page.locator("#right").isVisible(), false);
  await page.keyboard.press("Control+b");
  assert.equal(await page.locator("#left").isVisible(), false);
  await page.getByRole("button", { name: "Show left sidebar" }).click();
  const handle = await page.getByRole("separator", { name: "Resize left sidebar" }).boundingBox();
  await page.mouse.move(handle.x + 3, 300);
  await page.mouse.down();
  await page.mouse.move(44 + 340, 300, { steps: 4 });
  await page.mouse.up();
  assert.equal((await page.locator("#left").boundingBox()).width, 340);
  await page.mouse.move(handle.x + 75, 300); await page.mouse.down(); await page.mouse.move(60, 300, { steps: 3 }); await page.mouse.up();
  assert.equal((await page.locator("#left").boundingBox()).width, 200, "it stops at its smallest width");
  await page.locator("#left").getByRole("button", { name: "Search" }).click();
  await page.getByPlaceholder("Search articles and clips").waitFor();
  assert.equal(await page.locator("#left").getByRole("button", { name: "Search" }).getAttribute("aria-pressed"), "true");
  await page.locator("#left").getByRole("button", { name: "New", exact: true }).click();
  assert.deepEqual(await page.getByRole("menuitem").allInnerTexts(), ["New note", "New clip folder"]);
});

run("the wide side page opens beside a list, steps through it and becomes a tab", async (open) => {
  const page = await open();
  await page.locator(".tab", { hasText: "Clips" }).click();
  await page.locator(".card", { hasText: "Merging edits without a server" }).click();
  const peek = page.getByRole("complementary", { name: "Side page" });
  assert.match(await peek.locator("h1").innerText(), /Merging edits/);
  assert.match(await peek.locator(".pos").innerText(), /2 of 465/);
  assert.match(await page.locator("#status").innerText(), /6 min read, 812 words/);
  await page.locator(".card", { hasText: "Merging edits" }).focus();
  await page.keyboard.press("j");
  assert.match(await peek.locator("h1").innerText(), /How two copies agree/);
  await peek.getByRole("button", { name: "Previous" }).click();
  await peek.getByRole("button", { name: "Previous" }).click();
  assert.ok(await peek.getByRole("button", { name: "Previous" }).isDisabled());
  // Its width can be changed and is kept.
  const w = (await peek.boundingBox()).width;
  await page.getByRole("separator", { name: "Resize side page" }).focus();
  await page.keyboard.press("ArrowRight");
  assert.ok((await peek.boundingBox()).width < w);
  await peek.getByRole("button", { name: "Open as a full tab" }).click();
  assert.deepEqual(await tabs(page), ["Home*", "Clips", "Whole library", "All articles", "Your files should outlive the app!"]);
  await page.locator(".tab", { hasText: "Clips" }).click();
  assert.equal(await peek.count(), 0);
  await page.locator(".card", { hasText: "Offline is a normal state" }).click();
  await page.locator(".card", { hasText: "Offline is a normal state" }).focus();
  await page.keyboard.press("Escape");
  assert.equal(await peek.count(), 0);
  // In a narrow pane the side page takes the whole pane.
  await page.setViewportSize({ width: 900, height: 700 });
  await page.locator(".card", { hasText: "Offline is a normal state" }).click();
  assert.equal(await page.locator(".pane-body > .content").first().isVisible(), false);
});

run("menus, dialogs and toasts work from the keyboard", async (open) => {
  const page = await open();
  const more = page.getByRole("button", { name: "More" });
  await more.focus();
  await page.keyboard.press("Enter");
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "Newest first");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("End");
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "Delete view");
  await page.keyboard.press("r");
  assert.match(await page.evaluate(() => document.activeElement.textContent), /Rename/);
  await page.keyboard.press("Escape");
  assert.equal(await page.getByRole("menu").count(), 0);
  assert.equal(await page.evaluate(() => document.activeElement.getAttribute("aria-label")), "More");
  // Ask for a line of text.
  await page.keyboard.press("Enter");
  await page.getByRole("menuitem", { name: /Rename/ }).click();
  const dialog = page.getByRole("dialog", { name: "Rename view" });
  assert.equal(await dialog.locator("input").inputValue(), "All clips");
  await page.keyboard.type("مقالات");
  await page.keyboard.press("Enter");
  await page.getByText("Renamed to مقالات.").waitFor();
  assert.equal(await page.evaluate(() => document.activeElement.getAttribute("aria-label")), "More", "focus returns to where it was");
  // Focus stays inside a dialog; Escape closes it.
  await page.getByRole("button", { name: "New note" }).click();
  const note = page.getByRole("dialog", { name: "New note" });
  for (let i = 0; i < 12; i++) { await page.keyboard.press("Tab"); assert.ok(await page.evaluate(() => !!document.activeElement.closest(".dialog")), "tab " + i); }
  await page.keyboard.press("Shift+Tab");
  await page.keyboard.press("Control+t");
  assert.equal((await tabs(page)).length, 4, "shortcuts of the window rest while a dialog is open");
  await page.keyboard.press("Escape");
  assert.equal(await note.count(), 0);
  // Confirm, then undo from the toast.
  await page.getByRole("button", { name: "Remove", exact: true }).click();
  const sure = page.getByRole("dialog", { name: "Remove the folder Rust?" });
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "Cancel");
  await page.keyboard.press("Enter");
  assert.equal(await sure.count(), 0);
  await page.getByRole("button", { name: "Remove", exact: true }).click();
  await page.keyboard.press("Tab");
  assert.equal(await page.evaluate(() => document.activeElement.textContent), "Remove folder");
  await sure.getByRole("button", { name: "Cancel" }).click();
  assert.equal(await page.locator(".toast").count(), 1);
  await page.getByRole("button", { name: "Clip", exact: true }).click();
  const toast = page.locator(".toast", { hasText: "Saved Offline is a normal state" });
  assert.equal(await toast.getAttribute("role"), "status");
  await toast.getByRole("button", { name: "Undo" }).click();
  await page.getByText("Put back.").waitFor();
  assert.equal(await toast.count(), 0);
  await page.getByRole("button", { name: "Fail" }).click();
  assert.equal(await page.locator(".toast.bad").getAttribute("role"), "alert");
  for (let i = 0; i < 4; i++) await page.getByRole("button", { name: "Clip", exact: true }).click();
  assert.equal(await page.locator(".toast").count(), 3, "at most three at once");
  await page.locator(".toast").first().getByRole("button", { name: "Dismiss" }).click();
  assert.equal(await page.locator(".toast").count(), 2);
});

run("tooltips show the name and the shortcut on keyboard focus", async (open) => {
  const page = await open();
  await page.locator(".tab.active").focus();
  await page.keyboard.press("Tab");
  await page.keyboard.press("Tab");
  await page.locator(".tip").waitFor();
  assert.equal(await page.locator(".tip").innerText(), "New tabCtrl+T");
  await page.keyboard.press("Escape");
  assert.equal(await page.locator(".tip").count(), 0);
  await page.locator("#ribbon").getByRole("button", { name: "Settings" }).hover();
  await page.locator(".tip").waitFor();
  const [tip, button] = [await page.locator(".tip").boundingBox(), await page.locator("#ribbon").getByRole("button", { name: "Settings" }).boundingBox()];
  assert.ok(tip.x > button.x + button.width, "ribbon tooltips sit to the right");
});

run("the tree: arrows, rename in place, show all, drag and drop with undo", async (open) => {
  const page = await open();
  const all = (name) => page.locator("#left").getByRole("treeitem", { name });
  const row = (name) => folders(page).getByRole("treeitem", { name });
  await row(/^Engineering/).focus();
  assert.equal(await row(/^Engineering/).getAttribute("aria-expanded"), "true");
  await page.keyboard.press("ArrowLeft");
  assert.equal(await row(/^Engineering/).getAttribute("aria-expanded"), "false");
  assert.equal(await row(/^Rust/).count(), 0);
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowRight");
  assert.match(await page.evaluate(() => document.activeElement.textContent), /^Rust/);
  await page.keyboard.press("ArrowLeft");
  assert.match(await page.evaluate(() => document.activeElement.textContent), /^Engineering/, "left on a closed row goes to its parent");
  await page.keyboard.press("d");
  assert.match(await page.evaluate(() => document.activeElement.textContent), /^Databases/);
  // Files show under their folder; a long folder ends with "Show all".
  assert.equal(await row("Offline is a normal state").getAttribute("aria-level"), "3");
  await row("Show all 9").click();
  assert.equal((await tabs(page)).filter((t) => t.endsWith("!"))[0], "Local-first!");
  // Rename in place: F2, type, Enter. Escape leaves the name.
  await row(/^Design/).focus();
  await page.keyboard.press("F2");
  const input = page.locator("#left input.rename");
  assert.equal(await input.inputValue(), "Design");
  await page.keyboard.type("تصميم وواجهات");
  await page.keyboard.press("Enter");
  await row(/^تصميم وواجهات/).waitFor();
  assert.match(await page.evaluate(() => document.activeElement.textContent), /^تصميم/, "the row has the focus again");
  await page.keyboard.press("F2");
  await page.keyboard.type("x");
  await page.keyboard.press("Escape");
  assert.equal(await row(/^تصميم وواجهات/).count(), 1);
  // The menu key opens the row's menu.
  await page.keyboard.press("Shift+F10");
  assert.deepEqual(await page.getByRole("menuitem").allInnerTexts(), ["Open in new tab", "Rename\nF2", "Remove folder"]);
  await page.keyboard.press("Escape");
  // Drag a folder into another, then undo.
  await row(/^Inbox/).dragTo(row(/^Research/));
  await page.getByText("Moved Inbox into Research.").waitFor();
  assert.equal(await row(/^Inbox/).getAttribute("aria-level"), "2");
  await page.locator(".toast", { hasText: "Moved Inbox" }).getByRole("button", { name: "Undo" }).click();
  assert.equal(await row(/^Inbox/).getAttribute("aria-level"), "1");
  // A row only takes what it accepts: a feed cannot go into a clip folder.
  await all(/^Rust Weekly/).dragTo(row(/^Research/));
  assert.equal(await page.locator(".toast", { hasText: "Rust Weekly" }).count(), 0);
  await all(/^Rust Weekly/).dragTo(all(/^عربي/));
  await page.getByText("Rust Weekly is now in عربي.").waitFor();
  // Sections fold, and stay folded.
  await page.locator("#left").getByRole("button", { name: "Canvases" }).click();
  assert.equal(await all("Whole library").count(), 0);
});

run("a long list loads while scrolling, says where it is, and keeps its place", async (open) => {
  const page = await open();
  await page.locator(".tab", { hasText: "Clips" }).click();
  const list = page.locator("[data-list]");
  assert.match(await page.locator(".more").innerText(), /Showing 30 of 465 clips\. More load as you scroll\./);
  assert.equal(await page.locator(".vh .list-count").innerText(), "30 of 465 clips");
  await list.evaluate((el) => { el.scrollTop = el.scrollHeight; });
  await page.waitForFunction(() => document.querySelectorAll("[data-list] .card").length >= 60);
  // The button does the same for people who do not scroll, and moves the focus to the first new item.
  const count = await page.locator("[data-list] .card").count();
  // Pressed where it is: a pointer click would first scroll the foot into view, and that alone loads more.
  await page.getByRole("button", { name: "Load more" }).evaluate((el) => el.click());
  await page.waitForFunction((n) => document.querySelectorAll("[data-list] .card").length > n, count);
  await page.waitForFunction((n) => Number(document.activeElement?.closest("[data-idx]")?.getAttribute("data-idx") ?? -1) >= n, count); // scrolling may have loaded a step in between
  // The place is kept when the tab is left and shown again.
  await list.evaluate((el) => { el.scrollTop = 1234; });
  await page.locator(".tab", { hasText: "Home" }).click();
  await page.locator(".tab", { hasText: "Clips" }).click();
  assert.equal(await list.evaluate((el) => el.scrollTop), 1234);
  assert.ok(await page.getByRole("button", { name: "Back to top" }).isVisible());
  await page.getByRole("button", { name: "Back to top" }).click();
  assert.equal(await list.evaluate((el) => el.scrollTop), 0);
  assert.equal(await page.locator(".totop").count(), 0);
  // A short list says that it has ended.
  await folders(page).getByRole("treeitem", { name: /^Reading habits/ }).click();
  assert.equal(await page.locator(".more").count(), 0, "an empty folder has no foot");
  await folders(page).getByRole("treeitem", { name: /^Local-first/ }).click();
  assert.match(await page.locator(".more.end").innerText(), /End of the list\. All 9 clips are shown\./);
});

run("unsaved work holds its tab", async (open) => {
  const page = await open();
  await page.getByRole("textbox", { name: "Draft" }).fill("half a thought");
  await page.locator(".tab", { hasText: "Clips" }).click();
  await page.getByText("Save or clear your draft first.").waitFor();
  assert.deepEqual(await tabs(page), ["Home*!", "Clips", "Whole library", "All articles"]);
  await page.locator(".vaultsw").click();
  await page.getByRole("menuitemradio", { name: "Company" }).click();
  assert.match(await page.locator(".vaultsw").innerText(), /Personal/);
  await page.getByRole("textbox", { name: "Draft" }).fill("");
  await page.locator(".tab", { hasText: "Clips" }).click();
  assert.equal((await tabs(page))[1], "Clips!");
});

run("themes, right-to-left names and the three states", async (open) => {
  const page = await open("?demo=states");
  assert.equal(await page.locator("html").getAttribute("data-theme"), "light");
  await page.getByRole("heading", { name: "No clips in this folder yet" }).waitFor();
  await page.getByRole("radio", { name: "Loading" }).click();
  assert.equal(await page.locator("[aria-busy=true]").getAttribute("aria-label"), "Reading your vault, 53 files");
  await page.getByRole("radio", { name: "Loading" }).focus();
  await page.keyboard.press("ArrowRight");
  assert.equal(await page.getByRole("alert").locator("h2").innerText(), "The folder could not be read");
  await page.getByRole("button", { name: "Try again" }).click();
  await page.getByText("Tried again.").waitFor();
  await page.getByRole("button", { name: "Switch to dark" }).click();
  assert.equal(await page.locator("html").getAttribute("data-theme"), "dark");
  assert.equal(await page.locator("body").evaluate((el) => getComputedStyle(el.ownerDocument.documentElement).backgroundColor), "rgb(17, 20, 19)");
  await page.getByRole("button", { name: "Switch to light" }).waitFor();
  // Arabic names keep their direction in the tab, the tree and the page.
  await page.evaluate(() => window.shell.open("demo.clip", { id: "c9" }));
  assert.equal(await page.locator(".tab.active .t").getAttribute("dir"), "rtl");
  assert.equal(await page.locator(".pane-body .scroll").getAttribute("dir"), "rtl");
  assert.equal(await page.locator(".vh .crumb:not(.crumb-fb) b").evaluate((el) => getComputedStyle(el).direction), "rtl");
  assert.equal(await page.getByRole("treeitem", { name: /^قراءات عربية/ }).locator(".lbl").evaluate((el) => getComputedStyle(el).direction), "rtl");
});

run("too many tabs: they shrink, then a button lists them all", async (open) => {
  const page = await open("?demo=many", { width: 1000, height: 700 });
  await page.waitForFunction(() => document.querySelectorAll(".tab").length === 28);
  const button = page.getByRole("button", { name: "All 28 tabs" });
  await button.click();
  assert.equal(await page.getByRole("menuitem").count() + await page.getByRole("menuitemradio").count(), 28);
  await page.getByRole("menuitem", { name: "Field test 30: plain text journals" }).click();
  assert.ok((await page.locator(".tab.active").innerText()).startsWith("Field test 30"));
  const [tab, bar] = [await page.locator(".tab.active").boundingBox(), await page.locator(".tabs").boundingBox()];
  assert.ok(tab.x >= bar.x - 1 && tab.x + tab.width <= bar.x + bar.width + 1, "the tab in front is scrolled into view");
  assert.ok((await page.locator(".tabbar .end").boundingBox()).x + 60 <= 1000, "the pane's buttons stay on screen");
});

run("tabs, splits and sizes are remembered per vault", async (open) => {
  const context = await browser.newContext();
  try {
    let page = await open("?keep=1", undefined, context);
    await page.locator(".tab", { hasText: "Clips" }).click();
    await folders(page).getByRole("treeitem", { name: /^Research/ }).focus();
    await page.keyboard.press("ArrowLeft");
    await folders(page).getByRole("treeitem", { name: /^Rust/ }).click();
    await page.keyboard.press("Control+\\");
    await page.getByRole("separator", { name: "Resize left sidebar" }).focus();
    await page.keyboard.press("ArrowRight");
    await page.keyboard.press("ArrowRight");
    await page.waitForTimeout(600);
    await page.close();
    page = await open("?keep=1", undefined, context);
    assert.deepEqual(await tabs(page, 0), ["Home*", "Rust!", "Whole library", "All articles"]);
    assert.deepEqual(await tabs(page, 1), ["Rust!"]);
    assert.equal((await page.locator("#left").boundingBox()).width, 300);
    assert.equal(await folders(page).getByRole("treeitem", { name: /^Research/ }).getAttribute("aria-expanded"), "false");
    assert.ok(!await page.getByRole("button", { name: "Back" }).first().isDisabled(), "history comes back too");
    // The other vault has its own layout, and this one is there again afterwards.
    await page.locator(".vaultsw").click();
    await page.getByRole("menuitemradio", { name: "Company" }).click();
    await page.waitForFunction(() => document.querySelectorAll(".pane").length === 1);
    assert.deepEqual(await tabs(page), ["Home*!", "Clips", "Whole library", "All articles"]);
    assert.equal((await page.locator("#left").boundingBox()).width, 268);
    await page.keyboard.press("Control+w");
    await page.locator("#status button", { hasText: "Company" }).click();
    await page.getByRole("menuitemradio", { name: "Personal" }).click();
    await page.waitForFunction(() => document.querySelectorAll(".pane").length === 2);
    assert.deepEqual(await tabs(page, 1), ["Rust!"]);
    await page.close();
  } finally { await context.close(); }
});

run("the shortcuts list shows every command that has keys", async (open) => {
  const page = await open();
  await page.keyboard.press("Control+/");
  const dialog = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  const text = await dialog.innerText();
  for (const line of ["Tabs and panes", "New tab", "Back", "Alt\n+\n←".replace(/\n\+\n/g, "\n"), "Show or hide the left sidebar", "Show the states"]) assert.ok(text.includes(line), line);
  await page.keyboard.press("Escape");
  await page.keyboard.press("Control+Shift+f");
  assert.equal((await tabs(page)).at(-1), "States!");
});

test("nothing was written to the console as an error", () => assert.deepEqual(errors, []));
