// Saves pictures of the editor's menus and windows, to look at. Not a test.
import { mkdirSync } from "node:fs";
import { start } from "./serve.mjs";
const app = await start();
try {
  mkdirSync("test-browser/shots", { recursive: true });
  for (const theme of ["light", "dark"]) {
    const page = await app.browser.newPage({ viewport: { width: 1000, height: 700 } });
    await page.goto(app.url("test-pages/editor.html?note=welcome&theme=" + theme));
    await page.waitForSelector(".cm-content");
    const at = (text, end) => page.evaluate(([t, e]) => { const v = window.cfeView(); const i = v.state.doc.toString().indexOf(t); v.dispatch({ selection: { anchor: i + (e ? t.length : 0) }, scrollIntoView: true }); v.focus(); }, [text, end]);
    await page.locator(".cm-content").click();
    await at("2. Cut once", true);
    await page.keyboard.press("Enter"); await page.keyboard.press("Enter");
    await page.keyboard.type("/");
    await page.waitForSelector(".cfe-slash");
    await page.screenshot({ path: `test-browser/shots/${theme}-slash.png` });
    await page.keyboard.press("Escape"); await page.keyboard.press("Backspace");
    await page.evaluate(() => { const v = window.cfeView(); const i = v.state.doc.toString().indexOf("self-healing"); v.dispatch({ selection: { anchor: i, head: i + 12 } }); });
    await page.waitForSelector(".cfe-bubble");
    await page.keyboard.press("Control+k");
    await page.waitForSelector(".cfe-pop");
    await page.screenshot({ path: `test-browser/shots/${theme}-link.png` });
    await page.keyboard.press("Escape");
    await at("| A4", false);
    await page.locator(".cfe-table td").nth(1).click();
    await page.waitForTimeout(200);
    await page.screenshot({ path: `test-browser/shots/${theme}-table.png` });
    await page.setViewportSize({ width: 620, height: 700 });
    await page.waitForTimeout(200);
    await page.locator("[data-more]").click();
    await page.screenshot({ path: `test-browser/shots/${theme}-more.png` });
    await page.close();
  }
} finally { await app.stop(); }
