// "Import from Obsidian" in the real entry (`/`, mock backend): choose, how, review, passphrase and recovery key,
// the work, its end, and the way back to it. Pictures go to test/shots/obsidian-*.png.
import assert from "node:assert/strict";
import { mkdirSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { after, before, describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { createServer } from "vite";

const here = dirname(fileURLToPath(import.meta.url)), shots = resolve(here, "shots");
mkdirSync(shots, { recursive: true });
let server, browser, base;
before(async () => {
  server = await createServer({ root: resolve(here, ".."), cacheDir: "node_modules/.vite-obsidian-ui-test", mode: "mock", logLevel: "silent", server: { port: 1497, strictPort: false, hmr: false } });
  await server.listen();
  base = `http://localhost:${server.config.server.port}`;
  browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
  const warm = await browser.newPage();
  await warm.goto(`${base}/`, { timeout: 120_000 });
  await warm.waitForSelector("#app .tab", { timeout: 120_000 });
  await warm.close();
}, { timeout: 240_000 });
after(async () => { await browser?.close(); await server?.close(); });

const scenario = (name, fn, { query = "", ready = "#app .tab" } = {}) => it(name, { timeout: 90_000 }, async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: "light" }), page = await context.newPage();
  page.setDefaultTimeout(10_000);
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  try {
    await page.goto(`${base}/${query}`);
    await page.waitForSelector(ready);
    await fn(page);
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});
const button = (scope, name) => scope.getByRole("button", { name, exact: true });
const box = (page, name = "Import from Obsidian") => page.getByRole("dialog", { name });
const mock = (page, change) => page.evaluate(async (c) => {
  await window.__TAURI_INTERNALS__.invoke("obsidian_vaults", { request: {} });
  Object.assign(window.__CF_MOCK__.world.obsidian, c);
}, change);
const begin = async (page) => {
  await page.keyboard.press("Control+p");
  await page.keyboard.type("Manage vaults");
  await page.getByRole("option", { name: /Manage vaults/ }).first().click();
  await button(box(page, "Manage vaults"), "Import from Obsidian").click();
  await box(page).getByText("Obsidian knows these vaults").waitFor();
};
const picture = async (page, name) => {
  for (const look of ["light", "dark"]) {
    await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, look);
    await page.waitForTimeout(80);
    await page.screenshot({ path: resolve(shots, `obsidian-${name}-${look}.png`) });
  }
  await page.evaluate(() => { document.documentElement.dataset.theme = "light"; });
};
const PHRASE = "river candle orbit velvet tunnel";
const plain = async (page) => {
  await button(box(page), "Continue").click();
  await box(page).getByRole("switch", { name: "Encrypt the new vault" }).click();
  await button(box(page), "Continue").click();
};

