// Updates and "What's new" in the real entry (`/`, mock backend): the quiet mark, the offer and its notes,
// the download, "Restart to update" with everything that can hold it, the lock screen, and the settings.
import assert from "node:assert/strict";
import { dirname, resolve } from "node:path";
import { after, before, describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { createServer } from "vite";
import { twice } from "./twice.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const PASSPHRASE = "correct horse battery staple notes";
let server, browser, base;
before(async () => {
  server = await createServer({ root: resolve(here, ".."), cacheDir: "node_modules/.vite-update-ui-test", mode: "mock", logLevel: "silent", server: { port: 1494, strictPort: false, hmr: false } });
  await server.listen();
  base = `http://localhost:${server.config.server.port}`;
  browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
  const warm = await browser.newPage();
  await warm.goto(`${base}/`, { timeout: 120_000 });
  await warm.waitForSelector("#app .tab", { timeout: 120_000 });
  await warm.close();
}, { timeout: 240_000 });
after(async () => { await browser?.close(); await server?.close(); });

/** `ready`: what is on the screen when the page has started. */
const scenario = (name, switches, fn, ready = "#app .tab") => it(name, { timeout: 180_000 }, () => twice(async () => {
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, colorScheme: "light" });
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  page.setDefaultNavigationTimeout(30_000);
  const errors = [];
  page.on("pageerror", (error) => errors.push("pageerror: " + String(error)));
  page.on("console", (message) => { if (message.type() === "error" && !/Failed to load resource/.test(message.text())) errors.push("console: " + message.text()); });
  try {
    await page.goto(`${base}/${switches ? "?mock=" + switches : ""}`);
    await page.waitForSelector(ready);
    // The download of the mock: fast, and still slow enough to see.
    await page.evaluate(() => { window.__CF_MOCK__.world.update.stepMs = 120; });
    await fn(page);
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
}, name));
// Keep the download in progress while the browser reads the dialog, even on a busy runner.
async function controlDownload(page) {
  await page.evaluate(async () => {
    const { manualClock } = await import("/src/mock/engine/clock.ts");
    const w = window.__CF_MOCK__.world;
    w.clock = manualClock(w.clock.now());
  });
}
async function advanceDownload(page, ms) {
  await page.evaluate(ms => window.__CF_MOCK__.world.clock.advance(ms), ms);
}
const button = (page, name) => page.getByRole("button", { name, exact: true });
const dialog = (page, name) => page.getByRole("dialog", { name, exact: true });
const about = async (page) => {
  if (!await page.locator(".pref-window").count()) await page.keyboard.press("Control+,");
  await page.locator(".pref-window nav button", { hasText: /^About$/ }).click();
  await page.locator(".pref-main h2", { hasText: /^About$/ }).waitFor();
};
const text = async (locator) => (await locator.innerText()).replace(/\s+/g, " ").trim();
const state = (page) => page.evaluate(() => window.__TAURI_INTERNALS__.invoke("update_state", { request: {} }));
const quitted = (page) => page.evaluate(() => window.__CF_MOCK__.world.quitted);
const mark = (page) => page.locator("#status .upd-mark");
/** Sets the mock's update state and tells the window, as the hub's event does. */
const tell = (page, change) => page.evaluate((c) => { const w = window.__CF_MOCK__.world; Object.assign(w.update.state, c); window.__CF_MOCK__.emit("update-changed", { ...w.update.state }); }, change);
/** Work the window cannot write: a draft whose save fails until `window.__draft.ok`. */
const unwritable = (page) => page.evaluate(async () => {
  const { addPending } = await import("/src/shell/pending.ts");
  window.__draft = { ok: false, asked: 0 };
  addPending({ flush: async () => { window.__draft.asked += 1; return window.__draft.ok; } });
});
const said = (page) => page.locator(".sr[aria-live]").innerText();

