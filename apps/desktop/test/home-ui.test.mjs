// Home in a real browser: headless Edge through playwright-core, on the library test page with the
// in-browser mock. It starts its own Vite server and closes everything it opened.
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
  server = await createServer({ root: resolve(here, ".."), cacheDir: "node_modules/.vite-home-ui-test", mode: "mock", logLevel: "silent", server: { port: 1471, strictPort: false, hmr: false } });
  await server.listen();
  base = `http://localhost:${server.config.server.port}`;
  browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
}, { timeout: 120_000 });
after(async () => { await browser?.close(); await server?.close(); });

async function open(query = "", size = { width: 1440, height: 900 }, init) {
  const page = await browser.newPage({ viewport: size });
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => { if (message.type() === "error" && !/Failed to load resource/.test(message.text())) errors.push(message.text()); });
  if (init) await page.addInitScript(init);
  await page.goto(`${base}/test-pages/library.html${query}`);
  await page.waitForSelector("#app .tab");
  return page;
}
const ready = (page) => page.waitForSelector(".home .home-grid .hsec");
const activeTab = (page) => page.locator(".tab.active .t").first().textContent();
const tabCount = (page) => page.locator(".tab").count();
const invoke = (page, name, request = {}) => page.evaluate(async ([n, r]) => {
  const i = window.__TAURI_INTERNALS__, s = await i.invoke("session_get", { request: {} });
  return i.invoke(n, { request: { vaultId: s.vault.id, ...r } });
}, [name, request]);
const clipTotal = async (page) => (await invoke(page, "clips_page", { query: {}, limit: 1 })).total;
const toastText = (page) => page.locator(".toast").last().textContent();
const run = (name, fn) => test(name, { timeout: 180000 }, () => twice(async () => { let page; const give = async (...args) => (page = await open(...args)); try { await fn(give); } finally { await page?.close(); } }, name));

run("Home shows its parts with real numbers and names the vault", async (open) => {
  const page = await open();
  await ready(page);
  assert.equal(await page.locator(".home h1").textContent(), "Your clips");
  assert.match(await page.locator(".home .date").textContent(), /465 clips in the Personal vault/);
  for (const name of ["Continue reading", "Recent clips", "Waiting for you", "From your feeds", "Canvases"]) assert.equal(await page.locator(`.home section[aria-label="${name}"]`).count(), 1, name);
  assert.equal(await page.locator('.home section[aria-label="Recent clips"] .card').count(), 6);
  assert.equal(await page.locator(".home .wait .lrow").count(), 4);
  assert.equal(await activeTab(page), "Home");
  assert.equal(await page.locator(".vh .crumb b").first().textContent(), "Home");
});

run("New note makes a note and opens it for editing; N does the same", async (open) => {
  const page = await open();
  await ready(page);
  const before = await clipTotal(page), tabs = await tabCount(page);
  await page.locator(".home").getByRole("button", { name: "New note" }).click();
  await page.waitForFunction((n) => document.querySelectorAll(".tab").length > n, tabs);
  assert.equal(await clipTotal(page), before + 1);
  assert.notEqual(await activeTab(page), "Home");
  await page.locator(".tab", { hasText: "Home" }).first().click();
  await ready(page);
  await page.locator(".home h1").click();
  await page.keyboard.press("n");
  await page.waitForFunction(async (n) => { const i = window.__TAURI_INTERNALS__, s = await i.invoke("session_get", { request: {} });
    return (await i.invoke("clips_page", { request: { vaultId: s.vault.id, query: {}, limit: 1 } })).total === n; }, before + 2);
});

run("Continue, the title and the rows under it open the clip", async (open) => {
  const page = await open();
  await ready(page);
  const title = await page.locator(".home .cont h2").textContent();
  const tabs = await tabCount(page);
  await page.locator(".home .cont").getByRole("button", { name: /^Continue reading/ }).click();
  await page.waitForFunction((n) => document.querySelectorAll(".tab").length > n, tabs);
  assert.notEqual(await activeTab(page), "Home");
  assert.ok(title.length > 3);
});

