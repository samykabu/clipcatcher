/** Opens the built popup or settings page in Playwright with the stand-in chrome API and the real CSP. */
import { readFile } from "node:fs/promises";
import { fakeChrome } from "./fake-chrome.mjs";

const root = new URL("../", import.meta.url);
const types = { html: "text/html", css: "text/css", js: "text/javascript", svg: "image/svg+xml", png: "image/png" };
const { content_security_policy: { extension_pages: csp } } = JSON.parse(await readFile(new URL("manifest.json", root), "utf8"));

/** One page serves every check: starting a renderer for each is slow on a busy PC. */
export async function popupBrowser(browser, { scale = 1, width = 380, height = 600, file = "popup.html" } = {}) {
  const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: scale });
  let problems = [];
  let visit = 0;
  page.on("pageerror", (error) => problems.push(error.message));
  page.on("console", (message) => { if (message.type() === "error") problems.push(message.text()); });
  await page.route("**/*", async (route) => {
    const { hostname, pathname } = new URL(route.request().url());
    if (hostname !== "popup.test") return route.abort();
    try {
      const body = await readFile(new URL("." + pathname, root));
      await route.fulfill({ body, contentType: types[pathname.split(".").at(-1)],
        headers: { "content-security-policy": csp.replace("; frame-ancestors 'none'", "") } });
    } catch {
      await route.fulfill({ status: 404 });
    }
  });
  await page.addInitScript(`{
    const options = JSON.parse(new URLSearchParams(location.search).get("o") || "{}");
    const made = (${fakeChrome})(options, () => import("https://popup.test/dist/background.js"));
    Object.defineProperty(globalThis, "chrome", { value: made.chrome, configurable: true });
    globalThis.fake = made.state;
    globalThis.close = () => { globalThis.closedByPopup = true; };
  }`);
  return {
    page,
    on: (screen) => page.waitForSelector(`#screen[data-screen="${screen}"][aria-busy="false"]`),
    async open(options, colorScheme = "light", hash = "") {
      problems = [];
      await page.emulateMedia({ colorScheme });
      await page.goto(`https://popup.test/${file}?v=${++visit}&o=${encodeURIComponent(JSON.stringify(options))}${hash}`);
    },
    problems: () => problems,
  };
}
