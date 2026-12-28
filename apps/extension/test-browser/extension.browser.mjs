/**
 * Loads the store package as a real extension, with a throwaway profile, in
 * the installed Edge and, when it is installed, Chrome. The package has no
 * `key`, so its ID is not one the desktop app accepts: this cannot reach a
 * real vault, and no ClipCatcher app is asked anything.
 *
 * Code cannot press the browser's own buttons. So two more copies of the
 * package stand for what a press would give:
 *   copy  may read the test server only, as after a click on the toolbar button;
 *   all   may read every site, as after "Allow" on the browser's question.
 */
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { after, before, describe, test } from "node:test";
import { chromium } from "@playwright/test";
import { build } from "../scripts/package.mjs";
import { unzip } from "../scripts/zip.mjs";

const chromePaths = [process.env.PROGRAMFILES, process.env["PROGRAMFILES(X86)"], process.env.LOCALAPPDATA]
  .filter(Boolean).map((root) => join(root, "Google", "Chrome", "Application", "chrome.exe"));
const browsers = [["Edge", "msedge"], ...(chromePaths.some((path) => existsSync(path)) ? [["Chrome", "chrome"]] : [])];
const EXTRA = { store: undefined, copy: { host_permissions: ["http://127.0.0.1/*"] }, all: { host_permissions: ["http://*/*", "https://*/*"] } };

const unseen = `<!doctype html><title>Unseen</title><style>
    .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0, 0, 0, 0); white-space: nowrap }
    .clip { position: absolute; clip: rect(0 0 0 0) } .path { position: fixed; clip-path: inset(50%) }
    .closed { display: none } .folded { position: absolute; height: 0; overflow: hidden } .badge { position: absolute; top: 0 }
  </style><body><script>
    customElements.define("x-count", class extends HTMLElement { constructor() { super(); globalThis.made = (globalThis.made ?? 0) + 1; } });
  </script><x-count></x-count>
  <figure><span class="sr">Hidden zoom words</span><img src="/a.png" width="400" height="300"></figure>
  <p>Seen text<span class="clip"> clipped words</span><b class="path"> path words</b>.</p>
  <div class="closed">Closed answer</div><div class="folded">Folded answer</div><div class="badge">Badge</div>
  <span class="katex"><span class="sr katex-mathml"><math><mi>formula</mi></math></span></span><pre><code><span class="sr">code words</span></code></pre>
  <section id="many"></section>`;
const feedPage = `<!doctype html><title>ملفّاتك لك</title><link rel="alternate" type="application/rss+xml" title="مدونة المدار" href="/feed.xml">
  <article><h1>ملفّاتك لك</h1><p>${"ملفّاتك لك، فلا تتركها رهينة تطبيق. ".repeat(20)}</p></article>`;
const twoFeeds = `<!doctype html><title>Two</title><link rel="alternate" type="application/rss+xml" href="/a.xml"><link rel="alternate" type="application/atom+xml" href="/b.xml"><p>Two feeds.</p>`;

