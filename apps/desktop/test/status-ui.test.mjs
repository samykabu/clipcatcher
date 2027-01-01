// The vault's state and its file work in the real entry (`/`, mock backend): the symbol and words in the
// vault list, on the vault button and in the status bar; the card that opens from the status bar; progress
// of file work on every page; and the message at its end. Pictures of each go to test/shots/status-*.png.
import assert from "node:assert/strict";
import { mkdirSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { after, before, describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { createServer } from "vite";
import { twice } from "./twice.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const shots = resolve(here, "shots");
mkdirSync(shots, { recursive: true });
const PASSPHRASE = "correct horse battery staple notes";
const ARABIC = "خزنة البحث";
let server, browser, base;
before(async () => {
  server = await createServer({ root: resolve(here, ".."), cacheDir: "node_modules/.vite-status-ui-test", mode: "mock", logLevel: "silent", server: { port: 1492, strictPort: false, hmr: false } });
  await server.listen();
  base = `http://localhost:${server.config.server.port}`;
  browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
  const warm = await browser.newPage();
  await warm.goto(`${base}/`, { timeout: 120_000 });
  await warm.waitForSelector("#app .tab", { timeout: 120_000 });
  await warm.close();
}, { timeout: 240_000 });
after(async () => { await browser?.close(); await server?.close(); });

const scenario = (name, fn, { mock = "", motion } = {}) => it(name, { timeout: 180_000 }, () => twice(async () => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: "light", reducedMotion: motion });
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  page.setDefaultNavigationTimeout(30_000);
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  try {
    await page.goto(`${base}/${mock ? "?mock=" + mock : ""}`);
    await page.waitForSelector("#app .tab");
    await fn(page);
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
}, name));

const button = (scope, name) => scope.getByRole("button", { name, exact: true });
const hub = (page, cmd, request = {}) => page.evaluate(async ([c, r]) => {
  const i = window.__TAURI_INTERNALS__, s = await i.invoke("session_get", { request: {} });
  return i.invoke(c, { request: { vaultId: s.vault?.id, ...r } });
}, [cmd, request]);
/** Changes the mock's memory as the hub's own work would, then says so to the window. `change` gets the mock. */
const world = (page, change, arg) => page.evaluate(async ([body, value]) => {
  const mock = window.__CF_MOCK__, i = window.__TAURI_INTERNALS__;
  await new Function("mock", "arg", `return (${body})(mock, arg)`)(mock, value);
  mock.emit("vaults-changed", { vaults: await i.invoke("vaults_list", { request: {} }) });
}, [change.toString(), arg]);
/** The open vault's file work in the mock: change it and tell the window, as the hub does at every file. */
const job = (page, patch, more = {}) => page.evaluate(([p, m]) => {
  const mock = window.__CF_MOCK__;
  const rec = [...mock.world.jobs.values()].find((r) => ["checking", "running", "paused"].includes(r.job.phase) && ["encrypt", "decrypt", "rekey", "export_plain"].includes(r.job.kind));
  if (!rec) throw new Error("no file work in the mock");
  Object.assign(rec, m);
  Object.assign(rec.job, p);
  mock.emit("job-changed", { job: { ...rec.job } });
}, [patch, more]);
const theme = async (page, name) => { await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, name); await page.waitForTimeout(80); };
/** A picture in both themes. */
const picture = async (page, name, target = page) => {
  for (const look of ["light", "dark"]) { await theme(page, look); await target.screenshot({ path: resolve(shots, `status-${name}-${look}.png`) }); }
  await theme(page, "light");
};
const entry = (page) => page.locator("#status button.vs");
const card = (page) => page.locator(".pop.vcard");
const message = (page) => page.getByRole("region", { name: "File work finished" });
const spoken = (page) => page.locator("#layer .sr[aria-live=polite]").innerText();
const symbol = (scope) => scope.locator(".vsym").first().getAttribute("data-state");
const manage = async (page) => {
  await page.locator(".vaultsw").click();
  await page.getByRole("menuitem", { name: "Manage vaults" }).click();
  const list = page.getByRole("dialog", { name: "Manage vaults" });
  await list.waitFor();
  return list;
};
const row = (list, name) => list.locator(".pref-vault").filter({ has: list.page().locator("bdi b", { hasText: new RegExp(`^${name}$`) }) });
/** Makes a fourth vault in the mock, so the list has all four states: partly encrypted and locked. */
const addResearch = (page) => world(page, async (mock) => {
  await window.__TAURI_INTERNALS__.invoke("vault_add", { request: { name: "Research", path: "D:\\Vaults\\Research" } });
  Object.assign(mock.world.vaults.find((v) => v.name === "Research"), { encryption: "partial", encryptedPercent: 46, locked: true, passphrase: "x" });
});

