/** The emitted popup and worker together, with a stand-in for Chrome and the desktop app. */
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { JSDOM } from "jsdom";
import { fakeChrome } from "../test-support/fake-chrome.mjs";

const html = await readFile(new URL("../popup.html", import.meta.url), "utf8");
const feed = { url: "https://journal.example/feed.xml", format: "rss", title: "Journal" };
const folders = [{ path: "Research", clips: 3 }, { path: "Research/Interfaces", clips: 1 }, { path: "Work", clips: 0 }];
/** The present app names its one vault by path; the extension keeps this id instead. */
const idOf = (path) => "p-" + createHash("sha256").update(path.toLowerCase()).digest("hex").slice(0, 24);
const NOTES = idOf("D:/Notes");
const remembered = (folder, recents = [], vault = NOTES) => ({ vaults: { [vault]: { folder, recents } } });
const personal = { id: "3f2b8c1e-6a4d-4e9b-9c57-0d1e2f3a4b5c", name: "Personal", encrypted: true, locked: false, open: true };
const company = { id: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", name: "Company", encrypted: true, locked: false, open: false };
let run = 0;
const opened = new WeakMap();

async function open(t, options = {}) {
  const { window } = new JSDOM(html, { url: "https://popup.invalid/", pretendToBeVisual: true });
  const version = ++run;
  const { chrome, state } = fakeChrome({ folders, clips: 4, page: "popup", ...options }, () => import("../dist/background.js?popup=" + version));
  const names = ["document", "window", "HTMLInputElement", "HTMLTextAreaElement", "chrome"];
  Object.assign(globalThis, { document: window.document, window, HTMLInputElement: window.HTMLInputElement, HTMLTextAreaElement: window.HTMLTextAreaElement, chrome });
  let closed = false;
  window.close = () => { closed = true; };
  const main = window.document.getElementById("screen");
  // One clean-up for all the windows of a test: they share the globals.
  if (!opened.has(t)) {
    opened.set(t, []);
    t.after(async () => {
      // A window left on "not running" keeps looking for the app. Let it find one, so nothing runs on after the test.
      for (const [itsState, itsMain, itsGlobals] of opened.get(t)) {
        if (itsMain.dataset.screen !== "offline") continue;
        Object.assign(globalThis, itsGlobals);
        Object.assign(itsState, { online: true, missingHost: false });
        for (let i = 0; i < 400 && itsMain.dataset.screen === "offline"; i++) await delay(10);
      }
      await delay(60);
      for (const name of names) delete globalThis[name];
    });
  }
  opened.get(t).push([state, main, { document: window.document, window, chrome }]);
  await import("../dist/popup.js?popup=" + version);
  const popup = {
    state, main, window,
    $: (id) => window.document.getElementById(id),
    screen: () => main.dataset.screen,
    text: () => window.document.body.textContent.replace(/[\u2066-\u2069]/g, "").replace(/\s+/g, " "),
    spoken: () => window.document.getElementById("live").textContent,
    closed: () => closed,
    sent: (type) => state.native.filter((message) => message.type === type).map(({ payload }) => payload),
    type(id, value) {
      popup.$(id).value = value;
      popup.$(id).dispatchEvent(new window.Event("input", { bubbles: true }));
    },
    save: () => popup.$("save").click(),
    key: (key, extra = {}) => (window.document.activeElement ?? window.document.body)
      .dispatchEvent(new window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...extra })),
    addTag(tag) {
      if (!popup.$("tag-add")) popup.$("props").click();
      popup.$("tag-add").value = tag;
      popup.$("tag-add").focus();
      popup.key("Enter");
    },
    async until(check) {
      for (let i = 0; i < 300; i++) {
        if (check()) return;
        await delay(10);
      }
      assert.fail(`Popup stayed on ${main.dataset.screen}: ${main.textContent}`);
    },
    on: (name) => popup.until(() => main.dataset.screen === name && main.getAttribute("aria-busy") === "false"),
  };
  return popup;
}

test("the page is saved to the remembered folder, and the receipt names it", async (t) => {
  const popup = await open(t, { local: remembered("Research/Interfaces"), feeds: [feed] });
  await popup.on("clip");
  assert.match(popup.$("save").textContent, /Save to Notes/);
  assert.match(popup.$("folder").textContent, /Clips \/ Research \/ Interfaces/);
  await popup.until(() => popup.$("tab-feeds").textContent === "Feeds1");
  popup.type("title", "Edited title");
  popup.addTag("notes, تصميم، notes");
  popup.save();
  await popup.on("saved");
  const [save] = popup.sent("clip.save");
  assert.equal(save.title, "Edited title");
  assert.deepEqual(save.tags, ["notes", "تصميم"]);
  assert.equal(save.targetFolder, "Research/Interfaces");
  assert.equal(save.markdown, popup.state.markdown);
  assert.equal("vault" in save || "once" in save || "vaultId" in save, false, "browser-only fields stay in the browser, and the present app gets no vault id");
  assert.match(popup.text(), /Saved to Notes.*Edited title.*clips\/Research\/Interfaces.*The next clip in Notes goes to.*Interfaces/);
  assert.deepEqual(Object.keys(popup.state.session), [], "no draft or pending operation is left");
  await popup.until(() => /Saved to Notes, in Interfaces/.test(popup.spoken()));
  assert.doesNotMatch(JSON.stringify(popup.state.local), /D:\/Notes/, "the vault's path is not stored");
  assert.deepEqual(popup.state.local.settings.vaults, [{ id: NOTES, name: "Notes", allowed: true, encrypted: false }]);
});

