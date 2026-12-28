// Walks through the reader's screens and saves a picture of each, to look at beside the design.
//   node test-pages/reader-look.mjs [names,comma,separated]     (needs `npx vite --mode mock --port 1447`)
// SIZES=1440x900,820x700 THEMES=light,dark. Pictures go to test/shots/look-<name>-<width>-<theme>.png.
import { chromium } from "playwright-core";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const only = (process.argv[2] ?? "").split(",").filter(Boolean);
const sizes = (process.env.SIZES ?? "1440x900").split(",").map((s) => s.split("x").map(Number));
const themes = (process.env.THEMES ?? "light").split(",");
const port = process.env.PORT ?? "1447";
const key = (...keys) => async (page) => { for (const k of keys) { await page.keyboard.press(k); await page.waitForTimeout(300); } };
const click = (selector) => async (page) => { await page.locator(selector).first().click(); await page.waitForTimeout(400); };
const seq = (...steps) => async (page) => { for (const step of steps) await step(page); };
const blur = async (page) => { await page.evaluate(() => document.activeElement?.blur?.()); await page.mouse.move(700, 5); };
const SCENES = {
  card: ["?open=articles", blur],
  list: ["?open=articles", seq(blur, key("1"))],
  expanded: ["?open=articles", seq(blur, key("2"))],
  column: ["?open=articles", seq(blur, key("3"))],
  magazine: ["?open=articles", seq(blur, key("5"))],
  read: ["?open=articles", seq(blur, click(".fd .card"))],
  arabic: ["?open=articles", seq(blur, async (page) => { await page.locator('.fd .card[dir="rtl"]').first().click({ modifiers: ["Control"] }); await page.waitForTimeout(600); })],
  viewmenu: ["?open=articles", click(".feed-h .btn[aria-haspopup=menu]:last-child")],
  scopemenu: ["?open=articles", click(".fd .scope")],
  all: ["?open=articles&status=all", blur],
  later: ["?open=later", blur],
  manage: ["?open=manage", blur],
  categories: ["?open=manage&tab=categories", blur],
  opml: ["?open=manage&tab=opml", blur],
  addfeed: ["?open=manage", seq(click(".mf-add .btn"), async (page) => { await page.keyboard.type("fieldnotes.example"); await page.keyboard.press("Enter"); await page.waitForTimeout(900); })],
  search: ["?open=search&q=file", blur],
  searchempty: ["?open=search", blur],
  palette: ["?open=articles", seq(blur, key("Control+p"))],
  switcher: ["?open=articles", seq(blur, key("Control+o"), async (page) => { await page.keyboard.type("re"); await page.waitForTimeout(500); })],
  markmenu: ["?open=articles", click('.feed-h .split .btn[aria-haspopup=menu]')],
  itemmenu: ["?open=articles", seq(blur, click(".fd .card"), click('.peek-h [aria-label^="More"]'))],
  clipmenu: ["?open=articles", seq(blur, click(".fd .card"), click('.peek-h [aria-label="Clip to another folder"]'))],
  feedmenu: ["?open=articles", async (page) => { await page.locator("#left .tr", { hasText: "Rust Weekly" }).click({ button: "right" }); await page.waitForTimeout(300); }],
  rowmenu: ["?open=articles", async (page) => { await page.locator(".fd .card").nth(1).click({ button: "right" }); await page.waitForTimeout(300); }],
  catmenu: ["?open=manage", click('.fd-manage .tbl [aria-label^="Category:"]')],
  everymenu: ["?open=manage", click('.fd-manage .tbl [aria-label^="Check every"]')],
  opmlfound: ["?open=manage&tab=opml", async (page) => { await page.evaluate(() => window.__CF_MOCK__.pick({ file: "C:\\Users\\me\\Documents\\reading-list.opml" })); await page.getByRole("button", { name: "Choose a file" }).click(); await page.waitForTimeout(500); }],
  lockedmanage: ["?open=manage&mock=locked", blur],
  lockedsearch: ["?open=search&mock=locked", blur],
  locked: ["?open=articles&mock=locked", blur],
  offline: ["?open=articles&mock=offline", blur],
};
const browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
try {
  for (const [name, [target, act]] of Object.entries(SCENES)) {
    if (only.length && !only.includes(name)) continue;
    for (const [width, height] of sizes) for (const theme of themes) {
      const page = await browser.newPage({ viewport: { width, height } });
      page.on("pageerror", (error) => console.log(name, "page error:", error.message));
      page.on("console", (message) => { if (message.type() === "error" && !/404/.test(message.text())) console.log(name, "console:", message.text().slice(0, 300)); });
      try {
        await page.goto(`http://localhost:${port}/test-pages/reader.html${target}&theme=${theme}`);
        await page.waitForSelector("#app .tab");
        await page.waitForTimeout(700);
        await act(page);
        await page.waitForTimeout(500);
        // A menu is cut out with a little of what is around it; other scenes are the whole window.
        const menu = /menu$/.test(name) ? await page.locator(".menu").first().boundingBox().catch(() => null) : null;
        const clip = menu ? { x: Math.max(0, menu.x - 60), y: Math.max(0, menu.y - 50), width: Math.min(width, menu.width + 120), height: Math.min(height - Math.max(0, menu.y - 50), menu.height + 70) } : undefined;
        await page.screenshot({ path: resolve(here, "../test/shots", `look-${name}-${width}-${theme}.png`), clip });
      } catch (error) { console.log(name, "failed:", String(error).slice(0, 200)); }
      await page.close();
    }
  }
} finally { await browser.close(); }
