import { test } from "node:test";
import assert from "node:assert/strict";
import { brief, drive, folderFor, missedTitle, percent, summary, vaultLine } from "../src/views/obsidian/words.ts";

const work = (more = {}) => ({ phase: "copying", vaultId: "v", name: "Second brain", encrypted: true, again: false, done: 664, total: 1496, notes: 1281, attachments: 1,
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