test("the folder used last becomes the next one, unless the setting says to start in Clips", async (t) => {
  const popup = await open(t, { local: remembered("Research", ["Research", "Work"]) });
  await popup.on("clip");
  popup.$("folder").click();
  popup.$("pick-1").click();
  popup.$("use").click();
  await popup.on("clip");
  popup.save();
  await popup.on("saved");
  assert.equal(popup.state.local.vaults[NOTES].folder, "Work");
  assert.match(popup.text(), /The next clip in Notes goes to.*Clips \/ Work/);

  const fixed = await open(t, { local: { ...remembered("Research", ["Work"]), settings: { lastFolder: false } } });
  await fixed.on("clip");
  assert.match(fixed.$("folder").textContent, /^Clips$/);
  assert.match(fixed.text(), /Your vault and its Clips folder/);
  fixed.$("folder").click();
  fixed.$("pick-0").click();
  fixed.$("use").click();
  fixed.save();
  await fixed.on("saved");
  assert.equal(fixed.sent("clip.save")[0].targetFolder, "Work");
  assert.equal(fixed.state.local.vaults[NOTES].folder, "Research", "the remembered folder is left alone");
});

test("undo removes the clip and puts the previous default back", async (t) => {
  const popup = await open(t, { local: remembered("Research", ["Work"]) });
  await popup.on("clip");
  popup.$("folder").click();
  popup.$("pick-0").click();
  popup.$("use").click();
  popup.save();
  await popup.on("saved");
  assert.equal(popup.state.local.vaults[NOTES].folder, "Work");
  popup.$("undo").click();
  await popup.on("clip");
  assert.equal(popup.sent("clip.undo")[0].opId, popup.sent("clip.save")[0].requestId);
  assert.match(popup.text(), /recycle bin/);
  assert.match(popup.$("folder").textContent, /Clips \/ Research/);
});

test("undo keeps a file that changed and says so", async (t) => {
  const popup = await open(t, { undoState: "changed" });
  await popup.on("clip");
  popup.save();
  await popup.on("saved");
  popup.$("undo").click();
  await popup.until(() => /changed after it was saved, so it was kept/.test(popup.text()));
  assert.equal(popup.screen(), "saved");
});

test("a page clipped before asks first, then saves a copy or opens the old clip", async (t) => {
  const existing = { itemId: "old", title: "مدونة المدار", filePath: "clips/Research/old.md" };
  const popup = await open(t, { existing });
  await popup.on("clip");
  popup.save();
  await popup.on("repeat");
  assert.equal(popup.sent("clip.save").length, 0);
  assert.match(popup.text(), /You already clipped this page.*مدونة المدار.*Clips \/ Research/);
  popup.$("another").click();
  await popup.on("saved");
  assert.equal(popup.sent("clip.save").length, 1);

  const second = await open(t, { existing });
  await second.on("clip");
  await second.until(() => second.$("already"));
  second.$("already").click();
  await second.on("repeat");
  second.$("open").click();
  await second.until(second.closed);
  assert.deepEqual(second.sent("app.open").map(({ view, itemId }) => ({ view, itemId })), [{ view: "clip", itemId: "old" }]);
  assert.equal(second.sent("clip.save").length, 0);
});

test("a deleted default folder falls back to Clips and says so", async (t) => {
  const popup = await open(t, { local: remembered("Old/Gone", ["Old/Gone", "Work"]) });
  await popup.on("clip");
  assert.match(popup.text(), /The folder Gone is gone. Clips go to the Clips folder/);
  assert.match(popup.$("folder").textContent, /^Clips$/);

  const partial = await open(t, { local: remembered("Old/Gone"), truncated: true });
  await partial.on("clip");
  assert.match(partial.$("folder").textContent, /Gone/, "an incomplete list proves nothing");
});

test("the folder tree works by keyboard, creates a folder and uses it", async (t) => {
  const popup = await open(t);
  await popup.on("clip");
  popup.$("folder").click();
  assert.equal(popup.window.document.activeElement.id, "find");
  popup.key("ArrowDown");
  popup.key("ArrowDown");
  const active = () => popup.window.document.activeElement.dataset.path;
  assert.equal(active(), "Research");
  popup.key("ArrowLeft");
  assert.equal(popup.main.querySelectorAll(".node").length, 3, "closed");
  popup.key("ArrowRight");
  popup.key("ArrowRight");
  assert.equal(active(), "Research/Interfaces");
  popup.key("ArrowLeft");
  assert.equal(active(), "Research");
  popup.key(" ");
  popup.$("new").click();
  popup.type("new-name", "../up");
  popup.$("new-add").closest("form").dispatchEvent(new popup.window.Event("submit", { bubbles: true, cancelable: true }));
  assert.match(popup.text(), /cannot contain/);
  popup.type("new-name", "أفكار");
  popup.$("new-add").closest("form").dispatchEvent(new popup.window.Event("submit", { bubbles: true, cancelable: true }));
  assert.equal(active(), "Research/أفكار");
  popup.key("Enter");
  await popup.on("clip");
  assert.match(popup.$("folder").textContent, /أفكار/);
  popup.save();
  await popup.on("saved");
  assert.equal(popup.sent("clip.save")[0].targetFolder, "Research/أفكار");

  const search = await open(t);
  await search.on("clip");
  search.$("folder").click();
  search.type("find", "inter");
  assert.deepEqual([...search.main.querySelectorAll(".node")].map((node) => node.dataset.path), ["Research/Interfaces"]);
  search.type("find", "zzz");
  assert.match(search.text(), /No folder with that name/);
  search.$("find").focus();
  search.key("Escape");
  assert.equal(search.screen(), "clip", "Escape leaves the folder list");
});