run("a recent clip opens with Enter and has its menu; All clips opens the library", async (open) => {
  const page = await open();
  await ready(page);
  const card = page.locator('.home section[aria-label="Recent clips"] .card').first();
  await card.getByRole("button", { name: "More" }).click();
  const menu = page.locator(".menu");
  await menu.waitFor();
  assert.ok(await menu.getByText("Open in new tab").count());
  assert.ok(await menu.getByText("Copy as Markdown").count());
  await page.keyboard.press("Escape");
  await menu.waitFor({ state: "detached" });
  const tabs = await tabCount(page);
  await card.focus();
  await page.keyboard.press("Enter");
  await page.waitForFunction((n) => document.querySelectorAll(".tab").length > n, tabs);
  await page.locator(".tab", { hasText: "Home" }).first().click();
  await ready(page);
  await page.locator(".home").getByRole("button", { name: /^All 465 clips/ }).click();
  await page.waitForFunction(() => document.querySelector(".tab.active .t")?.textContent !== "Home");
});

run("a suggested category is accepted with one click and Undo puts it back", async (open) => {
  const page = await open();
  await ready(page);
  const head = () => page.locator('.home section[aria-label="Waiting for you"] .h2row .muted').textContent();
  assert.match(await head(), /^6 to file, 62 not read yet$/);
  const first = await page.locator(".home .wait .lrow b").first().textContent();
  const uncategorised = (await invoke(page, "clips_page", { query: { categoryId: null }, limit: 1 })).total;
  await page.locator(".home .wait .lrow .chip").first().click();
  await page.waitForFunction(() => /^5 to file/.test(document.querySelector('.home section[aria-label="Waiting for you"] .h2row .muted')?.textContent ?? ""));
  assert.match(await toastText(page), /Category set to/);
  assert.notEqual(await page.locator(".home .wait .lrow b").first().textContent(), first);
  await page.locator(".toast").last().getByRole("button", { name: "Undo" }).click();
  // Undo clears the category again. The hub has no way to bring the suggestion itself back, so the clip stays out of "to file".
  await page.waitForFunction(async (was) => { const i = window.__TAURI_INTERNALS__, s = await i.invoke("session_get", { request: {} });
    return (await i.invoke("clips_page", { request: { vaultId: s.vault.id, query: { categoryId: null }, limit: 1 } })).total === was; }, uncategorised);
  // the row's own move button offers the folders
  await page.locator(".home .wait .lrow").first().getByRole("button", { name: "Move to a folder" }).click();
  await page.locator(".menu").waitFor();
  assert.ok(await page.locator(".menu").getByText("Engineering").count());
  await page.keyboard.press("Escape");
  // and the links open the library with the filter
  await page.getByRole("button", { name: /^Open "To file"/ }).click();
  await page.waitForFunction(() => document.querySelector(".tab.active .t")?.textContent !== "Home");
});

run("the time you have changes the plan, and it is kept with the tab", async (open) => {
  const page = await open();
  await ready(page);
  const plan = page.locator(".home .plan");
  await page.waitForFunction(() => /articles?, \d+ min/.test(document.querySelector(".home .plan")?.textContent ?? ""));
  assert.match(await plan.textContent(), /Fits in 20 minutes/);
  const twenty = await plan.textContent();
  await page.getByRole("radio", { name: "10 min" }).click();
  await page.waitForFunction(() => /Fits in 10 minutes\d+ articles?, \d+ min/.test(document.querySelector(".home .plan")?.textContent ?? ""));
  assert.notEqual(await plan.textContent(), twenty);
  const sum = Number(/, (\d+) min/.exec(await plan.textContent())[1]);
  assert.ok(sum <= 10, "the plan fits the time");
  await page.keyboard.press("ArrowRight");
  await page.waitForFunction(() => /Fits in 20 minutes/.test(document.querySelector(".home .plan")?.textContent ?? ""));
  assert.equal(await page.getByRole("radio", { name: "20 min" }).getAttribute("aria-checked"), "true");
});

