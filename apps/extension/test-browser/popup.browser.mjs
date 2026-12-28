/**
 * Layout, contrast and keyboard checks of the built clip window and settings
 * page in the installed Edge, with a stand-in for the browser API.
 * SHOTS=<folder> also saves a picture of every screen.
 */
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { chromium } from "@playwright/test";
import { popupBrowser } from "../test-support/popup-page.mjs";
import { article, NOTES, vaults } from "../test-support/samples.mjs";

let browser, popup, settings;
before(async () => {
  browser = await chromium.launch({ channel: "msedge", headless: true });
  popup = await popupBrowser(browser, { scale: process.env.SHOTS ? 2 : 1 });
  settings = await popupBrowser(browser, { width: 1280, height: 800, file: "options.html" });
});
after(() => browser?.close());

/** Runs in the page: what overflows, scrolls or is hard to read. `fixed` is the clip window, which never scrolls as a whole. */
function inspect({ width, height, fixed }) {
  const canvas = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
  const rgba = (color) => {
    canvas.clearRect(0, 0, 1, 1);
    canvas.fillStyle = color;
    canvas.fillRect(0, 0, 1, 1);
    return [...canvas.getImageData(0, 0, 1, 1).data];
  };
  const over = (top, bottom) => top.slice(0, 3).map((c, i) => (c * top[3] + bottom[i] * (255 - top[3])) / 255);
  const light = (rgb) => {
    const [r, g, b] = rgb.map((c) => (c /= 255) <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const backdrop = (node) => {
    const layers = [];
    for (let at = node; at; at = at.parentElement) layers.push(rgba(getComputedStyle(at).backgroundColor));
    return layers.reverse().reduce((below, layer) => over(layer, below), [255, 255, 255]);
  };
  const issues = [];
  let lowest = 21, texts = 0;
  const root = document.scrollingElement;
  if (fixed && (root.scrollHeight > height || root.scrollHeight > innerHeight)) issues.push(`page is ${root.scrollHeight}px tall`);
  if (root.scrollWidth > width || (fixed && document.body.offsetWidth !== width)) issues.push(`page is ${root.scrollWidth}px wide`);
  for (const node of document.querySelectorAll("body *")) {
    if (node.closest("svg, datalist, script, option, .unseen, [hidden]")) continue;
    const style = getComputedStyle(node), box = node.getBoundingClientRect();
    const name = `${node.tagName.toLowerCase()}#${node.id}.${node.className} "${(node.textContent || node.value || "").slice(0, 30)}"`;
    if (box.width && !node.closest(".scroll") && !node.parentElement.closest(".cut") &&
        (box.left < -0.5 || box.right > width + 0.5 || (fixed && box.bottom > height + 0.5))) issues.push(`outside: ${name} right ${box.right} bottom ${box.bottom}`);
    if (/auto|scroll/.test(style.overflowY) && !node.classList.contains("scroll") && node.tagName !== "TEXTAREA" && node !== document.body &&
        node.scrollHeight > node.clientHeight + 1) issues.push(`scrolls: ${name}`);
    // Code and tables in the drawn note may scroll sideways inside the preview.
    if (node.scrollWidth > node.clientWidth + 1 && style.display !== "inline" && style.overflowX !== "hidden" && !/^(INPUT|SELECT)$/.test(node.tagName) &&
        !node.closest(".md pre, .md .tbl, .xi")) issues.push(`overflows: ${name}`);
    const own = [...node.childNodes].some((child) => child.nodeType === 3 && child.nodeValue.trim());
    if (!own && !/^(INPUT|TEXTAREA)$/.test(node.tagName)) continue;
    if (node.closest(":disabled")) continue;
    const under = backdrop(node);
    const colors = [[style.color, "text"]];
    if (node.placeholder) colors.push([getComputedStyle(node, "::placeholder").color, "placeholder"]);
    for (const [color, what] of colors) {
      const [a, b] = [light(over(rgba(color), under)), light(under)].sort((x, y) => y - x);
      const ratio = (a + 0.05) / (b + 0.05);
      texts++;
      lowest = Math.min(lowest, ratio);
      if (ratio < 4.5) issues.push(`contrast ${ratio.toFixed(2)} (${what}): ${name}`);
    }
    if (parseFloat(style.fontSize) < 11 && !node.closest(".xi")) issues.push(`small text ${style.fontSize}: ${name}`);
  }
  for (const node of document.querySelectorAll("button, input, select, textarea, a[href], [role=treeitem]")) {
    const box = node.getBoundingClientRect();
    if (box.width && box.height < 23.5) issues.push(`small target ${box.height}px: ${node.id || node.textContent}`);
    if (/^(INPUT|SELECT|TEXTAREA)$/.test(node.tagName) && !node.labels?.length && !node.getAttribute("aria-label")) issues.push(`no label: ${node.id}`);
    if (node.tagName === "BUTTON" && !node.textContent.trim() && !node.getAttribute("aria-label")) issues.push(`no name: ${node.id}`);
  }
  return { issues, lowest, texts, height: Math.ceil(document.body.getBoundingClientRect().height) };
}

const click = (id) => async ({ page }) => { await page.click("#" + id); };
const wait = (selector) => ({ page }) => page.waitForSelector(selector);
const long = "A very long title about keeping your own files that goes on and on without ever finding a good place to stop ".repeat(4).trim();
const note = "# ملفّاتك لك\n\nMost apps ask you to **trust them**. A folder of [plain text files](https://example.com/x) keeps working.\n\n## Start with the exit\n\n> If you can read it without the app, you own it.\n\n- one\n- two\n  - inner\n\n1. first\n2. second\n\n```js\nconst aVeryLongLineOfCode = thatDoesNotFitTheWidthOfTheWindow(andNeedsToScrollSideways, insideItsOwnBox);\n```\n\n| name | value | another column | and one more |\n|---|---|---|---|\n| a | b | c | d |\n\n![A chart](https://example.com/p.png)\n\n" + "A long paragraph. ".repeat(80);
const company = { settings: { defaultVault: vaults[1].id } };
const feedRows = Array.from({ length: 30 }, (_, i) => ({ subscriptionId: "s" + i, title: i % 3 ? `Feed ${i}` : long.slice(0, 250), unread: i % 4, ...(i % 5 ? { category: "تقنية" } : {}), ...(i === 7 ? { moved: true } : {}) }));
const screens = {
  clip: { on: "clip", ready: "#already, #why" },
  "clip-plain": { options: { suggested: undefined, local: {}, following: [], feeds: [] }, on: "clip" },
  "clip-note": { options: { markdown: note }, on: "clip" },
  "clip-markdown": { options: { markdown: note }, on: "clip", steps: [click("view-markdown")] },
  "clip-props": { on: "clip", steps: [click("props"), wait("#category-apply")] },
  "clip-tags": { on: "clip", steps: [click("props"), async ({ page }) => { for (const tag of ["files", "ملفات", "a-rather-long-tag-name-that-goes-on", "plain text", "ownership", "notes", "reading"]) { await page.fill("#tag-add", tag); await page.keyboard.press("Enter"); } }] },
  "clip-notice": { options: { modes: { article: { mode: "page", fallback: "no_article" } } }, on: "clip", steps: [click("tab-feeds"), click("tab-clip")] },
  "clip-gone": { options: { local: { vaults: { [NOTES]: { folder: "Old/Gone", recents: ["Work"] } } } }, on: "clip" },
  "clip-long": { options: { title: long, url: "https://orbitnotes.example/" + "long-path/".repeat(30), suggested: long.slice(0, 250), vault: "D:/" + long.slice(0, 110),
    folders: [{ path: long.slice(0, 100).trim(), clips: 1 }], feeds: [{ url: "https://orbitnotes.example/feed.xml", format: "rss", title: long }] }, on: "clip", steps: [click("props")] },
  "clip-vaults": { options: { vaults }, on: "clip", steps: [click("vault")] },
  "clip-coverage": { options: { vaults: [
    { ...vaults[0], encryption: "full" }, vaults[1],
    { ...vaults[1], id: crypto.randomUUID(), name: "Research", locked: false, encryption: "partial", encryptedPercent: 46 },
    { ...vaults[1], id: crypto.randomUUID(), name: "Recipes", locked: false, encrypted: false, encryption: "none" },
  ] }, on: "clip", steps: [click("vault")] },
  "clip-many-vaults": { options: { vaults: Array.from({ length: 40 }, (_, i) => ({ id: `3f2b8c1e-6a4d-4e9b-9c57-0d1e2f3a4b${String(i).padStart(2, "0")}`, name: i % 2 ? long.slice(0, 110) : `Vault ${i}`, encrypted: false, locked: false, open: i === 0 })) }, on: "clip", steps: [click("vault")] },
  "clip-locked": { options: { vaults: [{ ...vaults[1], open: true }] }, on: "clip", steps: [click("props")] },
  "clip-not-open": { options: { vaults, local: company }, on: "clip" },
  "clip-rule": { options: { vaults: [vaults[0], { ...vaults[1], locked: false }].map((vault, i) => ({ ...vault, open: i === 1 })), local: { settings: { defaultVault: vaults[0].id, rules: [{ site: "orbitnotes.example", vault: vaults[1].id }] } } }, on: "clip" },
  folders: { on: "clip", steps: [click("folder")] },
  "folders-search": { on: "clip", steps: [click("folder"), ({ page }) => page.fill("#find", "re")] },
  "folders-none": { on: "clip", steps: [click("folder"), ({ page }) => page.fill("#find", "zzzz")] },
  "folders-new": { on: "clip", steps: [click("folder"), click("new"), ({ page }) => page.fill("#new-name", "a/b"), click("new-add")] },
  "folders-many": { options: { clips: 90000, folders: Array.from({ length: 2000 }, (_, i) => ({ path: i % 5 ? `Folder ${i - i % 5}/Part ${i}` : `Folder ${i}`, clips: i })), local: {} }, on: "clip", steps: [click("folder")] },
  feeds: { on: "clip", steps: [click("tab-feeds"), wait("text=Following")] },
  "feeds-many": { options: { feeds: Array.from({ length: 32 }, (_, i) => ({ url: `https://orbitnotes.example/${"topic".repeat(20)}/${i}.xml`, format: "rss", title: i % 2 ? long : `Feed ${i}` })) }, on: "clip", steps: [click("tab-feeds")] },
  "feeds-none": { options: { feeds: [] }, on: "clip", steps: [click("tab-feeds")] },
  "feeds-yours": { options: { vaults: [vaults[0]], feedRows }, on: "clip", steps: [click("tab-feeds"), wait("#feed-0")] },
  "feeds-locked": { options: { vaults: [{ ...vaults[1], open: true }] }, on: "clip", steps: [click("tab-feeds")] },
  saved: { on: "clip", steps: [click("props"), ({ page }) => page.fill("#tag-add", "files"), ({ page }) => page.keyboard.press("Enter"), click("save"), ({ on }) => on("saved")] },
  "saved-long": { options: { title: long, folders: [{ path: long.slice(0, 100).trim(), clips: 1 }], local: { vaults: { [NOTES]: { folder: long.slice(0, 100).trim(), recents: [] } } } }, on: "clip", steps: [click("save"), ({ on }) => on("saved")] },
  "saved-kept": { options: { undoState: "changed" }, on: "clip", steps: [click("save"), ({ on }) => on("saved"), click("undo"), wait("text=so it was kept")] },
  "saved-locked": { options: { vaults: [{ ...vaults[1], open: true }] }, on: "clip", steps: [click("save"), ({ on }) => on("saved")] },
  "saved-not-open": { options: { vaults, local: company }, on: "clip", steps: [click("save"), ({ on }) => on("saved")] },
  repeat: { options: { existing: { itemId: "a", title: article.title, filePath: "clips/Research/Interfaces/Local first/2026-12-02 ملفّاتك لك.md" } }, on: "clip", steps: [click("save"), ({ on }) => on("repeat")] },
  offline: { options: { online: false }, on: "offline" },
  "offline-keep": { options: { online: false, title: long, local: { settings: { vaults: [{ id: NOTES, name: "Notes" }] } } }, on: "offline", steps: [wait("#keep"), click("keep"), wait("#drop-0")] },
  "offline-retry": { options: { online: false, startable: false }, on: "offline", steps: [click("start"), wait("text=Start menu")] },
  "offline-missing": { options: { missingHost: true }, on: "offline" },
  restricted: { options: { url: "chrome://settings/" }, on: "restricted" },
};

for (const colorScheme of ["light", "dark"]) {
  for (const [name, { options, on, ready, steps = [] }] of Object.entries(screens)) {
    test(`${name}, ${colorScheme}: fits, does not scroll, reads at 4.5 to 1`, async (t) => {
      await popup.open({ ...article, ...options }, colorScheme);
      await popup.on(on);
      if (ready) await popup.page.waitForSelector(ready);
      for (const step of steps) await step(popup);
      await popup.page.waitForTimeout(60);
      if (process.env.SHOTS) await popup.page.screenshot({ path: `${process.env.SHOTS}/${name}-${colorScheme}.png` });
      const { issues, lowest, texts, height } = await popup.page.evaluate(inspect, { width: 380, height: 600, fixed: true });
      assert.deepEqual(issues, []);
      assert.ok(texts > 3);
      if (on === "clip" && !steps.length) {
        // Save is in sight without scrolling, whatever the page is like.
        const box = await popup.page.locator("#save").boundingBox();
        assert.ok(box && box.y + box.height <= 600 && box.height >= 30, "Save is in sight");
      }
      assert.deepEqual(popup.problems(), []);
      t.diagnostic(`${height}px tall, lowest contrast ${lowest.toFixed(2)}, ${texts} texts`);
    });
  }
}

test("the feed line is the first thing under the header, above the tabs", async () => {
  await popup.open(article);
  await popup.on("clip");
  const tops = await popup.page.evaluate(() => ["header", "#feedline-open", "#tabs", "#title", "#save"].map((selector) => Math.round(document.querySelector(selector).getBoundingClientRect().top)));
  assert.deepEqual(tops, [...tops].sort((a, b) => a - b));
  assert.ok(tops[1] < 60, "no scrolling to find the feed");
});

test("a chosen theme wins over the browser's, in the window and on the settings page", async () => {
  for (const [theme, scheme, dark] of [["dark", "light", true], ["light", "dark", false], ["browser", "dark", true]]) {
    await popup.open({ ...article, local: { ...article.local, settings: { theme } } }, scheme);
    await popup.on("clip");
    const isDark = () => getComputedStyle(document.body).backgroundColor !== "rgb(255, 255, 255)" && getComputedStyle(document.documentElement).colorScheme === "dark";
    assert.equal(await popup.page.evaluate(isDark), dark, `${theme} in a ${scheme} browser`);
  }
});

test("Tab reaches every control in reading order, each shows the focus, and Alt+S saves", async () => {
  const { page, on } = popup;
  await popup.open({ ...article, local: { ...article.local, settings: { props: "open" } } });
  await on("clip");
  await page.waitForSelector("#category-apply");
  assert.equal(await page.evaluate(() => document.activeElement.id), "save");
  const seen = [];
  await page.focus("#settings");
  for (let i = 0; i < 40; i++) {
    const at = await page.evaluate(() => {
      const { id } = document.activeElement, { outlineStyle, outlineWidth } = getComputedStyle(document.activeElement);
      return { id, ring: outlineStyle !== "none" && parseFloat(outlineWidth) >= 1.5 };
    });
    if (!at.id || seen.includes(at.id)) break;
    assert.ok(at.ring, `${at.id} shows where the focus is`);
    seen.push(at.id);
    await page.keyboard.press("Tab");
  }
  // One tab stop for the two tabs, which the arrow keys move between.
  const all = await page.evaluate(() => [...document.querySelectorAll("button, input, textarea, [tabindex='0']")]
    .filter((node) => !node.disabled && node.tabIndex >= 0 && node.getBoundingClientRect().width > 0).map(({ id }) => id));
  assert.deepEqual(seen, all.slice(all.indexOf("settings")));
  assert.ok(seen.includes("preview") && seen.includes("vault") && seen.includes("folder") && seen.at(-1) === "save");
  await page.focus("#title");
  await page.keyboard.press("Alt+KeyS");
  await on("saved");
});

test("the vault menu and the folder list work from the keyboard", async () => {
  const { page, on } = popup;
  await popup.open({ ...article, vaults: [vaults[0], { ...vaults[1], locked: false }] });
  await on("clip");
  await page.focus("#vault");
  await page.keyboard.press("Enter");
  assert.equal(await page.evaluate(() => document.activeElement.id), "vault-0");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => /Company/.test(document.querySelector("#save").textContent) && !document.querySelector("#save").disabled);
  assert.equal(await page.evaluate(() => document.activeElement.id), "vault");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Escape");
  assert.equal(await page.locator("#vault-menu").count(), 0);
  await page.focus("#folder");
  await page.keyboard.press("Enter");
  await on("folders");
  assert.equal(await page.evaluate(() => document.activeElement.id), "find");
  await page.keyboard.type("typog");
  await page.keyboard.press("Enter");
  await on("clip");
  assert.match(await page.locator("#folder").innerText(), /Typography/);
  assert.equal(await page.evaluate(() => document.activeElement.id), "folder");
});

test("the tree opens at the chosen folder, and a click on an arrow closes the folder and keeps the focus in the tree", async () => {
  const { page, on } = popup;
  await popup.open(article);
  await on("clip");
  await page.click("#folder");
  const before = await page.locator(".node").count();
  const inside = await page.evaluate(() => {
    const list = document.querySelector("#tree").getBoundingClientRect(), node = document.querySelector('.node[aria-selected="true"]').getBoundingClientRect();
    return node.top >= list.top - 1 && node.bottom <= list.bottom + 1;
  });
  assert.ok(inside, "the chosen folder is in view");
  await page.click('.node[data-path="Research"] .twist');
  assert.equal(await page.locator(".node").count(), before - 3);
  assert.equal(await page.evaluate(() => document.activeElement.dataset.path), "Research");
  await page.fill("#find", "اد");
  assert.equal(await page.evaluate(() => document.activeElement.id), "find", "typing keeps the focus");
});

const rules = { settings: { rules: [{ site: "*.company.example", vault: vaults[1].id }, { site: "a-very-long-site-name-that-goes-on-and-on." + "sub.".repeat(30) + "example", vault: vaults[0].id }] } };
const pages = {
  settings: { options: { vaults, local: rules }, steps: [wait(".okline"), click("repair"), click("detect")] },
  "settings-off": { options: { online: false }, steps: [wait(".x-note.warn")] },
  "settings-long": { options: { vaults: [{ ...vaults[0], name: long.slice(0, 118) }, { ...vaults[1], name: "خزنة الشركة " + "طويلة ".repeat(15), waiting: 3 }], local: rules, pinned: true }, steps: [wait(".okline")] },
  "settings-on": { options: { vaults, granted: true, local: { settings: { detect: true } } }, steps: [wait(".okline")] },
  toolbar: { hash: "#toolbar", options: { vaults }, steps: [wait(".xi-list"), click("look-feed"), click("detect")] },
  "toolbar-off": { hash: "#toolbar", options: { vaults }, steps: [wait(".xi-list"), click("look-off")] },
};

for (const colorScheme of ["light", "dark"]) {
  for (const width of [1280, 600]) {
    for (const [name, { options, steps, hash = "" }] of Object.entries(pages)) {
      test(`${name} page, ${colorScheme}, ${width} wide: nothing is cut off, reads at 4.5 to 1`, async (t) => {
        await settings.page.setViewportSize({ width, height: 800 });
        await settings.open(options, colorScheme, hash);
        for (const step of steps) await step(settings);
        await settings.page.waitForTimeout(60);
        if (process.env.SHOTS) await settings.page.screenshot({ path: `${process.env.SHOTS}/page-${name}-${width}-${colorScheme}.png`, fullPage: true });
        const { issues, lowest, texts } = await settings.page.evaluate(inspect, { width, height: 800, fixed: false });
        assert.deepEqual(issues, []);
        assert.ok(texts > 10);
        assert.deepEqual(settings.problems(), []);
        t.diagnostic(`lowest contrast ${lowest.toFixed(2)}, ${texts} texts`);
      });
    }
  }
}

test("the settings page works from the keyboard: a rule is added, and the looks of the icon are one group", async () => {
  const { page } = settings;
  await settings.page.setViewportSize({ width: 1280, height: 800 });
  await settings.open({ vaults }, "light");
  await page.waitForSelector(".okline");
  await page.focus("#rule-site");
  await page.keyboard.type("Docs.Company.example/path");
  await page.keyboard.press("Enter");
  await page.waitForSelector("#rule-remove-0");
  assert.equal(await page.locator(".rules td").first().innerText(), "docs.company.example");
  assert.equal(await page.evaluate(() => document.activeElement.id), "rule-site");
  await page.focus("#detect");
  await page.keyboard.press("Space");
  assert.equal(await page.evaluate(() => document.activeElement.id), "detect-go", "the explanation takes the focus");
  await page.keyboard.press("Tab");
  await page.keyboard.press("Enter");
  assert.equal(await page.evaluate(() => [document.activeElement.id, globalThis.fake.permissionAsks]).then(String), "detect,0");
  await page.focus("#to-toolbar");
  await page.keyboard.press("Enter");
  await page.waitForSelector("#look-idle");
  await page.focus("#look-idle");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  assert.equal(await page.evaluate(() => [document.activeElement.id, document.activeElement.getAttribute("aria-checked")]).then(String), "look-saved,true");
  assert.equal(await page.locator("[role=radio][tabindex='0']").count(), 1, "one tab stop for the group");
  assert.deepEqual(settings.problems(), []);
});
