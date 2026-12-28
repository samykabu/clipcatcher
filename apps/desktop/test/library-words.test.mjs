// The library's plain logic: words and dates, the file text handed to the editor, saved views and their
// drafts, and what a list keeps when it is read again. No browser.
import assert from "node:assert/strict";
import { test } from "node:test";
import { changeFrom, composeFile, parseFile } from "../src/views/clips/fileText.ts";
import { mergeKept } from "../src/views/clips/merge.ts";
import { ANY, PLAIN, effective, isChanged, lookOf, queryOf, redraft, toDraft } from "../src/views/clips/view.ts";
import { cleanFolderName, cleanTag, count, dateWritten, daysAgo, folderLabel, headingLines, isWebAddress, leaf, parentOf, pictureUrl, picturesGot, relativeLink, savedOn, siteOf, splitFile, webPictureUrl } from "../src/views/clips/words.ts";

const at = (text) => Math.floor(new Date(text).getTime() / 1000);

test("review: all overrides unread even across another filter change", () => {
  const all = redraft(PLAIN, {}, { status: "all" }, true);
  assert.equal(effective(PLAIN, redraft(PLAIN, all, { sort: "old" }, true), true).status, "all");
});
test("review: links use the logical filename", () => {
  assert.equal(relativeLink("a/x.md.age", "b/y z.md.age"), "../b/y%20z.md");
});

test("folders and small words", () => {
  assert.equal(folderLabel("Engineering/Local-first"), "Engineering / Local-first");
  assert.equal(folderLabel(""), "Top of the vault");
  assert.equal(leaf("Research/Archive"), "Archive");
  assert.equal(parentOf("Research/Archive"), "Research");
  assert.equal(parentOf("Inbox"), "");
  assert.equal(count(1, "clip"), "1 clip");
  assert.equal(count(5000, "clip"), "5,000 clips");
  assert.equal(cleanTag("  #Deep Work "), "deep-work");
  assert.equal(cleanTag("##"), "");
  assert.equal(cleanFolderName(" Research \\ Archive/ 2026 "), "Research/Archive/2026");
  assert.equal(cleanFolderName("../secrets"), null);
  assert.equal(cleanFolderName(" / "), null);
  assert.equal(siteOf("https://www.fieldnotes.example/posts/1?x=2"), "fieldnotes.example");
  assert.equal(siteOf("not an address"), "not an address");
  assert.equal(siteOf(null), "");
});

test("only web addresses are handed to the browser", () => {
  assert.equal(isWebAddress("https://example.org/a"), true);
  assert.equal(isWebAddress("HTTP://example.org"), true);
  for (const bad of ["javascript:alert(1)", "file:///C:/x", "data:text/html,x", "ms-settings:", " https://example.org", "https://exa mple.org", "", null, undefined]) assert.equal(isWebAddress(bad), false, String(bad));
});

test("saved today, yesterday, days ago, then a date", () => {
  const now = at("2026-12-25T15:00:00");
  assert.equal(savedOn(at("2026-12-25T00:10:00"), now), "today");
  assert.equal(savedOn(at("2026-12-24T23:50:00"), now), "yesterday");
  assert.equal(savedOn(at("2026-12-21T09:00:00"), now), "4 days ago");
  assert.equal(savedOn(at("2026-11-02T09:00:00"), now), "2 Nov");
  assert.equal(savedOn(at("2025-11-02T09:00:00"), now), "2 Nov 2025");
  assert.equal(savedOn(null, now), "some time ago");
  assert.equal(daysAgo(at("2026-12-24T23:59:00"), at("2026-12-25T00:01:00")), 1, "the calendar day counts, not 24 hours");
  assert.equal(dateWritten("2026-12-21"), "21 Dec 2026");
  assert.equal(dateWritten("last spring"), "last spring");
  assert.equal(dateWritten(null), "");
});