describe("vault state and file work", { concurrency: 3 }, () => {
  scenario("the four states in the vault list, each with its shape, its words and its one action", async (page) => {
    await addResearch(page);
    const list = await manage(page);
    const seen = {};
    for (const name of ["Personal", "Archive", "Research", "Company"]) {
      const item = row(list, name);
      seen[name] = [await symbol(item), await item.locator(".pref-state").innerText(), (await item.locator(":scope > .btn").allInnerTexts()).join()];
    }
    assert.deepEqual(seen, {
      Personal: ["open", "Encrypted, open now", "Lock"],
      Archive: ["locked", "Encrypted, locked", "Unlock"],
      Research: ["partial", "Partly encrypted (46%), locked", "Unlock"],
      Company: ["plain", "Not encrypted", "Open"],
    });
    // Never by colour alone: the shapes differ too.
    const shapes = await list.locator(".pref-vault .vsym svg").evaluateAll((all) => all.map((svg) => svg.innerHTML));
    assert.equal(new Set(shapes).size, 3, "shield, padlock and folder (the two shields differ by their words)");
    await picture(page, "list", list);
    // A folder that is gone and a vault that can only be read keep to the same symbols.
    await world(page, (mock) => { mock.world.vaults.find((v) => v.name === "Company").missing = true; mock.world.vaults.find((v) => v.name === "Archive").readOnly = true; });
    await row(list, "Company").locator(".pref-state", { hasText: "Folder missing" }).waitFor();
    assert.equal(await symbol(row(list, "Company")), "missing");
    assert.equal(await row(list, "Company").locator(":scope > .btn").innerText(), "Locate");
    assert.equal(await row(list, "Archive").locator(".pref-state").innerText(), "Encrypted, locked, read-only");
    assert.equal(await symbol(row(list, "Archive")), "locked");
    // The one action works: Lock locks the vault in view.
    await button(row(list, "Personal"), "Lock").click();
    await page.getByRole("heading", { name: /is locked$/ }).waitFor();
  });

  scenario("the open vault in the list while its files are encrypted: paused, Resume, Pause", async (page) => {
    const list = await manage(page);
    const item = row(list, "Personal");
    assert.deepEqual([await symbol(item), await item.locator(".pref-state").innerText()], ["partial", "Encryption paused at 61%"]);
    await job(page, {}, { stepMs: 60_000 });
    await button(item, "Resume").click();
    await item.locator(".pref-state", { hasText: /^Encrypting, 61%$/ }).waitFor();
    await button(item, "Pause").click();
    await item.locator(".pref-state", { hasText: "Encryption paused at 61%" }).waitFor();
    await button(item, "Resume").waitFor();
  }, { mock: "partial" });

  scenario("the vault button and the status bar show the state of the vault in view", async (page) => {
    // Encrypted and open: a green shield and words.
    assert.equal(await symbol(page.locator(".vaultsw")), "open");
    assert.match(await page.locator(".vaultsw").innerText(), /Personal\s*Encrypted, open now/);
    assert.match(await page.locator(".vaultsw").getAttribute("aria-label"), /Personal\. Encrypted, open now\./);
    assert.equal(await symbol(entry(page)), "open");
    assert.match(await entry(page).innerText(), /^Personal\s*encrypted/);
    assert.equal(await entry(page).locator("bdi").innerText(), "Personal");
    assert.match(await entry(page).getAttribute("data-tip"), /Vault status/);
    assert.equal((await page.locator("#status").boundingBox()).height, 26);
    // Partly encrypted: the amber shield.
    await world(page, (mock) => Object.assign(mock.world.vaults.find((v) => v.name === "Personal"), { encryption: "partial", encryptedPercent: 46 }));
    await entry(page).locator(".vs-words", { hasText: "partly encrypted, 46%" }).waitFor();
    assert.equal(await symbol(entry(page)), "partial");
    assert.equal(await symbol(page.locator(".vaultsw")), "partial");
    assert.match(await page.locator(".vaultsw").innerText(), /Partly encrypted, 46%/);
    await world(page, (mock) => Object.assign(mock.world.vaults.find((v) => v.name === "Personal"), { encryption: "full", encryptedPercent: null }));
    // Not encrypted: the grey folder. Company is plain.
    await page.locator(".vaultsw").click();
    await page.getByRole("menuitemradio", { name: "Company" }).click();
    await entry(page).locator("bdi", { hasText: "Company" }).waitFor();
    assert.equal(await symbol(entry(page)), "plain");
    assert.match(await entry(page).innerText(), /^Company\s*not encrypted/);
    assert.equal(await symbol(page.locator(".vaultsw")), "plain");
    assert.match(await page.locator(".vaultsw").innerText(), /Company\s*Not encrypted/);
    // Locked: nothing of the vault is on the screen but the lock screen; the list says it with the padlock.
    await page.locator(".vaultsw").click();
    await page.getByRole("menuitemradio", { name: "Archive" }).click();
    await page.getByRole("heading", { name: /Archive.*is locked/ }).waitFor();
    assert.equal(await page.locator("#status").count(), 0);
    await button(page, "Open another vault").click();
    const list = page.getByRole("dialog", { name: "Manage vaults" });
    assert.deepEqual([await symbol(row(list, "Archive")), await row(list, "Archive").locator(".pref-state").innerText()], ["locked", "Encrypted, locked"]);
  });

  scenario("the status card of an encrypted vault: words, keyboard, Lock now, Settings, Remove encryption", async (page) => {
    const trigger = entry(page);
    assert.equal(await trigger.getAttribute("aria-expanded"), "false");
    assert.equal(await trigger.getAttribute("aria-haspopup"), "dialog");
    // Nothing of the card shows on hover alone.
    await trigger.hover();
    await page.waitForTimeout(600);
    assert.equal(await card(page).count(), 0);
    // Enter opens it and the focus moves into it, on the main action.
    await trigger.focus();
    await page.keyboard.press("Enter");
    await card(page).waitFor();
    assert.equal(await trigger.getAttribute("aria-expanded"), "true");
    assert.equal(await trigger.getAttribute("aria-controls"), await card(page).getAttribute("id"));
    assert.equal(await card(page).getAttribute("aria-label"), "Vault status");
    assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Lock now");
    const text = await card(page).innerText();
    assert.match(text, /Personal is encrypted/);
    assert.match(text, /Clips, notes you wrote here, pictures and your feed list/);
    assert.match(text, /Clip titles, folder names and dates stay readable in Windows\./);
    await card(page).getByText("Private keeps its own key.", { exact: true }).waitFor();
    assert.equal(await symbol(card(page)), "open");
    assert.deepEqual(await card(page).getByRole("button").allInnerTexts(), ["Lock now", "Settings", "Remove encryption"]);
    assert.match(await button(card(page), "Lock now").getAttribute("class"), /\bpri\b/);
    assert.match(await button(card(page), "Remove encryption").getAttribute("class"), /\bquiet\b/);
    // The focus ring can be seen.
    assert.notEqual(await button(card(page), "Lock now").evaluate((el) => getComputedStyle(el).outlineStyle), "none");
    await picture(page, "card", page.locator("body"));
    // Tab stays in the card.
    await page.keyboard.press("Tab"); await page.keyboard.press("Tab"); await page.keyboard.press("Tab");
    assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Lock now");
    await page.keyboard.press("Shift+Tab");
    assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Remove encryption");
    // Escape closes it and the focus is back on the status bar.
    await page.keyboard.press("Escape");
    await card(page).waitFor({ state: "detached" });
    assert.equal(await trigger.getAttribute("aria-expanded"), "false");
    assert.equal(await page.evaluate(() => document.activeElement?.classList.contains("vs")), true);
    // Space opens it as well; a click elsewhere closes it.
    await page.keyboard.press("Space");
    await card(page).waitFor();
    await page.locator("#work").click({ position: { x: 300, y: 200 } });
    await card(page).waitFor({ state: "detached" });
    // Settings opens Settings on "Encryption and lock".
    await trigger.click();
    await button(card(page), "Settings").click();
    await page.locator(".pref-main h2", { hasText: /^Encryption and lock$/ }).waitFor();
    assert.equal(await card(page).count(), 0);
    await button(page, "Close settings").click();
    // Remove encryption starts the decrypt flow, which asks who is there first. Nothing has started yet.
    await trigger.click();
    await button(card(page), "Remove encryption").click();
    const flow = page.getByRole("dialog", { name: "Remove encryption" });
    await flow.waitFor();
    await flow.getByText("Replace encrypted files with readable Markdown in this vault.").waitFor();
    assert.equal(await flow.locator("input[type=password]").count() > 0, true, "it asks for the passphrase");
    assert.equal((await hub(page, "encryption_status")).job, null);
    await page.keyboard.press("Escape");
    await flow.waitFor({ state: "detached" });
    // Lock now locks.
    await trigger.click();
    await button(card(page), "Lock now").click();
    await page.getByRole("heading", { name: /Personal.*is locked/ }).waitFor();
  });

  scenario("coming back to the window does not bring back the state the vault had at the start", async (page) => {
    const words = entry(page).locator(".vs-words");
    const first = await words.innerText();
    await world(page, (mock) => Object.assign(mock.world.vaults.find((v) => v.name === "Personal"), { encryption: "partial", encryptedPercent: 46 }));
    await words.filter({ hasText: /^partly encrypted, 46%$/ }).waitFor();
    await page.evaluate(() => { window.dispatchEvent(new Event("focus")); });
    await page.waitForTimeout(600);
    assert.equal(await words.innerText(), "partly encrypted, 46%", `not "${first}" again`);
  });

  scenario("the status card of a vault that is not encrypted, partly encrypted, or read-only", async (page) => {
    await page.locator(".vaultsw").click();
    await page.getByRole("menuitemradio", { name: "Company" }).click();
    await entry(page).locator("bdi", { hasText: "Company" }).waitFor();
    await entry(page).click();
    await card(page).waitFor();
    assert.match(await card(page).innerText(), /Company is not encrypted\s*Anyone who can open the folder can read its files/);
    assert.equal(await symbol(card(page)), "plain");
    assert.deepEqual(await card(page).getByRole("button").allInnerTexts(), ["Encrypt", "Settings"]);
    await picture(page, "card-plain", page.locator("body"));
    // Encrypt starts the encrypt flow: its plan, where nothing changes before the last page.
    await button(card(page), "Encrypt").click();
    await page.getByRole("dialog", { name: "Encrypt existing files" }).getByText("Nothing starts until you confirm on the last page.").waitFor();
    await page.keyboard.press("Escape");
    // A vault that can only be read offers no change of its files.
    await page.evaluate(() => window.__CF_MOCK__.set({ readOnly: true }));
    await entry(page).locator(".vs-words", { hasText: "not encrypted, read-only" }).waitFor();
    await entry(page).click();
    assert.match(await card(page).innerText(), /This vault is read-only, so its files cannot be changed here\./);
    assert.deepEqual(await card(page).getByRole("button").allInnerTexts(), ["Settings"]);
    await page.keyboard.press("Escape");
    await page.evaluate(() => window.__CF_MOCK__.set({ readOnly: false }));
    // Partly encrypted with no work running: Continue.
    await world(page, (mock) => Object.assign(mock.world.vaults.find((v) => v.name === "Company"), { encryption: "partial", encryptedPercent: 46, passphrase: "x", locked: false }));
    await entry(page).locator(".vs-words", { hasText: /^partly encrypted, 46%$/ }).waitFor();
    await button(page.getByRole("dialog", { name: "Unlock faster next time?" }), "Not now").click();
    await entry(page).click();
    assert.match(await card(page).innerText(), /Company is partly encrypted\s*46% of the files are encrypted\s*The other files can still be read by anyone who can open the folder\./);
    assert.equal(await symbol(card(page)), "partial");
    assert.deepEqual(await card(page).getByRole("button").allInnerTexts(), ["Continue", "Lock now", "Settings"]);
  });

  scenario("an Arabic vault name keeps its own direction in the status bar, the card, the list and the title", async (page) => {
    await hub(page, "vault_rename", { name: ARABIC });
    await entry(page).locator("bdi", { hasText: ARABIC }).waitFor();
    // The words stay in their order around the name: name first, state after it.
    const order = await entry(page).evaluate((el) => { const name = el.querySelector("bdi").getBoundingClientRect(), words = el.querySelector(".vs-words").getBoundingClientRect(); return name.right <= words.left + 1; });
    assert.equal(order, true, "the state stands to the right of the name");
    await entry(page).click();
    await card(page).waitFor();
    assert.equal(await card(page).locator("b bdi").innerText(), ARABIC);
    assert.match(await card(page).locator(".vcard-head b").innerText(), new RegExp(`^${ARABIC} is encrypted$`));
    await picture(page, "arabic-card", page.locator("body"));
    await page.keyboard.press("Escape");
    assert.equal(await page.locator(".vaultsw b").innerText(), ARABIC);
    const list = await manage(page);
    assert.equal(await symbol(row(list, ARABIC)), "open");
    await page.keyboard.press("Escape");
  });

  scenario("unfinished work shows after a restart, on every page, with its card: Resume, Pause, Hide", async (page) => {
    // Nothing was clicked: the status at the start has the job.
    const trigger = entry(page), bar = page.locator("#status progress.vs-bar");
    await trigger.locator(".vs-words", { hasText: /^paused at 61%$/ }).waitFor();
    assert.match(await trigger.innerText(), /^Personal\s*paused at 61%/);
    assert.equal(await symbol(trigger), "partial");
    assert.equal(await bar.getAttribute("aria-label"), "Encrypting \u2068Personal\u2069, paused at 61%");
    assert.deepEqual(await bar.evaluate((el) => [el.value, el.max, el.getAttribute("role") ?? el.tagName]), [288, 465, "PROGRESS"]);
    assert.equal((await page.locator("#status").boundingBox()).height, 26, "the status bar keeps its height");
    assert.match(await spoken(page), /Encrypting .Personal., paused at 61%/);
    // On every page.
    for (const name of ["Feeds", "Search", "Home"]) {
      await page.locator(`#ribbon button[aria-label^="${name}"]`).first().click();
      assert.match(await trigger.innerText(), /paused at 61%/, name);
      assert.equal(await bar.count(), 1, name);
    }
    // The card.
    await trigger.focus();
    await page.keyboard.press("Enter");
    await card(page).waitFor();
    assert.equal(await card(page).getAttribute("aria-label"), "Progress");
    assert.equal(await card(page).getByRole("heading").innerText(), "Encrypting Personal");
    assert.equal(await card(page).locator(".vcard-pc").innerText(), "61%");
    assert.equal(await card(page).getByRole("status").innerText(), "288 of 465 files, paused");
    assert.match(await card(page).innerText(), /Paused\. Nothing more is changed until you choose Resume, also after a restart\./);
    assert.deepEqual(await card(page).getByRole("button").allInnerTexts(), ["Resume", "Hide"]);
    assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Resume");
    await picture(page, "progress-paused", page.locator("body"));
    // Resume: the work goes on, the words follow, the card stays.
    await job(page, {}, { stepMs: 60_000 });
    await page.keyboard.press("Enter");
    await button(card(page), "Pause").waitFor();
    await trigger.locator(".vs-words", { hasText: /^encrypting 61%$/ }).waitFor();
    assert.equal((await hub(page, "encryption_status")).job.phase, "running");
    assert.match(await card(page).innerText(), /You can close this window or the app\. Work continues where it stopped\./);
    // Numbers as everywhere else, and they move with the files.
    await job(page, { done: 2208, total: 4800 });
    await card(page).getByRole("status").filter({ hasText: /^2,208 of 4,800 files$/ }).waitFor();
    assert.equal(await card(page).locator(".vcard-pc").innerText(), "46%");
    assert.match(await trigger.innerText(), /encrypting 46%/);
    assert.deepEqual(await card(page).locator("progress").evaluate((el) => [el.value, el.max, el.getAttribute("aria-label")]), [2208, 4800, "Encrypting \u2068Personal\u2069, 46%"]);
    assert.match(await spoken(page), /Encrypting .Personal., 61%/, "said when it went on, not at every file");
    await picture(page, "progress", page.locator("body"));
    // Pause.
    await button(card(page), "Pause").click();
    await button(card(page), "Resume").waitFor();
    assert.equal((await hub(page, "encryption_status")).job.phase, "paused");
    assert.equal(await card(page).getByRole("status").innerText(), "2,208 of 4,800 files, paused");
    assert.match(await trigger.innerText(), /paused at 46%/);
    // Hide closes the card only: the entry and its bar stay, and the focus is back on the entry.
    await button(card(page), "Hide").click();
    await card(page).waitFor({ state: "detached" });
    assert.match(await trigger.innerText(), /paused at 46%/);
    assert.equal(await bar.count(), 1);
    assert.equal(await page.evaluate(() => document.activeElement?.classList.contains("vs")), true);
    assert.equal((await hub(page, "encryption_status")).job.phase, "paused");
    // Escape closes it too.
    await page.keyboard.press("Enter");
    await card(page).waitFor();
    await page.keyboard.press("Escape");
    await card(page).waitFor({ state: "detached" });
    // The window of the file step says the same words in its title, not the job's code.
    await page.keyboard.press("Control+,");
    await page.locator(".pref-window nav button", { hasText: /^Encryption and lock$/ }).click();
    await button(page, "File activity").click();
    const flow = page.getByRole("dialog", { name: /^Encrypting .Personal., paused at 46%$/ });
    await flow.waitFor();
    assert.equal(await flow.getByRole("heading", { level: 2 }).innerText(), "Encrypting \u2068Personal\u2069, paused at 46%");
    assert.doesNotMatch(await flow.innerText(), /·\s*paused|encrypt ·/);
  }, { mock: "partial" });

  scenario("finishing from the progress card keeps Escape working and the trigger clear", async (page) => {
    await page.setViewportSize({ width: 960, height: 600 });
    await job(page, {}, { stepMs: 300, perStep: 10000 });
    await entry(page).press("Enter");
    await card(page).locator("button:focus", { hasText: "Resume" }).waitFor();
    await page.keyboard.press("Enter");
    await message(page).waitFor();
    await card(page).getByText("Private keeps its own key.", { exact: true }).waitFor();
    await card(page).locator("button:focus").waitFor();
    await page.waitForFunction(() => document.querySelector(".pop.vcard").getBoundingClientRect().bottom <
      document.querySelector("#status button.vs").getBoundingClientRect().top);
    await page.keyboard.press("Escape");
    await card(page).waitFor({ state: "detached" });
    assert(await entry(page).evaluate(el => el.matches(":focus")));
    assert(await message(page).isVisible());
  }, { mock: "partial" });

  scenario("the bar does not move by itself for someone who asked for less motion", async (page) => {
    const bar = page.locator("#status progress.vs-bar");
    await bar.waitFor();
    assert.equal(await page.evaluate(() => matchMedia("(prefers-reduced-motion: reduce)").matches), true);
    const moving = await page.evaluate(() => [...document.querySelectorAll("#status .vs, #status .vs *, #status progress")].flatMap((el) => {
      const style = getComputedStyle(el);
      return [style.animationName, style.transitionDuration].filter((value) => value !== "none" && !/^0s(, 0s)*$/.test(value));
    }));
    assert.deepEqual(moving, []);
    assert.deepEqual(await page.evaluate(() => document.getAnimations().length), 0);
  }, { mock: "partial", motion: "reduce" });

  scenario("work that starts shows in the status bar without moving the rest of it, and the end says what was left", async (page) => {
    const right = () => page.locator("#status button", { hasText: /Browser/ }).boundingBox();
    const before = await right(), height = (await page.locator("#status").boundingBox()).height;
    await world(page, (mock) => Object.assign(mock.world.vaults.find((v) => v.name === "Personal"), { encryption: "partial", encryptedPercent: 62 }));
    // The work starts in the hub (here: the encryption goes on after the restart it needs).
    await page.evaluate(async () => { const mock = window.__CF_MOCK__, rec = await window.__TAURI_INTERNALS__.invoke("encrypt_start", { request: { vaultId: mock.world.openVaultId, include: [] } }); mock.world.jobs.get(rec.id).stepMs = 60_000; });
    await entry(page).locator(".vs-words", { hasText: /^encrypting \d+%$/ }).waitFor();
    assert.deepEqual(await right(), before, "what stands at the right of the status bar stays where it was");
    assert.equal((await page.locator("#status").boundingBox()).height, height);
    assert.equal(await message(page).count(), 0);
    // The last files: the mock leaves one file as it is and fails on one.
    const focused = await page.evaluate(() => { document.querySelector("#work .tab.active").focus(); return document.activeElement.className; });
    await job(page, {}, { stepMs: 30, perStep: 400 });
    await page.evaluate(() => { const mock = window.__CF_MOCK__; const rec = [...mock.world.jobs.values()].at(-1); mock.clock.clearTimeout(rec.timer); rec.timer = null; return window.__TAURI_INTERNALS__.invoke("job_pause", { request: { jobId: rec.job.id } }).then(() => window.__TAURI_INTERNALS__.invoke("job_resume", { request: { jobId: rec.job.id } })); });
    await message(page).waitFor();
    assert.equal(await entry(page).locator(".vs-words").innerText(), "partly encrypted, 99%");
    assert.equal(await symbol(message(page)), "partial");
    assert.equal(await page.locator("#status progress").count(), 0);
    const text = await message(page).innerText();
    assert.match(text, /Personal was only partly encrypted\s*463 files done, 2 need you/);
    assert.match(text, /Two files were not encrypted and are still readable by anyone\./);
    assert.deepEqual(await message(page).getByRole("button").allInnerTexts(), ["", "Try the file again", "Show them"]);
    assert.equal(await message(page).getByRole("button", { name: "Close this message" }).count(), 1);
    // It does not take the focus, and it is said politely.
    assert.equal(await page.evaluate(() => document.activeElement.className), focused);
    assert.match(await spoken(page), /Personal. was only partly encrypted\. 463 files done, 2 need you\. Two files were not encrypted/);
    assert.notEqual(await message(page).getAttribute("role"), "alert");
    await picture(page, "end-left", page.locator("body"));
    // It stays: nothing takes it away while files need the person. On every page.
    await page.locator('#ribbon button[aria-label^="Feeds"]').first().click();
    await page.waitForTimeout(6_000);
    assert.equal(await message(page).count(), 1, "still there after the time a toast would be gone");
    // Show them: the files of that run.
    await button(message(page), "Show them").click();
    const files = page.getByRole("dialog", { name: "File results" });
    await files.getByRole("heading", { name: "Some files failed" }).waitFor();
    await files.getByRole("radio", { name: "1 failed" }).waitFor();
    await button(files, "Close for now").click();
    await files.waitFor({ state: "detached" });
    assert.equal(await message(page).count(), 1, "looking at the files does not dismiss the message");
    // Try again: the file that failed is converted; the one left as it is still needs the person.
    await page.evaluate(() => { window.__retries = []; const api = window.__TAURI_INTERNALS__, original = api.invoke; api.invoke = (name, args) => { if (name === "migration_retry") window.__retries.push(args.request.paths); return original(name, args); }; });
    await button(message(page), "Try the file again").click();
    await entry(page).locator(".vs-words", { hasText: /^encrypting/ }).waitFor();
    await page.waitForFunction(() => window.__retries.length === 1);
    assert.equal((await page.evaluate(() => window.__retries))[0].length, 1, "only the file that failed is tried again");
    await page.evaluate(() => { const rec = [...window.__CF_MOCK__.world.jobs.values()].at(-1); rec.stepMs = 30; });
    await message(page).getByText("464 files done, 1 needs you").waitFor({ timeout: 15_000 });
    assert.equal(await entry(page).locator(".vs-words").innerText(), "encrypted");
    assert.match(await message(page).innerText(), /One file was not encrypted and is still readable by anyone\./);
    assert.deepEqual(await message(page).getByRole("button").allInnerTexts(), ["", "Show it"], "a file left as it is has no Try again");
    // Closing it is the person's choice, and it stays closed after a restart of the window's part.
    await page.keyboard.press("Tab");
    await button(message(page), "Close this message").focus();
    await page.keyboard.press("Enter");
    await message(page).waitFor({ state: "detached" });
    await button(page, "Settings").click().catch(() => page.keyboard.press("Control+,"));
    await page.locator(".pref-window").waitFor();
    await page.keyboard.press("Escape");
    assert.equal(await message(page).count(), 0);
  });

  scenario("removing encryption in the background: progress on the status bar, and an end message with nothing left", async (page) => {
    await entry(page).click();
    await button(card(page), "Remove encryption").click();
    const flow = page.getByRole("dialog", { name: "Remove encryption" });
    await button(flow, "Confirm with Windows Hello").click();
    // The window of the step shows the work with real words in its title; closing it leaves the work running.
    const running = page.getByRole("dialog", { name: /^Removing encryption from .Personal., \d+%$/ });
    await running.waitFor();
    await job(page, { done: 2208, total: 4800 }, { stepMs: 60_000 });
    await running.locator(".btn", { hasText: /^Close$/ }).click();
    await running.waitFor({ state: "detached" });
    await entry(page).locator(".vs-words", { hasText: /^removing encryption 46%$/ }).waitFor();
    assert.equal(await page.locator("#status progress.vs-bar").getAttribute("aria-label"), "Removing encryption from \u2068Personal\u2069, 46%");
    await entry(page).click();
    assert.equal(await card(page).getByRole("heading").innerText(), "Removing encryption from Personal");
    assert.deepEqual(await card(page).getByRole("button").allInnerTexts(), ["Pause", "Hide"]);
    await button(card(page), "Hide").click();
    // The end.
    await job(page, { done: 4799 }, { stepMs: 30 });
    await page.evaluate(() => { const mock = window.__CF_MOCK__; const rec = [...mock.world.jobs.values()].at(-1); return window.__TAURI_INTERNALS__.invoke("job_pause", { request: { jobId: rec.job.id } }).then(() => window.__TAURI_INTERNALS__.invoke("job_resume", { request: { jobId: rec.job.id } })); });
    await message(page).waitFor();
    assert.match(await message(page).innerText(), /Personal is no longer encrypted\s*465 files done\s*Close$/);
    assert.equal(await symbol(message(page)), "plain");
    assert.deepEqual(await message(page).getByRole("button").allInnerTexts(), ["", "Close"]);
    assert.match(await entry(page).innerText(), /^Personal\s*not encrypted/);
    assert.equal(await symbol(page.locator(".vaultsw")), "plain");
    await picture(page, "end-clean", page.locator("body"));
    await button(message(page), "Close").click();
    await message(page).waitFor({ state: "detached" });
  });

  scenario("exporting and re-encrypting say their own words, and a new recovery key is asked to be saved", async (page) => {
    const finish = () => page.evaluate(() => { const rec = [...window.__CF_MOCK__.world.jobs.values()].at(-1); rec.stepMs = 20; rec.perStep = 400; });
    // Export: a plain copy in a folder.
    await page.evaluate(async () => { const mock = window.__CF_MOCK__, started = await window.__TAURI_INTERNALS__.invoke("export_plain_start", { request: { vaultId: mock.world.openVaultId, folder: "D:\\Plain copy" } }); mock.world.jobs.get(started.id).stepMs = 60_000; });
    await job(page, { phase: "running", done: 2208, total: 4800 });
    await entry(page).locator(".vs-words", { hasText: /^exporting 46%$/ }).waitFor();
    await entry(page).click();
    assert.equal(await card(page).getByRole("heading").innerText(), "Exporting Personal");
    await button(card(page), "Hide").click();
    await job(page, { done: 0, total: 465 });
    await finish();
    await page.evaluate(async () => { const rec = [...window.__CF_MOCK__.world.jobs.values()].at(-1), api = window.__TAURI_INTERNALS__; await api.invoke("job_pause", { request: { jobId: rec.job.id } }); await api.invoke("job_resume", { request: { jobId: rec.job.id } }); });
    await message(page).getByText("Personal was exported").waitFor({ timeout: 15_000 });
    assert.match(await message(page).innerText(), /465 files done\s*The plain copy is in D:\\Plain copy\. Anyone with that folder can read it\.\s*Close$/);
    assert.equal(await entry(page).locator(".vs-words").innerText(), "encrypted", "an export leaves the vault as it was");
    await button(message(page), "Close").click();
    // Re-encrypt: a new key, and the new recovery key must be saved.
    await page.evaluate(async (current) => { const mock = window.__CF_MOCK__, started = await window.__TAURI_INTERNALS__.invoke("rekey_start", { request: { vaultId: mock.world.openVaultId,
      current: { kind: "passphrase", passphrase: current }, next: "seven quiet rivers carry small boats home" } }); mock.world.jobs.get(started.id).stepMs = 60_000; }, PASSPHRASE);
    await job(page, { phase: "paused", done: 2208, total: 4800 });
    await entry(page).locator(".vs-words", { hasText: /^paused at 46%$/ }).waitFor();
    assert.equal(await page.locator("#status progress.vs-bar").getAttribute("aria-label"), "Re-encrypting \u2068Personal\u2069, paused at 46%");
    await job(page, { done: 0, total: 465 });
    await finish();
    await page.evaluate(async () => { const rec = [...window.__CF_MOCK__.world.jobs.values()].at(-1); await window.__TAURI_INTERNALS__.invoke("job_resume", { request: { jobId: rec.job.id } }); });
    await message(page).getByText("Personal is encrypted with a new key").waitFor({ timeout: 15_000 });
    assert.match(await message(page).innerText(), /465 files done\s*The old recovery key no longer works\. Save the new one now\./);
    assert.deepEqual(await message(page).getByRole("button").allInnerTexts(), ["", "Save the recovery key"]);
    await button(message(page), "Save the recovery key").click();
    await page.getByRole("dialog", { name: "Save the recovery key" }).waitFor();
  });

  scenario("a result that the file step's own window shows gets no second message", async (page) => {
    await page.keyboard.press("Control+,");
    await page.locator(".pref-window nav button", { hasText: /^Encryption and lock$/ }).click();
    await button(page, "File activity").click();
    const flow = page.getByRole("dialog", { name: /^Encrypting .Personal., paused at 61%$/ });
    await flow.waitFor();
    await job(page, {}, { stepMs: 30, perStep: 400 });
    await button(flow, "Resume").click();
    await page.getByRole("dialog", { name: "File results" }).getByRole("heading", { name: "Some files failed" }).waitFor({ timeout: 15_000 });
    assert.equal(await message(page).count(), 0);
    await page.keyboard.press("Escape");
    await page.waitForTimeout(500);
    assert.equal(await message(page).count(), 0, "and not after it closed either: the person has seen it");
  }, { mock: "partial" });
});
