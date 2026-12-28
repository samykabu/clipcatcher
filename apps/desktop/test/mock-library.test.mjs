// The mock backend behaves like a library: clips, folders, articles, search and the quick switcher.
import assert from "node:assert/strict";
import test from "node:test";
import { call, listen } from "../src/api/client.ts";
import { installMock, manualClock } from "../src/mock/index.ts";

const FEATURED = "Your files should outlive the app";

async function start(switches = {}) {
  const clock = manualClock();
  globalThis.window = {};
  const mock = installMock(globalThis.window, { clock, switches, switchMs: 0 });
  const vaultId = (await call("session_get", {})).vault?.id;
  return { mock, clock, vaultId };
}

async function rejection(promise) {
  try {
    await promise;
  } catch (error) {
    return error;
  }
  assert.fail("the call should have been rejected");
}

async function allClips(vaultId, query) {
  const out = [];
  let cursor = null;
  do {
    const page = await call("clips_page", { vaultId, query, cursor, limit: 200 });
    out.push(...page.items);
    cursor = page.nextCursor;
  } while (cursor !== null);
  return out;
}

const sorted = (list, compare) => list.every((item, i) => i === 0 || compare(list[i - 1], item) <= 0);

test("search inside a folder: every word must match", async () => {
  const { vaultId } = await start();
  const folder = "Engineering/Local-first";
  const all = await call("clips_page", { vaultId, query: { folder } });
  const one = await call("clips_page", { vaultId, query: { folder, search: "outlive" } });
  const two = await call("clips_page", { vaultId, query: { folder, search: "files outlive" } });
  const none = await call("clips_page", { vaultId, query: { folder, search: "files zzzunknownzzz" } });
  assert.ok(one.total > 0 && one.total < all.total);
  assert.ok(two.total > 0 && two.total <= one.total);
  assert.equal(none.total, 0);
  for (const clip of two.items) {
    const text = `${clip.title} ${clip.excerpt} ${clip.tags.join(" ")}`.toLowerCase();
    assert.ok(text.includes("files") && text.includes("outlive"), clip.title);
    assert.ok(clip.folder === folder || clip.folder.startsWith(`${folder}/`));
  }
  assert.ok(two.items.some((clip) => clip.title === FEATURED));
  assert.equal(two.counts.all, two.counts.read + two.counts.unread);
});

test("each sort gives its order, and the same clips", async () => {
  const { vaultId } = await start();
  const folder = "Engineering";
  const byNew = await allClips(vaultId, { folder, sort: "new" });
  const ids = byNew.map((c) => c.id).sort();
  assert.ok(byNew.length > 10);
  assert.ok(sorted(byNew, (a, b) => b.savedAt - a.savedAt));
  const checks = {
    old: (a, b) => a.savedAt - b.savedAt,
    title: (a, b) => a.title.localeCompare(b.title, "en"),
    minutes: (a, b) => a.minutes - b.minutes,
    source: (a, b) => (a.site ?? "\uffff").localeCompare(b.site ?? "\uffff", "en"),
  };
  for (const [sort, compare] of Object.entries(checks)) {
    const list = await allClips(vaultId, { folder, sort });
    assert.ok(sorted(list, compare), `sort ${sort}`);
    assert.deepEqual(list.map((c) => c.id).sort(), ids, `sort ${sort} keeps the clips`);
  }
  const defaults = await call("clips_page", { vaultId, query: { folder } });
  assert.deepEqual(defaults.items.map((c) => c.id), byNew.slice(0, 30).map((c) => c.id), "new is the default");
});

