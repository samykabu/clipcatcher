import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { after, before, test } from "node:test";
import { JSDOM } from "jsdom";

const fixtureRoot = new URL("../../../crates/core/tests/fixtures/discovery/", import.meta.url);
const site = "https://site.example/";
const feedUrl = site + "feed.xml";

const fixtureCases = JSON.parse(await readFile(new URL("m3-parity.json", fixtureRoot), "utf8"));
const splitCauses = new Map([
  ["page-commented-alternate.html", "comment"],
  ["page-commented-duplicate.html", "comment"],
  ["page-commented-base.html", "comment"],
  ["page-escaped-title.html", "title-entity"],
  ["page-numeric-title.html", "title-entity"],
]);
const fixtureEntries = Object.entries(fixtureCases);
const commonCount = fixtureEntries.filter(([, { expected }]) => Array.isArray(expected)).length;
assert.equal(fixtureEntries.length, 29, "expected 29 M3 parity fixtures");
assert.equal(commonCount, 24, "expected 24 common M3 fixtures");
assert.equal(fixtureEntries.length - commonCount, 5, "expected five M3 fixture splits");
for (const name of [
  "page-base-custom-element.html",
  "page-script-data-link.html",
  "page-style-text.html",
  "page-quoted-meta-base.html",
  "page-quoted-meta-link.html",
  "page-quoted-non-meta-attributes.html",
  "page-title-text.html",
  "page-textarea-text.html",
  "page-html-cdata-looking-text.html",
  "page-svg-cdata-text.html",
  "page-svg-unquoted-terminal-slash.html",
  "page-mathml-unquoted-terminal-slash.html",
  "page-svg-genuine-self-close.html",
  "page-tag-unquoted-quote-boundary.html",
  "page-pi-looking-text.html",
]) {
  assert.ok(Array.isArray(fixtureCases[name]?.expected), `${name}: missing common fixture`);
}
for (const name of splitCauses.keys()) {
  assert.ok(Object.hasOwn(fixtureCases, name), `${name}: missing split fixture`);
}

let scratch;
let detector;
before(async () => {
  scratch = await mkdtemp(join(tmpdir(), "clipperfeed-detection-"));
  execFileSync(process.execPath, [fileURLToPath(import.meta.resolve("typescript/bin/tsc")),
    "-p", fileURLToPath(new URL("../tsconfig.json", import.meta.url)), "--outDir", scratch], { stdio: "inherit" });
  await writeFile(join(scratch, "package.json"), '{"type":"module"}');
  detector = await import(pathToFileURL(join(scratch, "detection.js")));
});
after(() => scratch && rm(scratch, { recursive: true, force: true }));

function expectedFeeds(name, expected) {
  const splitCause = splitCauses.get(name);
  let lists = [expected];
  if (splitCause !== undefined) {
    assert.ok(expected && typeof expected === "object" && !Array.isArray(expected), `${name}: missing fixture split`);
    const { cause, f04, f06, ...unknown } = expected;
    assert.deepEqual(unknown, {}, `${name}: unknown fixture split fields`);
    assert.equal(cause, splitCause, `${name}: invalid fixture split cause`);
    assert.notDeepEqual(f04, f06, `${name}: fixture split must differ`);
    lists = [f04, f06];
  }
  for (const list of lists) {
    assert.ok(Array.isArray(list), `${name}: missing or misplaced fixture candidate list`);
    for (const tuple of list) {
      assert.ok(Array.isArray(tuple) && tuple.length === 3, `${name}: expected a candidate triple`);
      const [url, format, title] = tuple;
      assert.ok(typeof url === "string" && ["rss", "atom"].includes(format) &&
        (title === null || typeof title === "string"), `${name}: invalid candidate triple`);
    }
  }
  return lists.at(-1).map(([url, format, title]) => ({ url, format, ...(title === null ? {} : { title }) }));
}

function openDetectionTab(t, html, url) {
  const { window } = new JSDOM(html, { url, contentType: "text/html; charset=utf-8", runScripts: "outside-only" });
  const targets = [];
  globalThis.chrome = { scripting: { async executeScript({ target, func, args }) {
    targets.push(target);
    return [{ result: structuredClone(window.eval(`(${func.toString()})`)(...args)) }];
  } } };
  t.after(() => {
    delete globalThis.chrome;
    window.close();
  });
  return { window, targets, detect: (tabUrl = url) => detector.detectFeeds({ id: 7, url: tabUrl }) };
}