const props = { title: "Your files: yours", source: "https://fieldnotes.example/p/1", author: "Ines Calder", published: "2026-12-21", saved: "2026-12-24T10:00:00Z", categoryId: "c-eng", tags: ["local-first", "files"], feedSource: null };
const categoryId = (name) => ({ engineering: "c-eng", research: "c-res" })[name.toLowerCase()];

test("the file text for the editor: written, read back, and only what changed is sent", () => {
  const body = "First line.\r\n\r\nSecond line.\r\n";
  const text = composeFile(props, "Engineering", body);
  assert.ok(text.startsWith('---\r\ntitle: "Your files: yours"\r\nsource: https://fieldnotes.example/p/1\r\n'), "a value with a colon and a space is quoted; line endings follow the body");
  assert.ok(text.endsWith("---\r\n" + body), "the body is untouched, byte for byte");
  const parsed = parseFile(text);
  assert.equal(parsed.problem, null);
  assert.equal(parsed.markdown, body);
  assert.deepEqual(parsed.typed, { title: props.title, source: props.source, author: props.author, published: props.published, saved: props.saved, category: "Engineering", tags: props.tags });
  assert.deepEqual(changeFrom(props, parsed.typed, categoryId), { change: {}, problem: null }, "nothing typed, nothing sent");

  const edited = text.replace('title: "Your files: yours"', "title: A new title").replace("tags: [local-first, files]", "tags: [local-first, Deep Work, files, files]").replace("category: Engineering", "category: research").replace("author: Ines Calder\r\n", "");
  const next = parseFile(edited);
  assert.equal(next.problem, null);
  assert.deepEqual(changeFrom(props, next.typed, categoryId), { change: { title: "A new title", categoryId: "c-res", tags: ["local-first", "deep-work", "files"] }, problem: null },
    "a property that was left out keeps its value; tags are cleaned and not doubled");
  assert.deepEqual(changeFrom(props, parseFile(text.replace("category: Engineering", "category:")).typed, categoryId).change, { categoryId: null }, "an empty category clears it");
  assert.match(changeFrom(props, parseFile(text.replace("category: Engineering", "category: Gardening")).typed, categoryId).problem, /no category named "Gardening"/);
});

test("the file text: an own note, a list of tags, and what cannot be read is refused, never guessed", () => {
  const note = { ...props, source: null, author: null, published: null, saved: null, categoryId: null, tags: [] };
  const text = composeFile(note, "", "Body\n");
  assert.equal(text, '---\ntitle: "Your files: yours"\ncategory: \ntags: []\n---\nBody\n');
  assert.deepEqual(parseFile(text).typed, { title: note.title, category: null, tags: [] });
  assert.deepEqual(parseFile("---\ntitle: T\ntags:\n  - One\n  - two words\n---\nB").typed, { title: "T", tags: ["one", "two-words"] });
  assert.deepEqual(parseFile("---\ntitle: 'It''s'\ntags: [\"a, b\", c]\n---\n").typed, { title: "It's", tags: ["a,-b", "c"] });
  assert.equal(parseFile("No properties at all").markdown, "No properties at all");
  assert.equal(parseFile("No properties at all").problem, null);
  assert.match(parseFile("---\ntitle: T\nBody without the closing line").problem, /closing --- line/);
  assert.match(parseFile("---\ntitle: T\nrating: 5\n---\nB").problem, /"rating" is not a property of a clip/);
  assert.match(parseFile("---\ntitle: T\nthis is not a pair\n---\nB").problem, /cannot read/);
  assert.match(parseFile("---\ntitle:\n---\nB").problem, /needs a title/);
  // titles that would be misread as something else come back as they were
  for (const title of ["yes", "- dash first", "#hash", "a: b", " leading", "trailing ", '"quoted"', "ملفّاتك لك"]) {
    assert.equal(parseFile(composeFile({ ...note, title }, "", "")).typed.title, title, title);
  }
  assert.deepEqual(splitFile("\uFEFF---\na: b\n---\nrest"), { head: "\uFEFF---\na: b\n---\n", body: "rest" });
});