test("board columns and timeline days add up to the total", async () => {
  const { vaultId } = await start();
  const total = (await call("clips_page", { vaultId, query: {} })).total;
  for (const by of ["folder", "category", "source", "status", "date"]) {
    const groups = await call("clips_groups", { vaultId, query: {}, by });
    assert.ok(groups.length > 1, by);
    assert.equal(groups.reduce((n, g) => n + g.clips, 0), total, `groups by ${by}`);
    assert.equal(new Set(groups.map((g) => g.key)).size, groups.length, `keys by ${by}`);
    const first = groups[0];
    const page = await call("clips_page", { vaultId, query: { group: { by, key: first.key } } });
    assert.equal(page.total, first.clips, `one group by ${by}`);
  }
  const days = await call("clips_groups", { vaultId, query: {}, by: "date" });
  for (const g of days) assert.ok(["today", "yesterday", "this_week", "last_week", "earlier"].includes(g.key));
  const unread = await call("clips_groups", { vaultId, query: { status: "unread" }, by: "folder" });
  const page = await call("clips_page", { vaultId, query: { status: "unread" } });
  assert.equal(unread.reduce((n, g) => n + g.clips, 0), page.total);
  assert.equal(page.counts.unread, page.total);
});

test("an Arabic clip reads right to left", async () => {
  const { vaultId } = await start();
  const page = await call("clips_page", { vaultId, query: { folder: "عربي" } });
  assert.ok(page.total > 0);
  for (const clip of page.items) assert.equal(clip.rtl, true, clip.title);
  const doc = await call("clip_get", { vaultId, id: page.items[0].id });
  assert.equal(doc.rtl, true);
  assert.match(doc.markdown, /[\u0600-\u06ff]/);
  const english = await call("clips_page", { vaultId, query: { folder: "Engineering/Rust" } });
  assert.equal(english.items[0].rtl, false);
});

test("saving with a stale revision is a conflict and changes nothing", async () => {
  const { vaultId } = await start();
  const id = (await call("clip_by_title", { vaultId, title: FEATURED })).id;
  const doc = await call("clip_get", { vaultId, id });
  const saved = await call("clip_save", { vaultId, id, expectedRevision: doc.revision, markdown: `${doc.markdown}\nOne more line.\n` });
  assert.notEqual(saved.revision.contentHash, doc.revision.contentHash);
  assert.match(saved.revision.contentHash, /^[0-9a-f]{64}$/);

  const error = await rejection(call("clip_save", { vaultId, id, expectedRevision: doc.revision, markdown: "Lost update" }));
  assert.equal(error.code, "conflict");
  assert.deepEqual(error.detail, { kind: "conflict", revision: saved.revision });
  const after = await call("clip_get", { vaultId, id });
  assert.match(after.markdown, /One more line\./);
  assert.deepEqual(after.revision, saved.revision);
});

test("renaming a clip changes its path and the links that named it", async () => {
  const { vaultId } = await start();
  const events = [];
  await listen("vault-data-changed", (payload) => events.push(payload));
  const id = (await call("clip_by_title", { vaultId, title: FEATURED })).id;
  const doc = await call("clip_get", { vaultId, id });
  const linksBefore = await call("clip_links", { vaultId, id });
  const saved = await call("clip_save", { vaultId, id, expectedRevision: doc.revision, properties: { title: "Files first, apps second" } });
  assert.notEqual(saved.relativePath, doc.relativePath);
  assert.match(saved.relativePath, /files-first-apps-second\.md\.age$/);
  assert.equal(saved.relinked, linksBefore.to.length);
  const after = await call("clip_get", { vaultId, id });
  assert.equal(after.properties.title, "Files first, apps second");
  assert.equal(after.relativePath, saved.relativePath);
  assert.equal((await call("clip_links", { vaultId, id })).to.length, linksBefore.to.length);
  assert.equal(await call("clip_by_title", { vaultId, title: FEATURED }), null);
  const last = events.at(-1);
  assert.ok(last.kinds.includes("clips"));
  assert.ok(last.clipIds.includes(id));
  assert.equal(last.generation, (await call("session_get", {})).generation);
});

