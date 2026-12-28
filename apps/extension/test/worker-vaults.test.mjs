/** The worker with an app that has several vaults, the waiting list, and the feed number's own path. */
import assert from "node:assert/strict";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { fakeChrome } from "../test-support/fake-chrome.mjs";

const personal = { id: "3f2b8c1e-6a4d-4e9b-9c57-0d1e2f3a4b5c", name: "Personal", encrypted: true, locked: false, open: true };
const company = { id: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", name: "Company", encrypted: true, locked: true, open: false };
let run = 0;

function worker(t, options = {}) {
  const made = fakeChrome({ page: "popup", ...options }, () => import("../dist/background.js?vaults=" + ++run));
  globalThis.chrome = made.chrome;
  t.after(() => { delete globalThis.chrome; });
  const ask = (kind, payload, opId) => made.chrome.runtime.sendMessage({ kind, payload, opId });
  const sent = (type) => made.state.native.filter((message) => message.type === type).map(({ payload }) => payload);
  return { ...made, ask, sent };
}

const clip = (extra = {}) => ({
  tabId: 7, url: "https://journal.example/field-notes", mode: "article", title: "Field notes", markdown: "Body",
  capturedAt: "2026-12-11T14:30:00+03:00", vault: personal.id, once: false, ...extra,
});

test("the app's vaults are listed by id and name, and remembered without a path", async (t) => {
  const { ask, state, sent } = worker(t, { vaults: [personal, company] });
  const reply = await ask("vaults");
  assert.deepEqual(reply.result, { connected: true, version: "0.2.2", legacy: false,
    vaults: [{ ...personal, available: true, waiting: 0 }, { ...company, available: true, waiting: 0 }] });
  assert.deepEqual(state.local.settings.vaults, [
    { id: personal.id, name: "Personal", allowed: true, encrypted: true }, { id: company.id, name: "Company", allowed: true, encrypted: true }]);
  assert.equal(state.local.settings.defaultVault, personal.id);
  assert.doesNotMatch(JSON.stringify([state.local, state.session]), /D:\/Notes/);
  assert.deepEqual(sent("status").map(Object.keys), [["requestId"]]);
  assert.deepEqual(sent("vault.list").map((payload) => Object.keys(payload)), [["requestId"]]);
  assert.match(sent("vault.list")[0].requestId, /^state-.+/, "older hubs echo the opaque id without adding fields");
  // The icon follows what was just learned: the default vault is open, so it is plain.
  assert.deepEqual(state.icon.find(([name]) => name === "title"), ["title", { title: "ClipCatcher: clip this page" }]);
});

test("the present app, with one vault and no features, is one vault with an id made from its path", async (t) => {
  const { ask, state } = worker(t);
  const { result } = await ask("vaults");
  assert.equal(result.legacy, true);
  assert.equal(result.vaults.length, 1);
  assert.match(result.vaults[0].id, /^p-[0-9a-f]{24}$/);
  assert.deepEqual({ ...result.vaults[0], id: "" }, { id: "", name: "Notes", encrypted: false, locked: false, open: true, available: true, waiting: 0 });
  const saved = await ask("clip", clip({ vault: result.vaults[0].id }), "op-1");
  assert.equal(saved.result.ok, true);
  await ask("folders", { vault: result.vaults[0].id });
  await ask("lookup", { url: clip().url, feedUrls: [], vault: result.vaults[0].id });
  await ask("undo", { opId: "op-1", vault: result.vaults[0].id });
  await ask("open", { view: "feeds", vault: result.vaults[0].id });
  assert.deepEqual(await ask("feeds", { vault: result.vaults[0].id }), { ok: true }, "an app that cannot list feeds is not asked");
  // Everything the present app was sent is something it knows.
  const known = new Set(["status", "listFolders", "page.lookup", "clip.save", "clip.undo", "app.open", "operationStatus"]);
  for (const { type, payload } of state.native) {
    assert.ok(known.has(type), type);
    assert.equal("vaultId" in payload, false, `${type} carries no vault id`);
  }
  assert.doesNotMatch(JSON.stringify(state.local), /D:\/Notes/);
  const same = worker(t, { vault: "d:\\notes\\" });
  assert.equal((await same.ask("vaults")).result.vaults[0].id, result.vaults[0].id, "the same folder, written another way, is the same vault");
});

test("an app is only sent what its feature list names", async (t) => {
  const { ask, sent } = worker(t, { vaults: [personal], features: ["vaults"] });
  await ask("vaults");
  assert.deepEqual(await ask("feeds", { vault: personal.id }), { ok: true });
  assert.equal(sent("feed.count").length, 0);
  const full = worker(t, { vaults: [personal], feedRows: [{ subscriptionId: "s1", title: "Field Notes", category: "Design", unread: 3 }, { subscriptionId: "s2", title: "Old", unread: 0, moved: true }] });
  const { result } = await full.ask("feeds", { vault: personal.id });
  assert.deepEqual(result, { vaultId: personal.id, locked: false, feeds: 2, unread: 3,
    items: [{ subscriptionId: "s1", title: "Field Notes", category: "Design", unread: 3 }, { subscriptionId: "s2", title: "Old", unread: 0, moved: true }] });
  assert.equal(full.sent("status").length, 1, "the features are read from one hub.status");
});

test("every request to an app with vaults names the vault", async (t) => {
  const { ask, sent, state } = worker(t, { vaults: [personal, company], vaultFolders: { [company.id]: [{ path: "Projects", clips: 2 }] } });
  const listed = (await ask("folders", { vault: company.id })).result;
  assert.deepEqual(listed.folders, [{ path: "Projects", clips: 0 }], "a vault that is not open names its folders and nothing more");
  await ask("lookup", { url: clip().url, feedUrls: [], vault: personal.id, tabId: 7 });
  const saved = await ask("clip", clip(), "op-1");
  assert.equal(saved.result.ok, true);
  await ask("undo", { opId: "op-1", vault: personal.id });
  await ask("open", { view: "clip", itemId: "item-1", vault: personal.id });
  await ask("open", {});
  for (const [type, vault] of [["listFolders", company.id], ["page.lookup", personal.id], ["clip.save", personal.id], ["clip.undo", personal.id], ["app.open", personal.id]]) {
    assert.equal(sent(type)[0].vaultId, vault, type);
  }
  assert.equal("vaultId" in sent("app.open")[1], false, "just showing the app names no vault");
  assert.equal(sent("status").length, 1, "the app checks the vault itself, so nothing is asked before a save");
  assert.equal(state.local.vaults[personal.id].recents.length, 1);
});

test("a vault the app no longer lists is refused, and nothing is saved elsewhere", async (t) => {
  const { ask, state } = worker(t, { vaults: [personal] });
  const reply = await ask("clip", clip({ vault: "0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e" }), "op-1");
  assert.equal(reply.ok, false);
  assert.equal(reply.error.bridgeCode, "vault_unknown");
  assert.deepEqual(state.saves, {});
  assert.equal(state.local.vaults, undefined);
});

test("a locked vault takes the page into its waiting place, and is not asked what it holds", async (t) => {
  const locked = { ...company, open: true };
  const { ask, state, sent } = worker(t, { vaults: [{ ...personal, open: false }, locked], existing: { itemId: "x", title: "Secret", filePath: "clips/x.md" } });
  await ask("vaults");
  const looked = await ask("lookup", { url: clip().url, feedUrls: [], vault: company.id, tabId: 7 });
  assert.deepEqual(looked, { ok: true }, "nothing is known about a page in a locked vault");
  assert.deepEqual(await ask("feeds", { vault: company.id }).then(({ result }) => result), { vaultId: company.id, locked: true });
  const reply = await ask("clip", clip({ vault: company.id }), "op-1");
  assert.deepEqual(reply.result, { requestId: "op-1", ok: true, waiting: true, filePath: ".clipperfeed/inbox/op-1.age", itemId: "op-1", vaultId: company.id, type: "clip.result" });
  assert.deepEqual(state.icon.filter(([name]) => name === "title").at(-1), ["title", { title: "ClipCatcher: Company is locked, clips wait" }]);
  assert.equal(state.icon.some(([name, details]) => name === "badge" && details.text === "✓"), false, "no tick: the page cannot be read yet");
  const again = await ask("operation.status", { opId: "op-1" });
  assert.equal(again.result.waiting, true);
  assert.equal((await ask("open", { view: "clip", itemId: "op-1", vault: company.id })).error.kind, "vault_locked");
  assert.equal(sent("app.open").length, 1);
});

test("a vault that is not open in the app keeps the page too, without a lock on the icon", async (t) => {
  const other = { ...company, encrypted: false, locked: false };
  const { ask, state } = worker(t, { vaults: [personal, other] });
  await ask("vaults");
  assert.deepEqual(await ask("lookup", { url: clip().url, feedUrls: [], vault: other.id, tabId: 7 }), { ok: true }, "another vault is open: nothing is known, and it is no error");
  const reply = await ask("clip", clip({ vault: other.id }), "op-1");
  assert.equal(reply.result.waiting, true);
  assert.equal(state.icon.some(([name, details]) => name === "icon" && /locked/.test(details.path[16])), false);
  const open = await ask("open", { view: "feeds", vault: other.id });
  assert.match(open.error.message, /another vault open/);
});

test("the default vault being locked shows on the icon after the app was asked", async (t) => {
  const { ask, state } = worker(t, { vaults: [{ ...company, open: true }, { ...personal, open: false }] });
  assert.deepEqual(state.icon, [], "nothing is shown before anything talked to the app");
  await ask("vaults");
  assert.deepEqual(state.icon.find(([name]) => name === "icon"), ["icon", { path: { 16: "icons/locked-16.png", 32: "icons/locked-32.png" } }]);
});

test("partial coverage reaches the picker but is never cached", async (t) => {
  for (const encryptedPercent of [0, 46, 100]) {
    const { ask, state } = worker(t, { vaults: [{ ...personal, encryption: "partial", encryptedPercent }] });
    const { result } = await ask("vaults");
    assert.equal(result.vaults[0].encryptedPercent, encryptedPercent);
    assert.doesNotMatch(JSON.stringify(state.local), /encryptedPercent|partial/);
  }
});

test("answers that break the contract are refused", async (t) => {
  for (const vaults of [
    [{ ...personal, encryption: "none" }], [{ ...personal, encrypted: false, encryption: "full" }],
    [{ ...personal, encryption: "other" }], [{ ...personal, encryptedPercent: 20 }],
    [{ ...personal, encryption: "full", encryptedPercent: 100 }],
    ...[-1, 101, 1.5, "40", null].map(encryptedPercent => [{ ...personal, encryption: "partial", encryptedPercent }]),
    [{ ...personal, id: "not-a-uuid" }], [personal, { ...personal }], [{ ...personal, encrypted: false, locked: true }],
    [{ ...personal, name: "" }], [{ ...personal, name: "x".repeat(121) }], [{ ...personal, waiting: -1 }], [personal, { ...company, open: true }],
  ]) {
    const { ask } = worker(t, { vaults });
    const reply = await ask("vaults");
    assert.equal(reply.error?.kind, "invalid_response", JSON.stringify(vaults).slice(0, 80));
  }
  const { ask } = worker(t, { vaults: [personal], features: ["vaults", "everything"] });
  assert.equal((await ask("vaults")).error?.kind, "invalid_response");
});

test("pages wait in the browser's memory, five at most, and are sent once", async (t) => {
  const { ask, state, sent } = worker(t, { online: false, local: { settings: { vaults: [{ id: personal.id, name: "Personal" }] } } });
  for (let i = 0; i < 5; i++) assert.equal((await ask("queue", clip({ title: `Page ${i}` }), `op-${i}`)).ok, true);
  assert.equal((await ask("queue", clip({ title: "Page 0" }), "op-0")).ok, true, "the same page twice is one waiting page");
  const full = await ask("queue", clip({ title: "One more" }), "op-9");
  assert.equal(full.error.kind, "waiting_full");
  assert.match(full.error.message, /No more pages can wait/);
  assert.equal((await ask("queue", clip({ markdown: "" }), "op-x")).error.kind, "invalid_request", "a waiting page is checked like a save");
  assert.deepEqual((await ask("waiting")).result.map(({ title, vaultName }) => [title, vaultName]), Array.from({ length: 5 }, (_, i) => [`Page ${i}`, "Personal"]));
  assert.equal(state.local.waiting, undefined);
  assert.equal(sent("clip.save").length, 0);

  assert.deepEqual(await ask("flush").then(({ result }) => [result.saved, result.waiting.length]), [0, 5], "still not running: all stay");
  await ask("waiting.drop", { opId: "op-4" });
  state.online = true;
  state.vaults = [personal];
  const done = await ask("flush");
  assert.deepEqual([done.result.saved, done.result.waiting], [4, []]);
  assert.deepEqual(sent("clip.save").map(({ requestId, vaultId }) => [requestId, vaultId]).slice(-4), [0, 1, 2, 3].map((i) => [`op-${i}`, personal.id]));
  assert.equal(state.session.lastOperation, undefined, "a page that waited is not mistaken for the save of the page on screen");
  assert.equal((await ask("flush")).result.saved, 0);
  assert.equal(sent("clip.save").filter(({ requestId }) => requestId === "op-0").length <= 2, true);
});

test("a waiting page the app refuses stays, for the owner to see", async (t) => {
  const { ask, state } = worker(t, { online: false, local: { settings: { vaults: [{ id: personal.id, name: "Personal" }] } } });
  await ask("queue", clip(), "op-1");
  state.online = true;
  state.vaults = [personal];
  state.saveError = { code: "vault_read_only", message: "The vault is read-only." };
  assert.deepEqual(await ask("flush").then(({ result }) => [result.saved, result.waiting.length]), [0, 1]);
});

test("a page's feed number is one number, from our own script in a tab's top frame, and only when turned on", async (t) => {
  const { deliver, state, chrome } = worker(t, { local: { settings: { detect: true } }, granted: true });
  const page = { id: chrome.runtime.id, tab: { id: 12 }, frameId: 0, url: "https://news.example/", origin: "https://news.example" };
  const badges = () => state.icon.filter(([name]) => name === "badge").map(([, details]) => details);
  assert.equal(await deliver(2, page), "no reply");
  await delay(30);
  assert.deepEqual(badges(), [{ tabId: 12, text: "2" }]);
  assert.deepEqual(state.icon.filter(([name]) => name === "title").at(-1), ["title", { tabId: 12, title: "ClipCatcher: 2 feeds on this page" }]);
  await deliver(0, page);
  await delay(30);
  assert.deepEqual(badges().at(-1), { tabId: 12, text: null }, "no feed takes the number away");
  const before = state.icon.length;
  for (const [message, from] of [
    [100, page], [-1, page], [1.5, page], ["3", page], [{ count: 3 }, page], [null, page], [[3], page], [NaN, page],
    [3, { ...page, frameId: 4 }], [3, { ...page, id: "anotherextensionanotherextension" }], [3, { ...page, tab: undefined }],
    [{ kind: "clip", payload: {} }, page], [{ kind: "vaults" }, page], [{ kind: "status" }, page],
  ]) {
    const reply = await deliver(message, from);
    assert.equal(reply === "no reply" || reply.error?.message === "rejected message from untrusted sender", true, JSON.stringify(message));
  }
  await delay(30);
  assert.equal(state.icon.length, before, "nothing else changes the icon");
  assert.equal(state.native.length, 0, "and a page can never make the extension talk to the app");

  const off = worker(t, { local: { settings: { detect: false } } });
  await off.deliver(2, page);
  await delay(30);
  assert.deepEqual(off.state.icon, [], "turned off, a number is dropped");
});

test("the settings page may test the connection and open the app, and nothing else", async (t) => {
  const { deliver, chrome, state } = worker(t, { vaults: [personal] });
  const origin = `chrome-extension://${chrome.runtime.id}`;
  const settings = { id: chrome.runtime.id, origin, url: origin + "/options.html", tab: { id: 9 }, frameId: 0 };
  assert.equal((await deliver({ kind: "vaults" }, settings)).result.connected, true);
  assert.equal((await deliver({ kind: "open" }, settings)).ok, true);
  for (const message of [{ kind: "clip", opId: "a", payload: clip() }, { kind: "folders" }, { kind: "lookup", payload: { url: "https://a.example/", feedUrls: [] } },
    { kind: "flush" }, { kind: "queue", opId: "a", payload: clip() }, { kind: "open", payload: { view: "clip", itemId: "x" } }, { kind: "detect", payload: { tabId: 7, url: state.url } }]) {
    assert.equal((await deliver(message, settings)).error?.message, "rejected message from untrusted sender", message.kind);
  }
  for (const from of [{ ...settings, url: origin + "/options.html.evil" }, { ...settings, url: "https://evil.example/options.html" }, { ...settings, id: "other" },
    { ...settings, frameId: 3 }, { ...settings, origin: "https://evil.example" }, { ...settings, url: origin + "/popup.html" }]) {
    assert.equal((await deliver({ kind: "vaults" }, from)).error?.message, "rejected message from untrusted sender", from.url);
  }
});

test("taking the permission away in the browser turns the feed number off", async (t) => {
  const { chrome, state, deliver } = worker(t, { local: { settings: { detect: true } }, granted: true,
    scripts: [{ id: "feed-count", js: ["dist/feed-count.js"] }] });
  await deliver({ kind: "status" });
  state.granted = false;
  chrome.permissions.onRemoved.fire({ origins: ["https://*/*"] });
  await delay(60);
  assert.equal(state.local.settings.detect, false);
  assert.deepEqual(state.scripts, []);
  assert.deepEqual(state.icon.filter(([name]) => name === "badge").at(-1), ["badge", { tabId: 7, text: null }], "every number goes");
});

test("a page that changes its address without loading is counted again, only when turned on", async (t) => {
  const on = worker(t, { local: { settings: { detect: true } }, granted: true });
  await on.deliver({ kind: "status" });
  on.chrome.tabs.onUpdated.fire(7, { url: "https://app.example/next" });
  on.chrome.tabs.onUpdated.fire(7, { status: "complete" });
  on.chrome.tabs.onUpdated.fire(7, { status: "loading" });
  on.chrome.tabs.onUpdated.fire(7, { title: "New title" });
  await delay(60);
  assert.equal(on.state.counted, 2, "a new address and a finished load are counted; other changes are not");
  const off = worker(t);
  await off.deliver({ kind: "status" });
  off.chrome.tabs.onUpdated.fire(7, { url: "https://app.example/next" });
  await delay(60);
  assert.equal(off.state.counted, undefined);
});

test("concurrent storage changes preserve other windows' writes", async (t) => {
  worker(t);
  const { addWaiting, dropWaiting, readWaiting, rememberSave, readVault } = await import("../dist/memory.js");
  const { writeSettings, readSettings } = await import("../dist/settings.js");
  const add = (opId) => addWaiting({ opId, payload: clip() });
  await add("old");
  await Promise.all([add("a"), add("b"), dropWaiting("old")]);
  assert.deepEqual((await readWaiting()).map(x => x.opId).sort(), ["a", "b"]);
  await Promise.all([rememberSave("a", "1", "A", false), rememberSave("b", "2", "B", false)]);
  assert.equal((await readVault("a")).folder, "A");
  await Promise.all([writeSettings({ theme: "dark" }), writeSettings({ detect: true })]);
  assert.equal((await readSettings()).theme, "dark");
});

test("a second window cannot overwrite an outstanding save", async (t) => {
  const { ask, state } = worker(t, { vaults: [personal] });
  await ask("vaults");
  await ask("clip", clip(), "first");
  await ask("clip", clip({ tabId: 8 }), "second");
  assert.deepEqual(Object.values(state.session).map(x => x.opId).filter(Boolean).sort(), ["first", "second"]);
});

test("round two omits rejected optional metadata at the worker boundary", async t => {
  const { ask, sent } = worker(t, { vaults:[personal], features:["vaults","pageMetadata"] });
  const reply = await ask("clip",clip({site:"café.news", author:"Sam Lee",lang:"!",published:"bad"}),"metadata");
  assert.equal(reply.result?.ok,true);
  const [save] = sent("clip.save");
  assert.equal(save.author,"Sam Lee");
  assert.equal(save.site,undefined);
  assert.equal(save.lang,undefined);
});

test("round two compacts completed captures and expires abandoned operations", async t => {
  const old = {kind:"clip",opId:"old",payload:clip({markdown:"x".repeat(300000)})};
  const { ask, state } = worker(t, { vaults:[personal], session:{"operation:old":old} });
  for(let i=0;i<20;i++) {
    const reply = await ask("clip",clip({tabId:i,markdown:"x".repeat(300000)}),"large-"+i);
    assert.equal(reply.result?.ok,true);
  }
  assert.equal(!!state.session["operation:old"],false);
  assert.ok(JSON.stringify(state.session).length<50000);
  assert.equal(state.session["operation:large-19"].payload.vault,personal.id);
});

test("round two retries an unknown operation with its original ID", async t => {
  const action = {kind:"clip",opId:"original",payload:clip()};
  const { ask, sent } = worker(t,{vaults:[personal],session:{"operation:original":action}});
  const reply = await ask("operation.status",{opId:"original"});
  assert.equal(reply.result?.ok,true);
  assert.deepEqual(sent("clip.save").map(p=>p.requestId),["original"]);
});

test("final bridge claims each waiting clip only when sending", async t => {
  const {ask,chrome,sent} = worker(t,{vaults:[personal]});
  await ask("queue",clip(),"first");
  await ask("queue",clip({tabId:8}),"second");
  const send = chrome.runtime.sendNativeMessage;
  let release;
  const started = new Promise(resolve => {
    chrome.runtime.sendNativeMessage = (host,msg,cb) => {
      if (msg.type!=="clip.save" || msg.payload.requestId!=="first") return send(host,msg,cb);
      release = () => send(host,msg,cb);
      resolve();
    };
  });
  const flushing = ask("flush");
  await started;
  const first = await ask("waiting.drop",{opId:"first"});
  const second = await ask("waiting.drop",{opId:"second"});
  release();
  await flushing;
  assert.deepEqual(sent("clip.save").map(p=>p.requestId),["first"]);
  assert.equal(second.ok,true);
  assert.equal(first.error.kind,"sending");
});
