// Pictures of updating and "What's new" for a look by eye: light and dark, 1440 and 820 wide.
// node test-pages/update-look.mjs   writes test/shots/update-<screen>-<width>-<theme>.png
import { chromium } from "playwright-core";
import { mkdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { serveMock } from "./serve-mock.mjs";
const out = fileURLToPath(new URL("../test/shots/", import.meta.url));
mkdirSync(out, { recursive: true });
const served = await serveMock("update-look");
const browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
const problems = [];
try {
  for (const [width, height] of [[1440, 900], [820, 700]]) for (const theme of ["light", "dark"]) {
    const page = await browser.newPage({ viewport: { width, height }, colorScheme: theme });
    page.setDefaultTimeout(15000);
    page.on("pageerror", (e) => problems.push(String(e)));
    const click = (name) => page.getByRole("button", { name, exact: true }).last().click();
    const shot = async (screen) => {
      await page.waitForTimeout(350);
      const wide = await page.evaluate(() => [...document.querySelectorAll(".dialog, .pref-lock, .upd-corner, #status")].filter((el) => el.getBoundingClientRect().right > innerWidth + 1 || el.getBoundingClientRect().left < -1 || el.scrollWidth > el.clientWidth + 1).length
        + (document.scrollingElement.scrollWidth > innerWidth ? 1 : 0));
      if (wide) problems.push(`${screen} ${width} ${theme}: something is wider than the window`);
      await page.screenshot({ path: `${out}update-${screen}-${width}-${theme}.png` });
    };
    const go = async (mock, ready = "#app .tab") => {
      await page.goto(served.base + "/?mock=" + mock); await page.waitForSelector(ready);
      await page.evaluate((t) => { document.documentElement.dataset.theme = t; window.__CF_MOCK__.world.update.stepMs = 400; }, theme);
    };
    const about = async () => { await page.keyboard.press("Control+,"); await page.locator(".pref-window nav button", { hasText: /^About$/ }).click(); await page.locator(".pref-main h2", { hasText: /^About$/ }).waitFor(); };
    const tell = (change) => page.evaluate((c) => { const w = window.__CF_MOCK__.world; Object.assign(w.update.state, c); window.__CF_MOCK__.emit("update-changed", { ...w.update.state }); }, change);
    // Nothing new, and no connection.
    await go(""); await about(); await shot("about-idle");
    await click("Check now"); await page.locator(".pref-body").getByText(/^You have the latest version/).waitFor(); await shot("about-latest");
    await page.evaluate(() => window.__CF_MOCK__.set({ offline: true })); await click("Check now"); await page.locator(".pref-body").getByRole("alert").waitFor(); await shot("about-offline");
    await click("What's new"); await page.getByRole("dialog", { name: "What's new" }).waitFor(); await shot("about-whats-new");
    // A newer version: the mark, the offer, the download, ready, and what can hold it.
    await go("update"); await page.locator("#status .upd-mark").waitFor(); await shot("mark");
    await about(); await shot("about-offer"); await page.keyboard.press("Escape");
    await page.locator("#status .upd-mark").click(); await page.getByRole("dialog", { name: "Version 9.9.9 is ready" }).waitFor(); await shot("offer");
    await click("Update now"); await page.waitForFunction(() => Number(document.querySelector(".upd-progress progress")?.getAttribute("value")) > 3_000_000); await shot("downloading");
    await page.getByRole("dialog", { name: "Restart to update" }).waitFor(); await shot("ready");
    await page.evaluate(() => { window.__CF_MOCK__.world.update.busy = ["migration"]; });
    await click("Restart to update"); await page.getByRole("dialog", { name: "Restart to update" }).getByRole("alert").waitFor(); await shot("refused-busy");
    await page.evaluate(async () => { window.__CF_MOCK__.world.update.busy = []; (await import("/src/shell/pending.ts")).addPending({ flush: async () => false }); });
    await click("Restart to update"); await page.getByRole("dialog", { name: "Changes could not be saved" }).waitFor(); await shot("unsaved");
    // Other standings.
    await go("update"); await tell({ mode: "separate" }); await about(); await shot("about-separate");
    await tell({ mode: "unavailable", phase: "idle", version: null, notes: null }); await shot("about-no-key");
    await tell({ mode: "on", problem: { code: "update_rejected", message: "The downloaded file did not pass the signature check, so it was not installed." } }); await shot("about-rejected");
    // The lock screen, and What's new after an update.
    await go("locked,update", ".pref-lock"); await page.locator(".upd-corner").waitFor(); await shot("lock-mark");
    await page.locator(".upd-corner").click(); await page.getByRole("dialog", { name: "Version 9.9.9 is ready" }).waitFor(); await shot("lock-offer");
    await go("whatsNew"); await page.getByRole("dialog", { name: "What's new" }).waitFor(); await shot("whats-new");
    await page.close();
  }
} finally { await browser.close(); await served.close(); }
console.log(problems.length ? problems.join("\n") : "no problems");
process.exitCode = problems.length ? 1 : 0;