test("deleted clips go, and come back with undo", async () => {
  const { vaultId, clock } = await start();
  const before = await call("clips_page", { vaultId, query: { folder: "Inbox" } });
  const ids = before.items.slice(0, 3).map((c) => c.id);
  const result = await call("clips_remove", { vaultId, ids });
  assert.equal(result.deleted, 3);
  assert.deepEqual(result.failed, []);
  assert.ok(result.undo.expiresAt > clock.now() / 1000);
  assert.equal((await call("clips_page", { vaultId, query: { folder: "Inbox" } })).total, before.total - 3);
  assert.equal((await rejection(call("clip_get", { vaultId, id: ids[0] }))).code, "not_found");

  assert.deepEqual(await call("clips_remove_undo", { vaultId, token: result.undo.token }), { restored: 3 });
  assert.equal((await call("clips_page", { vaultId, query: { folder: "Inbox" } })).total, before.total);
  assert.equal((await call("clip_get", { vaultId, id: ids[0] })).id, ids[0]);
  assert.equal((await rejection(call("clips_remove_undo", { vaultId, token: result.undo.token }))).code, "not_found", "an undo works once");
});

test("articles by scope: all, later, starred, one feed, one category", async () => {
  const { vaultId } = await start();
  const feeds = await call("feeds_list", { vaultId });
  const counts = await call("feeds_counts", { vaultId });
  const page = (scope, status) => call("articles_page", { vaultId, query: { scope, status } });

  const all = await page({ kind: "all" });
  assert.equal(all.total, feeds.reduce((n, f) => n + f.total, 0));
  assert.equal((await page({ kind: "all" }, "unread")).total, counts.unread);
  assert.equal(counts.unread, feeds.reduce((n, f) => n + f.unread, 0));

  const later = await page({ kind: "later" });
  assert.equal(later.total, counts.later);
  assert.ok(later.items.every((a) => a.later));
  const starred = await page({ kind: "starred" });
  assert.equal(starred.total, counts.starred);
  assert.ok(starred.items.every((a) => a.starred));

  const feed = feeds.find((f) => f.total > 0);
  const ofFeed = await page({ kind: "feed", id: feed.id });
  assert.equal(ofFeed.total, feed.total);
  assert.ok(ofFeed.items.every((a) => a.feedId === feed.id));

  const inCategory = feeds.filter((f) => f.categoryId === feed.categoryId);
  const ofCategory = await page({ kind: "category", id: feed.categoryId });
  assert.equal(ofCategory.total, inCategory.reduce((n, f) => n + f.total, 0));

  const groups = await call("articles_groups", { vaultId, query: { scope: { kind: "all" } }, by: "feed" });
  assert.equal(groups.reduce((n, g) => n + g.articles, 0), all.total);
  assert.ok(feeds.some((f) => f.rtl), "one feed is Arabic");
});

test("mark all read in one feed, then undo", async () => {
  const { vaultId } = await start();
  const seen = [];
  await listen("feeds-counts", (payload) => seen.push(payload.counts.unread));
  const feeds = await call("feeds_list", { vaultId });
  const feed = feeds.find((f) => f.unread > 1);
  const before = await call("feeds_counts", { vaultId });

  const marked = await call("articles_mark_all", { vaultId, scope: { kind: "feed", id: feed.id } });
  assert.equal(marked.changed, feed.unread);
  assert.equal((await call("feeds_counts", { vaultId })).unread, before.unread - feed.unread);
  assert.equal((await call("feeds_list", { vaultId })).find((f) => f.id === feed.id).unread, 0);
  assert.equal(seen.at(-1), before.unread - feed.unread);

  assert.deepEqual(await call("articles_mark_undo", { vaultId, token: marked.undo.token }), { changed: feed.unread });
  assert.equal((await call("feeds_counts", { vaultId })).unread, before.unread);
  assert.equal(seen.at(-1), before.unread);
});

