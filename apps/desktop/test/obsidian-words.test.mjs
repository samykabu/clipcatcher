import { test } from "node:test";
import assert from "node:assert/strict";
import { blockedWords, brief, cleanName, closedWords, drive, folderFor, freeName, missedTitle, nameProblem, parentsOf, percent, sealedBy, summary, takenBy, touches, vaultLine } from "../src/views/obsidian/words.ts";

const work = (more = {}) => ({ phase: "copying", vaultId: "v", name: "Second brain", into: null, encrypted: true, again: false, done: 664, total: 1496, notes: 1281, attachments: 1,
  missed: [], missedCount: 0, brokenLinks: [], brokenCount: 0, problem: null, needsPassphrase: false, ...more });

test("a vault of Obsidian is described in one line", () => {
  const now = new Date(2027, 0, 1, 12).getTime(), v = { path: "", name: "", missing: false, openNow: false, lastOpenedAt: now / 1000, notes: 1284, attachments: 1 };
  assert.equal(vaultLine(v, now), "1,284 notes · 1 attachment · Last opened today");
  assert.equal(vaultLine({ ...v, lastOpenedAt: now / 1000 - 86_400 }, now), "1,284 notes · 1 attachment · Last opened yesterday");
  assert.equal(vaultLine({ ...v, openNow: true, notes: null, attachments: null }, now), "Open in Obsidian now");
  assert.match(vaultLine({ ...v, missing: true }, now), /cannot be found/);
});
test("the status bar says how far it is, and nothing when all went well", () => {
  assert.equal(percent(work()), 44);
  assert.equal(percent(work({ total: 0 })), 0);
  assert.equal(brief(work()), "Importing Second brain, 44%");
  assert.equal(brief(work({ phase: "paused" })), "Import paused, 44%");
  assert.equal(brief(work({ phase: "done" })), null);
  assert.equal(brief(work({ phase: "done", missedCount: 1 })), "1 file not imported");
});
test("the result counts notes, attachments and what was missed", () => {
  assert.equal(summary(work()), "1,281 notes and 1 attachment imported, encrypted.");
  const note = { path: "a.md", reason: "in_use", note: true };
  assert.equal(missedTitle(work({ missed: [note], missedCount: 1 })), "1 note was not copied");
  assert.equal(missedTitle(work({ missed: [note, { ...note, note: false }], missedCount: 2 })), "2 files were not copied");
});
test("the new folder has a name that Windows takes", () => {
  assert.equal(folderFor("D:\\ClipCatcher\\", "Second brain"), "D:\\ClipCatcher\\Second brain");
  assert.equal(folderFor("D:\\", "a/b: c?. "), "D:\\a b c");
  assert.equal(folderFor("/home/a", "???"), "/home/a/Vault");
  assert.equal(folderFor("D:\\X", "con"), "D:\\X\\con vault");
  assert.equal(folderFor("D:\\X", "عقلي الثاني"), "D:\\X\\عقلي الثاني");
  assert.equal(drive("d:\\x"), "D:");
  assert.equal(drive("/home"), "this disk");
});

const folder = (path, clips = 0, more = {}) => ({ path, name: path.split("/").pop(), clips, ...more });
const tree = { folders: [folder("Research", 4), folder("Research/Second brain", 2), folder("Research/Empty"), folder("Research/Above"), folder("Research/Above/Below"),
  folder("Journal", 0, { protection: "open" }), folder("Journal/2026")] };
test("a folder with files in it is not mixed into, and another name is offered", () => {
  assert.equal(takenBy(tree, "Research", "second BRAIN "), true);
  assert.equal(takenBy(tree, "Research", "Above"), true);
  assert.equal(takenBy(tree, "", "Journal"), true);
  assert.equal(takenBy(tree, "Research", "Empty"), false);
  assert.equal(takenBy(tree, "", "Second brain"), false);
  assert.equal(freeName(tree, "Research", "Second brain"), "Second brain 2");
  assert.equal(freeName({ folders: [...tree.folders, folder("Research/second brain 2")] }, "Research", "Second brain"), "Second brain 3");
});
test("the name of a new folder is one that Windows and the vault take", () => {
  for (const good of ["Second brain", "عقلي الثاني", "Console", "com10"]) assert.equal(nameProblem(good), null, good);
  for (const bad of ["", "  ", "a/b", "a?", ".hidden", "end.", "CON", "nul.txt", "com1"]) assert.notEqual(nameProblem(bad), null, bad);
  assert.equal(cleanName("a/b: c?. "), "a b c");
});
test("a folder keeps its place while it, or one in it or above it, is filled", () => {
  assert.equal(touches("Research/Second brain", "research"), true);
  assert.equal(touches("Research/Second brain", "Research/Second brain/Daily"), true);
  assert.equal(touches("Research/Second brain", "Research/Second"), false);
  assert.deepEqual(parentsOf("A/B/C"), ["A", "A/B", "A/B/C"]);
  assert.deepEqual(parentsOf(""), []);
  assert.equal(sealedBy(tree, "Journal/2026"), "Journal");
  assert.equal(sealedBy(tree, "Research"), undefined);
});
test("the open vault says why it cannot take an import, and why one waits", () => {
  const v = { name: "Personal", encryption: "full", readOnly: false };
  assert.equal(blockedWords(v), null);
  assert.equal(blockedWords({ ...v, encryption: "partial" }), "Not possible now: Personal is still being encrypted. Try again when that is finished.");
  assert.match(blockedWords({ ...v, readOnly: true }), /read-only/);
  assert.equal(closedWords(v, true), "The import stopped when Personal was locked. It is open again, so you can continue.");
  assert.match(closedWords({ ...v, encryption: "none" }, true), /was closed/);
  assert.match(closedWords(v, false), /Open it, then continue/);
});
