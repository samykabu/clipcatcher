// Opens the editor page and saves pictures of it, to look at. node test-browser/smoke.mjs [query] [name]
import { mkdirSync } from "node:fs";
import { start } from "./serve.mjs";
const [query = "", name = "editor", width = "1280", height = "800"] = process.argv.slice(2);
const app = await start();
try {
  const page = await app.browser.newPage({ viewport: { width: +width, height: +height } });
  const problems = [];
  page.on("pageerror", (error) => problems.push(String(error)));
  page.on("console", (message) => { if (message.type() === "error") problems.push(message.text()); });
  await page.goto(app.url("test-pages/editor.html?" + query));
  await page.waitForSelector(".cm-content", { timeout: 20000 });
  await page.waitForTimeout(400);
  mkdirSync("test-browser/shots", { recursive: true });
  await page.screenshot({ path: `test-browser/shots/${name}.png` });
  await page.evaluate(() => document.querySelector(".cfe-doc").scrollTo(0, 700));
  await page.waitForTimeout(200);
  await page.screenshot({ path: `test-browser/shots/${name}-2.png` });
  console.log(JSON.stringify({ problems, lines: await page.locator(".cm-line").count() }));
} finally { await app.stop(); }
