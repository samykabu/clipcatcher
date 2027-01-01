// Settings whose effect shows somewhere else in the window: each is changed in the settings window of the
// real entry (`/`, mock backend) and then looked for where it acts. The settings window itself, the vault
// gate, lock, first run and file work are covered by test-pages/settings-test.mjs on their own page.
import assert from "node:assert/strict";
import { dirname, resolve } from "node:path";
import { after, before, describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { createServer } from "vite";
import { twice } from "./twice.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const CLIP = "Your files should outlive the app";
let server, browser, base;
before(async () => {
  server = await createServer({ root: resolve(here, ".."), cacheDir: "node_modules/.vite-settings-ui-test", mode: "mock", logLevel: "silent", server: { port: 1482, strictPort: false, hmr: false } });
  await server.listen();
  base = `http://localhost:${server.config.server.port}`;
  browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
  const warm = await browser.newPage();
  await warm.goto(`${base}/`, { timeout: 120_000 });
  await warm.waitForSelector("#app .tab", { timeout: 120_000 });
  await warm.close();
}, { timeout: 240_000 });
after(async () => { await browser?.close(); await server?.close(); });

const scenario = (name, fn) => it(name, { timeout: 180_000 }, () => twice(async () => {
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, colorScheme: "light" });
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  // Loading the page from the unbundled dev server is setup, not what is tested: it keeps the usual limit.
  page.setDefaultNavigationTimeout(30_000);
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  try {
    await page.goto(`${base}/`);
    await page.waitForSelector("#app .tab");
    await fn(page);
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
}, name));
const button = (page, name) => page.getByRole("button", { name, exact: true });
const section = async (page, name) => {
  if (!await page.locator(".pref-window").count()) await page.keyboard.press("Control+,");
  await page.locator(".pref-window nav button", { hasText: new RegExp(`^${name}$`) }).click();
  await page.locator(".pref-main h2", { hasText: new RegExp(`^${name}$`) }).waitFor();
};
const close = async (page) => { await button(page, "Close settings").click(); await page.locator(".pref-window").waitFor({ state: "detached" }); };
const ribbon = (page, name) => page.locator(`#ribbon button[aria-label^="${name}"]`).first().click();
const hub = (page, cmd, request = {}) => page.evaluate(async ([c, r]) => {
  const i = window.__TAURI_INTERNALS__, s = await i.invoke("session_get", { request: {} });
  return i.invoke(c, { request: { vaultId: s.vault?.id, ...r } });
}, [cmd, request]);
const openClip = async (page) => {
  await ribbon(page, "Home");
  await page.locator(`#work .card[aria-label="${CLIP}"]`).first().click();
  await page.locator("#work .reader .title", { hasText: CLIP }).waitFor();
};