test("search words: tag, folder, feed, is, in", async () => {
  const { vaultId } = await start();
  const find = (text, scope) => call("search_page", { vaultId, text, scope });

  const tagged = await find("tag:local-first");
  assert.ok(tagged.clips > 0);
  assert.equal(tagged.articles, 0);
  assert.equal(tagged.total, tagged.clips);
  assert.deepEqual(tagged.words, [{ key: "tag", value: "local-first", valid: true }]);
  assert.ok(tagged.items.every((hit) => hit.kind === "clip" && hit.tags.includes("local-first")));
  assert.equal(tagged.items.length, Math.min(20, tagged.total), "20 at a time");

  const inFolder = await find("folder:Engineering/Rust");
  assert.ok(inFolder.clips > 0);
  assert.ok(inFolder.items.every((hit) => hit.place === "Engineering/Rust"));
  const both = await find("tag:local-first folder:Engineering/Rust");
  assert.ok(both.clips <= Math.min(tagged.clips, inFolder.clips));

  const feed = (await call("feeds_list", { vaultId })).find((f) => f.total > 0);
  const ofFeed = await find(`feed:"${feed.title}" in:articles`);
  assert.equal(ofFeed.articles, feed.total);
  assert.equal(ofFeed.clips, 0);
  assert.ok(ofFeed.items.every((hit) => hit.kind === "article" && hit.place === feed.title));

  const unreadClips = await find("is:unread in:clips");
  assert.equal(unreadClips.clips, (await call("clips_page", { vaultId, query: {} })).counts.unread);
  assert.equal(unreadClips.articles, 0);
  assert.ok(unreadClips.items.every((hit) => hit.read === false));

  const odd = await find("is:blue files");
  assert.deepEqual(odd.words, [{ key: "is", value: "blue", valid: false }]);
  assert.equal(odd.total, (await find("files")).total, "a word that means nothing is ignored");

  const everything = await find("files");
  assert.ok(everything.clips > 0 && everything.articles >= 0);
  assert.equal(everything.total, everything.clips + everything.articles);
  assert.equal((await find("files", "clips")).total, everything.clips);
  assert.equal((await find("files", "articles")).total, everything.articles);
  assert.equal(everything.items[0].kind, "clip", "clips come first");

  const second = await call("search_page", { vaultId, text: "files", cursor: everything.nextCursor });
  assert.ok(!second.items.some((hit) => everything.items.some((first) => first.id === hit.id)));
  assert.equal((await rejection(call("search_page", { vaultId, text: "notes", cursor: everything.nextCursor }))).code, "stale_cursor");

  const help = await call("search_words", { vaultId });
  assert.deepEqual(help.map((h) => h.key), ["tag", "folder", "feed", "is", "in", "phrase"]);
  assert.ok(help[0].values.includes("local-first"));
  assert.match(help[0].example, /^tag:/);
});

test("a quoted phrase matches as a whole, and the matches are marked", async () => {
  const { vaultId } = await start();
  const phrase = await call("search_page", { vaultId, text: "\"outlive the app\"" });
  assert.deepEqual(phrase.words, [{ key: "phrase", value: "outlive the app", valid: true }]);
  assert.ok(phrase.total > 0);
  const hit = phrase.items.find((item) => item.title.map((s) => s.text).join("") === FEATURED);
  assert.ok(hit, "the featured clip is found");
  assert.deepEqual(hit.title, [{ text: "Your files should ", hit: false }, { text: "outlive the app", hit: true }]);
  for (const item of phrase.items) {
    const marked = [...item.title, ...item.snippet].filter((s) => s.hit);
    assert.ok(marked.length > 0, "every hit shows where it matched");
    assert.ok(marked.every((s) => s.text.toLowerCase() === "outlive the app"));
    assert.ok(item.snippet.map((s) => s.text).join("").length <= 172);
  }
  const loose = await call("search_page", { vaultId, text: "app outlive" });
  assert.ok(loose.total >= phrase.total);
  assert.equal((await call("search_page", { vaultId, text: "\"app the outlive\"" })).total, 0);
  assert.equal((await call("search_page", { vaultId, text: "   " })).total, 0);
});