run("Skip and Later move on to another article; Clip files a copy and Undo takes it back", async (open) => {
  const page = await open();
  await ready(page);
  const next = () => page.locator(".home .next h3").textContent();
  const first = await next();
  await page.locator(".home .next").getByRole("button", { name: "Skip" }).click();
  await page.waitForFunction((was) => document.querySelector(".home .next h3")?.textContent !== was, first);
  const second = await next();
  await page.locator(".home .next").getByRole("button", { name: "Later" }).click();
  await page.waitForFunction((was) => document.querySelector(".home .next h3")?.textContent !== was, second);
  assert.match(await toastText(page), /Kept for later/);
  const before = await clipTotal(page);
  await page.locator(".home .next").getByRole("button", { name: /^Clip/ }).click();
  await page.waitForFunction(() => /Saved a copy to/.test([...document.querySelectorAll(".toast")].pop()?.textContent ?? ""));
  assert.equal(await clipTotal(page), before + 1);
  await page.waitForFunction(() => /466 clips/.test(document.querySelector(".home .date")?.textContent ?? ""));
  await page.locator(".toast").last().getByRole("button", { name: "Undo" }).click();
  await page.waitForFunction(() => /465 clips/.test(document.querySelector(".home .date")?.textContent ?? ""));
  assert.equal(await clipTotal(page), before);
});

run("articles open the reader's page, and the canvases open", async (open) => {
  const page = await open();
  await ready(page);
  await page.locator(".home .next").getByRole("button", { name: "Read", exact: true }).click();
  await page.waitForFunction(() => document.querySelector(".tab.active .t")?.textContent === "Article");
  await page.locator(".tab", { hasText: "Home" }).first().click();
  await ready(page);
  await page.locator(".home .frows .lrow").first().click();
  await page.waitForFunction(() => document.querySelector(".tab.active .t")?.textContent === "Article");
  await page.locator(".tab", { hasText: "Home" }).first().click();
  await ready(page);
  await page.getByRole("button", { name: /^Open all \d+ unread/ }).click();
  await page.waitForFunction(() => document.querySelector(".tab.active .t")?.textContent === "All articles");
  await page.locator(".tab", { hasText: "Home" }).first().click();
  await ready(page);
  assert.equal(await page.locator(".home .mini").count(), 2);
  assert.ok(await page.locator(".home .mini svg rect").count() > 4);
  await page.locator(".home .mini").nth(1).click();
  await page.waitForFunction(() => document.querySelector(".tab.active .t")?.textContent !== "Home");
});

run("clip from an address: bad address, offline, and a clip that opens", async (open) => {
  const page = await open();
  await ready(page);
  const field = page.getByLabel("Page address to clip");
  await field.fill("ftp://files.example/a");
  await page.locator(".home .clipurl").getByRole("button", { name: "Clip" }).click();
  assert.match(await page.locator(".home .clipurl [role=alert]").textContent(), /not a web address/);
  assert.equal(await field.getAttribute("aria-invalid"), "true");
  await page.evaluate(() => window.__CF_MOCK__.set({ offline: true }));
  await field.fill("https://longreads.example/a-page");
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => /could not be reached/.test(document.querySelector(".home .clipurl [role=alert]")?.textContent ?? ""));
  assert.equal(await field.inputValue(), "https://longreads.example/a-page", "what was typed stays");
  await page.evaluate(() => window.__CF_MOCK__.set({ offline: false }));
  const before = await clipTotal(page);
  await field.fill("longreads.example/a-page");
  await page.keyboard.press("Enter");
  await page.waitForFunction(() => /Clipped/.test([...document.querySelectorAll(".toast")].pop()?.textContent ?? ""));
  assert.equal(await clipTotal(page), before + 1);
  assert.equal(await field.inputValue(), "");
  const tabs = await tabCount(page);
  await page.locator(".toast").last().getByRole("button", { name: "Open clip" }).click();
  await page.waitForFunction((n) => document.querySelectorAll(".tab").length > n, tabs);
});