test("offline keeps the draft, starts the app on request and reconnects", async (t) => {
  const popup = await open(t, { online: false });
  await popup.on("offline");
  assert.match(popup.text(), /App not running.*ClipCatcher is not running/);
  assert.match(popup.text(), /Not installed yet\? Get ClipCatcher/);
  assert.equal(popup.$("get-app").href, "https://samykabu.github.io/clipcatcher/#windows");
  assert.equal(popup.$("keep"), null, "no vault is known yet, so nothing can be kept for one");
  popup.$("start").click();
  await popup.until(() => /ClipCatcher is starting/.test(popup.text()));
  assert.equal(popup.sent("app.open").length, 1);
  popup.state.online = true;
  await popup.on("clip");
  popup.type("title", "Kept title");

  const again = await open(t, { session: popup.state.session, local: popup.state.local });
  await again.on("clip");
  assert.equal(again.$("title").value, "Kept title");
});

test("offline explains what to do when the app cannot be started or is missing", async (t) => {
  const popup = await open(t, { online: false, startable: false });
  await popup.on("offline");
  popup.$("start").click();
  await popup.until(() => /Start menu/.test(popup.text()));
  popup.state.online = true;
  popup.$("retry").click();
  await popup.on("clip");

  const missing = await open(t, { missingHost: true });
  await missing.on("offline");
  assert.match(missing.text(), /App not installed.*Get the ClipCatcher app.*It is not installed here yet/);
  assert.equal(missing.$("start"), null, "there is nothing to open yet");
  const link = missing.$("get-app");
  assert.deepEqual([link.href, link.target, link.rel], ["https://samykabu.github.io/clipcatcher/#windows", "_blank", "noopener noreferrer"]);
  assert.equal(missing.$("website").href, "https://samykabu.github.io/clipcatcher/");
  assert.match(missing.text(), /Download the app for Windows, macOS or Linux.*It connects by itself/);
  missing.state.missingHost = false;
  await missing.on("clip");
});

test("a page kept while the app is not running is saved once when the app is back", async (t) => {
  const known = { settings: { vaults: [{ id: NOTES, name: "Notes" }] }, ...remembered("Research") };
  const popup = await open(t, { online: false, local: known });
  await popup.on("offline");
  popup.$("keep").click();
  await popup.until(() => /1 page is waiting/.test(popup.text()));
  assert.match(popup.text(), /closing the browser loses them/);
  assert.equal(popup.$("keep").disabled, true);
  assert.match(popup.$("keep").textContent, /This page is waiting/);
  assert.equal(popup.state.session.waiting.length, 1, "it waits in the browser's memory store");
  assert.equal(popup.state.local.waiting, undefined, "and is never written to disk");
  const [kept] = popup.state.session.waiting;

  popup.state.online = true;
  await popup.on("clip");
  assert.match(popup.text(), /The page that waited is saved/);
  const saves = popup.sent("clip.save");
  assert.equal(saves.length, 1);
  assert.equal(saves[0].requestId, kept.opId, "the request id it waited under, so a retry cannot save it twice");
  assert.equal(saves[0].targetFolder, "Research");
  assert.deepEqual(popup.state.session.waiting, []);

  const drop = await open(t, { online: false, local: known });
  await drop.on("offline");
  drop.$("keep").click();
  await drop.until(() => drop.$("drop-0"));
  drop.$("drop-0").click();
  await drop.until(() => !/is waiting/.test(drop.text()));
  assert.deepEqual(drop.state.session.waiting, []);
});

test("a save whose answer was lost is recovered, not sent twice", async (t) => {
  const popup = await open(t, { dropReplies: 1 });
  await popup.on("clip");
  popup.save();
  await popup.on("saved");
  assert.equal(popup.sent("clip.save").length, 1);
  assert.equal(popup.sent("operationStatus").length, 1);
});

test("a save that is still running is waited for, not offered again", async (t) => {
  const first = await open(t, { dropReplies: 1 });
  await first.on("clip");
  first.save();
  await first.on("saved");
  const [{ requestId }] = first.sent("clip.save");
  const session = { lastOperation: { ...first.state.calls.find((call) => call.kind === "clip"), opId: requestId } };
  const popup = await open(t, { session, stillSaving: 2, saves: first.state.saves });
  await popup.on("saved");
  assert.equal(popup.sent("clip.save").length, 0);
  // Twice "still saving", then the answer. A popup of an earlier test may add a question of its own.
  assert.ok(popup.state.calls.filter((call) => call.kind === "operation.status").length >= 3);
});

test("a save never lands in another vault than the one on screen", async (t) => {
  const popup = await open(t, { local: remembered("Research/Interfaces") });
  await popup.on("clip");
  popup.state.vault = "E:/Second";
  popup.state.folders = [{ path: "Elsewhere", clips: 1 }];
  popup.save();
  await popup.until(() => /no longer offers that vault/.test(popup.text()));
  await popup.on("clip");
  assert.equal(popup.sent("clip.save").length, 0);
  assert.match(popup.$("save").textContent, /Save to Second/);
  assert.match(popup.$("folder").textContent, /^Clips$/);
  popup.save();
  await popup.on("saved");
  assert.equal(popup.sent("clip.save")[0].targetFolder, undefined);
});

test("typing after Save changes neither the file nor its receipt", async (t) => {
  const popup = await open(t);
  await popup.on("clip");
  popup.type("title", "As submitted");
  popup.save();
  if (popup.$("title")) popup.type("title", "Too late");
  await popup.on("saved");
  assert.equal(popup.sent("clip.save")[0].title, "As submitted");
  assert.match(popup.text(), /As submitted/);
});