test("the quick switcher shows recent things, then finds by title", async () => {
  const { vaultId } = await start();
  const recent = await call("switcher_find", { vaultId, text: "" });
  assert.equal(recent[0].title, FEATURED);
  assert.ok(recent.some((item) => item.kind === "folder"));
  assert.ok(recent.some((item) => item.kind === "canvas"));
  assert.ok(recent.some((item) => item.rtl));

  const found = await call("switcher_find", { vaultId, text: "local", limit: 50 });
  assert.ok(found.some((item) => item.kind === "folder" && item.id === "Engineering/Local-first"));
  assert.ok(found.every((item) => item.title.toLowerCase().includes("local")));
  const kinds = new Set((await call("switcher_find", { vaultId, text: "a", limit: 50 })).map((item) => item.kind));
  assert.ok(kinds.has("clip") || kinds.has("folder"));
  assert.equal((await call("switcher_find", { vaultId, text: "files outlive", limit: 3 }))[0].title, FEATURED);
  assert.ok((await call("switcher_find", { vaultId, text: "e", limit: 3 })).length <= 3);
  assert.ok((await call("switcher_find", { vaultId, text: "Reading plan" })).some((item) => item.kind === "note"));
  assert.ok((await call("switcher_find", { vaultId, text: "By folder" })).some((item) => item.kind === "view"));

  // Opening a clip puts it first.
  const other = (await call("clips_page", { vaultId, query: { folder: "Design" } })).items[0];
  await call("clip_get", { vaultId, id: other.id });
  assert.equal((await call("switcher_find", { vaultId, text: "" }))[0].id, other.id);
});

test("screen protection is opt-in and folder and clip moves use one-shot undo", async () => {
  const { vaultId } = await start();
  assert.equal((await call("app_settings_get", {})).contentProtection, false);
  assert.equal((await call("app_settings_set", { change: { contentProtection: true } })).contentProtection, true);
  const path = "Test folder";
  const tree = await call("folder_add", { vaultId, path });
  const id = (await call("clips_page", { vaultId, query: {} })).items[0].id;
  const result = await call("clips_move_to", { vaultId, ids: [id], folder: path });
  const undo = token => call("clips_remove_undo", { vaultId, token });
  assert.equal((await undo(result.undo.token)).restored, 1);
  assert.equal((await rejection(undo(result.undo.token))).code, "not_found");
  await call("folder_add", { vaultId, path: "Unrelated" });
  await undo(tree.undo.token);
  assert.ok((await call("folders_tree", { vaultId })).folders.some(f => f.path === "Unrelated"));
  assert.ok(!(await call("folders_tree", { vaultId })).folders.some(f => f.path === path));
});

test("saved searches: kept per vault, newest first, no doubles, at most 50, gone with the lock", async () => {
  const { vaultId, clock } = await start();
  assert.deepEqual(await call("searches_list", { vaultId }), []);
  await call("search_save", { vaultId, text: "  tag:rust file ", scope: "clips" });
  await clock.advance(1000);
  let list = await call("search_save", { vaultId, text: "is:unread", scope: "articles" });
  assert.deepEqual(list.map((s) => [s.text, s.scope]), [["is:unread", "articles"], ["tag:rust file", "clips"]]);
  assert.ok(list.every((s) => typeof s.id === "string" && s.id && Number.isInteger(s.savedAt)));
  list = await call("search_save", { vaultId, text: "TAG:RUST FILE", scope: "clips" });
  assert.equal(list.length, 2, "the same search is not kept twice");
  assert.equal((await call("search_save", { vaultId, text: "tag:rust file", scope: "everything" })).length, 3, "another place to look is another search");
  assert.equal((await rejection(call("search_save", { vaultId, text: "   ", scope: "clips" }))).code, "invalid_input");
  assert.equal((await rejection(call("search_save", { vaultId, text: "x".repeat(401), scope: "clips" }))).code, "invalid_input");
  assert.equal((await rejection(call("search_save", { vaultId, text: "file", scope: "nowhere" }))).code, "invalid_input");
  list = await call("search_delete", { vaultId, id: list.at(-1).id });
  assert.deepEqual(list.map((s) => s.text), ["tag:rust file", "is:unread"]);
  assert.equal((await rejection(call("search_delete", { vaultId, id: "no-such" }))).code, "not_found");
  for (let i = 0; i < 48; i++) await call("search_save", { vaultId, text: "search " + i, scope: "everything" });
  assert.equal((await rejection(call("search_save", { vaultId, text: "one too many", scope: "everything" }))).code, "conflict");
  // Another vault has its own list; a locked vault answers nothing.
  const vaults = await call("vaults_list", {});
  const company = vaults.find((v) => v.name === "Company");
  await call("vault_open", { vaultId: company.id });
  assert.deepEqual(await call("searches_list", { vaultId: company.id }), []);
  assert.equal((await rejection(call("searches_list", { vaultId }))).code, "vault_changed");
  await call("vault_open", { vaultId });
  await call("vault_lock", { vaultId });
  assert.equal((await rejection(call("searches_list", { vaultId }))).code, "vault_locked");
  assert.equal((await rejection(call("search_save", { vaultId, text: "file", scope: "clips" }))).code, "vault_locked");
});