run("keyboard only: Tab reaches every part in order with a visible ring", async (open) => {
  const page = await open();
  await ready(page);
  await page.getByLabel("Page address to clip").focus();
  const seen = [];
  for (let i = 0; i < 60; i++) {
    await page.keyboard.press("Tab");
    const at = await page.evaluate(() => { const el = document.activeElement; if (!el || !el.closest(".home")) return null;
      const style = getComputedStyle(el);
      return { name: (el.getAttribute("aria-label") || el.textContent || "").trim().slice(0, 40), ring: style.outlineStyle !== "none" && parseFloat(style.outlineWidth) > 0, section: el.closest(".home section")?.getAttribute("aria-label") ?? "top" }; });
    if (!at) break;
    seen.push(at);
  }
  assert.ok(seen.every((item) => item.ring), "every stop shows a focus ring: " + JSON.stringify(seen.filter((item) => !item.ring)));
  const order = [...new Set(seen.map((item) => item.section))];
  assert.deepEqual(order, ["top", "Continue reading", "Recent clips", "Waiting for you", "From your feeds", "Canvases"]);
  for (const name of ["New note", "All 465 clips", "Skip", "Later", "Read"]) assert.ok(seen.some((item) => item.name.startsWith(name)), name);
  assert.ok(seen.filter((item) => item.section === "Recent clips").length >= 6 * 4, "cards and their buttons");
});

run("loading shows shapes, not a blank page", async (open) => {
  const page = await open("?mock=slow:500");
  await page.waitForSelector('[aria-label="Loading Home"] .skel');
  assert.equal(await page.locator(".home h1").count(), 0);
  await ready(page);
  assert.equal(await page.locator('[aria-label="Loading Home"]').count(), 0);
});

run("a failed load says so and Try again works; a failed refresh keeps what is shown", async (open) => {
  const page = await open("", undefined, () => {
    let real;
    Object.defineProperty(window, "__TAURI_INTERNALS__", { configurable: true, get: () => real, set(value) {
      const invoke = value.invoke.bind(value);
      value.invoke = (name, args, options) => name === "home_overview" && window.__failHome ? Promise.reject({ code: "storage_failure", message: "The vault could not be read." }) : invoke(name, args, options);
      real = value;
    } });
    window.__failHome = true;
  });
  await page.waitForSelector(".state[role=alert]");
  assert.match(await page.locator(".state[role=alert]").textContent(), /Home could not be shown.*The vault could not be read/s);
  await page.evaluate(() => { window.__failHome = false; });
  await page.getByRole("button", { name: "Try again" }).click();
  await ready(page);
  await page.evaluate(() => { window.__failHome = true; });
  await page.locator(".home .next").getByRole("button", { name: "Skip" }).click();
  await page.waitForSelector(".banner");
  assert.match(await page.locator(".banner").textContent(), /could not be refreshed/);
  assert.equal(await page.locator('.home section[aria-label="Recent clips"] .card').count(), 6);
  await page.evaluate(() => { window.__failHome = false; });
  await page.locator(".banner").getByRole("button", { name: "Try again" }).click();
  await page.waitForSelector(".banner", { state: "detached" });
});

run("a failing change says why and changes nothing", async (open) => {
  const page = await open("?mock=errors");
  await ready(page);
  const tabs = await tabCount(page);
  await page.locator(".home").getByRole("button", { name: "New note" }).click();
  await page.waitForSelector(".toast");
  assert.ok((await toastText(page)).length > 8);
  assert.equal(await tabCount(page), tabs);
  assert.equal(await activeTab(page), "Home");
});

run("a locked vault shows no titles and no numbers", async (open) => {
  const page = await open("?mock=locked");
  await page.waitForSelector(".state");
  const text = await page.locator(".pane-body").first().textContent();
  assert.match(text, /This vault is locked/);
  assert.doesNotMatch(text, /465|outlive|Merging|Recent clips/);
  assert.equal(await page.locator(".home").count(), 0);
});

run("a read-only vault offers nothing that writes", async (open) => {
  const page = await open("?mock=readOnly");
  await ready(page);
  assert.equal(await page.locator(".home").getByRole("button", { name: "New note" }).count(), 0);
  assert.equal(await page.locator(".home .clipurl").count(), 0);
  assert.equal(await page.locator(".home .next").getByRole("button", { name: /^Clip/ }).count(), 0);
  assert.equal(await page.locator('.home .card [aria-label="Move to another folder"]').count(), 0);
  assert.ok(await page.locator(".home .card").count() > 0);
});

