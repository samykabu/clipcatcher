// Pictures of the settings side for a look by eye: light and dark, 1440 and 820 wide, with a long Arabic vault name.
// node test-pages/settings-look.mjs   writes test/shots/settings-<screen>-<width>-<theme>.png
import { chromium } from "playwright-core";
import { fileURLToPath } from "node:url";
import { serveMock } from "./serve-mock.mjs";
const out = fileURLToPath(new URL("../test/shots/", import.meta.url));
const NAME = "خزنة الملاحظات الشخصية الطويلة جداً التي لا تنتهي أبداً";
const served = await serveMock("settings-look");
const browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
const problems = [];
try {
  for (const [width, height] of [[1440, 900], [820, 700]]) for (const theme of ["light", "dark"]) {
    const page = await browser.newPage({ viewport: { width, height }, colorScheme: theme });
    page.setDefaultTimeout(15000);
    page.on("pageerror", (e) => problems.push(String(e)));
    const click = (name) => page.getByRole("button", { name, exact: true }).first().click();
    const nav = (name) => page.locator(".pref-window nav button", { hasText: new RegExp("^" + name + "$") }).click();
    const shot = async (screen) => {
      await page.waitForTimeout(350);
      const wide = await page.evaluate(() => [...document.querySelectorAll(".dialog, .pref-lock, .pref-wizard")].filter((el) => el.getBoundingClientRect().right > innerWidth + 1 || el.getBoundingClientRect().left < -1 || el.scrollWidth > el.clientWidth + 1).length
        + (document.scrollingElement.scrollWidth > innerWidth ? 1 : 0));
      if (wide) problems.push(`${screen} ${width} ${theme}: something is wider than the window`);
      await page.screenshot({ path: `${out}settings-${screen}-${width}-${theme}.png` });
    };
    const go = async (mock) => { await page.goto(served.base + "/test-pages/settings.html?mock=" + mock); await page.locator(".vaultsw, .pref-mat h1").first().waitFor();
      await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, theme); };
    await go("");
    await page.evaluate(async (name) => { const i = window.__TAURI_INTERNALS__, s = await i.invoke("session_get", { request: {} }); await i.invoke("vault_rename", { request: { vaultId: s.vault.id, name } }); }, NAME);
    await click("Settings");
    for (const name of ["Vault and files", "Encryption and lock", "Clipping", "Feeds and reading", "Categories", "Suggestions", "Vaults", "Appearance and start", "Editor and notes", "Browser", "Keyboard shortcuts", "Plugins", "AI agents", "About"]) {
      await nav(name); await page.locator(".pref-body .pref-row, .pref-body .pp-open").first().waitFor(); await shot("s-" + name.toLowerCase().replace(/\W+/g, "-"));
    }
    await nav("Plugins"); await click("Add from the catalog"); await page.locator(".pref-body", { hasText: "13 plugins" }).waitFor(); await shot("catalog");
    await page.locator(".pref-body button:visible", { hasText: "Installed plugins" }).click(); await click("Diagrams, details"); await page.getByRole("heading", { name: "What it may touch" }).waitFor(); await shot("plugin");
    await nav("Encryption and lock"); await click("Change passphrase"); await shot("passphrase"); await page.keyboard.press("Escape");
    await click("File activity"); await shot("activity"); await page.keyboard.press("Escape");
    await nav("Vault and files"); await click("Export"); await shot("export"); await click("Not now");
    await click("Switch or manage vaults"); await shot("vaults"); await click("Manage Company"); await shot("vault-menu"); await page.keyboard.press("Escape");
    await click("New vault"); await shot("new-vault"); await click("Cancel"); await click("Done");
    await page.locator(".vaultsw").click(); await page.getByRole("menu").getByText("Waiting clips", { exact: true }).click(); await shot("waiting"); await page.keyboard.press("Escape");
    await page.locator(".vaultsw").click(); await page.getByRole("menu").getByText("Lock now", { exact: true }).click(); await page.locator(".pref-lock").waitFor(); await shot("lock");
    await go("partial"); await click("Settings"); await nav("Encryption and lock"); await click("Continue encrypting"); await shot("encrypt-paused");
    await go(""); await page.locator(".vaultsw").click(); await page.getByRole("menu").getByText("Company", { exact: true }).click(); await page.locator(".vaultsw").filter({ hasText: "Company" }).waitFor();
    await click("Settings"); await nav("Encryption and lock"); await click("Encrypt this vault"); await page.getByText("Before you start").waitFor(); await shot("encrypt");
    await go("firstRun"); await shot("setup");
    await page.close();
  }
} finally { await browser.close(); await served.close(); }
console.log(problems.length ? problems.join("\n") : "no problems");
process.exitCode = problems.length ? 1 : 0;