test("Open in app reaches the clip even when the app has to start", async (t) => {
  const popup = await open(t);
  await popup.on("clip");
  popup.save();
  await popup.on("saved");
  popup.state.online = false;
  popup.$("open").click();
  await popup.until(() => /Starting ClipCatcher/.test(popup.text()));
  assert.equal(popup.closed(), false);
  popup.state.online = true;
  await popup.until(popup.closed);
  assert.deepEqual(popup.sent("app.open").map(({ itemId }) => itemId), ["item-1", "item-1"]);
});

test("Open in app survives one lost answer, and names the reason when it fails twice", async (t) => {
  const popup = await open(t, { openFailures: ["Native host has exited."] });
  await popup.on("clip");
  popup.save();
  await popup.on("saved");
  popup.$("open").click();
  await popup.until(popup.closed);
  assert.equal(popup.sent("app.open").length, 2);

  const second = await open(t, { openFailures: ["Native host has exited.", "Native host has exited."] });
  await second.on("clip");
  second.save();
  await second.on("saved");
  second.$("open").click();
  await second.until(() => /could not be reached \(Native host has exited\)\. Try again/.test(second.text()));
  assert.doesNotMatch(second.text(), /Start menu/);
  assert.equal(second.closed(), false);
  second.$("open").click();
  await second.until(second.closed);
});

test("Open in app points to the Start menu only when the app cannot be started", async (t) => {
  const popup = await open(t);
  await popup.on("clip");
  popup.save();
  await popup.on("saved");
  popup.state.online = popup.state.startable = false;
  popup.$("open").click();
  await popup.until(() => /Open ClipCatcher from the Start menu/.test(popup.text()));
  assert.equal(popup.sent("app.open").length, 1);
});

test("Open in app asks again when the browser stopped the worker", async (t) => {
  const popup = await open(t);
  await popup.on("clip");
  popup.save();
  await popup.on("saved");
  const { runtime } = globalThis.chrome, { sendMessage } = runtime;
  let lost = 0;
  runtime.sendMessage = async (message) => {
    if (message.kind === "open" && lost++ === 0) throw new Error("The message port closed before a response was received.");
    return sendMessage(message);
  };
  popup.$("open").click();
  await popup.until(popup.closed);
  assert.equal(lost, 2);
});

test("the buttons at the top open the app and the settings page", async (t) => {
  const popup = await open(t);
  await popup.on("clip");
  popup.$("settings").click();
  assert.deepEqual(popup.state.opened, ["options.html"]);
  popup.$("open-app").click();
  await popup.until(popup.closed);
  assert.equal(popup.sent("app.open")[0].view, undefined);
});

test("a refused save shows the reason and keeps the draft", async (t) => {
  const popup = await open(t, { saveError: { code: "vault_read_only", message: "The vault is read-only." } });
  await popup.on("clip");
  popup.type("title", "Still here");
  popup.save();
  await popup.until(() => /The vault is read-only/.test(popup.text()));
  assert.equal(popup.$("title").value, "Still here");
  assert.equal(popup.state.local.vaults, undefined);
});

test("a clip needs a title and some text", async (t) => {
  const popup = await open(t);
  await popup.on("clip");
  popup.type("title", "   ");
  popup.save();
  await popup.until(() => /Give the clip a title/.test(popup.text()));
  popup.type("title", "Named");
  popup.$("view-markdown").click();
  popup.type("markdown", "  ");
  popup.save();
  await popup.until(() => /nothing to save/.test(popup.text()));
  assert.equal(popup.sent("clip.save").length, 0);
});

test("the feed line sits at the top and leads to the feeds, where one is followed with a category", async (t) => {
  const other = { url: "https://journal.example/notes.atom", format: "atom", title: "Notes" };
  const popup = await open(t, { feeds: [feed, other], following: [{ feedUrl: other.url, category: "Design" }], categories: ["Design"] });
  await popup.on("clip");
  await popup.until(() => popup.$("feedline-open"));
  assert.match(popup.$("feedline-open").textContent, /This site has 2 feeds.*Follow/);
  assert.equal(popup.window.document.body.querySelector("#feedline-open").compareDocumentPosition(popup.main) & 4, 4, "above everything else");
  popup.$("feedline-open").click();
  assert.equal(popup.screen(), "feeds");
  await popup.until(() => /Following/.test(popup.text()));
  assert.equal(popup.$("follow-1"), null);
  popup.type("topic-0", "Reading");
  popup.$("follow-0").click();
  await popup.until(() => !popup.$("follow-0"));
  const [sent] = popup.sent("feed.subscribe");
  assert.equal(sent.feedUrl, feed.url);
  assert.equal(sent.category, "Reading");
  assert.equal("vaultId" in sent, false);
  popup.$("back").click();
  assert.equal(popup.screen(), "clip");
  await popup.until(() => /This site has 2 feeds.*Following/.test(popup.$("feedline-open").textContent));
  popup.$("tab-feeds").click();
  popup.$("manage-0").click();
  await popup.until(popup.closed);
  assert.equal(popup.sent("app.open")[0].view, "feeds");

  const single = await open(t, { feeds: [feed] });
  await single.on("clip");
  await single.until(() => single.$("feedline-open"));
  assert.match(single.$("feedline-open").textContent, /This site has a feed: Journal/);
  const none = await open(t);
  await none.on("clip");
  await none.until(() => none.state.calls.some((call) => call.kind === "lookup"));
  assert.equal(none.$("feedline-open"), null);
});