describe("settings act where they say", { concurrency: 3 }, () => {
  scenario("Editor and notes: properties start closed or open on a clip; editing starts in Markdown source", async (page) => {
    await section(page, "Editor and notes");
    await page.getByRole("radio", { name: "Always closed", exact: true }).click();
    await page.getByRole("radio", { name: "Markdown source", exact: true }).click();
    await close(page);
    await openClip(page);
    assert.equal(await page.locator("#work .props-h").first().getAttribute("aria-expanded"), "false", "properties start closed");
    await section(page, "Editor and notes");
    await page.getByRole("radio", { name: "Always open", exact: true }).click();
    await close(page);
    await page.locator('#work .props-h[aria-expanded="true"]').first().waitFor();
    await page.locator("#work .acts .btn", { hasText: "Edit" }).click();
    await page.locator("#work .cfe .cm-content").waitFor();
    assert.equal(await page.locator("#work .cfe button", { hasText: "Markdown source" }).first().getAttribute("aria-pressed"), "true", "the editor opens on the Markdown source");
  });

  scenario("Appearance: the theme paints the window; pictures in lists come and go", async (page) => {
    await ribbon(page, "Feeds");
    await page.locator("#work .fd .card").first().waitFor();
    const pictures = () => page.locator("#work .card img, #work .card .pic").count();
    assert.ok(await pictures() > 0, "cards show pictures to begin with");
    await section(page, "Appearance and start");
    await page.getByRole("radio", { name: "Dark", exact: true }).click();
    await page.waitForSelector("html[data-theme=dark]");
    await page.getByRole("switch", { name: "Show pictures" }).click();
    await close(page);
    await page.waitForFunction(() => !document.querySelector("#work .card img, #work .card .pic"));
    assert.equal((await hub(page, "app_settings_get")).pictures, false);
    await section(page, "Appearance and start");
    await page.getByText("Starts hidden in the tray when you sign in, so the browser button can save.").waitFor();
    await page.getByRole("switch", { name: "Open at startup" }).click();
    await page.waitForFunction(async () => (await window.__TAURI_INTERNALS__.invoke("app_settings_get", { request: {} })).openAtStartup === true);
  });

  scenario("Vault and files, Clipping: other notes leave the sidebar; the folder for the next clip moves its mark; only unread clips", async (page) => {
    await page.getByRole("treeitem", { name: /^Other notes/ }).waitFor();
    await section(page, "Vault and files");
    await page.getByRole("switch", { name: "Show other notes" }).click();
    await page.getByRole("treeitem", { name: /^Other notes/ }).waitFor({ state: "detached" });
    await section(page, "Clipping");
    const before = await page.getByLabel("Folder for the next clip").inputValue();
    const other = await page.getByLabel("Folder for the next clip").locator("option").evaluateAll((all, now) => all.map((o) => o.value).find((v) => v !== now && !v.includes("/")), before);
    await page.getByLabel("Folder for the next clip").selectOption(other);
    const unread = page.getByRole("switch", { name: "Show only unread in clip folders" });
    assert.equal(await unread.getAttribute("aria-checked"), "true");
    await unread.click();
    assert.equal((await hub(page, "vault_settings_get")).clipsUnreadOnly, false);
    await unread.click();
    await page.getByRole("radio", { name: "Selection", exact: true }).click();
    await page.getByRole("switch", { name: "Keep pictures in the vault" }).click();
    await close(page);
    await page.getByRole("treeitem", { name: new RegExp("^" + other) }).locator(".def").waitFor();
    const kept = await hub(page, "vault_settings_get");
    assert.equal(kept.defaultFolder, other);
    assert.equal(kept.whatToSave, "selection");
    assert.equal(kept.clipsUnreadOnly, true);
    await ribbon(page, "Clips");
    await page.locator("#work .card").first().waitFor();
    await page.waitForFunction(() => /unread/i.test(document.querySelector("#work .content")?.innerText ?? ""));
    const all = (await hub(page, "folders_tree")).clips, shown = await hub(page, "clips_page", { query: { status: "unread" }, limit: 1 });
    assert.ok(shown.total < all, "fewer clips are unread than there are clips");
    assert.match(await page.locator("#status").innerText(), new RegExp(`\\b${shown.total} clips?\\b`), "the list counts only unread clips");
    const filter = page.locator('.lib .seg[aria-label="Show"]');
    assert.match(await filter.locator('[aria-pressed="true"]').innerText(), /^Unread/);
    for (const name of ["Read", "All", "Unread"]) {
      const button = filter.getByRole("button", { name: new RegExp("^" + name) });
      await button.click();
      assert.equal(await button.getAttribute("aria-pressed"), "true");
    }
  });

  scenario("Feeds and reading: only unread and the layout for articles are what the reader opens with", async (page) => {
    await section(page, "Feeds and reading");
    await page.getByRole("switch", { name: "Show only unread" }).click();
    const on = (await hub(page, "vault_settings_get")).feedsUnreadOnly;
    await page.getByLabel("Layout for articles").selectOption("list");
    await close(page);
    await ribbon(page, "Feeds");
    await page.locator('#work .pane-body[data-view="feeds.articles"]').waitFor();
    await page.waitForFunction(() => document.querySelector("#work .fd .lrow, #work .fd .row, #work .fd [data-idx]"));
    assert.equal(await page.locator("#work .fd .card").count(), 0, "the list layout has no cards");
    const pressed = await page.locator('#work .fd [aria-pressed="true"], #work .fd [aria-checked="true"]').allInnerTexts();
    assert.ok(pressed.some((text) => on ? /unread/i.test(text) : /^all/i.test(text.trim())), `the filter follows the setting (${pressed.join(", ")})`);
  });
});