describe("updates and what's new", { concurrency: 3 }, () => {
  scenario("nothing new: no mark and no dialog; About says where things stand, Check now answers, the setting is kept", "", async (page) => {
    assert.equal(await mark(page).count(), 0, "no mark in the status bar");
    assert.equal(await page.getByRole("dialog").count(), 0, "nothing opens by itself");
    await about(page);
    const body = page.locator(".pref-body");
    assert.match(await text(body), /^ClipCatcher Version \d+\.\d+\.\d+ What's new Updates Not checked yet\. Check now Check for updates automatically /);
    // The setting says what the check sends and who sees it.
    assert.match(await text(body), /asks GitHub whether a newer version is published\. It sends nothing about you or your vaults\. GitHub sees your IP address, as any website does\. Nothing is downloaded until you choose Update now\./);
    const automatic = page.getByRole("switch", { name: "Check for updates automatically" });
    assert.equal(await automatic.getAttribute("aria-checked"), "true", "on unless the person turns it off");
    await automatic.click();
    await page.waitForFunction(async () => (await window.__TAURI_INTERNALS__.invoke("app_settings_get", { request: {} })).updateCheck === false);
    assert.equal(await automatic.getAttribute("aria-checked"), "false");
    // Check now always answers something.
    await button(page, "Check now").click();
    await body.getByText(/^You have the latest version\. Last checked /).waitFor();
    assert.equal(await body.getByRole("status").count(), 1, "the answer is in a status region");
    assert.match(await said(page), /You have the latest version/);
    assert.equal(await button(page, "Update now").count(), 0);
    // Settings finds the section by what people look for.
    await page.getByRole("searchbox", { name: "Search settings" }).fill("update");
    assert.deepEqual(await page.locator(".pref-window nav section button").allInnerTexts(), ["About"]);
  });

  scenario("offline: Check now says that GitHub could not be reached, and says so to a screen reader", "offline", async (page) => {
    await about(page);
    await button(page, "Check now").click();
    const alert = page.locator(".pref-body").getByRole("alert");
    await alert.waitFor();
    assert.equal(await text(alert), "GitHub could not be reached. Check your internet connection, then try again.");
    assert.match(await said(page), /GitHub could not be reached/);
    assert.equal(await mark(page).count(), 0);
    // Back online, the same button clears it.
    await page.evaluate(() => window.__CF_MOCK__.set({ offline: false }));
    await button(page, "Check now").click();
    await alert.waitFor({ state: "detached" });
  });

  scenario("a newer version: a quiet mark, the offer with its notes, Update now with progress, Restart to update closes the app", "update", async (page) => {
    await mark(page).waitFor();
    assert.equal(await text(mark(page)), "Version 9.9.9 is ready");
    assert.equal(await page.getByRole("dialog").count(), 0, "the mark waits: nothing opens by itself");
    await page.waitForTimeout(500);
    assert.deepEqual(await page.evaluate(() => { const u = window.__CF_MOCK__.world.update; return [u.state.phase, u.state.received, u.timer ?? null]; }), ["available", 0, null], "nothing downloads before the person asks");
    await mark(page).click();
    const offer = dialog(page, "Version 9.9.9 is ready");
    await offer.waitFor();
    assert.match(await text(offer), /Version 9\.9\.9 is ready\. You have version 0\.1\.0\. What's new in version 9\.9\.9 Search finds words inside pictures\. Feeds check faster after the PC wakes up\. A clip can be moved to another vault\. Update now Later/);
    assert.equal(await offer.locator(".upd-notes li").count(), 3);
    assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Update now", "the keyboard starts on the main choice");
    // Keyboard: Escape closes and gives the focus back; Enter on the mark opens again.
    await page.keyboard.press("Escape");
    await offer.waitFor({ state: "detached" });
    assert.equal(await page.evaluate(() => document.activeElement?.classList.contains("upd-mark")), true);
    await page.keyboard.press("Enter");
    await offer.waitFor();
    await controlDownload(page);
    await page.keyboard.press("Enter");
    // The download shows how far it is, in the dialog and in the mark.
    const loading = dialog(page, "Downloading version 9.9.9");
    await loading.waitFor();
    await loading.locator(".upd-actions button:focus", { hasText: "Cancel" }).waitFor();
    await page.keyboard.press("Enter");
    await offer.locator(".upd-actions button:focus", { hasText: "Update now" }).waitFor();
    await page.keyboard.press("Enter");
    await loading.waitFor();
    const bar = loading.getByRole("progressbar", { name: "Download progress" });
    await advanceDownload(page, 120);
    await page.waitForFunction(() => Number(document.querySelector(".upd-progress progress")?.getAttribute("value")) > 0);
    assert.equal(await bar.getAttribute("max"), "12400000");
    assert.match(await text(loading), /Downloading version 9\.9\.9 · \d+\.\d of 11\.8 MB/);
    assert.match(await text(mark(page)), /^Downloading 9\.9\.9 · \d+%$/);
    assert.equal(await button(page, "Cancel").count(), 1);
    // Ready.
    await advanceDownload(page, 900);
    await page.evaluate(() => { window.__CF_MOCK__.world.clock = window.__CF_MOCK__.clock; });
    const ready = dialog(page, "Restart to update");
    await ready.waitFor();
    await ready.locator(".upd-actions button:focus", { hasText: "Restart to update" }).waitFor();
    assert.match(await text(ready), /Version 9\.9\.9 is downloaded and checked\. The app saves your work, closes, installs the new version and starts again\./);
    assert.equal(await text(mark(page)), "Restart to update");
    assert.match(await said(page), /Version 9\.9\.9 is downloaded\. Restart to update\./);
    assert.equal(await quitted(page), false);
    await ready.getByRole("button", { name: "Restart to update" }).click();
    await page.waitForFunction(() => window.__CF_MOCK__.world.quitted === true);
    assert.equal((await state(page)).phase, "installing");
  });

  for (const locked of [false, true]) {
    scenario(`Later returns focus to the ${locked ? "lock screen" : "status bar"} after download`, locked ? "locked,cancelHello,update" : "update", async page => {
      await page.setViewportSize({ width: 960, height: 600 });
      await button(page, "Version 9.9.9 is ready").press("Enter");
      await button(page, "Update now").press("Enter");
      await dialog(page, "Restart to update").waitFor();
      await page.keyboard.press("Tab");
      assert.equal(await text(page.locator(":focus")), "Later");
      await page.keyboard.press("Enter");
      await page.getByRole("dialog").waitFor({ state: "detached" });
      await page.locator(locked ? ".pref-lock-foot button:focus" : '#status [data-tip="Browser settings"]:focus').waitFor();
    }, locked ? ".pref-lock" : "#app .tab");
  }

  scenario("Later takes the mark away and Settings still offers the version; Cancel stops a download and keeps the offer", "update", async (page) => {
    await mark(page).click();
    await dialog(page, "Version 9.9.9 is ready").getByRole("button", { name: "Later" }).click();
    await dialog(page, "Version 9.9.9 is ready").waitFor({ state: "detached" });
    await mark(page).waitFor({ state: "detached" });
    await about(page);
    const body = page.locator(".pref-body");
    assert.match(await text(body), /Updates Version 9\.9\.9 is ready\. Check now Version 9\.9\.9 is ready\. You have version 0\.1\.0\. What's new in version 9\.9\.9 .* Update now Check for updates automatically/);
    assert.equal(await body.getByRole("button", { name: "Later" }).count(), 0, "already put off");
    await controlDownload(page);
    await body.getByRole("button", { name: "Update now" }).click();
    await body.getByRole("progressbar", { name: "Download progress" }).waitFor();
    await advanceDownload(page, 120);
    await page.waitForFunction(() => Number(document.querySelector(".upd-progress progress")?.getAttribute("value")) > 0);
    assert.equal(await button(page, "Check now").isDisabled(), true, "no check in the middle of a download");
    await button(page, "Cancel").click();
    await body.getByRole("button", { name: "Update now" }).waitFor();
    assert.deepEqual([(await state(page)).phase, (await state(page)).received], ["available", 0]);
    await advanceDownload(page, 900);
    assert.equal((await state(page)).phase, "available", "the cancelled download does not come back");
    assert.equal(await body.getByRole("alert").count(), 0, "cancelling is no problem to report");
  });

  scenario("an unsaved draft holds Restart to update: Stay keeps everything, Try again writes, Close anyway goes on", "update", async (page) => {
    await unwritable(page);
    await mark(page).click();
    await button(page, "Update now").click();
    const ready = dialog(page, "Restart to update");
    await ready.waitFor();
    const held = dialog(page, "Changes could not be saved");
    await ready.getByRole("button", { name: "Restart to update" }).click();
    await held.waitFor();
    assert.match(await text(held), /Some of your changes could not be written into the vault\. If you update now, they are lost\./);
    assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Stay", "the safe choice has the focus");
    assert.equal(await quitted(page), false);
    assert.equal((await state(page)).phase, "ready", "the downloaded file is still there");
    assert.ok(await page.evaluate(() => window.__draft.asked) > 0, "the window was asked to write");
    assert.equal(await page.evaluate(() => document.body.inert), false, "the window takes input again: nothing is closing");
    await held.getByRole("button", { name: "Stay" }).click();
    await held.waitFor({ state: "detached" });
    // Try again while the draft still cannot be written: the same question.
    await ready.getByRole("button", { name: "Restart to update" }).click();
    await held.waitFor();
    await held.getByRole("button", { name: "Try again" }).click();
    await page.waitForTimeout(500);
    await held.waitFor();
    assert.equal(await quitted(page), false);
    // The draft can be written now: Try again writes it and the update goes on.
    await page.evaluate(() => { window.__draft.ok = true; });
    await held.getByRole("button", { name: "Try again" }).click();
    await page.waitForFunction(() => window.__CF_MOCK__.world.quitted === true);
  });

  scenario("Close anyway updates over an unwritten draft; a running conversion or PDF refuses with its reason", "update", async (page) => {
    await mark(page).click();
    await button(page, "Update now").click();
    const ready = dialog(page, "Restart to update");
    await ready.waitFor();
    // Work that must not be cut off.
    await page.evaluate(() => { window.__CF_MOCK__.world.update.busy = ["migration", "pdf"]; });
    await ready.getByRole("button", { name: "Restart to update" }).click();
    const alert = ready.getByRole("alert");
    await alert.waitFor();
    assert.equal(await text(alert), "A vault's files are being converted. A PDF is being prepared. Update when that is done.");
    assert.equal(await quitted(page), false);
    assert.equal((await state(page)).phase, "ready");
    assert.equal(await dialog(page, "Changes could not be saved").count(), 0);
    // The work is over, but a draft cannot be written.
    await page.evaluate(() => { window.__CF_MOCK__.world.update.busy = []; });
    await unwritable(page);
    await ready.getByRole("button", { name: "Restart to update" }).click();
    const held = dialog(page, "Changes could not be saved");
    await held.waitFor();
    assert.equal(await ready.getByRole("alert").count(), 0, "the earlier reason is gone");
    await held.getByRole("button", { name: "Close anyway" }).click();
    await page.waitForFunction(() => window.__CF_MOCK__.world.quitted === true);
  });

  scenario("the lock screen has the mark too: the update works without unlocking", "locked,cancelHello,update", async (page) => {
    await button(page, "Use the passphrase").click();
    const corner = page.locator(".upd-corner");
    await corner.waitFor();
    assert.equal(await text(corner), "Version 9.9.9 is ready");
    assert.equal(await page.locator("#status").count(), 0, "there is no status bar on the lock screen");
    assert.equal(await page.evaluate(() => document.activeElement?.closest(".pref-lock") !== null), true, "the passphrase field keeps the focus");
    await corner.press("Enter");
    const offer = dialog(page, "Version 9.9.9 is ready");
    await offer.waitFor();
    await page.keyboard.press("Escape");
    await page.locator(".upd-corner:focus").waitFor();
    await page.keyboard.press("Enter");
    await controlDownload(page);
    await button(page, "Update now").click();
    await page.locator(".upd-progress").waitFor();
    await page.locator(".upd-scroll").focus();
    await advanceDownload(page, 1000);
    await page.evaluate(() => { window.__CF_MOCK__.world.clock = window.__CF_MOCK__.clock; });
    const ready = dialog(page, "Restart to update");
    await ready.waitFor();
    await ready.locator(".upd-scroll:focus").waitFor();
    assert.equal((await page.evaluate(() => window.__TAURI_INTERNALS__.invoke("session_get", { request: {} }))).state, "locked", "the vault stayed locked");
    await ready.getByRole("button", { name: "Restart to update" }).click();
    await page.waitForFunction(() => window.__CF_MOCK__.world.quitted === true);
  }, ".pref-lock");

  scenario("a separate copy shows the version and cannot install; a build without a key says so", "update", async (page) => {
    await tell(page, { mode: "separate" });
    await about(page);
    const body = page.locator(".pref-body");
    await body.getByText("This is a separate copy. It cannot install updates: update from the app you start normally.").waitFor();
    assert.equal(await button(page, "Update now").count(), 0);
    assert.equal(await button(page, "Check now").isDisabled(), false, "a check by hand still works");
    await tell(page, { mode: "unavailable", phase: "idle", version: null, notes: null });
    await body.getByText("This build cannot update itself.").waitFor();
    assert.equal(await button(page, "Check now").isDisabled(), true);
    assert.equal(await mark(page).count(), 0);
    // The last update did not finish: said in About, as a problem.
    await tell(page, { mode: "on", problem: { code: "update_rejected", message: "The last update did not finish. The version you have still works. You can try again." } });
    assert.equal(await text(body.getByRole("alert")), "The last update did not finish. The version you have still works. You can try again.");
  });

  scenario("what's new shows once when the vault is open, lists the versions, and stays reachable from About", "whatsNew", async (page) => {
    const news = dialog(page, "What's new");
    await news.waitFor();
    const shipped = await page.evaluate(async () => (await import("/src/views/update/bundled.ts")).RELEASES);
    assert.ok(shipped.length >= 1 && shipped[0].notes.length >= 1);
    assert.deepEqual(await news.locator("section h3").allInnerTexts(), shipped.map((release) => "Version " + release.version), "every version, newest first");
    assert.deepEqual(await news.locator("section").first().locator("li").allInnerTexts(), shipped[0].notes.map((note) => note.text));
    assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Got it");
    assert.equal((await page.evaluate(() => window.__TAURI_INTERNALS__.invoke("whats_new", { request: {} }))).since, "0.0.0", "not seen until the person closes it");
    await page.keyboard.press("Enter");
    await news.waitFor({ state: "detached" });
    await page.waitForFunction(async () => (await window.__TAURI_INTERNALS__.invoke("whats_new", { request: {} })).since === null);
    // Not again by itself, also not after a lock and unlock in the same run.
    await page.waitForTimeout(400);
    assert.equal(await news.count(), 0);
    // Always reachable.
    await about(page);
    await button(page, "What's new").click();
    await news.waitFor();
    assert.equal(await news.locator("section").count(), shipped.length);
    await page.keyboard.press("Escape");
    await news.waitFor({ state: "detached" });
    await page.locator(".pref-window").waitFor();
  });

  scenario("what's new waits behind the lock screen and the clips that waited, and shows after them", "locked,cancelHello,whatsNew", async (page) => {
    const news = dialog(page, "What's new");
    await page.waitForTimeout(500);
    assert.equal(await news.count(), 0, "not over the lock screen");
    await button(page, "Use the passphrase").click();
    await page.locator(".pref-lock input").fill(PASSPHRASE);
    await button(page, "Unlock").click();
    // Unlocking opens the clips that were saved while locked. What's new waits for that window to close.
    await page.locator("#app .tab").waitFor();
    const waiting = page.getByRole("dialog").first();
    await waiting.waitFor();
    assert.notEqual(await waiting.getAttribute("aria-label"), "What's new");
    assert.equal(await news.count(), 0);
    await page.keyboard.press("Escape");
    await news.waitFor();
    await button(page, "Got it").click();
    await news.waitFor({ state: "detached" });
  }, ".pref-lock");

  scenario("what's new never shows over first-run setup", "firstRun,whatsNew", async (page) => {
    await page.waitForTimeout(600);
    assert.equal(await dialog(page, "What's new").count(), 0);
    assert.equal(await page.locator(".pref-wizard").count(), 1);
  }, ".pref-wizard");
});
