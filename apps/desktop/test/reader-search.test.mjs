// Search words, the ranking of the palette, and where saved searches are kept.
import assert from "node:assert/strict";
import { test } from "node:test";
import { addWord, hitRange, loadSaved, pieces, removeWord, sameSearch, score, wordText } from "../src/views/search/model.ts";

test("pieces keeps quoted values together", () => {
  assert.deepEqual(pieces('plain feed:"Field Notes" "two words" tag:rust'), ["plain", 'feed:"Field Notes"', '"two words"', "tag:rust"]);
  assert.deepEqual(pieces(""), []);
});
test("a search word is written with quotes only when it needs them", () => {
  assert.equal(wordText({ key: "tag", value: "rust" }), "tag:rust");
  assert.equal(wordText({ key: "feed", value: "Field Notes" }), 'feed:"Field Notes"');
  assert.equal(wordText({ key: "phrase", value: "plain text" }), '"plain text"');
});
test("adding a word: no doubles, and one of in: or is: replaces the other", () => {
  assert.equal(addWord("file", "tag:rust"), "file tag:rust");
  assert.equal(addWord("file tag:rust", "tag:rust"), "file tag:rust");
  assert.equal(addWord("file is:unread", "is:read"), "file is:read");
  assert.equal(addWord("in:clips file", "in:articles"), "file in:articles");
  assert.equal(addWord("tag:a", "tag:b"), "tag:a tag:b", "several tags are allowed");
});
test("removing a word takes exactly that word, quoted or not", () => {
  assert.equal(removeWord('file feed:"Field Notes" tag:rust', { key: "feed", value: "Field Notes" }), "file tag:rust");
  assert.equal(removeWord("file tag:rust", { key: "tag", value: "rust" }), "file");
  assert.equal(removeWord('file "plain text"', { key: "phrase", value: "plain text" }), "file");
  assert.equal(removeWord("file is:blue", { key: "is", value: "blue" }), "file");
});
test("ranking: a start of a word wins, letters in order still match, nonsense does not", () => {
  assert.ok(score("Mark all articles as read", "mark") > score("Open read later", "mark"));
  assert.ok(score("Check feeds now", "feeds") > 0);
  assert.ok(score("Mark all articles as read", "mar") > score("Manage categories", "mar"));
  assert.ok(score("Follow a feed", "flw") >= 0, "letters in order");
  assert.equal(score("Follow a feed", "zzz"), -1);
  assert.equal(score("Follow a feed", "feed zzz"), -1, "every word must fit");
  assert.equal(score("Anything", ""), 0);
  assert.ok(score("قائمة القراءة", "القراءة") > 0, "Arabic is matched as typed");
});
test("the bold part is where the typed text sits", () => {
  assert.deepEqual(hitRange("Check feeds now", "feed"), [6, 10]);
  assert.equal(hitRange("Check feeds now", "flw"), null);
  assert.equal(hitRange("Check feeds now", " "), null);
});
function fakeHub(first = []) {
  const kept = [...first], calls = [];
  let n = 0, failAt = Infinity;
  return { kept, calls, failAfter(count) { failAt = count; },
    api: { async list() { calls.push("list"); return [...kept]; },
      async save(draft) { calls.push("save " + draft.text); if (calls.filter((c) => c.startsWith("save")).length > failAt) throw { code: "storage_failure", message: "no" };
        if (!kept.some((s) => sameSearch(s, draft))) kept.unshift({ id: "s" + (n += 1), text: draft.text.trim(), scope: draft.scope, savedAt: 1000 + n }); return [...kept]; },
      async remove(id) { kept.splice(kept.findIndex((s) => s.id === id), 1); return [...kept]; } } };
}
function fakeStore(seed) {
  const data = new Map(Object.entries(seed)), written = [];
  return { data, written, async read(scope, key) { return data.get(scope + "/" + key) ?? null; }, async write(scope, key, value) { written.push([scope, key, value]); data.set(scope + "/" + key, value); } };
}
test("saved searches come from the vault; with nothing in the layout store nothing is written there", async () => {
  const hub = fakeHub([{ id: "a", text: "file", scope: "clips", savedAt: 5 }]), store = fakeStore({});
  assert.deepEqual((await loadSaved("v1", hub.api, store)).map((s) => s.text), ["file"]);
  assert.deepEqual(store.written, []);
  assert.deepEqual(hub.calls, ["list"]);
});
test("searches an earlier version kept in the plain layout store move into the vault once, in their order", async () => {
  const hub = fakeHub(), store = fakeStore({ "v1/searches": [{ text: "newest", scope: "everything" }, { text: "middle", scope: "clips" }, { text: "oldest", scope: "articles" }, { text: 7 }, "junk", { text: "bad", scope: "nowhere" }],
    "v2/searches": [{ text: "other vault", scope: "clips" }] });
  const list = await loadSaved("v1", hub.api, store);
  assert.deepEqual(list.map((s) => [s.text, s.scope]), [["newest", "everything"], ["middle", "clips"], ["oldest", "articles"]], "same order as before, damaged entries dropped");
  assert.deepEqual(store.data.get("v1/searches"), [], "taken out of the plain store");
  assert.deepEqual(store.data.get("v2/searches"), [{ text: "other vault", scope: "clips" }], "another vault's are left alone");
  const calls = hub.calls.length;
  await loadSaved("v1", hub.api, store);
  assert.deepEqual(hub.calls.slice(calls), ["list"], "the second start moves nothing");
});
test("a search that could not be moved stays in the layout store for the next start", async () => {
  const hub = fakeHub(), store = fakeStore({ "v1/searches": [{ text: "c", scope: "clips" }, { text: "b", scope: "clips" }, { text: "a", scope: "clips" }] });
  hub.failAfter(1);
  assert.deepEqual((await loadSaved("v1", hub.api, store)).map((s) => s.text), ["a"]);
  assert.deepEqual(store.data.get("v1/searches"), [{ text: "c", scope: "clips" }, { text: "b", scope: "clips" }]);
  hub.failAfter(Infinity);
  assert.deepEqual((await loadSaved("v1", hub.api, store)).map((s) => s.text), ["c", "b", "a"]);
  assert.deepEqual(store.data.get("v1/searches"), []);
});
test("a layout store that cannot be read does not stand in the way", async () => {
  const hub = fakeHub([{ id: "a", text: "file", scope: "clips", savedAt: 5 }]);
  assert.equal((await loadSaved("v1", hub.api, { async read() { throw new Error("closed"); }, async write() {} })).length, 1);
});
test("two searches are the same whatever the capitals", () => {
  assert.ok(sameSearch({ text: " File ", scope: "clips" }, { text: "file", scope: "clips" }));
  assert.ok(!sameSearch({ text: "file", scope: "clips" }, { text: "file", scope: "articles" }));
});
