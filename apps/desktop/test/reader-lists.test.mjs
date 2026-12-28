// The list of articles behind the reader: paging, grouped paging, refresh without losing the place,
// rows that stay under "Unread" after they were opened, and a cursor that went stale.
import assert from "node:assert/strict";
import { test } from "node:test";
import { ArticleList, STEP, listFor, forgetLists, queryKey } from "../src/views/feeds/lists.ts";

const make = (n, more = {}) => Array.from({ length: n }, (_, i) => ({ id: "a" + i, feedId: "f" + (i % 3), feedTitle: "Feed " + (i % 3), title: "Article " + i, url: "https://x.example/" + i, excerpt: "", authors: [],
  publishedAt: 10_000 - i, minutes: 3, read: false, later: false, starred: false, clipIds: [], rtl: false, picture: null, ...more }));
function backend(all) {
  const calls = [];
  const filter = (q) => all.filter((a) => (!q.status || q.status === "all" || a.read === (q.status === "read")) && (!q.group || a.feedId === q.group.key));
  return { calls, all,
    api: {
      async page(q, cursor, limit) {
        calls.push(["page", q.group?.key ?? null, cursor, limit]);
        if (cursor === "stale") throw { code: "stale_cursor", message: "Start again." };
        const list = filter(q), from = cursor ? Number(cursor) : 0, items = list.slice(from, from + limit);
        const any = filter({ ...q, status: "all" });
        return { items, nextCursor: from + limit < list.length ? String(from + limit) : null, total: list.length, counts: { unread: any.filter((a) => !a.read).length, read: any.filter((a) => a.read).length, all: any.length } };
      },
      async groups(q) {
        calls.push(["groups"]);
        const list = filter(q), keys = [...new Set(list.map((a) => a.feedId))].sort();
        return keys.map((key) => ({ key, name: "Feed " + key.slice(1), articles: list.filter((a) => a.feedId === key).length, unread: 0 }));
      } } };
}
const asError = (reason) => reason && reason.code ? reason : { code: "internal", message: "x" };
const query = (more = {}) => ({ scope: { kind: "all" }, status: "all", sort: "new", search: "", group: "none", ...more });

test("loads page by page and says when the end is reached", async () => {
  const b = backend(make(70)), list = new ArticleList(query(), b.api, asError);
  await list.more();
  assert.equal(list.rows.length, STEP); assert.equal(list.total, 70); assert.equal(list.done, false); assert.equal(list.ready, true);
  await list.more(); await list.more();
  assert.equal(list.rows.length, 70); assert.equal(list.done, true);
  assert.deepEqual(list.rows.map((row) => row.card.id), b.all.map((a) => a.id));
  const before = b.calls.length;
  await list.more();
  assert.equal(b.calls.length, before, "nothing is asked after the end");
});

test("two calls while one runs share it", async () => {
  const b = backend(make(70)), list = new ArticleList(query(), b.api, asError);
  await Promise.all([list.more(), list.more()]);
  assert.equal(list.rows.length, STEP);
});

test("a grouped list loads group after group, so nothing on screen moves", async () => {
  const b = backend(make(70)), list = new ArticleList(query({ group: "feed" }), b.api, asError);
  await list.more();
  assert.deepEqual(list.groups.map((g) => [g.key, g.total]), [["f0", 24], ["f1", 23], ["f2", 23]]);
  assert.equal(list.total, 70);
  assert.ok(list.counts && list.counts.all === 70, "counts are of the whole scope, not of one group");
  const first = list.rows.map((row) => row.card.id);
  await list.more(); await list.more(); await list.more();
  assert.equal(list.rows.length, 70); assert.equal(list.done, true);
  assert.deepEqual(list.rows.slice(0, first.length).map((row) => row.card.id), first, "what was shown stays where it was");
  const order = list.rows.map((row) => row.group);
  assert.deepEqual([...new Set(order)], ["f0", "f1", "f2"]);
  assert.deepEqual(order, [...order].sort(), "each group is one block");
});

test("an article opened under Unread stays in its place until the filter changes", async () => {
  const b = backend(make(40)), list = new ArticleList(query({ status: "unread" }), b.api, asError);
  await list.more();
  const id = list.rows[3].card.id;
  list.patch(id, { read: true }, true);
  b.all.find((a) => a.id === id).read = true;
  await list.refresh();
  assert.equal(list.rows[3].card.id, id, "the row did not move");
  assert.equal(list.rows[3].card.read, true);
  assert.equal(list.rows.length, STEP + 1);
  assert.equal(list.total, 40, "39 unread and the one that stays");
  list.keep.clear();
  await list.refresh();
  assert.ok(!list.rows.some((row) => row.card.id === id), "gone once it is no longer kept");
});

test("refresh reads again as many rows as were shown and takes in what changed", async () => {
  const b = backend(make(100)), list = new ArticleList(query(), b.api, asError);
  await list.more(); await list.more();
  assert.equal(list.rows.length, 60);
  b.all.unshift(...make(1).map((a) => ({ ...a, id: "new", title: "New" })));
  b.all[5].starred = true;
  await list.refresh();
  assert.equal(list.rows[0].card.id, "new");
  assert.equal(list.rows.length, 60);
  assert.equal(list.rows[5].card.starred, true);
  assert.equal(list.total, 101);
});

test("a stale cursor starts again from the first page without an error", async () => {
  const b = backend(make(70)), list = new ArticleList(query(), b.api, asError);
  await list.more();
  const page = b.api.page;
  let broke = false;
  b.api.page = (q, cursor, limit) => { if (cursor && !broke) { broke = true; return page(q, "stale", limit); } return page(q, cursor, limit); };
  await list.more();
  assert.equal(list.error, null);
  assert.equal(list.rows.length, 60);
});

test("a failed page keeps the rows and tells the error; the next try goes on", async () => {
  const b = backend(make(70)), list = new ArticleList(query(), b.api, asError);
  await list.more();
  const page = b.api.page;
  b.api.page = async () => { throw { code: "offline", message: "The app is offline." }; };
  await list.more();
  assert.equal(list.rows.length, STEP); assert.equal(list.error.code, "offline");
  b.api.page = page;
  await list.more();
  assert.equal(list.error, null); assert.equal(list.rows.length, 60);
});

test("an empty grouped list is done at once", async () => {
  const b = backend([]), list = new ArticleList(query({ group: "feed" }), b.api, asError);
  await list.more();
  assert.equal(list.done, true); assert.equal(list.rows.length, 0); assert.equal(list.total, 0);
});

test("lists are kept per query and forgotten when the vault goes", () => {
  forgetLists();
  const q = query(), b = backend([]);
  const one = listFor(queryKey("v1", q), () => new ArticleList(q, b.api, asError));
  assert.equal(listFor(queryKey("v1", q), () => new ArticleList(q, b.api, asError)), one);
  assert.notEqual(queryKey("v1", q), queryKey("v2", q));
  assert.notEqual(queryKey("v1", q), queryKey("v1", query({ status: "unread" })));
  forgetLists();
  assert.notEqual(listFor(queryKey("v1", q), () => new ArticleList(q, b.api, asError)), one);
});