test("a new vault starts as the hub makes it: five views, no folders, clips at the top", async () => {
  await start();
  const made = await call("vault_add", { path: "D:\\made-up\\Fresh", name: "Fresh" });
  await call("vault_open", { vaultId: made.id });
  const vaultId = made.id;
  const views = await call("views_list", { vaultId, kind: "clips" });
  assert.deepEqual(views.map((v) => [v.id, v.name, v.layout]), [["all-clips", "All clips", "cards"], ["by-folder", "By folder", "board"],
    ["table", "Table", "table"], ["saved-by-day", "Saved by day", "timeline"], ["to-file", "To file", "cards"]]);
  assert.deepEqual(views.map((v) => v.order), [0, 1, 2, 3, 4]);
  assert.equal(views[1].group, "folder");
  assert.equal(views[2].sort, "title");
  assert.equal(views[4].flag, "to_file");
  assert.deepEqual(await call("views_list", { vaultId, kind: "articles" }), [], "the reader's view is made when it is first arranged");
  const tree = await call("folders_tree", { vaultId });
  assert.deepEqual([tree.folders, tree.defaultFolder, tree.clips], [[], "", 0]);
  const settings = await call("vault_settings_get", { vaultId });
  assert.deepEqual([settings.defaultFolder, settings.keepPictures, settings.articleLayout, settings.learnFromReading, settings.feedsUnreadOnly], ["", true, "list", false, true]);
  assert.deepEqual((await call("canvases_list", { vaultId })).map((c) => c.generated), [true], "only the canvas the app makes itself");
  assert.deepEqual(await call("categories_list", { vaultId }), []);

  // A clip saved to the top of the vault is reached through "All clips".
  const note = await call("clip_create", { vaultId, title: "First note", markdown: "text" });
  assert.equal(note.folder, "");
  assert.deepEqual((await call("clips_page", { vaultId, query: {}, limit: 30 })).items.map((c) => c.title), ["First note"]);

  // Deleting a view sticks; "All clips" stays, and a name is used once.
  await call("view_delete", { vaultId, id: "table" });
  assert.deepEqual((await call("views_list", { vaultId, kind: "clips" })).map((v) => v.id), ["all-clips", "by-folder", "saved-by-day", "to-file"]);
  assert.equal((await rejection(call("view_delete", { vaultId, id: "all-clips" }))).code, "conflict");
  assert.equal((await rejection(call("view_save", { vaultId, view: { ...views[1], id: undefined, name: "by FOLDER" } }))).code, "already_exists");
});

test("clips saved in the same second follow their titles, numbers by value, in every page", async () => {
  const { vaultId } = await start();
  const made = await call("vault_add", { path: "D:\\made-up\\Ties", name: "Ties" });
  await call("vault_open", { vaultId: made.id });
  for (const n of [34, 32, 33, 28, 4, 100]) await call("clip_create", { vaultId: made.id, title: `Notebook ${n}`, markdown: "x" });
  const titles = async (sort) => (await allPaged(made.id, { sort }, 2)).map((c) => c.title.replace("Notebook ", ""));
  assert.deepEqual(await titles("new"), ["4", "28", "32", "33", "34", "100"]);
  assert.deepEqual(await titles("old"), ["4", "28", "32", "33", "34", "100"]);
  assert.deepEqual(await titles("title"), ["4", "28", "32", "33", "34", "100"]);
  assert.ok(vaultId);
});