test("a feed that is refused explains why", async (t) => {
  const popup = await open(t, { feeds: [feed], subscribeError: { code: "feed_invalid", message: "Not a feed." } });
  await popup.on("clip");
  popup.$("tab-feeds").click();
  await popup.until(() => popup.$("follow-0"));
  popup.$("follow-0").click();
  await popup.until(() => /Not a feed/.test(popup.text()));
});

test("no article falls back to the page, and a failed mode blocks saving", async (t) => {
  const popup = await open(t, { modes: { article: { mode: "page", fallback: "no_article" }, selection: { reason: "extraction_failed" } } });
  await popup.on("clip");
  assert.match(popup.text(), /whole page will be saved/);
  assert.equal(popup.$("mode-page").getAttribute("aria-pressed"), "true");
  popup.$("mode-selection").click();
  await popup.until(() => /Choose Page instead/.test(popup.text()));
  assert.equal(popup.$("save").disabled, true);
});

test("the settings decide what is captured first, the first preview and the properties", async (t) => {
  const popup = await open(t, { local: { settings: { what: "page", view: "markdown", props: "open" } } });
  await popup.on("clip");
  assert.equal(popup.$("mode-page").getAttribute("aria-pressed"), "true");
  assert.equal(popup.$("markdown").value, popup.state.markdown);
  assert.equal(popup.$("props").getAttribute("aria-expanded"), "true");
  assert.ok(popup.$("tag-add"));

  const usual = await open(t);
  await usual.on("clip");
  assert.equal(usual.$("mode-article").getAttribute("aria-pressed"), "true");
  assert.equal(usual.$("props").getAttribute("aria-expanded"), "false", "properties are closed unless the settings say otherwise");
  assert.equal(usual.$("tag-add"), null);
  assert.equal(usual.$("view-rendered").getAttribute("aria-pressed"), "true");
  assert.ok(usual.$("save"), "Save is there without opening anything");
  usual.$("props").click();
  await delay(30);
  assert.notEqual(usual.state.local.settings?.propsOpen, true, "closed by default is not changed by one look");

  const left = await open(t, { local: { settings: { props: "left" } } });
  await left.on("clip");
  left.$("props").click();
  await left.until(() => left.state.local.settings.propsOpen === true);
  const next = await open(t, { local: left.state.local });
  await next.on("clip");
  assert.equal(next.$("props").getAttribute("aria-expanded"), "true", "as they were left");
});

test("the note can be read as it will look, and changed as Markdown before saving", async (t) => {
  const popup = await open(t, { markdown: "# Heading\n\nSome **bold** text and a [link](https://example.com/a).\n\n- one\n- two" });
  await popup.on("clip");
  const shown = popup.$("preview");
  assert.equal(shown.querySelector("h1").textContent, "Heading");
  assert.equal(shown.querySelector("strong").textContent, "bold");
  assert.equal(shown.querySelectorAll("li").length, 2);
  assert.equal(shown.querySelector("a"), null, "a link in the preview leads nowhere");
  popup.$("view-markdown").click();
  popup.type("markdown", "# Changed\n\nMy own words.");
  popup.$("view-rendered").click();
  assert.equal(popup.$("preview").querySelector("h1").textContent, "Changed");
  popup.save();
  await popup.on("saved");
  assert.equal(popup.sent("clip.save")[0].markdown, "# Changed\n\nMy own words.");

  const kept = await open(t, { markdown: "Original" });
  await kept.on("clip");
  kept.$("view-markdown").click();
  kept.type("markdown", "Edited and not saved yet");
  await delay(30);
  const again = await open(t, { markdown: "Original", session: kept.state.session });
  await again.on("clip");
  assert.equal(again.$("preview").textContent, "Edited and not saved yet", "a changed note comes back with the draft");
  again.$("mode-page").click();
  await again.until(() => again.$("preview")?.textContent === "Original");
});

test("a suggested category is only used after it is chosen", async (t) => {
  const popup = await open(t, { suggested: "Design" });
  await popup.on("clip");
  await popup.until(() => /category suggested/.test(popup.$("props").textContent));
  popup.$("props").click();
  popup.$("category-apply").click();
  popup.save();
  await popup.on("saved");
  assert.equal(popup.sent("clip.save")[0].category, "Design");

  const not = await open(t, { suggested: "Design" });
  await not.on("clip");
  await not.until(() => /category suggested/.test(not.$("props").textContent));
  not.save();
  await not.on("saved");
  assert.equal(not.sent("clip.save")[0].category, undefined);
});

test("tags are added and removed one by one", async (t) => {
  const popup = await open(t);
  await popup.on("clip");
  popup.addTag("files");
  popup.addTag("#ملفات");
  popup.addTag("files");
  assert.deepEqual([...popup.main.querySelectorAll("button.tag")].map((tag) => tag.getAttribute("aria-label")), ["Remove tag files", "Remove tag ملفات"]);
  popup.$("tag-0").click();
  popup.$("props").click();
  assert.match(popup.$("props").textContent, /1 tag$/);
  popup.save();
  await popup.on("saved");
  assert.deepEqual(popup.sent("clip.save")[0].tags, ["ملفات"]);
});