describe("import from Obsidian", () => {
  scenario("an encrypted copy: every step, in the background, retried, and opened", async (page) => {
    // Slow until it was paused, so a busy computer is not too late to press it.
    await mock(page, { stepMs: 2000 });
    await begin(page);
    const d = box(page);
    assert.equal(await d.getByRole("radio").count(), 3);
    assert.match(await d.textContent(), /1,284 notes · 212 attachments · Open in Obsidian now/);
    await picture(page, "1-choose");
    await button(d, "Continue").click();
    await d.getByText("D:\\ClipCatcher\\Second brain").waitFor();
    assert.equal(await d.getByRole("radio").first().isChecked(), true);
    await picture(page, "2-how");
    await button(d, "Continue").click();
    await d.getByText("This vault is open in Obsidian.", { exact: false }).waitFor();
    assert.match(await d.textContent(), /Needs 418 MB\.\s+212 GB free on D:\./);
    await picture(page, "3-review");
    await mock(page, { openNow: false });
    await button(d, "Check again").click();
    await d.getByText("This vault is open in Obsidian.", { exact: false }).waitFor({ state: "detached" });
    await button(d, "Set passphrase and import").click();
    const fields = d.locator(".pref-secret input");
    await fields.nth(0).fill(PHRASE);
    await fields.nth(1).fill(PHRASE);
    await d.getByRole("checkbox", { name: /I understand/ }).click();
    await button(d, "Create encrypted vault").click();
    // The recovery key comes before the first file, and is not closed away.
    const key = (await d.locator(".pref-key code").textContent()).trim();
    await page.keyboard.press("Escape");
    assert.equal(await d.isVisible(), true);
    assert.equal(await page.evaluate(() => window.__CF_MOCK__.world.obsidian.state), null);
    await d.locator("input.pref-verify").fill(key);
    await d.getByRole("checkbox").click();
    await button(d, "Confirm recovery key and import").click();
    await d.getByText(/of 1,496 files/).waitFor();
    await button(d, "Pause").click();
    await button(d, "Resume").waitFor();
    await picture(page, "4-importing");
    await d.getByRole("button", { name: /close/i }).first().click();
    await mock(page, { stepMs: 250 });
    await page.locator(".obs-si", { hasText: "Import paused" }).click();
    await button(d, "Resume").click();
    await button(d, "Pause").waitFor();
    await page.keyboard.press("Escape");
    await page.locator(".obs-si", { hasText: /Importing Second brain, \d+%/ }).waitFor();
    // It ends while nobody looks: a message leads to the result.
    const toast = page.locator(".toast", { hasText: "3 notes were not copied" });
    await toast.waitFor();
    await button(toast, "Show").click();
    const end = box(page, "Import finished");
    await end.getByText("1,281 notes and 212 attachments imported, encrypted.").waitFor();
    assert.match(await end.textContent(), /Only online\. Download it in OneDrive, then retry\./);
    await picture(page, "5-finished");
    await button(end, "Retry these 3").click();
    await end.getByText("1,284 notes and 212 attachments imported, encrypted.").waitFor();
    assert.equal(await end.getByText("not copied").count(), 0);
    await button(end, "Open vault").click();
    await page.waitForFunction(() => { const w = window.__CF_MOCK__.world; return w.vaults.find((v) => v.id === w.openVaultId)?.name === "Second brain"; });
    assert.equal(await end.count(), 0);
  });

  scenario("stopping removes the unfinished copy", async (page) => {
    await mock(page, { stepMs: 400, openNow: false });
    const before = await page.evaluate(() => window.__CF_MOCK__.world.vaults.length);
    await begin(page);
    await plain(page);
    await button(box(page), "Import").click();
    await box(page).getByText(/of 1,496 files/).waitFor();
    assert.equal(await page.evaluate(() => window.__CF_MOCK__.world.vaults.length), before + 1);
    await button(box(page), "Stop import").click();
    await box(page).waitFor({ state: "detached" });
    assert.equal(await page.evaluate(() => window.__CF_MOCK__.world.vaults.length), before);
    assert.equal(await page.locator(".obs-si").count(), 0);
  });

  scenario("an import that was cut off asks for the passphrase and goes on", async (page) => {
    await page.evaluate(async (p) => {
      const call = (name, request) => window.__TAURI_INTERNALS__.invoke(name, { request });
      const { vault } = await call("vault_create", { name: "Brain", path: "D:\\X\\Brain", passphrase: p });
      await call("obsidian_import_start", { path: "D:\\Obsidian\\Recipes", vaultId: vault.id, passphrase: p });
      const m = window.__CF_MOCK__.world.obsidian;
      Object.assign(m.state, { phase: "interrupted", needsPassphrase: true });
      m.missed = []; m.broken = [];
      await call("obsidian_import_pause", {});
    }, PHRASE);
    await page.locator(".obs-si", { hasText: "Import of Brain is not finished" }).click();
    await button(box(page), "Continue").click();
    await picture(page, "6-continue");
    await box(page).locator(".pref-secret input").fill("not the right words here");
    await button(box(page), "Continue the import").click();
    await page.locator(".toast", { hasText: "does not open" }).waitFor();
    await box(page).locator(".pref-secret input").fill(PHRASE);
    await button(box(page), "Continue the import").click();
    const end = box(page, "Import finished");
    await end.getByText("96 notes and 140 attachments imported, encrypted.").waitFor();
    assert.equal(await end.getByText("Needs a look").count(), 0);
    await button(end, "Later").click();
    assert.equal(await page.locator(".obs-si").count(), 0);
  });

  scenario("the same folder is only added to the list", async (page) => {
    await begin(page);
    await box(page).getByRole("radio").nth(1).click();
    await button(box(page), "Continue").click();
    await box(page).getByRole("radio").nth(1).click();
    assert.equal(await box(page).getByText("Save in").count(), 0);
    await button(box(page), "Add vault").click();
    await page.locator(".toast", { hasText: "Recipes is in your vault list." }).waitFor();
    const added = await page.evaluate(() => window.__CF_MOCK__.world.vaults.at(-1));
    assert.deepEqual([added.name, added.path, added.encryption], ["Recipes", "D:\\Obsidian\\Recipes", "none"]);
  });

  scenario("first run: another folder comes over as the first vault", async (page) => {
    await button(page.locator("main"), "Import from Obsidian").click();
    await mock(page, { missed: [], broken: [], openNow: false });
    await page.evaluate(() => { window.__CF_MOCK__.world.pick.folder = "E:\\Backup\\عقلي الثاني"; });
    await button(box(page), "Choose another folder").click();
    await box(page).getByText("E:\\Backup\\عقلي الثاني").waitFor();
    await picture(page, "7-first-run");
    await plain(page);
    await button(box(page), "Import").click();
    await button(box(page, "Import finished"), "Open vault").click();
    await page.waitForSelector("#app .tab");
    assert.equal(await page.evaluate(() => { const w = window.__CF_MOCK__.world; return w.vaults.find((v) => v.id === w.openVaultId).name; }), "عقلي الثاني");
  }, { query: "?mock=firstRun", ready: ".pref-wizard" });
});