const saved = { id: "v1", kind: "clips", name: "Table", layout: "table", status: "all", sort: "title", group: "none", flag: null, tag: null, hide: ["tags"], pictures: true, order: 2 };

test("last round: saved All survives clearing the draft under the unread default", () => {
  const base = lookOf(saved);
  const all = effective(base, redraft(base, {}, { status: "all" }, true), true);
  for (const name of [saved.name, "New view"]) {
    const restored = lookOf(toDraft(saved, all, name));
    assert.equal(effective(restored, {}, true).status, "all");
    assert.deepEqual(redraft(restored, {}, { status: "all" }, true), {});
  }
});

test("a saved view, the draft on top of it, and the question both put to the hub", () => {
  const base = lookOf(saved);
  assert.deepEqual(lookOf(null), PLAIN);
  assert.equal(lookOf({ ...saved, layout: "magazine" }).layout, "cards", "a layout that clips do not have falls back to cards");
  assert.deepEqual(redraft(base, {}, { sort: "title" }), {}, "saying what the view says anyway is no change");
  let draft = redraft(base, {}, { sort: "new", status: "unread" });
  assert.deepEqual(draft, { sort: "new", status: "unread" });
  assert.equal(isChanged(draft), true);
  draft = redraft(base, draft, { sort: "title" });
  assert.deepEqual(draft, { status: "unread" }, "going back to the saved value removes the key");
  // category: any, none, one
  assert.deepEqual(redraft(base, {}, { categoryId: null }), { categoryId: null });
  assert.deepEqual(redraft(base, { categoryId: null }, { categoryId: ANY }), {}, "any is what this view says");
  const filtered = lookOf({ ...saved, categoryId: "c-eng" });
  assert.deepEqual(redraft(filtered, {}, { categoryId: ANY }), { categoryId: ANY });
  assert.equal(effective(filtered, { categoryId: ANY }).categoryId, undefined);
  assert.equal(effective(filtered, {}).categoryId, "c-eng");
  assert.deepEqual(redraft(base, {}, { hide: ["tags"] }), {}, "the same hidden columns in any order are no change");
  assert.deepEqual(redraft(base, {}, { hide: [] }), { hide: [] });
  // the vault's "unread only" applies until the person says otherwise, and never to a flagged view
  assert.equal(effective(base, {}, true).status, "unread");
  assert.equal(effective(base, { status: "all" }, true).status, "all");
  assert.equal(effective(lookOf({ ...saved, flag: "to_file" }), {}, true).status, "all");
  // the query
  assert.deepEqual(queryOf(base, null, ""), { status: "all", sort: "title" });
  assert.deepEqual(queryOf(effective(filtered, { tag: "rust", flag: "own_notes" }), "Engineering/Rust", "  borrow  "),
    { status: "all", sort: "title", folder: "Engineering/Rust", subfolders: true, categoryId: "c-eng", tag: "rust", flag: "own_notes", search: "borrow" });
  assert.equal("categoryId" in queryOf(effective(base, { categoryId: null }), null, ""), true, "no category yet is asked as null");
  // saving
  assert.deepEqual(toDraft(saved, effective(base, { status: "unread", hide: [] })), { id: "v1", kind: "clips", name: "Table", layout: "table", status: "unread", sort: "title", group: "none", flag: null, tag: null, hide: [], pictures: true });
  assert.equal(toDraft(saved, effective(filtered, {})).categoryId, "c-eng");
});

