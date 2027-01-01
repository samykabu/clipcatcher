// How notes that are encrypted by themselves are said (src/views/clips/arrivalWords.ts).
import assert from "node:assert/strict";
import test from "node:test";
import { arrivalWords, heldWhy, noteName } from "../src/views/clips/arrivalWords.ts";

const event = (more) => ({ vaultId: "v", path: "Home/Family", folderId: "f", locked: false, phase: "working", done: 11, total: 24, held: 0, items: [], ...more });

test("work in progress never reads as finished", () => {
  const words = arrivalWords(event());
  assert.equal(words.title, "Encrypting 24 notes in Family");
  assert.equal(words.text, "11 of 24 done. You can keep working.");
  assert.equal(words.brief, "Encrypting Family, 45%");
  assert.equal(arrivalWords(event({ done: 24 })).percent, 99);
  assert.equal(arrivalWords(event({ total: 0, done: 0 })).percent, 0);
  assert.equal(arrivalWords(event({ locked: true, total: 1 })).title, "Encrypting 1 new note");
});

test("the end names the folder, and what waits names the note and why", () => {
  assert.equal(arrivalWords(event({ phase: "done", done: 24 })).text, "Family is fully protected.");
  assert.equal(arrivalWords(event({ phase: "done", done: 1, locked: true })).text, "Family is protected and still locked.");
  const item = { path: "Trips/Passport renewal.md", state: "held", reason: "in_use", keptAs: null };
  const held = arrivalWords(event({ phase: "held", done: 5, total: 6, held: 1, items: [item] }));
  assert.equal(held.title, "5 of 6 notes encrypted");
  assert.equal(held.text, "Passport renewal is open in another program. It is encrypted as soon as you close it.");
  assert.equal(held.brief, "1 note waiting in Family");
  assert.equal(arrivalWords(event({ phase: "held", done: 0, total: 2, held: 2 })).title, "2 notes in Family are not encrypted yet");
  for (const why of ["online_only", "needs_unlock", "too_long", "unreadable", "changed_during", null]) assert.match(heldWhy(why), /\.$/);
  assert.equal(noteName("a/B.MD"), "B");
});