async function allPaged(vaultId, query, limit) {
  const out = [];
  let cursor = null;
  do { const page = await call("clips_page", { vaultId, query, cursor, limit }); out.push(...page.items); cursor = page.nextCursor; } while (cursor !== null);
  return out;
}

test("the window's layout is kept with the vault and is not seen from another one", async () => {
  const { vaultId } = await start();
  assert.deepEqual(await call("layout_get", { vaultId }), { layout: null });
  const layout = { v: 1, panes: [{ tabs: [{ id: "t1", title: "ملفّاتك لك", hist: [], pos: 0 }] }] };
  assert.equal(await call("layout_set", { vaultId, layout }), null);
  layout.panes = [];
  assert.equal((await call("layout_get", { vaultId })).layout.panes.length, 1, "a copy is kept, not the window's own object");
  assert.equal((await rejection(call("layout_set", { vaultId, layout: [1] }))).code, "invalid_input");
  const company = (await call("vaults_list", {})).find((v) => v.name === "Company");
  await call("vault_open", { vaultId: company.id });
  assert.deepEqual(await call("layout_get", { vaultId: company.id }), { layout: null });
  assert.equal((await rejection(call("layout_get", { vaultId }))).code, "vault_changed");
  await call("vault_open", { vaultId });
  assert.equal((await call("layout_get", { vaultId })).layout.panes[0].tabs[0].title, "ملفّاتك لك");
  await call("layout_set", { vaultId, layout: null });
  assert.deepEqual(await call("layout_get", { vaultId }), { layout: null });
});

test("a canvas is deleted only at the revision that was named; without one, whatever its revision", async () => {
  const { vaultId } = await start();
  const made = await call("canvas_create", { vaultId, name: "Map (my changes)" });
  const canvas = { id: made.id, name: made.name, view: made.view, nodes: [{ id: "n1", type: "note", ref: null, x: 0, y: 0, w: 200, h: 90, text: "theirs" }], groups: [], edges: [] };
  const { revision } = await call("canvas_save", { vaultId, canvas, expectedRevision: made.revision });
  // The empty canvas that was made is another one by now.
  assert.equal((await rejection(call("canvas_delete", { vaultId, id: made.id, expectedRevision: made.revision }))).code, "conflict");
  assert.equal((await call("canvas_get", { vaultId, id: made.id })).nodes[0].text, "theirs", "nothing was deleted");
  assert.equal(await call("canvas_delete", { vaultId, id: made.id, expectedRevision: revision }), null);
  assert.equal((await rejection(call("canvas_get", { vaultId, id: made.id }))).code, "not_found");
  assert.equal((await rejection(call("canvas_delete", { vaultId, id: made.id, expectedRevision: revision }))).code, "not_found");
  // As before.
  const other = await call("canvas_create", { vaultId, name: "Board" });
  await call("canvas_save", { vaultId, canvas: { ...canvas, id: other.id, name: other.name }, expectedRevision: other.revision });
  assert.equal(await call("canvas_delete", { vaultId, id: other.id }), null);
  assert.equal((await rejection(call("canvas_get", { vaultId, id: other.id }))).code, "not_found");
});

test("renaming a canvas raises its revision, as in the hub: a delete that names the revision read before is refused", async () => {
  const { vaultId } = await start();
  const made = await call("canvas_create", { vaultId, name: "Map (my changes)" });
  const read = await call("canvas_get", { vaultId, id: made.id });
  // Renamed by hand between the look and the delete.
  await call("canvas_rename", { vaultId, id: made.id, name: "Mine now" });
  assert.equal((await call("canvas_get", { vaultId, id: made.id })).revision, read.revision + 1);
  assert.equal((await rejection(call("canvas_delete", { vaultId, id: made.id, expectedRevision: read.revision }))).code, "conflict");
  assert.equal((await call("canvas_get", { vaultId, id: made.id })).name, "Mine now", "the renamed canvas is still there");
  // And a save that names the old revision is refused too.
  const canvas = { id: made.id, name: "Mine now", view: read.view, nodes: [], groups: [], edges: [] };
  assert.equal((await rejection(call("canvas_save", { vaultId, canvas, expectedRevision: read.revision }))).code, "conflict");
});

