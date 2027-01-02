/** The emitted settings page with the worker behind it, and a stand-in for Chrome and the desktop app. */
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { JSDOM } from "jsdom";
import { fakeChrome } from "../test-support/fake-chrome.mjs";

const html = await readFile(new URL("../options.html", import.meta.url), "utf8");
const personal = { id: "3f2b8c1e-6a4d-4e9b-9c57-0d1e2f3a4b5c", name: "Personal", encrypted: true, locked: false, open: true };
const company = { id: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", name: "Company", encrypted: false, locked: false, open: false };
let run = 0;

async function open(t, options = {}, hash = "") {
  const { window } = new JSDOM(html, { url: "https://options.invalid/options.html" + hash, pretendToBeVisual: true });
  const version = ++run;
  const { chrome, state } = fakeChrome({ page: "options", vaults: [personal, company], ...options }, () => import("../dist/background.js?options=" + version));
  window.scrollTo = () => undefined;
  const globals = { document: window.document, window, location: window.location, HTMLInputElement: window.HTMLInputElement,
    addEventListener: window.addEventListener.bind(window), scrollTo: window.scrollTo, chrome };
  for (const [name, value] of Object.entries(globals)) Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  t.after(async () => {
    await delay(40);
    for (const name of Object.keys(globals)) delete globalThis[name];
  });
  await import("../dist/options.js?options=" + version);
  const page = {
    state, window,
    $: (id) => window.document.getElementById(id),
    text: () => window.document.body.textContent.replace(/[\u2066-\u2069]/g, "").replace(/\s+/g, " "),
    spoken: () => window.document.getElementById("live").textContent,
    settings: () => state.local.settings,
    type(id, value) { page.$(id).value = value; },
    submit: (id) => page.$(id).closest("form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })),
    async until(check, what = "") {
      for (let i = 0; i < 300; i++) {
        if (check()) return;
        await delay(10);
      }
      assert.fail(`Waited in vain ${what}: ${page.text().slice(0, 400)}`);
    },
    tested: () => page.until(() => /The app answered in \d+ ms|not answering|not installed on this|not available|different versions/.test(page.text()), "for the test"),
  };
  return page;
}

test("the page says whether the app answers, and Repair shows steps instead of acting", async (t) => {
  const page = await open(t);
  await page.tested();
  assert.match(page.text(), /Connected to ClipCatcher 0\.2\.2 on this computer.*There is no account and nothing in between/);
  assert.equal(page.$("website").href, "https://samykabu.github.io/clipcatcher/");
  assert.equal(page.$("get-app"), null);
  assert.equal(page.$("repair").getAttribute("aria-expanded"), "false");
  const before = page.state.native.length;
  assert.equal(page.$("repair").textContent, "Show repair steps");
  page.$("repair").click();
  assert.equal(page.$("repair").textContent, "Hide repair steps");
  assert.equal(page.$("repair").getAttribute("aria-expanded"), "true");
  assert.match(page.text(), /To repair the connection.*If ClipCatcher is not on this computer, download it and install it.*Open ClipCatcher on this computer.*install ClipCatcher again.*these steps are yours to do/);
  assert.equal(page.state.native.length, before, "Repair sends nothing");
  page.state.online = false;
  page.$("test").click();
  await page.until(() => /not answering/.test(page.text()));
  assert.match(page.text(), /The ClipCatcher app is not answering.*Open ClipCatcher, then test again/);
  assert.deepEqual(page.state.icon.filter(([name]) => name === "title").at(-1), ["title", { title: "ClipCatcher: the app is not running" }]);

  const missing = await open(t, { missingHost: true });
  await missing.tested();
  assert.match(missing.text(), /ClipCatcher is not installed on this computer.*install it and open it once/);
  assert.equal(missing.$("get-app").href, "https://samykabu.github.io/clipcatcher/#windows");
  assert.match(missing.text(), /No vault is known yet/);
});

test("vaults: which ones the clip window offers, and the one it starts on", async (t) => {
  const page = await open(t);
  await page.tested();
  assert.match(page.text(), /Personal\s*Encrypted.*Company\s*Not encrypted/);
  assert.equal(page.$("default-0").getAttribute("aria-pressed"), "true");
  page.$("default-1").click();
  await page.until(() => page.settings().defaultVault === "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6");
  await page.until(() => /now starts on Company/.test(page.spoken()));
  page.$("allow-1").click();
  await page.until(() => page.settings().vaults[1].allowed === false);
  assert.equal(page.settings().defaultVault, "3f2b8c1e-6a4d-4e9b-9c57-0d1e2f3a4b5c", "the default moves off a vault that is no longer offered");
  assert.equal(page.$("default-1").disabled, true);
  page.$("allow-0").click();
  await page.until(() => /needs at least one vault/.test(page.spoken()));
  assert.equal(page.settings().vaults[0].allowed, true);

  const locked = await open(t, { vaults: [{ ...personal, locked: true }] });
  await locked.tested();
  assert.match(locked.text(), /Encrypted, locked now. Clips wait until you unlock/);
});

test("rules by site are added, checked, changed and removed, and the page says they are readable", async (t) => {
  const page = await open(t);
  await page.tested();
  assert.match(page.text(), /Vault names and these rules are kept readable in this browser profile/);
  assert.equal(page.$("rule-vault").value, "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", "a new rule starts on a vault that is not the default");
  page.type("rule-site", "https://Wiki.Company.example/home");
  page.submit("rule-site");
  await page.until(() => page.settings().rules.length === 1);
  assert.deepEqual(page.settings().rules, [{ site: "wiki.company.example", vault: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6" }]);
  for (const [bad, why] of [["not a site", /Type a site/], ["wiki.company.example", /already a rule/], ["", /Type a site/]]) {
    page.type("rule-site", bad);
    page.submit("rule-site");
    await page.until(() => why.test(page.$("rule-error").textContent), bad);
    assert.equal(page.$("rule-site").getAttribute("aria-invalid"), "true");
    assert.equal(page.$("rule-site").value, bad, "what was typed stays to be corrected");
  }
  page.type("rule-site", "*.intranet.example");
  page.submit("rule-site");
  await page.until(() => page.settings().rules.length === 2);
  assert.equal(page.$("rule-error").textContent, "");
  page.$("rule-vault-0").value = "3f2b8c1e-6a4d-4e9b-9c57-0d1e2f3a4b5c";
  page.$("rule-vault-0").dispatchEvent(new page.window.Event("change", { bubbles: true }));
  await page.until(() => page.settings().rules[0].vault === "3f2b8c1e-6a4d-4e9b-9c57-0d1e2f3a4b5c");
  page.$("rule-remove-0").click();
  await page.until(() => page.settings().rules.length === 1);
  assert.deepEqual(page.settings().rules, [{ site: "*.intranet.example", vault: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6" }]);

  const gone = await open(t, { vaults: [personal], local: { settings: { rules: [{ site: "a.example", vault: "0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e" }] } } });
  await gone.tested();
  assert.match(gone.$("rule-vault-0").textContent, /a vault that is gone/);
});

test("the choices for the clip window, the folder and the theme are kept", async (t) => {
  const page = await open(t);
  await page.tested();
  for (const [id, key, value] of [["props-open", "props", "open"], ["props-left", "props", "left"], ["view-markdown", "view", "markdown"],
    ["what-selection", "what", "selection"], ["theme-dark", "theme", "dark"]]) {
    page.$(id).click();
    await page.until(() => page.settings()[key] === value, id);
    assert.equal(page.$(id).getAttribute("aria-pressed"), "true");
  }
  assert.equal(page.window.document.documentElement.dataset.theme, "dark");
  page.$("theme-browser").click();
  await page.until(() => page.settings().theme === "browser");
  assert.equal(page.window.document.documentElement.dataset.theme, undefined);
  assert.equal(page.$("lastFolder").getAttribute("aria-checked"), "true");
  page.$("lastFolder").click();
  await page.until(() => page.settings().lastFolder === false);
  assert.equal(page.$("lastFolder").getAttribute("aria-checked"), "false");
});

test("feed detection explains itself before the browser asks, and does nothing when the answer is no", async (t) => {
  const page = await open(t, { grant: false });
  await page.tested();
  assert.equal(page.$("detect").getAttribute("aria-checked"), "false", "off until the owner turns it on");
  assert.match(page.text(), /Off\. Without it, the clip window still checks the page you open it on/);
  page.$("detect").click();
  assert.match(page.$("detect-ask").textContent,
    /To do this, ClipCatcher must look at each page you open\. It checks only for feed links, on this computer\. It doesn't keep or send the addresses\. The browser will describe this more broadly/);
  assert.equal(page.state.permissionAsks, 0, "the browser is not asked before the owner has read why");
  page.$("detect-no").click();
  assert.equal(page.$("detect-ask"), null);
  assert.equal(page.state.permissionAsks, 0);
  page.$("detect").click();
  page.$("detect-go").click();
  await page.until(() => /The browser did not allow it, so nothing changed/.test(page.text()));
  assert.equal(page.state.permissionAsks, 1);
  assert.equal(page.$("detect").getAttribute("aria-checked"), "false");
  assert.deepEqual(page.state.scripts, []);
  assert.notEqual(page.settings()?.detect, true);
});

test("feed detection, once allowed, counts in the top frame of pages, and turning it off gives everything back", async (t) => {
  const page = await open(t);
  await page.tested();
  page.$("detect").click();
  page.$("detect-go").click();
  await page.until(() => page.$("detect").getAttribute("aria-checked") === "true");
  assert.match(page.text(), /Feed detection is on\. ClipCatcher only looks for feed links/);
  assert.equal(page.settings().detect, true);
  assert.deepEqual(page.state.scripts, [{ id: "feed-count", js: ["dist/feed-count.js"], matches: ["http://*/*", "https://*/*"], runAt: "document_idle", allFrames: false, persistAcrossSessions: true }]);
  assert.equal(page.state.counted, 1, "a page that is already open is counted at once");
  page.$("detect").click();
  await page.until(() => page.$("detect").getAttribute("aria-checked") === "false");
  assert.match(page.text(), /Feed detection is off\. The browser permission was given back/);
  assert.deepEqual([page.state.scripts, page.state.granted, page.settings().detect], [[], false, false]);
  assert.deepEqual(page.state.icon.filter(([name]) => name === "badge").at(-1), ["badge", { tabId: 7, text: null }]);
});

test("the switch follows the browser when the permission was taken away there", async (t) => {
  const page = await open(t, { granted: false, local: { settings: { detect: true } }, scripts: [{ id: "feed-count" }] });
  await page.tested();
  assert.equal(page.$("detect").getAttribute("aria-checked"), "false");
  assert.deepEqual(page.state.scripts, []);
});

test("shortcuts and the pin hint say what the browser says", async (t) => {
  const page = await open(t);
  await page.tested();
  assert.match(page.text(), /Open the clip window\s*Alt\+Shift\+C.*Save, inside the clip window\s*Alt\+S/);
  assert.match(page.text(), /Pin ClipCatcher.*only seen while it is pinned.*puzzle-piece menu/);
  page.$("keys-change").click();
  assert.deepEqual(page.state.opened, ["chrome://extensions/shortcuts"]);

  const other = await open(t, { commands: [{ name: "_execute_action", shortcut: "" }], pinned: true });
  await other.tested();
  assert.match(other.text(), /Open the clip window\s*Not set/);
  assert.match(other.text(), /ClipCatcher is pinned.*It is pinned in this browser now/);
});

test("the page about the toolbar icon shows five looks and when each is shown", async (t) => {
  const page = await open(t, {}, "#toolbar");
  await page.until(() => page.$("look-idle"));
  assert.equal(page.window.document.querySelector("h1").textContent, "What the toolbar icon tells you");
  assert.deepEqual([...page.window.document.querySelectorAll('[role="radio"] b')].map((node) => node.textContent),
    ["Nothing found", "This page has a feed", "Saved", "Vault locked", "App not running"]);
  assert.match(page.text(), /Shown: Only after the clip window or a save has talked to the app/);
  assert.match(page.text(), /Shown: Only after you save the page, or open the clip window on a page you clipped before\. The icon does not look pages up by itself/);
  assert.match(page.text(), /Browsers do not let an extension put a button inside the address bar/);
  assert.equal(page.$("tip").textContent, "ClipCatcher: clip this page");
  page.$("look-locked").click();
  assert.equal(page.$("look-locked").getAttribute("aria-checked"), "true");
  assert.match(page.$("tip").textContent, /^ClipCatcher: \S+ is locked, clips wait$/);
  page.$("look-locked").focus();
  page.window.document.activeElement.dispatchEvent(new page.window.KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true }));
  assert.equal(page.window.document.activeElement.id, "look-off");
  assert.equal(page.$("tip").textContent, "ClipCatcher: the app is not running");
  assert.ok(page.$("detect"), "the switch for finding feeds is here too");
  assert.equal(page.$("to-settings").getAttribute("href"), "#");
});

test("vault names from the app are text, never markup", async (t) => {
  const evil = '<img src=x onerror="globalThis.hacked=1">';
  const page = await open(t, { vaults: [{ ...personal, name: evil }], local: { settings: { rules: [{ site: "a.example", vault: "3f2b8c1e-6a4d-4e9b-9c57-0d1e2f3a4b5c" }] } } });
  await page.tested();
  assert.match(page.text(), /<img src=x/);
  assert.equal(page.window.document.querySelectorAll("main img:not([src^='icons/']), script:not([src])").length, 0);
  assert.equal(globalThis.hacked, undefined);
});