test("page text is never treated as markup", async (t) => {
  const evil = '<img src=x onerror="globalThis.hacked=1"><script>globalThis.hacked=1</script>';
  const popup = await open(t, {
    title: evil, markdown: evil + "\n\n[click](javascript:globalThis.hacked=1) ![x](https://example.com/p.png)", feeds: [{ ...feed, title: evil }], suggested: evil,
    folders: [{ path: "A & B", clips: 1 }], existing: { itemId: "x", title: evil, filePath: "clips/x.md" },
    local: { settings: { props: "open" } },
  });
  await popup.on("clip");
  const none = (step) => assert.equal(popup.window.document.body.querySelectorAll("#feedline img, #screen img, script:not([src]), a, iframe").length, 0, step);
  none("clip");
  assert.match(popup.$("preview").textContent, /<img src=x/);
  assert.equal(popup.$("preview").querySelector("[title^='javascript']"), null);
  for (const step of ["view-markdown", "view-rendered", "folder", "cancel", "tab-feeds", "tab-clip", "already", "back", "vault"]) {
    await popup.until(() => popup.$(step));
    popup.$(step).click();
    none(step);
  }
  assert.equal(globalThis.hacked, undefined);
});

test("browser pages are refused without asking the page or the app", async (t) => {
  const popup = await open(t, { url: "chrome://settings/" });
  await popup.on("restricted");
  assert.equal(popup.state.native.length, 0);
  assert.equal(popup.state.calls.length, 0);
});

test("an older app still saves, without lookup or undo", async (t) => {
  const popup = await open(t, { oldHub: true });
  await popup.on("clip");
  popup.save();
  await popup.on("saved");
  popup.$("undo").click();
  await popup.until(() => /Update the ClipCatcher app to use Undo/.test(popup.text()));
});

test("with several vaults the window starts on the default, and a rule or a choice sends one clip elsewhere", async (t) => {
  const vaultFolders = { [personal.id]: [{ path: "Reading", clips: 2 }], [company.id]: [{ path: "Projects", clips: 5 }] };
  const local = { settings: { defaultVault: personal.id, rules: [{ site: "*.company.example", vault: company.id }] }, ...remembered("Projects", [], company.id) };
  const popup = await open(t, { vaults: [personal, company], vaultFolders, local });
  await popup.on("clip");
  assert.match(popup.$("save").textContent, /Save to Personal/);
  assert.match(popup.text(), /Your default vault and the folder you used last/);
  assert.equal(popup.sent("listFolders").at(-1).vaultId, personal.id);
  popup.$("vault").click();
  assert.equal(popup.$("vault").getAttribute("aria-expanded"), "true");
  assert.deepEqual([...popup.main.querySelectorAll('[role="menuitemradio"]')].map((item) => [item.textContent, item.getAttribute("aria-checked")]),
    [["PersonalEncrypted, open in the app, default", "true"], ["CompanyEncrypted", "false"]]);
  assert.equal(popup.window.document.activeElement.id, "vault-0", "the menu opens on the vault in use");
  popup.key("ArrowDown");
  assert.equal(popup.window.document.activeElement.id, "vault-1");
  popup.key("Escape");
  assert.equal(popup.$("vault-menu"), null);
  assert.equal(popup.window.document.activeElement.id, "vault");
  popup.$("vault").click();
  popup.$("vault-1").click();
  await popup.until(() => /Save to Company/.test(popup.$("save").textContent) && !popup.$("save").disabled);
  assert.match(popup.text(), /The app has Personal open\. This page is saved now and is filed when you open Company in the app/);
  assert.match(popup.$("folder").textContent, /Clips \/ Projects/, "each vault has its own folder");
  const lookups = popup.sent("page.lookup").length;
  popup.save();
  await popup.on("saved");
  const [save] = popup.sent("clip.save");
  assert.equal(save.vaultId, company.id);
  assert.equal(save.targetFolder, "Projects");
  assert.match(popup.text(), /Saved.*You can read it after opening the vault in the app.*filed in Clips \/ Projects when you open Company in the app/);
  assert.doesNotMatch(popup.text(), /Open in app|unlock/);
  assert.equal(popup.sent("page.lookup").length, lookups, "a vault that is not open is not asked about the page");
  assert.equal(popup.state.local.settings.defaultVault, personal.id, "the default did not move");
  assert.equal(popup.state.local.vaults[company.id].folder, "Projects");

  const chosen = await open(t, { vaults: [{ ...personal, open: false }, { ...company, open: true }], vaultFolders, local: { settings: { defaultVault: personal.id } } });
  await chosen.on("clip");
  chosen.$("vault").click();
  chosen.$("vault-1").click();
  await chosen.until(() => /Save to Company/.test(chosen.$("save").textContent) && !chosen.$("save").disabled);
  assert.match(chosen.text(), /Only this clip goes to Company\. Your usual vault here stays Personal/);
  chosen.save();
  await chosen.on("saved");
  assert.match(chosen.text(), /Saved to Company.*clips\/Projects|Saved to Company/);
  assert.ok(chosen.$("undo"));

  const ruled = await open(t, { vaults: [{ ...personal, open: false }, { ...company, open: true }], vaultFolders, local, url: "https://wiki.company.example/page" });
  await ruled.on("clip");
  assert.match(ruled.$("save").textContent, /Save to Company/);
  assert.match(ruled.text(), /Chosen by your rule for \*\.company\.example/);

  const hidden = await open(t, { vaults: [personal, company], vaultFolders,
    local: { settings: { vaults: [{ id: personal.id, name: "Personal" }, { id: company.id, name: "Company", allowed: false }], rules: local.settings.rules } },
    url: "https://wiki.company.example/page" });
  await hidden.on("clip");
  assert.match(hidden.$("save").textContent, /Save to Personal/, "a vault the browser may not save to is not used by a rule");
  hidden.$("vault").click();
  assert.equal(hidden.main.querySelectorAll('[role="menuitemradio"]').length, 1);
  hidden.$("vault-settings").click();
  assert.deepEqual(hidden.state.opened, ["options.html"]);

  const away = await open(t, { vaults: [{ ...personal, available: false }, { ...company, open: false }], vaultFolders, local: { settings: { defaultVault: personal.id } } });
  await away.on("clip");
  assert.match(away.$("save").textContent, /Save to Company/, "a vault whose folder is out of reach is not offered");
});