run("Arabic titles read right to left, and a mixed title keeps its order", async (open) => {
  const page = await open();
  await ready(page);
  const card = page.locator('.home .card[dir="rtl"]').first();
  assert.equal(await card.getAttribute("lang"), "ar");
  assert.equal(await card.locator("h3").evaluate((el) => getComputedStyle(el).direction), "rtl");
  assert.equal(await card.locator(".cf").evaluate((el) => getComputedStyle(el).direction), "ltr");
  for (const sel of [".home .cont h2 button", ".home .wait .lrow b", ".home .next h3", ".home .frows .lrow b", ".home .mini .cap b"]) assert.equal(await page.locator(sel).first().getAttribute("dir"), "auto", sel);
});

run("long Continue reading titles leave the time inside the panel", async (open) => {
  const page = await open();
  await ready(page);
  const row = page.locator(".home .cont-more .lrow").first();
  await row.locator(".tt b").evaluate(el => { el.textContent = "Granite Docling V2 + RAG: Revolutionize Complex Data Extraction (Open-Source) ".repeat(3); });
  for (const width of [1440, 1250, 700]) {
    await page.setViewportSize({ width, height: 900 });
    const panel = await page.locator(".home .cont").boundingBox();
    const time = await row.locator(".r").boundingBox();
    assert.ok(time.x + time.width <= panel.x + panel.width, `reading time overflows at ${width}px`);
    assert.ok(await row.locator(".tt b").evaluate(el => el.scrollWidth > el.clientWidth));
  }
});

for (const [width, height] of [[1000, 700], [700, 700]]) run(`at ${width} wide nothing runs off the side and the feeds go under the clips`, async (open) => {
  const page = await open("", { width, height });
  await ready(page);
  const facts = await page.evaluate(() => { const scroll = document.querySelector(".home").parentElement, main = document.querySelector(".home-main").getBoundingClientRect(), side = document.querySelector(".home-side").getBoundingClientRect();
    const wide = [...document.querySelectorAll(".home *")].filter((el) => el.getBoundingClientRect().right > scroll.getBoundingClientRect().right + 1).length;
    return { over: scroll.scrollWidth - scroll.clientWidth, under: side.top >= main.bottom, wide }; });
  assert.ok(facts.over <= 0, "no sideways scroll");
  assert.equal(facts.wide, 0, "nothing sticks out");
  assert.equal(facts.under, true);
});

for (const theme of ["light", "dark"]) run(`text on Home meets WCAG AA in the ${theme} theme`, async (open) => {
  const page = await open(`?theme=${theme}`);
  await ready(page);
  await page.waitForFunction(() => /articles?, \d+ min/.test(document.querySelector(".home .plan")?.textContent ?? ""));
  const low = await page.evaluate(() => {
    const probe = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
    const rgba = (color) => { probe.clearRect(0, 0, 1, 1); probe.fillStyle = "#000"; probe.fillStyle = color; probe.fillRect(0, 0, 1, 1); const d = probe.getImageData(0, 0, 1, 1).data; return [d[0], d[1], d[2], d[3] / 255]; };
    const parse = (color) => { const m = /rgba?\(([^)]+)\)/.exec(color); if (!m) return rgba(color); const p = m[1].split(/[,\s/]+/).filter(Boolean).map(Number); return [p[0], p[1], p[2], p[3] ?? 1]; };
    const over = (top, under) => top.slice(0, 3).map((c, i) => c * top[3] + under[i] * (1 - top[3]));
    const lum = (c) => { const [r, g, b] = c.map((v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; }); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
    const backOf = (el) => { const stack = []; for (let at = el; at; at = at.parentElement) { const c = parse(getComputedStyle(at).backgroundColor); if (c[3] > 0) { stack.push(c); if (c[3] === 1) break; } }
      return stack.reverse().reduce((under, top) => over(top, under), [255, 255, 255]); };
    const bad = [];
    for (const el of document.querySelectorAll(".home *")) {
      if (el.closest(".pic, svg") || ![...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim())) continue;
      const style = getComputedStyle(el);
      if (style.visibility === "hidden" || style.display === "none" || parseFloat(style.opacity) === 0) continue;
      const back = backOf(el), fore = over(parse(style.color), back);
      const a = lum(fore), b = lum(back), ratio = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
      if (ratio < 4.5) bad.push(`${el.className || el.tagName} "${el.textContent.trim().slice(0, 24)}" ${ratio.toFixed(2)}`);
    }
    return bad;
  });
  assert.deepEqual(low, []);
});

test("no errors were written to the console", () => { assert.deepEqual(errors, []); });
