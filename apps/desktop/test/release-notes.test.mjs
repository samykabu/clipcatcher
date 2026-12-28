// The release notes that ship inside the app (apps/desktop/release-notes), and the rules they are read by.
import assert from "node:assert/strict";
import { readdirSync, readFileSync, statSync } from "node:fs";
import test from "node:test";
import { compareVersions, isVersion, newsSince, NOTE_LIMIT, parseNotes, plainNotes, sizeText } from "../src/views/update/notes.ts";

const folder = new URL("../release-notes/", import.meta.url);
const version = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8")).version;
const files = readdirSync(folder);
const read = (name) => readFileSync(new URL(name, folder), "utf8");
const shipped = files.filter((name) => name.endsWith(".md")).map((name) => ({ version: name.slice(0, -3), notes: parseNotes(read(name), true) }));

test("the version that is built has release notes", () => {
  assert.ok(files.includes(`${version}.md`), `apps/desktop/release-notes/${version}.md is missing: write what is new for users in ${version}`);
  const notes = parseNotes(read(`${version}.md`), true);
  assert.ok(notes.length >= 1 && notes.length <= 12, "between one and twelve notes");
});

test("every notes file is named after a version and holds short plain sentences", () => {
  assert.ok(shipped.length > 0);
  for (const name of files) {
    if (name === "README.txt") continue;
    const match = /^(\d+\.\d+\.\d+)(\.md|-[a-z0-9-]+\.(?:png|webp|jpg))$/.exec(name);
    assert.ok(match, `${name}: a notes file is <version>.md, a picture <version>-<name>.png, .webp or .jpg`);
    assert.ok(files.includes(match[1] + ".md"), `${name}: no notes for that version`);
  }
  for (const release of shipped) {
    assert.ok(isVersion(release.version), release.version);
    for (const note of release.notes) {
      assert.ok(note.text.length <= NOTE_LIMIT && /[.!?]$/.test(note.text), `${release.version}: ${note.text}`);
      assert.doesNotMatch(note.text, /\b(refactor|backend|frontend|API|PR|commit|Rust|React|Tauri)\b/, `${release.version}: written for users: ${note.text}`);
      if (!note.picture) continue;
      // A picture ships inside the app: it exists, belongs to this version and is small.
      assert.ok(files.includes(note.picture.file), `${release.version}: ${note.picture.file} is not in the folder`);
      assert.ok(note.picture.file.startsWith(release.version + "-"), note.picture.file);
      assert.ok(note.picture.alt.trim().length >= 8, `${note.picture.file}: say what the picture shows`);
      assert.ok(statSync(new URL(note.picture.file, folder)).size <= 200 * 1024, `${note.picture.file}: at most 200 KB`);
    }
  }
  // No picture lies around that no note shows.
  const used = new Set(shipped.flatMap((release) => release.notes.map((note) => note.picture?.file)));
  for (const name of files) if (/\.(png|webp|jpg)$/.test(name)) assert.ok(used.has(name), `${name} is not used by a note`);
});

test("notes are read one per line, with an optional picture under a note", () => {
  const text = "- First thing.\r\n\r\n- Second thing!\n  ![The lock screen with a PIN field](0.3.0-pin.png)\n- Third?\n";
  assert.deepEqual(parseNotes(text, true), [
    { text: "First thing." },
    { text: "Second thing!", picture: { alt: "The lock screen with a PIN field", file: "0.3.0-pin.png" } },
    { text: "Third?" },
  ]);
  assert.equal(plainNotes(parseNotes(text, true)), "- First thing.\n- Second thing!\n- Third?");
  for (const bad of ["Just a line.", "- No full stop", "- " + "x".repeat(NOTE_LIMIT) + ".", "- See https://example.com.", "- Uses `code`.", "- **Bold** claim.",
    "![Alone](0.3.0-a.png)", "- One.\n![](0.3.0-a.png)", "- One.\n![A picture of it](0.3.0-a.png)\n![A second one](0.3.0-b.png)", "- <b>Markup</b>.", "# Heading"])
    assert.throws(() => parseNotes(bad, true), /Line \d+/, bad);
});

test("notes of an update offer are shown as plain text whatever they hold", () => {
  // What update-manifest.mjs writes comes back as it was.
  const own = plainNotes(shipped[0].notes);
  assert.deepEqual(parseNotes(own).map((note) => note.text), shipped[0].notes.map((note) => note.text));
  // Text the app did not write: every line is a note, pictures and addresses of pictures are never taken.
  const notes = parseNotes("## What changed\n* Faster\n\n<img src=x onerror=alert(1)>\n![x](0.3.0-a.png)\n![x](https://example.com/a.png)\n" + "y".repeat(5000));
  assert.deepEqual(notes.slice(0, 3), [{ text: "What changed" }, { text: "Faster" }, { text: "<img src=x onerror=alert(1)>" }]);
  assert.ok(notes.every((note) => note.picture === undefined && note.text.length <= NOTE_LIMIT * 2));
  assert.deepEqual(parseNotes(""), []);
});

test("versions are compared as versions", () => {
  const order = ["0.2.1", "0.2.2-beta.1", "0.2.2-beta.2", "0.2.2", "0.2.10", "0.10.0", "1.0.0"];
  for (let i = 0; i < order.length; i++) for (let j = 0; j < order.length; j++)
    assert.equal(Math.sign(compareVersions(order[i], order[j])), Math.sign(i - j), `${order[i]} and ${order[j]}`);
  assert.equal(compareVersions("v1.2.3", "1.2.3+build.5"), 0);
  assert.ok(compareVersions("nonsense", "0.0.1") < 0 && compareVersions("0.0.1", "") > 0 && compareVersions("x", "y") === 0);
  assert.ok(!isVersion("1.2") && !isVersion("latest") && isVersion("10.20.30-rc.1"));
});

test("what's new lists every version after the one last seen, newest first", () => {
  const releases = ["0.2.2", "0.4.0", "0.3.0", "0.3.1", "0.5.0"].map((v) => ({ version: v, notes: [{ text: v + "." }] })).concat([{ version: "0.3.2", notes: [] }]);
  const told = (since, current) => newsSince(releases, since, current).map((r) => r.version);
  // One step.
  assert.deepEqual(told("0.2.2", "0.3.0"), ["0.3.0"]);
  // Several versions skipped: together, newest first; nothing of a version not installed yet, nothing without notes.
  assert.deepEqual(told("0.2.2", "0.4.0"), ["0.4.0", "0.3.1", "0.3.0"]);
  // From a version that kept no record (0.2.1, see whats_new.rs).
  assert.deepEqual(told("0.2.1", "0.2.2"), ["0.2.2"]);
  assert.deepEqual(told("0.4.0", "0.4.0"), []);
  assert.deepEqual(told("0.5.0", "0.4.0"), []);
  // Settings, About: everything up to the version that runs.
  assert.deepEqual(told(null, "0.3.1"), ["0.3.1", "0.3.0", "0.2.2"]);
});

test("a download says how far it is", () => {
  assert.equal(sizeText(0, null), "0.0 MB");
  assert.equal(sizeText(4_404_019, 13_212_057), "4.2 of 12.6 MB");
  assert.equal(sizeText(20_000_000, 13_212_057), "12.6 of 12.6 MB");
});