test("Get pictures: web pictures are listed as remote, brought into the vault on request, and refused like any stale edit", async () => {
  const { vaultId } = await start();
  const text = "![one](https://pics.example/a.png) and ![again](<https://pics.example/a.png> \"t\")\n\n![gone](https://gone.invalid/b.png)\n\n[a link](https://pics.example/c.png)";
  const made = await call("clip_create", { vaultId, title: "Pictures to get", markdown: text });
  assert.deepEqual(made.attachments.map((a) => [a.target, a.remote, a.sizeBytes]), [["https://pics.example/a.png", true, 0], ["https://pics.example/a.png", true, 0], ["https://gone.invalid/b.png", true, 0]]);
  assert.equal(made.attachments[0].url, "http://picture.localhost/clip%3Ahttps%3A%2F%2Fpics.example%2Fa.png");
  const stale = await rejection(call("clip_pictures_get", { vaultId, id: made.id, expectedRevision: { ...made.revision, contentHash: "other" } }));
  assert.equal(stale.code, "conflict");
  const got = await call("clip_pictures_get", { vaultId, id: made.id, expectedRevision: made.revision });
  assert.deepEqual([got.kept, got.failed, got.left], [1, 1, 0]);
  const now = await call("clip_get", { vaultId, id: made.id });
  assert.deepEqual(now.revision, got.revision);
  const kept = now.attachments.find((a) => !a.remote).target;
  assert.equal(now.markdown, text.replaceAll("https://pics.example/a.png", kept));
  assert.deepEqual(now.attachments.filter((a) => a.remote).map((a) => a.target), ["https://gone.invalid/b.png"]);
  // again: nothing new, and the clip is not written
  const again = await call("clip_pictures_get", { vaultId, id: made.id, expectedRevision: now.revision });
  assert.deepEqual(again, { kept: 0, failed: 1, left: 0, revision: now.revision });
  // a Medium picture however it is written: by the extension now, by 0.1.0 (a link named after the file), escaped by other tools
  const m = "https://miro.medium.com/v2/resize:fit:1400/format:webp/";
  const forms = [`![](${m}1*Ab_C-d3.png)`, "*Image: [Lab](https://lab.example/n)*", `![two](${m}0*a\\(b\\)_c.png "t")`, `![](${m}1*a%28b%29_c.png)`,
    `![](<${m}1\\*q\\_r.png?q=20&amp;w=3>)`, `![](${m}1%2AAb_C.png)`, `  [1\\*old(x)\\_y.jpeg](${m}1*old\\(x\\)_y.jpeg)`, `See [z.png](${m}z.png) in the text.`];
  const medium = await call("clip_create", { vaultId, title: "Medium forms", markdown: forms.join("\n\n") });
  assert.deepEqual(medium.attachments.map((a) => a.target), ["1*Ab_C-d3.png", "0*a(b)_c.png", "1*a%28b%29_c.png", "1*q_r.png?q=20&w=3", "1%2AAb_C.png", "1*old(x)_y.jpeg"].map((name) => m + name));
  assert.equal((await call("clip_pictures_get", { vaultId, id: medium.id, expectedRevision: medium.revision })).kept, 6);
  const t = (await call("clip_get", { vaultId, id: medium.id }));
  const names = t.attachments.map((a) => a.target);
  assert.ok(t.attachments.every((a) => !a.remote));
  assert.equal(t.markdown, [`![](${names[0]})`, forms[1], `![two](${names[1]} "t")`, `![](${names[2]})`, `![](<${names[3]}>)`, `![](${names[4]})`, `  ![](${names[5]})`, forms[7]].join("\n\n"));
  // pictures switched off for the app: not by this way either
  await call("app_settings_set", { change: { pictures: false } });
  assert.equal((await rejection(call("clip_pictures_get", { vaultId, id: made.id, expectedRevision: now.revision }))).code, "unsupported");
});
