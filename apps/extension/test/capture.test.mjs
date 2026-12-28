import { test, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { runInContext } from "node:vm";
import { JSDOM } from "jsdom";
import { captureClip } from "../dist/capture.js";

const tabId = 7;
const documentId = "test-document";
const url = "https://example.com/news/page.html";
let dom;

beforeEach(() => {
  globalThis.chrome = {
    scripting: {
      async executeScript({ target, files, func, args }) {
        assert.equal(target.tabId, tabId);
        assert.equal(target.allFrames, undefined);
        assert.equal(target.frameIds, undefined);
        const world = dom.getInternalVMContext();
        if (files) {
          assert.deepEqual(files, ["dist/content.js", "dist/capture-page.js"]);
          for (const file of files) {
            const source = readFileSync(new URL("../" + file, import.meta.url), "utf8");
            runInContext(source, world);
          }
          return [{ frameId: 0, documentId }];
        }
        assert.deepEqual(target.documentIds, [documentId]);
        const result = runInContext("(" + func.toString() + ")(..." + JSON.stringify(args) + ")", world);
        return [{ frameId: 0, documentId, result: JSON.parse(JSON.stringify(result)) }];
      },
    },
  };
});

afterEach(() => {
  dom?.window.close();
  dom = undefined;
  delete globalThis.chrome;
});

function openPage(body, head = "") {
  dom = new JSDOM("<!doctype html><html><head><title>  Sample page  </title>" + head
    + "</head><body>" + body + "</body></html>", { url, runScripts: "outside-only" });
  dom.window.TextEncoder = TextEncoder;
  return dom.window.document;
}

test("page mode maps headings, paragraphs, nested lists, code, quotes and links", async () => {
  openPage(
    "<h1>Head</h1><h6>Small heading</h6><p>First <strong>bold</strong> and <em>em</em>.</p>"
    + "<p>Second with <code>inline()</code> and <a href='guide'>Guide</a>.</p>"
    + "<ul><li>top<ul><li>nested</li></ul></li><li>last</li></ul>"
    + "<ol><li>one</li><li>two</li></ol>"
    + "<pre><code class='language-js'>const x = 1;</code></pre>"
    + "<pre lang='sh'>echo hello</pre><pre><code>bare</code></pre>"
    + "<blockquote>Quote</blockquote>"
    + "<img alt='Cover' src='cover.png'> <img src='/photos/scenery.jpg'>",
    "<base href='/assets/'>",
  );

  const result = await captureClip("page", { tabId });
  assert.equal(result.ok, true);
  assert.equal(result.mode, "page");
  assert.equal(result.title, "Sample page");
  assert.equal(result.url, url);
  assert.match(result.markdown, /^# Head\n\n###### Small heading\n\nFirst \*\*bold\*\* and \*em\*\.\n\nSecond/);
  assert.ok(result.markdown.includes("\x60inline()\x60 and [Guide](https://example.com/assets/guide)"));
  assert.match(result.markdown, /- top\n {2}- nested\n- last\n\n1\. one\n2\. two/);
  assert.ok(result.markdown.includes("\x60\x60\x60js\nconst x = 1;\n\x60\x60\x60"));
  assert.ok(result.markdown.includes("\x60\x60\x60sh\necho hello\n\x60\x60\x60"));
  assert.ok(result.markdown.includes("\x60\x60\x60\nbare\n\x60\x60\x60"));
  assert.match(result.markdown, /(^|\n)> Quote(\n|$)/);
  assert.ok(result.markdown.includes("![Cover](https://example.com/assets/cover.png)"));
  assert.ok(result.markdown.includes("![](https://example.com/photos/scenery.jpg)"), "no alt text, no invented name");
});

test("conversion strips executable nodes and URLs and retains hidden and template text", async () => {
  const document = openPage(
    "<p onclick='eventPayload()'>visible</p>"
    + "<script>scriptPayload</script><style>stylePayload</style><iframe>iframePayload</iframe>"
    + "<object>objectPayload</object><embed src='embedded'>"
    + "<form>formPayload<input value='inputPayload'><button>buttonPayload</button></form>"
    + "<noscript>noscriptPayload</noscript>"
    + "<p><a href='javascript:alert(1)'>JS label</a> <a href='data:text/html,hi'>Data label</a> "
    + "<a href='blob:https://example.com/fake'>Blob label</a> "
    + "<a href='chrome-extension://abcd/page.html'>Extension label</a> "
    + "<img alt='Unsafe image' src='data:image/svg+xml,example'></p>"
    + "<span hidden>hidden text</span> <span style='display: none'>display none text</span> "
    + "<template>template text<script>templatePayload</script></template>"
    + "<p>&lt;script&gt;literal tag&lt;/script&gt;</p>",
  );
  const result = await captureClip("page", { tabId });
  assert.equal(result.ok, true);
  assert.match(result.markdown, /JS label Data label Blob label Extension label Unsafe image/);
  assert.match(result.markdown, /hidden text display none text template text/);
  assert.match(result.markdown, /&lt;script>literal tag&lt;\/script>/);
  assert.doesNotMatch(result.markdown, /Payload|<script|<iframe|onclick|javascript:|data:|blob:|chrome-extension:/);
  assert.equal(document.querySelector("p").getAttribute("onclick"), "eventPayload()");
});

test("selection is the default and retains the HTML surrounding the selected range", async () => {
  const document = openPage("<p>Before <a href='guide'>Read the guide now</a> after.</p>");
  const selected = document.querySelector("a").firstChild;
  const range = document.createRange();
  range.setStart(selected, 9);
  range.setEnd(selected, 14);
  dom.window.getSelection().addRange(range);

  const result = await captureClip(undefined, { tabId });
  assert.equal(result.ok, true);
  assert.equal(result.mode, "selection");
  assert.equal(result.markdown, "[guide](https://example.com/news/guide)");
  assert.equal((await captureClip("selection", { tabId })).markdown, result.markdown);
  assert.match((await captureClip("page", { tabId })).markdown, /^Before.*after\.$/);
});

test("a whitespace selection falls back to page with a caller-visible note", async () => {
  const document = openPage("<pre>   </pre><p>Whole page.</p>");
  const range = document.createRange();
  range.selectNodeContents(document.querySelector("pre"));
  dom.window.getSelection().addRange(range);

  const result = await captureClip("selection", { tabId });
  assert.equal(result.ok, true);
  assert.equal(result.mode, "page");
  assert.equal(result.fallback, "empty_selection");
  assert.match(result.markdown, /Whole page\./);
  assert.equal((await captureClip(undefined, { tabId })).fallback, "no_article");
});

test("article mode extracts the main content and takes its heading as the title", async () => {
  const paragraph = "Capturing an article should retain its main reporting and keep the links in its text. "
    + "This fixture includes article text and surrounding navigation to exercise extraction.";
  openPage("<nav>Navigation-only wording</nav><article><h1>Article heading</h1><p>" + paragraph
    + " <a href='source'>Source</a>.</p><p>" + paragraph + "</p></article><footer>Footer-only wording</footer>");
  const result = await captureClip("article", { tabId });
  assert.equal(result.ok, true);
  assert.equal(result.mode, "article");
  assert.equal(result.title, "Article heading");
  assert.equal((await captureClip("page", { tabId })).title, "Sample page");
  assert.doesNotMatch(result.markdown, /Article heading/);
  assert.ok(result.markdown.includes(paragraph));
  assert.ok(result.markdown.includes("[Source](https://example.com/news/source)"));
  assert.doesNotMatch(result.markdown, /Navigation-only|Footer-only/);
});

test("short extraction fails at 39 stripped characters while page remains available", async () => {
  openPage("<article><p>" + "A".repeat(39) + "<script>" + "B".repeat(80) + "</script></p></article>");
  assert.deepEqual(await captureClip("article", { tabId }), { ok: false, reason: "extraction_failed" });
  assert.equal((await captureClip("page", { tabId })).markdown, "A".repeat(39));
});

test("article accepts 40 characters and distinguishes empty extraction from an empty page", async () => {
  openPage("<article><p>" + "A".repeat(40) + "</p></article>");
  assert.equal((await captureClip("article", { tabId })).ok, true);
  dom.window.close();
  openPage("<script>only executable content</script>");
  assert.deepEqual(await captureClip("article", { tabId }), { ok: false, reason: "extraction_failed" });
  assert.deepEqual(await captureClip("page", { tabId }), { ok: false, reason: "no_content" });
});

test("timestamp carries the local UTC offset and identifies the capture instant", async () => {
  const previous = process.env.TZ;
  process.env.TZ = "Asia/Kathmandu";
  try {
    openPage("<p>Timestamp fixture.</p>");
    const before = Date.now();
    const result = await captureClip("page", { tabId });
    assert.match(result.capturedAt, /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}\+05:45$/);
    assert.ok(Date.parse(result.capturedAt) >= before && Date.parse(result.capturedAt) <= Date.now());
  } finally {
    if (previous === undefined) delete process.env.TZ;
    else process.env.TZ = previous;
  }
});

test("inaccessible tabs return a capture failure", async () => {
  chrome.scripting.executeScript = async () => {
    throw new Error("Cannot access the contents of the page.");
  };
  assert.deepEqual(await captureClip("page", { tabId }), { ok: false, reason: "capture_unavailable" });
});

test("oversized Markdown is rejected by UTF-8 byte length", async () => {
  openPage("<p>" + "é".repeat(524_289) + "</p>");
  assert.deepEqual(await captureClip("page", { tabId }), { ok: false, reason: "content_too_large" });
});

test("without a chosen mode a selection wins, then the article, then the page", async () => {
  const paragraph = "A page with enough words to count as an article keeps its main text and drops the menu. ".repeat(4);
  const document = openPage(`<nav>Menu wording</nav><article><h1>Heading</h1><p>${paragraph}</p><p id="part">Chosen part.</p></article>`);
  const article = await captureClip(undefined, { tabId });
  assert.equal(article.mode, "article");
  assert.equal(article.fallback, undefined);
  dom.window.getSelection().selectAllChildren(document.querySelector("#part"));
  const selection = await captureClip(undefined, { tabId });
  assert.equal(selection.mode, "selection");
  assert.equal(selection.markdown.trim(), "Chosen part.");
});

const words = (n) => `Paragraph ${n} carries enough plain words, with commas, to count as the text of the article for the extractor. `.repeat(3).trim();
const markdownOf = async (body, mode = "page", head = "") => {
  openPage(body, head);
  const result = await captureClip(mode, { tabId });
  assert.equal(result.ok, true);
  return result.markdown;
};

/** The shape of a Medium story, with invented text. */
const cdn = "https://miro.medium.example/v2/";
const zoom = "<span class='bh l'>Press enter or click to view image in full size</span>";
const story = `
  <header><a href="/"><h1>Inside Tests</h1></a></header>
  <article><div><section><div>
    <div><h1 data-testid="storyTitle">The Real Heading of the Story</h1></div>
    <div class="speechify-ignore"><div>
      <a href="/@writer?source=byline"><div><div><img alt="Sam Writer" src="${cdn}resize:fill:40:40/1*face.png" width="40" height="40" data-testid="authorPhoto"></div></div></a>
      <div><a data-testid="authorName" rel="author" href="/@writer">Sam Writer</a><button>Follow</button></div>
      <div><span data-testid="storyReadTime">11 min read</span><div><span>·</span></div><span data-testid="storyPublishDate">5 days ago</span></div>
    </div></div>
    <figure><div role="button" tabindex="0">${zoom}<div><picture>
      <source srcset="${cdn}resize:fit:640/format:webp/1*one.png 640w, ${cdn}resize:fit:1400/format:webp/1*one.png 1400w" type="image/webp">
      <img alt="" width="700" height="400" src="${cdn}resize:fit:875/1*one.png"></picture></div></div>
      <figcaption>Image: <a href="https://lab.example/news"><em>Lab</em></a>, <strong>October</strong> 2026</figcaption></figure>
    <p>${words(1)} See <a href="https://lab.example/a_(b)">the note</a>.</p>
    <h2>Second part</h2>
    <p>${words(2)}</p>
    <figure><div role="button" tabindex="0">${zoom}<div><picture>
      <source srcset="${cdn}resize:fit:640/1*two.png 640w, ${cdn}resize:fit:1400/1*two.png 1400w">
      <img alt="A chart [v2]" width="700" height="400"></picture></div></div></figure>
    <p>${words(3)}</p>
    <a href="https://lab.example/card"><div><div><h2>Card title</h2><div><h3>Card text</h3></div></div><div><img src="${cdn}resize:fit:300/1*card.png"></div></div></a>
    <p>${words(4)}</p>
  </div></section></div></article>`;

test("a Medium-like story gives clean Markdown", async () => {
  const document = openPage(story, "<meta property='og:title' content='Search title'>");
  const before = document.documentElement.outerHTML;
  const result = await captureClip("article", { tabId });
  assert.equal(document.documentElement.outerHTML, before, "the page itself is not changed");
  if (process.env.SHOW) console.log(result.title + "\n\n" + result.markdown);
  assert.equal(result.title, "The Real Heading of the Story");
  assert.equal(result.markdown, [
    `![](${cdn}resize:fit:875/1*one.png)`,
    "*Image: [Lab](https://lab.example/news), October 2026*",
    `${words(1)} See [the note](https://lab.example/a_%28b%29).`,
    "## Second part",
    words(2),
    `![A chart \\[v2\\]](${cdn}resize:fit:1400/1*two.png)`,
    words(3),
    "## [Card title](https://lab.example/card)",
    "### Card text",
    `![](${cdn}resize:fit:300/1*card.png)`,
    words(4),
  ].join("\n\n"));
});

test("a lazy picture gives its real address, and an unsafe one gives none", async () => {
  const dot = "data:image/gif;base64,R0lGODlhAQABAAAAACw=";
  for (const [html, expected] of [
    [`<img src="${dot}" data-src="/a.jpg">`, "/a.jpg"],
    [`<img src="/img/blank.gif" srcset="/s.jpg 300w, /m.jpg 1300w, /l.jpg 4000w">`, "/m.jpg"],
    [`<img src="/loading-bay.jpg">`, "/loading-bay.jpg"],
    [`<img src="/kept.jpg" srcset="/other.jpg 2000w">`, "/kept.jpg"],
    [`<img srcset="/w_1,h_2/one.jpg 1x,/w_1,h_2/two.jpg 2x">`, "/w_1,h_2/two.jpg"],
    [`<img width="1" height="1" data-srcset="/late.jpg 900w" src="${dot}">`, "/late.jpg"],
    [`<picture><source srcset="javascript:alert(1) 2000w, /safe.webp 800w"><img src="blob:https://example.com/x"></picture>`, "/safe.webp"],
  ]) assert.equal(await markdownOf(`<p>a ${html} b</p>`), `a ![](https://example.com${expected}) b`, html);
  for (const url of [dot, "blob:https://example.com/x", "javascript:alert(1)", "chrome-extension://abcd/x.png"]) {
    for (const name of ["src", "data-src", "srcset", "data-srcset", "data-original"]) {
      assert.equal(await markdownOf(`<p>a <a href="${url}"><img alt="Label" ${name}="${url}"></a> b</p>`), "a Label b", name + url);
    }
  }
  assert.equal(await markdownOf(`<p>a <img alt='x](javascript:alert(1)) <script>' src='/a_(1).png'></p>`),
    "a ![x\\](javascript:alert(1)) &lt;script>](https://example.com/a_%281%29.png)");
});

test("a link is one line, keeps the text of the blocks in it, and disappears when empty", async () => {
  const at = "https://example.com/x";
  for (const [html, expected] of [
    ["<a href='/x'><div>\n<img alt='Alt' src='/i.png'>\n</div></a>", `[![Alt](https://example.com/i.png)](${at})`],
    ["<a href='/x'><div>One</div><div>Two</div></a>", `[One Two](${at})`],
    ["<a href='/x'><h3>Title</h3></a>", `### [Title](${at})`],
    ["<a href='/x'><p>One</p><p>Two</p></a>", `[One](${at})\n\nTwo`],
    ["<a href='/x'>Lead<h3>Title</h3><ul><li>Item</li></ul></a>", `Lead\n\n### [Title](${at})\n\n- Item`],
    ["<p>a <a href='/x'><span> </span></a>b</p>", "a b"],
    ["<p>a <a href='/x'><img width='24' height='24' src='/icon.png' alt='Share'></a>b</p>", "a b"],
    ["<div><a href='/x'><div>One</div></a><a href='/x'><div>Two</div></a></div>", `[One](${at})\n\n[Two](${at})`],
    ["<p>a<br><a href='/x' title='Say &quot;hi&quot;'>b<br>c</a></p>", `a  \n[b c](${at} "Say 'hi'")`],
  ]) assert.equal(await markdownOf(html), expected, html);
});

test("icons go, and pictures, formulas and emoji stay", async () => {
  for (const html of ["<img width=64 height=64 src=/a.png>", "<img style='width:32px;height:32px' src=/a.png>", "<img width=1 height=1 src=/t.gif>",
    "<img class='avatar photo' width=96 height=96 src=/a.png>", "<img src='/v2/resize:fill:88:88/1*a.png'>"]) {
    assert.equal(await markdownOf(`<p>a</p>${html}<p>b</p>`), "a\n\nb", html);
  }
  for (const html of ["<img width=65 height=20 src=/a.png>", "<img width='100%' height=50 src=/a.png>", "<img height=300 width=auto src=/a.png>",
    "<img class=latex width=20 height=12 src=/a.png>", "<img src=/a.png>"]) {
    assert.match(await markdownOf(`<p>a</p>${html}<p>b</p>`), /!\[\]\(https:\/\/example\.com\/a\.png\)/, html);
  }
  assert.equal(await markdownOf("<p>Nice <img class=emoji alt='🎉' width=72 height=72 src=/e.png></p>"), "Nice 🎉");
});

test("the zoom hint goes only beside a picture", async () => {
  const hint = "Press enter or click to view image in full size";
  assert.equal(await markdownOf(`<p>${hint}</p><p>b</p>`), hint + "\n\nb");
  assert.equal(await markdownOf(`<div><p>${hint}</p><p><img src=/a.png></p></div>`), "![](https://example.com/a.png)");
});

test("captions are one italic paragraph", async () => {
  const caption = (html) => markdownOf(`<figure><img src=/a.png><figcaption>${html}</figcaption></figure><p>b</p>`);
  const after = (text) => `![](https://example.com/a.png)\n\n${text}b`;
  assert.equal(await caption("<p>One <em>two</em></p><p><b>three</b> * <a href=/x>four</a></p>"), after("*One two three \\* [four](https://example.com/x)*\n\n"));
  assert.equal(await caption(" <span></span> "), after(""));
});

test("the title is the one clear heading of the article, else the shared title", async () => {
  const title = async (body, head) => {
    openPage(body, head);
    return (await captureClip("article", { tabId })).title;
  };
  const text = `<p>${words(1)}</p><p>${words(2)}</p>`, og = "<meta property='og:title' content='Shared title'>";
  assert.equal(await title(`<article><h1>One</h1>${text}<h1>Two</h1>${text}</article>`, og), "Shared title");
  assert.equal(await title(`<article><h1>One</h1>${text}<h1>Two</h1>${text}</article>`), "Sample page");
  assert.equal(await title(`<header><h1 class="site-title">Blog</h1></header><article><h2>Real</h2>${text}</article>`, og), "Shared title");
  assert.equal(await title(`<main><h1>Blog</h1><article><h2>Real</h2>${text}</article></main>`, og), "Shared title");
  assert.equal(await title(`<article><h1><a href="/">Blog</a></h1>${text}</article>`, og), "Shared title");
  assert.equal(await title(`<article><h1 hidden>Old</h1><h1>Seen</h1>${text}</article>`, og), "Seen");
  assert.equal(await title(`<article><h1>Seen</h1>${text}</article>`, og), "Seen");
  assert.equal(await title(`<article>${text}</article>`, og + "<meta property='og:url' content='https://example.com/another'>"), "Sample page");
});

test("a byline goes only where no text of the article goes with it", async () => {
  const article = (top) => markdownOf(`<article><h1>Heading</h1>${top}<p>${words(1)}</p><p>${words(2)}</p></article>`, "article");
  const body = words(1) + "\n\n" + words(2);
  assert.equal(await article("<div><p>By <a rel=author href=/w>Sam Writer</a></p><p><time>December 1, 2026</time></p><p>4 min read</p></div>"), body);
  const sentence = await article("<p><span>Ada</span>, with <a rel=author href=/w>Sam Writer</a> of the Lab, tested 5 days ago what happens when words matter.</p>");
  assert.match(sentence, /^Ada, with \[Sam Writer\]\(https:\/\/example\.com\/w\) of the Lab, tested 5 days ago/);
  const late = await markdownOf(`<article><p>${words(1)}</p><p>${words(2)}</p><p>4 min read</p><p>${words(3)}</p></article>`, "article");
  assert.match(late, /4 min read/);
});

test("a Wikipedia-like page keeps its title, pictures and links", async () => {
  openPage(`<header><a href="/"><img src="/logo.png" width="50" height="50"></a></header>
    <main id="content"><header><h1 id="firstHeading"><span>Sample</span></h1></header><div id="bodyContent">
    <p>${words(1)}<a href="/wiki/Tide_(sea)">tide</a><sup><a href="#n1">[1]</a></sup></p>
    <figure><a href="/wiki/File:Sea.jpg"><img src="//up.example/250px-Sea.jpg" srcset="//up.example/500px-Sea.jpg 2x" width="250" height="180"></a><figcaption>The <b>sea</b></figcaption></figure>
    <h2>History</h2><p>${words(2)} <img class="mwe-math-fallback-image-inline" src="/math/x" width="20" height="12" alt="{\\displaystyle x}"></p></div></main>`);
  const { title, markdown } = await captureClip("article", { tabId });
  assert.equal(title, "Sample");
  assert.match(markdown, /\[tide\]\(https:\/\/example\.com\/wiki\/Tide_%28sea%29\)/);
  assert.match(markdown, /\n\n\[!\[\]\(https:\/\/up\.example\/250px-Sea\.jpg\)\]\(https:\/\/example\.com\/wiki\/File:Sea\.jpg\)\n\n\*The sea\*\n\n## History/);
  assert.match(markdown, /!\[\{\\\\displaystyle x\}\]\(https:\/\/example\.com\/math\/x\)/);
  assert.doesNotMatch(markdown, /logo/);
});

test("a WordPress-like post keeps its text and lists", async () => {
  openPage(`<header class="site-header"><h1 class="site-title"><a href="https://example.com/">My Blog</a></h1><nav>Menu</nav></header>
    <main><article class="post"><header class="entry-header"><h1 class="entry-title">Post heading</h1>
    <div class="entry-meta"><span>Posted on <a href="/2026/12"><time>December 1, 2026</time></a></span><span> by <a rel="author" href="/author/sam">Sam</a></span></div></header>
    <div class="entry-content"><p>${words(1)}</p><p><img class="lazy" src="data:image/svg+xml,x" data-src="/uploads/photo.jpg" alt="A photo" width="800" height="500"></p>
    <ul><li><a href="/one">One</a></li><li>Two</li></ul><p>${words(2)}</p></div></article></main>`);
  const { title, markdown } = await captureClip("article", { tabId });
  assert.equal(title, "Post heading");
  assert.equal(markdown, [words(1), "![A photo](https://example.com/uploads/photo.jpg)", "- [One](https://example.com/one)\n- Two", words(2)].join("\n\n"));
});

/** An article page around `inner`: enough plain text before and after for the extractor. */
const inArticle = (inner) => markdownOf(`<nav><a href="/">Home</a></nav><main><article><h1>Heading</h1><p>${words(1)}</p>${inner}<p>${words(2)}</p></article></main>
  <aside class="sidebar"><h3>Related</h3><ul><li><a href="/x">Another story</a></li></ul></aside>`, "article");
const between = (markdown) => markdown.slice(words(1).length, -words(2).length).trim();

test("a table of data becomes a Markdown table, in the article and on the whole page", async () => {
  const table = `<table class="results"><caption>Median of <b>ten</b> runs</caption>
    <thead><tr><th>Mode</th><th align="right">Commits/s</th><th style="text-align: center">Note</th><th style="text-align:left">Left</th></tr></thead>
    <tbody><tr><td><code>a|b</code></td><td align="right">2,960</td><td><a href="/n">link</a> and <strong>bold</strong></td><td>x</td></tr>
    <tr><td>two<br>lines</td><td align="right">11,480</td><td><p>first</p><p>second | third</p></td><td></td></tr></tbody></table>`;
  const expected = [
    "Median of **ten** runs",
    "",
    "| Mode | Commits/s | Note | Left |",
    "| --- | --: | :-: | :-- |",
    "| `a\\|b` | 2,960 | [link](https://example.com/n) and **bold** | x |",
    "| two lines | 11,480 | first second \\| third | |",
  ].join("\n");
  assert.equal(between(await inArticle(table)), expected);
  assert.equal(await markdownOf(table), expected);
});

test("a table without header cells takes its first row as the header, and short rows are filled", async () => {
  assert.equal(await markdownOf("<table><tr><th scope=row>First lit</th><td>1871</td></tr><tr><th scope=row>Height</th><td>41.5 m</td></tr></table>"),
    "| First lit | 1871 |\n| --- | --- |\n| Height | 41.5 m |");
  assert.equal(await markdownOf("<table><tr><td>a</td><td>b</td><td>c</td></tr><tr><td colspan=2>wide</td><td>d</td></tr><tr><td>only</td></tr><tr></tr></table>"),
    "| a | b | c |\n| --- | --- | --- |\n| wide |  | d |\n| only |  |  |");
  // Alignment that only the body rows give.
  assert.equal(await markdownOf("<table><tr><th>n</th><th>v</th></tr><tr><td>a</td><td align=RIGHT>1</td></tr></table>"),
    "| n | v |\n| --- | --: |\n| a | 1 |");
});

test("a table that lays the page out stays as the text of its cells", async () => {
  for (const html of [
    "<table><tr><td><p>One cell of text.</p></td></tr></table>",
    "<table role=presentation><tr><td>Left</td><td>Right</td></tr><tr><td>Down</td><td>Under</td></tr></table>",
    "<table><tr><td>Menu</td><td>Body</td></tr></table>",
    "<table><tr><td>Steps</td><td><ul><li>one</li></ul></td></tr><tr><td>More</td><td>two</td></tr></table>",
    "<table><tr><td>1</td><td><pre>code here</pre></td></tr><tr><td>2</td><td>x</td></tr></table>",
  ]) assert.doesNotMatch(await markdownOf(html), /\|/, html);
  // The table inside is one of data; the one around it is not.
  assert.equal(await markdownOf("<table><tr><td>Around</td><td><table><tr><th>a</th><th>b</th></tr><tr><td>1</td><td>2</td></tr></table></td></tr><tr><td>x</td><td>y</td></tr></table>"),
    "Around\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n\nx\n\ny");
});

test("a code block keeps its language through the article extractor", async () => {
  const tick = "\x60\x60\x60";
  for (const [html, language] of [
    ["<pre><code class='hljs language-rust'>let x = 1;</code></pre>", "rust"],
    ["<pre><code class='lang-toml'>let x = 1;</code></pre>", "toml"],
    ["<pre class='language-c++'>let x = 1;</pre>", "c++"],
    ["<div class='highlight highlight-source-shell'><pre>let x = 1;</pre></div>", "shell"],
    ["<pre data-lang='yaml'><code>let x = 1;</code></pre>", "yaml"],
    ["<div class='code-block' data-language='sql'><div class='inner'><pre><code>let x = 1;</code></pre></div></div>", "sql"],
    ["<pre lang='sh'>let x = 1;</pre>", "sh"],
    ["<pre><code>let x = 1;</code></pre>", ""],
    // A wrapper says nothing about code it does not hold alone, and its `lang` is about the words.
    ["<div class='language-js'><pre>let x = 1;</pre><pre>let y = 2;</pre></div>", ""],
    ["<div lang='fr'><pre>let x = 1;</pre></div>", ""],
    ["<pre class='language-bad\"name'>let x = 1;</pre>", ""],
  ]) {
    assert.match(await inArticle(html), new RegExp(`\\n\\n${tick}${language.replaceAll("+", "\\+")}\\nlet x = 1;\\n${tick}\\n`), html);
    assert.match(await markdownOf(html), new RegExp(`^${tick}${language.replaceAll("+", "\\+")}\\nlet x = 1;\\n${tick}`), html);
  }
  assert.equal(between(await inArticle("<pre><code class='language-md'>a\n\x60\x60\x60sh\nls\n\x60\x60\x60\n</code></pre>")),
    "\x60\x60\x60\x60md\na\n\x60\x60\x60sh\nls\n\x60\x60\x60\n\x60\x60\x60\x60");
});

test("struck-out words keep their line", async () => {
  assert.equal(await markdownOf("<p>It was <del>twice as fast</del> not durable, <s>cheap</s>, <strike>old</strike> and <del> </del>fine.</p>"),
    "It was ~~twice as fast~~ not durable, ~~cheap~~, ~~old~~ and fine.");
  assert.match(await inArticle("<p>It was <del>twice as fast</del> not durable.</p>"), /It was ~~twice as fast~~ not durable\./);
});

test("what belongs to a list item starts under its text", async () => {
  const items = Array.from({ length: 10 }, (_, index) => `<li>step ${index + 1}${index === 1 || index === 9 ? "<ul><li>inner<ul><li>deep</li></ul></li></ul>" : ""}</li>`).join("");
  const markdown = await markdownOf(`<ol>${items}</ol><ul><li>top<ol><li>numbered<pre>code</pre></li></ol></li></ul>`);
  assert.match(markdown, /\n2\. step 2\n {3}- inner\n {5}- deep\n3\. step 3\n/);
  assert.match(markdown, /\n10\. step 10\n {4}- inner\n {6}- deep\n\n- top\n {2}1\. numbered\n\n {5}\x60\x60\x60\n {5}code\n {5}\x60\x60\x60$/);
  assert.match(await inArticle(`<ol>${items}</ol>`), /\n2\. step 2\n {3}- inner\n {5}- deep\n3\. step 3\n/);
});

test("who said a quote stays in it as the last line", async () => {
  const quote = "> The log is the database.\n> \n> — Idris Okonkwo, in [the review](https://example.com/r)";
  for (const credit of [
    "<footer>— <cite>Idris Okonkwo</cite>, in <a href='/r'>the review</a></footer>",
    "<footer>Idris Okonkwo, in <a href='/r'>the review</a></footer>",
    "<footer> -- Idris Okonkwo, in <a href='/r'>the review</a></footer>",
    "<cite>– Idris Okonkwo, in <a href='/r'>the review</a></cite>",
  ]) {
    assert.equal(between(await inArticle(`<blockquote><p>The log is the database.</p>${credit}</blockquote>`)), quote, credit);
    assert.equal(await markdownOf(`<blockquote><p>The log is the database.</p>${credit}</blockquote>`), quote, credit);
  }
  // A name inside the sentence is part of it, and an empty footer adds nothing.
  assert.equal(await markdownOf("<blockquote><p>As <cite>Okonkwo</cite> said, it is the log.</p><footer> </footer></blockquote>"), "> As Okonkwo said, it is the log.");
});

test("a definition list is a bold term and its definition", async () => {
  const list = "<dl><dt>Skerry</dt><dd>A small rocky island, from <i>sker</i>.</dd><dt><b>Okta</b></dt><dd>One eighth of the sky.</dd><dd>Logged from 0 to 8.</dd></dl>";
  const expected = "**Skerry**\n\nA small rocky island, from *sker*.\n\n**Okta**\n\nOne eighth of the sky.\n\nLogged from 0 to 8.";
  assert.equal(await markdownOf(list), expected);
  assert.equal(between(await inArticle(list)), expected);
});

test("a gallery of figures inside the article is kept, picture by picture", async () => {
  const figure = (n, attributes) => `<figure><img ${attributes} alt="Picture ${n}" width="900" height="600"><figcaption>Caption ${n}.</figcaption></figure>`;
  const figures = figure(1, 'src="/g/1.png"') + figure(2, 'class="lazyload" src="/placeholder.png" data-src="/g/2.png"') +
    figure(3, 'srcset="/g/3-800.png 800w, /g/3-1600.png 1600w"');
  const expected = [1, 2, 3].map((n) => `![Picture ${n}](https://example.com/g/${n === 3 ? "3-1600" : n}.png)\n\n*Caption ${n}.*`).join("\n\n");
  assert.equal(between(await inArticle(`<div class="gallery">${figures}</div>`)), expected);
  assert.equal(between(await inArticle(`<section class="photos"><div class="row">${figures}</div></section>`)), expected);
  assert.equal(between(await inArticle(`<ul class="slides">${figures.replaceAll("<figure>", "<li><figure>").replaceAll("</figure>", "</figure></li>")}</ul>`)), expected);

  // Thumbnails beside the article are not a gallery of it.
  openPage(`<main><article><h1>Heading</h1><p>${words(1)}</p><p>${words(2)}</p></article></main>
    <aside><div class="related">${figures}</div></aside><footer><div>${figures}</div></footer>`);
  const { markdown } = await captureClip("article", { tabId });
  assert.equal(markdown, words(1) + "\n\n" + words(2));
});

test("a pull quote in an aside inside the article is kept as a quote; a sidebar is not", async () => {
  assert.equal(between(await inArticle("<aside class='pullquote'><p>“You just slow down how fast it’s dissolving.”</p></aside>")),
    "> “You just slow down how fast it’s dissolving.”");
  assert.equal(between(await inArticle("<aside><blockquote><p>Already a quote, set apart.</p></blockquote></aside>")), "> Already a quote, set apart.");
  for (const html of [
    "<aside><h4>Read next</h4><p>Something else to read here.</p></aside>",
    "<aside><p>More in <a href='/series'>this series of stories</a>.</p></aside>",
    "<aside><p>Get our letters every week.</p><form><input name=q><button>Go</button></form></aside>",
    "<aside><p>Tell us what you think about it.</p><button>Open the survey</button></aside>",
    "<aside><img src='/ad.png' width=300 height=250 alt='An offer'><p>An offer for readers of this page.</p></aside>",
    `<aside><p>${words(3)}${words(3)}</p></aside>`,
  ]) assert.equal(between(await inArticle(html)), "", html);
  // Outside an article element an aside is a sidebar.
  assert.doesNotMatch(await markdownOf(`<main><h1>Heading</h1><p>${words(1)}</p><p>${words(2)}</p></main><aside><p>Words of a column beside the text.</p></aside>`, "article"), /column beside/);
});

test("a sign-up box inside the article is dropped with its heading", async () => {
  for (const html of [
    "<div class='newsletter-box'><h3>Get the Sunday Long Read</h3><p>One unhurried story every weekend.</p><form action='/n'><input type='email' name='e'><button>Subscribe free</button></form></div>",
    "<section><div><h3>Get the Sunday Long Read</h3><p>One unhurried story every weekend.</p></div><div><input type='EMAIL' placeholder='you@example.com'><button>Subscribe free</button></div></section>",
    "<div><h3>Get the Sunday Long Read</h3><form><label>Your address <input name='user_email'></label><button>Subscribe free</button></form></div>",
    "<div><h3>Search this site</h3><form action='/s'><input name='q'><button>Find</button></form></div>",
  ]) assert.equal(between(await inArticle(html)), "", html);

  // A form among the text takes nothing of the text with it.
  const long = `<div><h2>Try it</h2><p>${words(3)}</p><form><input type='email'><button>Send</button></form><p>After the form.</p></div>`;
  assert.equal(between(await inArticle(long)), `## Try it\n\n${words(3)}\n\nAfter the form.`);
  const pictured = "<div><h3>The chart</h3><p>What the chart shows.</p><img src='/chart.png' width='600' height='300' alt='Chart'><form><button>Enlarge</button></form></div>";
  assert.equal(between(await inArticle(pictured)), "### The chart\n\nWhat the chart shows.\n\n![Chart](https://example.com/chart.png)");
  // The whole page is asked for as it is.
  assert.match(await markdownOf("<div><h3>Get the Sunday Long Read</h3><form><input type='email'></form></div><p>Text.</p>"), /Sunday Long Read/);
  // A page that is little more than its form keeps its words.
  assert.match(await markdownOf(`<div><div><h1>Contact</h1><p>Write to us about anything on this site, we read it all.</p><form><input type='email'><button>Send</button></form></div></div>`, "article"), /Write to us/);
});

const ld = data => '<script type="application/ld+json">' + JSON.stringify(data) + '</script>';
const cases = [
  ['<style>.ghost { display: none }</style><meta name="direction" content="ltr">', { author: "Yasmin Cole", dir: "ltr" }, '<span class="ghost byline">Hidden Writer</span><span class="byline">By Yasmin Cole</span>'],
  [ld({ "@type": "Article", author: { name: "Ana López" }, datePublished: "2025-05-09T23:00:00-04:00" }) + '<meta name="author" content="Wrong">', { author: "Ana López", published: "2025-05-09" }],
  [ld([{ "@type": "NewsArticle", author: [{ name: "Li Wei" }, "Sam Jones"], publisher: { name: "City Times" } }]), { author: "Li Wei, Sam Jones", site: "City Times" }],
  [ld({ "@graph": [{ "@id": "#me", name: "ريم أحمد" }, { "@type": ["BlogPosting"], author: { "@id": "#me" }, inLanguage: "ar-SA" }] }), { author: "ريم أحمد", lang: "ar-SA" }],
  ['<meta name="author" content="Anne O’Neil"><meta property="article:published_time" content="2024-02-29T09:45:00Z">', { author: "Anne O’Neil", published: "2024-02-29" }],
  ['<meta name="citation_author" content="Yu, Mei"><meta name="citation_author" content="H. Kim"><meta name="citation_publication_date" content="2020/05/22">', { author: "Yu, Mei, H. Kim", published: "2020-05-22" }],
  ['<meta name="DC.Creator" content="Kai West"><meta name="dc.date.issued" content="2018-04-02"><meta name="dc.language" content="fr">', { author: "Kai West", published: "2018-04-02", lang: "fr" }],
  ['<meta property="og:site_name" content="La Gazette"><meta property="og:locale" content="fr_CA">', { site: "La Gazette", lang: "fr-CA" }],
  ['<meta name="author" content="admin"><meta itemprop="datePublished" content="2023-08-19">', { author: "Grace León", published: "2023-08-19" }, '<span itemprop="author"><b itemprop="name">Grace León</b></span>'],
  ['<meta property="article:author" content="https://example.org/author">', { author: "Mike Brown" }, '<a rel="author">Mike Brown</a>'],
  ['<script type="application/ld+json">{bad</script>', { author: "Wren Day", published: "2020-01-31" }, '<div class="byline">By Wren Day <time datetime="2020-01-31">Jan 31</time></div>'],
  ['<meta name="author" content="bad@example.org"><meta property="article:published_time" content="2999-01-01">', { author: undefined, published: undefined }],
  ['<meta name="author" content="' + "A".repeat(201) + '"><meta name="dc.date" content="2025-02-30">', { author: undefined, published: undefined }],
  ['<meta name="author" content="Administrator">', { lang: "fa", dir: "rtl", author: undefined }, '<p hidden class="byline">Not visible</p>'],
];
for (const [i, [head, want, lead = ""]] of cases.entries()) {
  test("page metadata " + (i + 1), async () => {
    const doc = openPage("<article>" + lead + "<p>Latest developments in the field.</p></article>", head);
    doc.documentElement.lang = "fa";
    doc.documentElement.dir = "rtl";
    const clip = await captureClip("page", { tabId });
    assert.equal(clip.ok, true);
    for (const [key, value] of Object.entries(want)) assert.equal(clip[key], value, key);
  });
}

test("round two rejects domain-like names and controls", async () => {
  openPage("<article>Body</article>", '<meta property="og:site_name" content="café.news"><meta name="author" content="Ana&#1;Lee">');
  const result = await captureClip("page", { tabId });
  assert.equal(result.ok, true);
  assert.equal(result.site, undefined);
  assert.equal(result.author, undefined);
});

test("round two ignores a stale head after navigation", async () => {
  openPage('<article><span class="byline">By New Writer</span>Body</article>',
    '<meta property="og:url" content="/before"><meta name="author" content="Previous"><meta itemprop="datePublished" content="2020-01-01">' +
    ld({ "@type":"Article", author:"Previous", datePublished:"2020-01-01" }));
  const result = await captureClip("page", { tabId });
  assert.equal(result.author, "New Writer");
  assert.equal(result.published, undefined);
});

test("round two chooses one matching article without borrowing other fields", async () => {
  openPage("<article>Body</article>", ld([
    { "@type":"Article", "@id":"#article", author:"Ambiguous fragment" },
    { "@type":"Article", url:"/other", author:"Previous", datePublished:"2020-01-01" },
    { "@type":"Article", author:"Ambiguous" },
    { "@type":"Article", mainEntityOfPage:{"@id":url}, author:"Current" }
  ]));
  const result = await captureClip("page", { tabId });
  assert.equal(result.author, "Current");
  assert.equal(result.published, undefined);
});

test("stale fragment identifiers and related stories cannot supply the current byline", async () => {
  openPage('<article><span class="byline">By New Writer</span>Body</article><aside><article><span itemprop="author">Other Writer</span></article></aside>',
    '<meta property="og:url" content="/before">' + ld({"@type":"Article","@id":"#article",author:"Previous"}));
  const result = await captureClip("page", { tabId });
  assert.equal(result.author, "New Writer");
});

const identity = JSON.parse(readFileSync(new URL("../../../packages/contracts/fixtures/article-identity.json", import.meta.url)));
for (const row of identity.cases) {
  test("final bridge identity " + row.name, async () => {
    openPage(identity.body, row.head);
    dom.reconfigure({url:row.url});
    const result = await captureClip("page",{tabId});
    assert.deepEqual([result.author,result.published],[row.author,row.date]);
  });
}