test("the picker labels coverage and keeps locked destinations distinct", async (t) => {
  const popup = await open(t, { vaults: [
    { ...personal, encryption: "partial", encryptedPercent: 46 },
    { ...company, encrypted: false, encryption: "none" },
    { ...company, id: crypto.randomUUID(), locked: true, encryption: "partial" },
    { ...company, id: crypto.randomUUID() },
  ] });
  await popup.on("clip");
  assert.match(popup.$("vault").getAttribute("aria-label"), /Partly encrypted \(46%\)/);
  popup.$("vault").click();
  for (const [i, [sign, label]] of [
    ["partial", "Partly encrypted (46%)"], ["folder", "Not encrypted"],
    ["lock", "Partly encrypted, locked"], ["shield", "Encrypted"],
  ].entries()) {
    const row = popup.$("vault-" + i);
    assert.ok(row.querySelector(".vault-" + sign));
    assert.ok(row.querySelector("small").textContent.startsWith(label));
  }
});

test("a hub without vault support makes no encryption claim", async (t) => {
  const popup = await open(t);
  await popup.on("clip");
  assert.match(popup.$("vault").getAttribute("aria-label"), /Encryption unknown/);
  assert.equal(popup.sent("vault.list").length, 0);
});

test("a locked vault still takes the page, and tells nothing about what is in it", async (t) => {
  const locked = { ...company, locked: true, open: true };
  const popup = await open(t, { vaults: [locked], suggested: "Design", existing: { itemId: "old", title: "Secret title", filePath: "clips/old.md" }, feeds: [feed],
    feedRows: [{ subscriptionId: "s", title: "Secret feed", unread: 2 }] });
  await popup.on("clip");
  assert.match(popup.text(), /Company is locked. This page is saved now and waits, encrypted. You can read it after unlocking/);
  assert.match(popup.$("vault").getAttribute("aria-label"), /Company, Encrypted, locked/);
  await delay(80);
  assert.equal(popup.sent("page.lookup").length + popup.sent("feed.count").length, 0, "a locked vault is not asked about the page or its feeds");
  assert.doesNotMatch(popup.text(), /Secret title|already clipped|category suggested/);
  popup.$("props").click();
  assert.equal(popup.$("category-apply"), null);
  assert.match(popup.$("category").getAttribute("placeholder"), /no suggestion while locked/);
  popup.$("tab-feeds").click();
  assert.match(popup.text(), /Company is locked.*Feeds are paused and their names are hidden/);
  assert.doesNotMatch(popup.text(), /Secret feed/);
  popup.$("follow-0").click();
  await popup.until(() => /added after you unlock/.test(popup.spoken()));
  popup.$("tab-clip").click();
  popup.save();
  await popup.on("saved");
  assert.match(popup.text(), /Saved.*You can read it after unlocking.*It waits, encrypted, and is filed in Clips in Company when you unlock/);
  assert.doesNotMatch(popup.text(), /Open in app|inbox/);
  await popup.until(() => /You can read it after unlocking/.test(popup.spoken()));
  assert.deepEqual(popup.state.icon.filter(([name]) => name === "icon").at(-1), ["icon", { path: { 16: "icons/locked-16.png", 32: "icons/locked-32.png" } }]);
  popup.$("open").click();
  await popup.until(popup.closed);
  assert.equal("view" in popup.sent("app.open")[0], false, "the app is shown to unlock; no clip is asked for");
});

test("the Feeds tab lists the vault's feeds when the app can count them", async (t) => {
  const feedRows = [{ subscriptionId: "s1", title: "Field Notes", category: "تصميم", unread: 4 }, { subscriptionId: "s2", title: "Old blog", unread: 0, moved: true }];
  const popup = await open(t, { vaults: [personal], feedRows, feeds: [feed] });
  await popup.on("clip");
  popup.$("tab-feeds").click();
  await popup.until(() => popup.$("feed-0"));
  assert.match(popup.text(), /Your feeds in Personal.*4 unread.*Field Notes.*تصميم.*4.*Old blog.*moved/);
  assert.match(popup.$("feed-1").getAttribute("aria-label"), /Old blog, moved, 0 unread/);
  popup.$("feed-0").click();
  await popup.until(popup.closed);
  assert.deepEqual(popup.sent("app.open").map(({ view, vaultId }) => [view, vaultId]), [["feeds", personal.id]]);

  const present = await open(t, { feeds: [feed] });
  await present.on("clip");
  present.$("tab-feeds").click();
  await delay(60);
  assert.equal(present.$("feed-0"), null, "the present app has no such list, and is not asked for one");
  assert.equal(present.sent("feed.count").length, 0);
});

test("Alt+S saves, and the tabs move with the arrow keys", async (t) => {
  const popup = await open(t, { feeds: [feed] });
  await popup.on("clip");
  assert.equal(popup.window.document.activeElement.id, "save", "Save has the focus when the window opens");
  assert.equal(popup.$("save").getAttribute("aria-keyshortcuts"), "Alt+S");
  popup.$("tab-clip").focus();
  popup.key("ArrowRight");
  assert.equal(popup.screen(), "feeds");
  assert.equal(popup.$("tab-feeds").getAttribute("aria-selected"), "true");
  popup.key("ArrowLeft");
  assert.equal(popup.screen(), "clip");
  popup.key("s", { altKey: true, code: "KeyS" });
  await popup.on("saved");
  assert.equal(popup.sent("clip.save").length, 1);
});