for (const [name, { url, expected, ...unknown }] of fixtureEntries) {
  test(`F06 matches the Rule 8 candidates in ${name}`, async (t) => {
    assert.deepEqual(unknown, {}, `${name}: unknown fixture fields`);
    const feeds = expectedFeeds(name, expected);
    const html = await readFile(new URL(name, fixtureRoot));
    const { window, targets, detect } = openDetectionTab(t, html, url);
    assert.deepEqual(await detect(), { ok: true, feeds });
    assert.deepEqual(targets, [{ tabId: 7 }]);

    if (name === "page-commented-alternate.html") {
      const { document } = window;
      assert.ok(Array.from(document.head.childNodes).some((node) =>
        node.nodeType === window.Node.COMMENT_NODE && node.nodeValue.includes("/old.xml")));
      assert.equal(document.querySelectorAll("link").length, 1);
      document.querySelector("link").setAttribute("href", "/current.xml");
      assert.deepEqual(await detect(), { ok: true, feeds: [{ url: site + "current.xml", format: "rss" }] });
      assert.deepEqual(targets, [{ tabId: 7 }, { tabId: 7 }]);
    }
  });
}

test("F06 skips unusable declarations and keeps the first live alternate's format and title", async (t) => {
  const { window, detect } = openDetectionTab(t, `
    <base href="ftp://example.org/">
    <base href="/blog/">
    <link rel="SELF" type="application/rss+xml" href="feeds#one">
    <link rel="self" type="application/atom+xml" href="other">
    <link rel="alternate" type="application/rss+xml" href="javascript:void(0)" title="First live alternate">
  `, site);
  assert.deepEqual(await detect(), { ok: true, feeds: [] });
  const first = window.document.querySelector('[rel="alternate"]');
  first.setAttribute("href", "feeds#two");
  first.insertAdjacentHTML("afterend",
    '<link rel="alternate" type="application/atom+xml" href="/blog/feeds#three" title="Later Atom">');
  assert.deepEqual(await detect(), { ok: true, feeds: [
    { url: site + "blog/feeds", format: "rss", title: "First live alternate" },
  ] });
});

const restrictedUrls = [
  "chrome://settings/",
  "chrome-extension://mhjfbmdgcfjbbpaeojofohoefgiehjai/index.html",
  "chrome-search://local-ntp/",
  "devtools://devtools/bundled/",
  "https://chrome.google.com/webstore/detail/abc",
  "https://chromewebstore.google.com/detail/abc",
  "view-source:https://site.example/",
  site + "document.PDF?download=0#page=2",
];

test("F06 skips injection for the pinned URL classes and checks the document URL and PDF MIME", async (t) => {
  const { window, targets, detect } = openDetectionTab(t, "", site);
  const { document } = window;
  for (const url of restrictedUrls) assert.deepEqual(await detect(url), { ok: false }, url);
  assert.equal(targets.length, 0);
  assert.equal(detector.isRestrictedTabUrl("https://chrome.google.com/webstore-guide"), false);
  assert.equal(detector.isRestrictedTabUrl(site + "?file=foo.pdf"), false);
  assert.deepEqual(await detect(), { ok: true, feeds: [] });
  assert.deepEqual(await detect(site + "previous"), { ok: false });

  for (const mime of ["application/pdf", "application/x-google-chrome-pdf"]) {
    Object.defineProperty(document, "contentType", { value: mime, configurable: true });
    assert.deepEqual(await detect(), { ok: false });
  }
  Object.defineProperty(document, "contentType", { value: "text/html" });
  document.body.innerHTML = '<embed type="application/x-google-chrome-pdf">';
  assert.deepEqual(await detect(), { ok: false });
});

test("a publication RSS button replaces the article comments feed in the popup", async (t) => {
  const page = "https://devblogs.microsoft.com/dotnet/build-a-decisionpowered-dotnet-agent-with-microsoft-agent-framework-and-microsoft-foundry/";
  const { detect } = openDetectionTab(t, `
    <link rel="alternate" type="application/rss+xml" title=".NET Blog Article Comments Feed" href="feed/">
    <a title="RSS Feed" href="https://other.example/feed/"></a>
    <a title="RSS Feed" aria-label="Subscribe to Our RSS Feed" href="/dotnet/feed/"></a>
  `, page);
  assert.deepEqual(await detect(), { ok: true, feeds: [
    { url: "https://devblogs.microsoft.com/dotnet/feed/", format: "rss" },
  ] });
});

test("keep the only declared feed until a publication feed is available", async (t) => {
  const { window, detect } = openDetectionTab(t, `
    <link rel="alternate" type="application/rss+xml" title="Comments Feed" href="feed/">
    <a title="RSS Feed" href="javascript:void(0)">RSS</a>
    <a title="RSS Feed" href="https://other.example/feed/">RSS</a>
  `, site + "article/");
  assert.deepEqual((await detect()).feeds, [{ url: site + "article/feed/", format: "rss", title: "Comments Feed" }]);
  window.document.head.insertAdjacentHTML("beforeend",
    '<link rel="alternate" type="application/atom+xml" href="/news.xml">');
  assert.deepEqual((await detect()).feeds, [{ url: site + "news.xml", format: "atom" }]);
});