for (const [browserName, channel] of browsers) {
  describe(browserName, () => {
    let folder, context, server, site;
    const ids = {};

    /** Unpacks the store package. With `extra` the copy gets more manifest fields. */
    async function unpack(name) {
      for (const [file, data] of unzip(build())) {
        const path = join(folder, name, file);
        await mkdir(dirname(path), { recursive: true });
        await writeFile(path, EXTRA[name] && file === "manifest.json" ? JSON.stringify({ ...JSON.parse(data), ...EXTRA[name] }) : data);
      }
      return join(folder, name);
    }

    /** A page of one of the three copies. */
    async function openDocument(kind = "store", file = "popup.html") {
      const page = await context.newPage();
      await page.goto(`chrome-extension://${ids[kind]}/${file}`);
      return page;
    }

    /** The worker of a copy, woken when the browser had put it to sleep. */
    async function workerOf(kind) {
      for (let i = 0; i < 100; i++) {
        const found = context.serviceWorkers().find((worker) => new URL(worker.url()).host === ids[kind]);
        if (found) return found;
        if (i === 0) await (await openDocument(kind, "options.html")).close();
        await new Promise((done) => setTimeout(done, 100));
      }
      assert.fail(`the ${kind} worker did not start`);
    }

    before(async () => {
      folder = await mkdtemp(join(tmpdir(), "clipperfeed-extension-"));
      const dirs = {};
      for (const name of Object.keys(EXTRA)) dirs[name] = await unpack(name);
      server = createServer((request, response) => {
        response.setHeader("content-type", "text/html; charset=utf-8");
        const { pathname } = new URL(request.url, "http://x");
        if (pathname === "/unseen") return response.end(unseen);
        if (pathname === "/plain") return response.end("<!doctype html><title>Plain</title><p>No feed here.</p>");
        if (pathname === "/two") return response.end(twoFeeds);
        if (pathname === "/frame") return response.end('<!doctype html><title>Frame</title><p>Outer page without a feed.</p><iframe src="/"></iframe>');
        response.end(feedPage);
      }).listen(0, "127.0.0.1");
      await new Promise((done) => server.once("listening", done));
      site = `http://127.0.0.1:${server.address().port}/`;
      const list = Object.values(dirs).join(",");
      if (channel === "chrome") {
        // Chrome no longer takes --load-extension. Its debugging protocol loads an unpacked extension instead.
        context = await chromium.launchPersistentContext(join(folder, "profile"), {
          channel, headless: true, timeout: 600_000, args: ["--enable-unsafe-extension-debugging"], ignoreDefaultArgs: ["--disable-extensions"],
        });
        const session = await context.browser().newBrowserCDPSession();
        for (const [name, path] of Object.entries(dirs)) ids[name] = (await session.send("Extensions.loadUnpacked", { path })).id;
      } else {
        context = await chromium.launchPersistentContext(join(folder, "profile"), {
          channel, headless: true, timeout: 600_000, args: [`--disable-extensions-except=${list}`, `--load-extension=${list}`],
        });
        for (let i = 0; i < 600 && Object.keys(ids).length < 3; i++) {
          for (const worker of context.serviceWorkers()) {
            const hosts = await worker.evaluate(() => globalThis.chrome?.runtime?.getManifest?.().host_permissions ?? []).catch(() => undefined);
            if (hosts === undefined) continue;
            ids[hosts.length === 0 ? "store" : hosts.length === 1 ? "copy" : "all"] = new URL(worker.url()).host;
          }
          await new Promise((done) => setTimeout(done, 100));
        }
      }
      assert.deepEqual(Object.keys(ids).sort(), ["all", "copy", "store"], "the three copies loaded");
    });
    after(async () => {
      await context?.close();
      server?.close();
      await rm(folder, { recursive: true, force: true, maxRetries: 5 });
    });

    test("the packed extension loads and has no site access", async () => {
      const target = await context.newPage();
      await target.goto(site);
      const page = await openDocument();
      const { granted, manifest, urls, optional, commands } = await page.evaluate(async () => ({
        granted: await chrome.permissions.getAll(), manifest: chrome.runtime.getManifest(),
        urls: (await chrome.tabs.query({})).map((tab) => tab.url),
        optional: await chrome.permissions.contains({ origins: ["http://*/*", "https://*/*"] }),
        commands: (await chrome.commands.getAll()).map(({ name }) => name),
      }));
      assert.deepEqual(granted.origins, []);
      assert.deepEqual(granted.permissions.toSorted(), ["activeTab", "nativeMessaging", "scripting", "storage"]);
      assert.equal(optional, false, "the feed number's permission is not given until the owner says so");
      assert.deepEqual(manifest.optional_host_permissions, ["http://*/*", "https://*/*"]);
      assert.equal("key" in manifest, false);
      assert.deepEqual(commands, ["_execute_action"]);
      assert.ok(!urls.includes(site), "without a click on the button the page address is not visible");
      await Promise.all([target.close(), page.close()]);
    });

    test("the real popup runs under its own security policy, and a tab copy of it gets no answers", async () => {
      const page = await openDocument();
      const problems = [];
      page.on("pageerror", (error) => problems.push(error.message));
      page.on("console", (message) => { if (message.type() === "error") problems.push(message.text()); });
      await page.reload();
      await page.waitForSelector('#screen[data-screen="restricted"]');
      assert.equal((await page.locator(".brand").innerText()).trim(), "ClipCatcher");
      assert.equal(await page.evaluate(() => document.querySelector("img").naturalWidth > 0), true);
      for (const kind of ["status", "vaults", "flush"]) {
        const reply = await page.evaluate((asked) => chrome.runtime.sendMessage({ kind: asked }), kind);
        assert.match(reply.error.message, /untrusted sender/, kind);
      }
      assert.deepEqual(problems, []);
      await page.evaluate(() => {
        const script = document.createElement("script");
        script.textContent = "globalThis.injected = true";
        document.head.append(script);
      });
      assert.equal(await page.evaluate(() => globalThis.injected), undefined, "inline code is refused");
      await page.close();
    });

    test("the packed scripts capture a real page and find its feed", async () => {
      const page = await context.newPage();
      await page.goto(site);
      const extension = await openDocument("copy");
      const result = await extension.evaluate(async (url) => {
        const [{ captureClip }, { detectFeeds }] = await Promise.all([import("/dist/capture.js"), import("/dist/detection.js")]);
        const [tab] = await chrome.tabs.query({ url: url + "*" });
        return { capture: await captureClip(undefined, { tabId: tab.id }), feeds: await detectFeeds(tab) };
      }, site);
      assert.equal(result.capture.mode, "article");
      assert.equal(result.capture.title, "ملفّاتك لك");
      assert.match(result.capture.markdown, /فلا تتركها رهينة تطبيق/);
      assert.deepEqual(result.feeds, { ok: true, feeds: [{ url: site + "feed.xml", format: "rss", title: "مدونة المدار" }] });
      await Promise.all([page.close(), extension.close()]);
    });

    test("the captured note is drawn in the real popup page without markup from the page", async () => {
      const extension = await openDocument("copy");
      const drawn = await extension.evaluate(async () => {
        const { renderMarkdown } = await import("/dist/markdown.js");
        const box = document.createElement("div");
        renderMarkdown('# عنوان\n\n<img src=x onerror="globalThis.hacked=1"> **bold** [a](javascript:globalThis.hacked=1) ![p](https://example.com/p.png)', box);
        document.body.append(box);
        await new Promise((done) => setTimeout(done, 50));
        return { html: box.innerHTML, hacked: globalThis.hacked, risky: box.querySelectorAll("img, a, script, [href], [src]").length };
      });
      assert.equal(drawn.hacked, undefined);
      assert.equal(drawn.risky, 0);
      assert.match(drawn.html, /^<h1 dir="auto">عنوان<\/h1><p dir="auto">&lt;img src=x onerror=.*<strong>bold<\/strong>/);
      await extension.close();
    });

    test("text that only screen readers get stays out, and the page is not touched", async (t) => {
      const page = await context.newPage();
      await page.goto(site + "unseen");
      const before = await page.evaluate(() => {
        globalThis.changes = 0;
        new MutationObserver((list) => { globalThis.changes += list.length; }).observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
        return document.documentElement.outerHTML;
      });
      const extension = await openDocument("copy");
      const capture = () => extension.evaluate(async (url) => {
        const { captureClip } = await import("/dist/capture.js");
        const [tab] = await chrome.tabs.query({ url });
        const start = performance.now(), result = await captureClip("page", { tabId: tab.id });
        return { ...result, ms: performance.now() - start };
      }, site + "unseen");
      const { markdown } = await capture();
      assert.doesNotMatch(markdown, /Hidden zoom|clipped words|path words/);
      for (const kept of ["![](" + site + "a.png)", "Seen text.", "Closed answer", "Folded answer", "Badge", "formula", "code words"]) assert.ok(markdown.includes(kept), kept);
      assert.deepEqual(await page.evaluate(() => [document.documentElement.outerHTML, globalThis.changes, globalThis.made]), [before, 0, 1]);

      await page.evaluate(() => { document.querySelector("#many").innerHTML = "<div><span>a</span></div>".repeat(25_000); });
      const large = await capture();
      assert.equal(large.ok, true);
      t.diagnostic(`50,000 more elements: ${Math.round(large.ms)} ms`);
      const read = await page.evaluate(async (source) => {
        const start = performance.now();
        new Function(source + "; clipperFeedPageHtml();")();
        return performance.now() - start;
      }, await readFile(new URL("../dist/content.js", import.meta.url), "utf8"));
      t.diagnostic(`reading alone: ${Math.round(read)} ms`);
      assert.ok(read < 5_000, `${read} ms`);
      await Promise.all([page.close(), extension.close()]);
    });

    test("the settings page opens in a tab, keeps what is chosen, and says so when no app answers", async () => {
      const page = await openDocument("store", "options.html");
      const problems = [];
      page.on("pageerror", (error) => problems.push(error.message));
      page.on("console", (message) => { if (message.type() === "error") problems.push(message.text()); });
      await page.reload();
      // No app accepts this extension's ID, so the real answer here is "no app".
      await page.waitForSelector(".x-note.warn");
      assert.match(await page.locator("#conn-state").innerText(), /cannot find the ClipCatcher app|not answering/);
      assert.match(await page.locator("#sec-vaults").locator("..").innerText(), /No vault is known yet/);
      assert.equal(await page.evaluate(() => chrome.runtime.getManifest().options_ui.open_in_tab), true);
      await page.click("#repair");
      assert.match(await page.locator("#repair-steps").innerText(), /these steps are yours to do/);
      await page.click("#theme-dark");
      await page.waitForFunction(() => document.documentElement.dataset.theme === "dark");
      await page.click("#props-open");
      await page.click("#view-markdown");
      await page.click("#lastFolder");
      await page.waitForFunction(async () => (await chrome.storage.local.get("settings")).settings?.lastFolder === false);
      await page.reload();
      await page.waitForSelector("#theme-dark[aria-pressed=true]");
      assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), "dark");
      const kept = await page.evaluate(async () => (await chrome.storage.local.get("settings")).settings);
      assert.deepEqual([kept.theme, kept.props, kept.view, kept.lastFolder, kept.detect], ["dark", "open", "markdown", false, false]);
      assert.match(await page.locator("#sec-keys").locator("..").innerText(), /Open the clip window/);
      // The hint follows what the browser says about the toolbar.
      const pinned = await page.evaluate(async () => (await chrome.action.getUserSettings()).isOnToolbar);
      assert.equal(await page.locator("#pin-state").innerText(), pinned ? "ClipCatcher is pinned" : "Pin ClipCatcher");
      // The clip window follows the same choice at once.
      const popup = await openDocument("store");
      await popup.waitForSelector('#screen[data-screen="restricted"]');
      assert.equal(await popup.evaluate(() => document.documentElement.dataset.theme), "dark");
      await page.click("#to-toolbar");
      await page.waitForSelector("#look-locked");
      await page.waitForFunction(() => [...document.querySelectorAll(".xi img")].every(img => img.complete));
      assert.equal(await page.evaluate(() => [...document.querySelectorAll(".xi img")].every((img) => img.naturalWidth > 0)), true, "the icon's looks are real pictures in the package");
      assert.deepEqual(problems.filter((text) => !/native messaging host|ERR_FAILED/i.test(text)), []);
      await Promise.all([page.close(), popup.close()]);
    });

    test("the feed number is off, explains itself first, and nothing happens without the browser's yes", async (t) => {
      const page = await openDocument("store", "options.html");
      await page.waitForSelector("#detect");
      assert.equal(await page.getAttribute("#detect", "aria-checked"), "false");
      await page.click("#detect");
      assert.match(await page.locator("#detect-ask").innerText(), /It checks only for feed links, on this computer\. It doesn't keep or send the addresses\. The browser will describe this more broadly/);
      const state = () => page.evaluate(async () => ({
        allowed: await chrome.permissions.contains({ origins: ["http://*/*", "https://*/*"] }),
        scripts: (await chrome.scripting.getRegisteredContentScripts()).length,
        detect: (await chrome.storage.local.get("settings")).settings?.detect === true,
      }));
      assert.deepEqual(await state(), { allowed: false, scripts: 0, detect: false }, "reading the explanation asks the browser nothing");
      await page.click("#detect-no");
      assert.equal(await page.locator("#detect-ask").count(), 0);
      // The browser's own question cannot be answered by code. Without an answer, or with "no", nothing may change.
      await page.click("#detect");
      await page.click("#detect-go");
      const refused = await page.waitForSelector("text=The browser did not allow it", { timeout: 4_000 }).then(() => true, () => false);
      t.diagnostic(refused ? "the browser answered no by itself" : "the browser's question stayed open, unanswered");
      assert.deepEqual(await state(), { allowed: false, scripts: 0, detect: false });
      await page.close();
    });

    test("once allowed, a page's feeds become a number on its tab, and only a number leaves the page", async () => {
      const worker = await workerOf("all");
      await worker.evaluate(() => {
        globalThis.heard = [];
        chrome.runtime.onMessage.addListener((message, sender) => { globalThis.heard.push([typeof message, message, sender.tab !== undefined, sender.frameId]); });
      });
      const page = await openDocument("all", "options.html");
      await page.waitForSelector("#detect");
      await page.click("#detect");
      await page.click("#detect-go");
      await page.waitForSelector("#detect[aria-checked=true]");
      assert.match(await page.locator("#detect-state").innerText(), /On\. The icon shows a number/);
      const scripts = await page.evaluate(() => chrome.scripting.getRegisteredContentScripts());
      assert.deepEqual(scripts.map(({ id, allFrames, runAt, js, matches }) => ({ id, allFrames, runAt, js, matches })),
        [{ id: "feed-count", allFrames: false, runAt: "document_idle", js: ["dist/feed-count.js"], matches: ["http://*/*", "https://*/*"] }]);

      const mark = (url) => page.evaluate(async (address) => {
        const [tab] = await chrome.tabs.query({ url: address });
        if (!tab) return ["no tab", ""];
        // No app answers here, so every tab shows the "not running" mark. A tab's own number replaces it.
        const [text, all] = [await chrome.action.getBadgeText({ tabId: tab.id }), await chrome.action.getBadgeText({})];
        return [text === all ? "" : text, await chrome.action.getTitle({ tabId: tab.id })];
      }, url);
      const until = async (url, text) => {
        for (let i = 0; i < 100; i++) {
          if ((await mark(url))[0] === text) return;
          await new Promise((done) => setTimeout(done, 100));
        }
        assert.fail(`${url} shows ${JSON.stringify(await mark(url))}, not ${JSON.stringify(text)}`);
      };
      const one = await context.newPage();
      await one.goto(site);
      await until(site, "1");
      assert.equal((await mark(site))[1], "ClipCatcher: 1 feed on this page", "the number has words too");
      const two = await context.newPage();
      await two.goto(site + "two");
      await until(site + "two", "2");
      assert.equal((await mark(site + "two"))[1], "ClipCatcher: 2 feeds on this page");
      const plain = await context.newPage();
      await plain.goto(site + "plain");
      const frame = await context.newPage();
      await frame.goto(site + "frame");
      await new Promise((done) => setTimeout(done, 800));
      assert.equal((await mark(site + "plain"))[0], "", "no feed, no number");
      assert.equal((await mark(site + "frame"))[0], "", "a feed inside a frame is not the page's feed");
      assert.equal((await mark(site))[0], "1", "each tab keeps its own number");

      // A page that changes its address without loading is counted again.
      await one.evaluate(() => { document.querySelector("link[rel=alternate]").remove(); history.pushState({}, "", "/moved"); });
      await until(site + "moved", "");
      await one.evaluate(() => {
        document.head.insertAdjacentHTML("beforeend", '<link rel="alternate" type="application/rss+xml" href="/c.xml"><link rel="alternate" type="application/rss+xml" href="/d.xml">');
        history.pushState({}, "", "/again");
      });
      await until(site + "again", "2");
      // Loading another page takes the old number away.
      await two.goto(site + "plain?2");
      await until(site + "plain?2", "");

      const heard = await worker.evaluate(() => globalThis.heard);
      const fromPages = heard.filter(([, , fromTab, frameId]) => fromTab && frameId !== undefined && typeof heard !== "undefined").filter(([kind]) => kind !== "object");
      assert.ok(fromPages.length >= 5, `pages reported ${fromPages.length} times`);
      for (const [kind, message, , frameId] of fromPages) {
        assert.equal(kind, "number");
        assert.ok(Number.isInteger(message) && message >= 0 && message <= 99, String(message));
        assert.equal(frameId, 0, "only the top frame reports");
      }
      assert.equal(JSON.stringify(heard).includes("127.0.0.1"), false, "no address reaches the extension from a page");

      // Turning it off takes the script and every number away.
      await page.bringToFront();
      await page.click("#detect");
      await page.waitForSelector("#detect[aria-checked=false]");
      assert.match(await page.locator("body").innerText(), /Feed detection is off/);
      assert.equal(await page.evaluate(async () => (await chrome.scripting.getRegisteredContentScripts()).length), 0);
      assert.equal((await mark(site + "again"))[0], "");
      const later = await context.newPage();
      await later.goto(site + "?later");
      await new Promise((done) => setTimeout(done, 800));
      assert.equal((await mark(site + "?later"))[0], "", "a page opened afterwards is not looked at");
      await Promise.all([page, one, two, plain, frame, later].map((tab) => tab.close()));
    });
  });
}
