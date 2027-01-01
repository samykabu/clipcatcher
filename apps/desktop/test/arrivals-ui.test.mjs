// Notes another program puts into a protected folder, in the real entry (`/`, mock backend): the card, the
// rows, the sidebar, the status bar, the status window and the lock screen. Pictures go to test/shots/arrivals-*.png.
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
  server = await createServer({ root: resolve(here, ".."), cacheDir: "node_modules/.vite-arrivals-ui-test", mode: "mock", logLevel: "silent", server: { port: 1496, strictPort: false, hmr: false } });
  await server.listen();
  base = `http://localhost:${server.config.server.port}`;
  browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
  const warm = await browser.newPage();
  await warm.goto(`${base}/`, { timeout: 120_000 });
  await warm.waitForSelector("#app .tab", { timeout: 120_000 });
  await warm.close();
}, { timeout: 240_000 });
after(async () => { await browser?.close(); await server?.close(); });

const scenario = (name, fn) => it(name, { timeout: 90_000 }, async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: "light" }), page = await context.newPage();
  page.setDefaultTimeout(10_000);
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  try {
    await page.goto(`${base}/`);
    await page.waitForSelector("#app .tab");
    await fn(page);
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});
const button = (scope, name) => scope.getByRole("button", { name, exact: true });
const path = "Private", names = ["Budget 2027.md", "Passport renewal.md", "School contacts.md", "ميزانية البيت.md", "Insurance.md", "House deeds.md"];
const arrive = (page, list, options) => page.evaluate(([p, n, o]) => window.__CF_MOCK__.arrive(p, n, o), [path, list, options]);
const row = (page) => page.locator(`[data-row="${path}"]`);
const open = async (page) => {
  await page.evaluate(async (p) => {
    const i = window.__TAURI_INTERNALS__, w = window.__CF_MOCK__.world, folder = w.vaults.find((v) => v.id === w.openVaultId).data.protected[0];
    if (folder.path !== p) throw new Error("the sample folder is " + folder.path);
    await i.invoke("folder_unlock", { request: { vaultId: w.openVaultId, path: p, with: { kind: "passphrase", passphrase: folder.password } } });
  }, path);
  await row(page).click();
  await page.locator(".base-h h1", { hasText: path }).waitFor();
};
const picture = async (page, name) => {
  for (const look of ["light", "dark"]) {
    await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, look);
    await page.waitForTimeout(80);
    await page.screenshot({ path: resolve(shots, `arrivals-${name}-${look}.png`) });
  }
  await page.evaluate(() => { document.documentElement.dataset.theme = "light"; });
};

describe("notes put into a protected folder", () => {
  scenario("many notes: card, rows, sidebar and status bar follow, and the end opens the status", async (page) => {
    await open(page);
    await arrive(page, names, { stepMs: 400, taken: "Insurance.md" });
    const card = page.locator(".toast.big");
    await card.getByText("Encrypting 6 notes in Private").waitFor();
    await card.getByText("2 of 6 done. You can keep working.").waitFor();
    assert.equal(await page.locator(".arr-row").count(), 6);
    assert.equal(await page.locator(".arr-row.working").count(), 2);
    assert.match(await row(page).textContent(), /33%/);
    assert.match(await page.locator(".arr-si").textContent(), /Encrypting Private, 33%/);
    await picture(page, "many");
    await card.getByText("6 notes encrypted").waitFor();
    await card.getByText("Private is fully protected.").waitFor();
    await page.getByText("Encrypted, name was taken").waitFor();
    assert.equal(await page.locator(".arr-si").count(), 0);
    await picture(page, "many-done");
    await button(card, "Details").click();
    const status = page.getByRole("dialog");
    await status.getByText("Everything in Private is encrypted").waitFor();
    await status.getByText("Insurance 2.md, name was taken").waitFor();
    await status.getByText("6 notes added").waitFor();
    await picture(page, "status");
    await status.getByRole("switch").click();
    await button(status, "Done").click();
    await arrive(page, ["Quiet.md"], { stepMs: 100 });
    await page.locator(".arr-row.done").waitFor();
    assert.equal(await page.locator(".toast", { hasText: "Quiet" }).count(), 0, "turned off");
  });
  scenario("one note: a small message that changes in place, opens the note and goes by itself", async (page) => {
    await open(page);
    await arrive(page, ["Budget 2027.md"], { stepMs: 700 });
    await page.locator(".toast", { hasText: "Budget 2027 is being encrypted…" }).waitFor();
    await picture(page, "one");
    const done = page.locator(".toast", { hasText: "Budget 2027 is encrypted in Private." });
    await done.waitFor();
    assert.equal(await page.locator(".toast").count(), 1);
    await button(done, "Open").click();
    await page.locator("h1", { hasText: "Budget 2027" }).first().waitFor();
    await arrive(page, ["Second.md"], { stepMs: 50 });
    await page.locator(".toast", { hasText: "Second is encrypted" }).waitFor();
    await page.locator(".toast").waitFor({ state: "detached", timeout: 7_000 });
  });
  scenario("a note that is open elsewhere is named, and Try now finishes it", async (page) => {
    await open(page);
    await arrive(page, names, { stepMs: 60, busy: "Passport renewal.md" });
    const card = page.locator(".toast.big");
    await card.getByText("5 of 6 notes encrypted").waitFor();
    await card.getByText("Passport renewal is open in another program. It is encrypted as soon as you close it.").waitFor();
    await page.getByText("In use. Trying again").waitFor();
    assert.match(await page.locator(".arr-si").textContent(), /1 note waiting in Private/);
    await picture(page, "held");
    await page.locator(".arr-si").click();
    await page.getByRole("dialog").getByText("1 file in Private is still readable").waitFor();
    await picture(page, "held-status");
    await button(page.getByRole("dialog"), "Done").click();
    await button(card, "Try now").click();
    await page.locator(".toast", { hasText: "Passport renewal is encrypted in Private." }).waitFor();
    assert.equal(await page.locator(".arr-si").count(), 0);
  });
  scenario("a locked folder tells numbers and no name", async (page) => {
    await row(page).click();
    const gate = page.locator(".folder-gate");
    await gate.waitFor();
    await arrive(page, names, { stepMs: 300 });
    await gate.getByText("Encrypting 6 new notes").waitFor();
    assert.match(await page.locator(".arr-si").textContent(), /Encrypting Private, \d+%/);
    await picture(page, "locked");
    await gate.getByText("6 new notes are encrypted. Unlock to read them.").waitFor();
    assert.equal(await page.locator(".toast").count(), 0, "the lock screen says it");
    assert.ok(!(await page.locator("body").textContent()).includes("Budget 2027"));
    await picture(page, "locked-done");
  });
});