test("a list that is read again keeps the rows it was asked to keep, where they were", () => {
  const card = (id) => ({ id });
  const before = ["a", "b", "c", "d", "e"].map(card);
  assert.deepEqual(mergeKept(before, ["a", "c", "e"].map(card), new Set()).map((c) => c.id), ["a", "c", "e"], "nothing kept, nothing added");
  assert.deepEqual(mergeKept(before, ["a", "c", "e"].map(card), new Set(["b"])).map((c) => c.id), ["a", "b", "c", "e"]);
  assert.deepEqual(mergeKept(before, ["c", "e"].map(card), new Set(["a", "b"])).map((c) => c.id), ["a", "b", "c", "e"], "kept rows at the top stay at the top");
  assert.deepEqual(mergeKept(before, ["a", "x"].map(card), new Set(["d"])).map((c) => c.id), ["a", "d", "x"], "a row whose near neighbours are gone goes after the nearest earlier one that is left");
  assert.deepEqual(mergeKept(before, before, new Set(["b"])).map((c) => c.id), ["a", "b", "c", "d", "e"], "a kept row that is still there is not doubled");
});

test("a link to another clip names its file, from where the linking file is", () => {
  assert.equal(relativeLink("clips/Engineering/Rust/2026-12-24-a.md", "clips/Engineering/Rust/2026-12-20-b.md"), "2026-12-20-b.md");
  assert.equal(relativeLink("clips/Engineering/Rust/2026-12-24-a.md", "clips/Design/2026-12-20-b c.md"), "../../Design/2026-12-20-b%20c.md");
  assert.equal(relativeLink("clips/a.md", "clips/Research/Archive/b.md"), "Research/Archive/b.md");
  assert.equal(relativeLink("clips/عربي/a.md", "clips/عربي/ملف.md"), encodeURI("ملف.md"));
});

test("the outline beside the editor: headings with their lines, without properties and code", () => {
  const text = ["---", "title: One", "# not a heading", "---", "# Top", "", "```md", "## inside code", "```", "", "## Second *part*", "text", "### Third ##", "~~~", "# also code", "~~~"].join("\n");
  assert.deepEqual(headingLines(text), [{ line: 5, level: 1, text: "Top" }, { line: 11, level: 2, text: "Second part" }, { line: 13, level: 3, text: "Third" }]);
  assert.deepEqual(headingLines("no headings\nhere"), []);
});

test("a picture on the web is asked for from the app, marked as a clip's; Get pictures says what it did", () => {
  assert.equal(webPictureUrl("https://img.example/fit:875/1*a_b.png?q=1&n=%20x"), "http://picture.localhost/clip%3Ahttps%3A%2F%2Fimg.example%2Ffit%3A875%2F1*a_b.png%3Fq%3D1%26n%3D%2520x");
  assert.equal(decodeURIComponent(new URL(webPictureUrl("https://img.example/a b.png")).pathname.slice(1)), "clip:https://img.example/a b.png");
  // The reader asks by the address itself; the editor may still hold it as it is written.
  const listed = new Map([["https://miro.medium.com/v2/1*a(b)_c.png?q=1&w=2", "shown"], ["my pic.png", "local"]]);
  for (const written of ["https://miro.medium.com/v2/1*a(b)_c.png?q=1&w=2", "https://miro.medium.com/v2/1\\*a\\(b\\)\\_c.png?q=1&amp;w=2", "<https://miro.medium.com/v2/1*a(b)_c.png?q=1&#38;w=2>"]) {
    assert.equal(pictureUrl(listed, written), "shown", written);
  }
  assert.equal(pictureUrl(listed, "my%20pic.png"), "local");
  assert.equal(pictureUrl(listed, "other.png"), null);
  assert.equal(picturesGot({ kept: 0, failed: 0, left: 0 }), "This clip has no pictures on the web to get.");
  assert.equal(picturesGot({ kept: 3, failed: 0, left: 0 }), "3 pictures kept in the vault.");
  assert.equal(picturesGot({ kept: 1, failed: 2, left: 0 }), "1 picture kept in the vault. 2 pictures could not be fetched and stay on the web.");
  assert.equal(picturesGot({ kept: 0, failed: 1, left: 0 }), "No picture was kept. 1 picture could not be fetched and stays on the web.");
  assert.equal(picturesGot({ kept: 40, failed: 0, left: 2 }), "40 pictures kept in the vault. 2 more pictures to go: choose Get pictures again.");
});