test("the icon says what the window found: feeds, then saved", async (t) => {
  const popup = await open(t, { feeds: [feed] });
  await popup.on("clip");
  const badges = () => popup.state.icon.filter(([name, details]) => name === "badge" && details.tabId === 7).map(([, details]) => details.text);
  const titles = () => popup.state.icon.filter(([name, details]) => name === "title" && details.tabId === 7).map(([, details]) => details.title);
  await popup.until(() => badges().includes("1"));
  assert.equal(titles().at(-1), "ClipCatcher: 1 feed on this page");
  popup.save();
  await popup.on("saved");
  assert.equal(badges().at(-1), "✓");
  assert.equal(titles().at(-1), "ClipCatcher: saved to Notes");

  const off = await open(t, { online: false });
  await off.on("offline");
  assert.deepEqual(off.state.icon.filter(([name]) => name === "title").at(-1), ["title", { title: "ClipCatcher: the app is not running" }]);
  off.state.online = true;
  await off.on("clip");
  assert.deepEqual(off.state.icon.filter(([name]) => name === "icon").at(-1), ["icon", { path: { 16: "icons/icon-16.png", 32: "icons/icon-32.png" } }]);
});

for (const supported of [true, false]) {
  test("edited byline and date use negotiated support: " + supported, async t => {
    const popup = await open(t, { vaults: [personal], features: supported ? ["vaults", "pageMetadata"] : ["vaults"],
      modes: { article: { author: "A. Writer", published: "2024-04-02", lang: "en", dir: "ltr" } } });
    await popup.on("clip");
    if (!popup.$("author")) popup.$("props").click();
    assert.equal(popup.$("author").value, "A. Writer");
    assert.equal(popup.$("published").value, "2024-04-02");
    popup.type("author", "ريم علي");
    popup.type("published", "2022-03-14");
    popup.save();
    await popup.on("saved");
    const [save] = popup.sent("clip.save");
    assert.equal(save.author, supported ? "ريم علي" : undefined);
    assert.equal(save.published, supported ? "2022-03-14" : undefined);
    assert.equal(save.lang, supported ? "en" : undefined);
  });
}

test("round two waits for the original vault before recovering a lost answer", async t => {
  const action = {kind:"clip",opId:"prior",payload:{tabId:7,url:"https://journal.example/field-notes",
    title:"Prior",vault:company.id,once:false,markdown:"Body",mode:"page",capturedAt:"2026-12-11T14:30:00+03:00"}};
  const popup = await open(t,{vaults:[personal,company],session:{"operation:prior":action}});
  await popup.until(()=>popup.screen()==="clip" || popup.screen()==="recover");
  assert.ok(popup.state.session["operation:prior"]);
  assert.equal(popup.sent("clip.save").length,0);
  assert.equal(popup.$("save"),null);
  popup.state.vaults = [{...personal,open:false},{...company,open:true}];
  popup.state.saves.prior = {itemId:"item",filePath:"Clips/Prior.md",vaultId:company.id};
  popup.$("check-save").click();
  await popup.on("saved");
  assert.equal(popup.sent("clip.save").length,0);
  assert.equal(popup.state.session["operation:prior"],undefined);
});

test("a lost save cannot also be queued under a new ID while offline", async t => {
  const action = {kind:"clip",opId:"prior",payload:{tabId:7,url:"https://journal.example/field-notes",
    title:"Prior",vault:NOTES,once:false,markdown:"Body",mode:"page",capturedAt:"2026-12-11T14:30:00+03:00"}};
  const popup = await open(t,{online:false,local:{settings:{vaults:[{id:NOTES,name:"Notes"}]},...remembered("Research")},session:{"operation:prior":action}});
  await popup.on("offline");
  assert.ok(!popup.$("keep") || popup.$("keep").disabled);
});

test("final bridge dismisses only the removed vault operation", async t => {
  const action = {kind:"clip",opId:"prior",payload:{tabId:7,url:"https://journal.example/field-notes",
    title:"Prior",vault:company.id,once:false,markdown:"Body",mode:"page",capturedAt:"2026-12-11T14:30:00+03:00"}};
  const popup = await open(t,{vaults:[personal],session:{"operation:prior":action,"at:operation:prior":Date.now()}});
  await popup.on("recover");
  assert.match(popup.text(),/not listed/i);
  popup.$("check-save").click();
  await popup.until(()=>popup.sent("operationStatus").length===2);
  assert.ok(popup.sent("operationStatus").every(p=>p.opId==="prior"));
  await delay(60);
  popup.$("dismiss-save").click();
  await popup.on("clip");
  assert.equal(popup.state.session["operation:prior"],undefined);
  assert.equal(popup.state.session["at:operation:prior"],undefined);
  assert.equal(popup.sent("clip.save").length,0);
  popup.save();
  await popup.on("saved");
  assert.equal(popup.sent("clip.save")[0].vaultId,personal.id);
});

test("the picker identifies a protected folder and a saved page waits for its unlock", async (t) => {
  const popup = await open(t, { vaults: [personal], features: ["vaults", "waiting", "protectedFolders"],
    folders: [{ path: "Private", protected: true }], local: remembered("Private", [], personal.id) });
  await popup.until(() => popup.screen() === "clip");
  popup.$("folder").click();
  assert.ok(popup.main.querySelector('[aria-label="Private, protected"]'));
  popup.$("cancel").click();
  popup.save();
  await popup.until(() => popup.screen() === "saved");
  assert.equal(popup.sent("clip.save").at(-1).protectedFolders, true);
  assert.match(popup.text(), /Unlock the folder to read it/);
  assert.equal(popup.$("open").textContent, "Open the app to unlock");
});
