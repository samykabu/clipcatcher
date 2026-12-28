// The words and the symbol of a vault's state and of its file work (src/ui/vaultWords.ts): one place for
// the vault list, the vault button, the status bar, its cards, the end message and the file work window.
import test from "node:test";
import assert from "node:assert/strict";
import { isolate, num, resultWords, vaultLook, workTitle, workWords } from "../src/ui/vaultWords.ts";

const vault = (change = {}) => ({ encryption: "none", encryptedPercent: null, locked: false, missing: false, readOnly: false, ...change });

test("each state has its own shape and its own words", () => {
  const looks = {
    open: vaultLook(vault({ encryption: "full" })), locked: vaultLook(vault({ encryption: "full", locked: true })),
    partial: vaultLook(vault({ encryption: "partial", encryptedPercent: 46 })), plain: vaultLook(vault()),
  };
  assert.deepEqual(Object.fromEntries(Object.entries(looks).map(([kind, look]) => [kind, [look.kind, look.icon, look.words, look.brief]])), {
    open: ["open", "shield", "Encrypted, open now", "encrypted"],
    locked: ["locked", "lock", "Encrypted, locked", "locked"],
    partial: ["partial", "shield", "Partly encrypted, 46%", "partly encrypted, 46%"],
    plain: ["plain", "folder", "Not encrypted", "not encrypted"],
  });
  // Never by colour alone: no two states share shape and words. The two shields differ in their words.
  const said = Object.values(looks).map((look) => look.icon + "|" + look.words);
  assert.equal(new Set(said).size, said.length);
  assert.notEqual(looks.open.icon, looks.locked.icon);
  assert.notEqual(looks.open.icon, looks.plain.icon);
});

test("a missing folder comes first, a partly encrypted vault says so while locked, read-only is added to the words", () => {
  assert.deepEqual(vaultLook(vault({ encryption: "full", locked: true, missing: true })), { kind: "missing", icon: "warn", words: "Folder missing", brief: "folder missing" });
  const partLocked = vaultLook(vault({ encryption: "partial", encryptedPercent: 46.4, locked: true }));
  assert.equal(partLocked.kind, "partial");
  assert.equal(partLocked.words, "Partly encrypted (46%), locked");
  assert.equal(vaultLook(vault({ encryption: "partial" })).words, "Partly encrypted, 0%");
  assert.equal(vaultLook(vault({ encryption: "partial", encryptedPercent: 250 })).words, "Partly encrypted, 100%");
  const readOnly = vaultLook(vault({ encryption: "full", readOnly: true }));
  assert.deepEqual([readOnly.kind, readOnly.icon, readOnly.words, readOnly.brief], ["open", "shield", "Encrypted, open now, read-only", "encrypted, read-only"]);
  assert.equal(vaultLook(vault({ readOnly: true })).words, "Not encrypted, read-only");
  assert.equal(vaultLook(vault({ readOnly: true })).kind, "plain");
});

const job = (kind, phase, done = 2208, total = 4800) => ({ kind, phase, done, total });

test("running and paused work reads as words, for all four kinds", () => {
  const said = (kind, phase) => { const w = workWords(job(kind, phase)); return [workTitle(job(kind, phase), "SKA"), w.brief, w.state]; };
  const SKA = isolate("SKA");
  assert.deepEqual(said("encrypt", "running"), [`Encrypting ${SKA}, 46%`, "encrypting 46%", "Encrypting, 46%"]);
  assert.deepEqual(said("encrypt", "paused"), [`Encrypting ${SKA}, paused at 46%`, "paused at 46%", "Encryption paused at 46%"]);
  assert.deepEqual(said("decrypt", "running"), [`Removing encryption from ${SKA}, 46%`, "removing encryption 46%", "Removing encryption, 46%"]);
  assert.deepEqual(said("decrypt", "paused"), [`Removing encryption from ${SKA}, paused at 46%`, "paused at 46%", "Removing encryption paused at 46%"]);
  assert.deepEqual(said("rekey", "running"), [`Re-encrypting ${SKA}, 46%`, "re-encrypting 46%", "Re-encrypting, 46%"]);
  assert.deepEqual(said("rekey", "paused"), [`Re-encrypting ${SKA}, paused at 46%`, "paused at 46%", "Re-encryption paused at 46%"]);
  assert.deepEqual(said("export_plain", "running"), [`Exporting ${SKA}, 46%`, "exporting 46%", "Exporting, 46%"]);
  assert.deepEqual(said("export_plain", "paused"), [`Exporting ${SKA}, paused at 46%`, "paused at 46%", "Export paused at 46%"]);
  // The old title was the code of the job and of its phase.
  for (const kind of ["encrypt", "decrypt", "rekey", "export_plain"]) for (const phase of ["checking", "running", "paused"])
    assert.doesNotMatch(workTitle(job(kind, phase), "SKA"), /·|_|checking|running|export_plain|rekey/);
});

test("the files are counted with separators, paused says so, and work that runs never reads 100%", () => {
  assert.equal(workWords(job("encrypt", "running")).files, "2,208 of 4,800 files");
  assert.equal(workWords(job("encrypt", "paused")).files, "2,208 of 4,800 files, paused");
  assert.equal(workWords(job("encrypt", "running", 0, 1)).files, "0 of 1 file");
  assert.equal(workWords(job("encrypt", "checking", 0, 0)).percent, 0);
  assert.equal(workWords(job("encrypt", "running", 4799, 4800)).percent, 99);
  assert.equal(workWords(job("encrypt", "running", 4800, 4800)).percent, 99);
  assert.equal(workWords(job("encrypt", "running", 9000, 4800)).percent, 99);
  assert.equal(num(1234567), "1,234,567");
  // What closing the app means: running work goes on after a restart, paused work stays paused.
  assert.equal(workWords(job("decrypt", "running")).promise, "You can close this window or the app. Work continues where it stopped.");
  assert.match(workWords(job("decrypt", "paused")).promise, /^Paused\. .*Resume/);
});

test("a name of another script is kept apart from the words around it", () => {
  assert.equal(workTitle(job("encrypt", "paused"), "خزنة"), "Encrypting \u2068خزنة\u2069, paused at 46%");
});

const result = (kind, change = {}) => ({ kind, converted: 4797, skipped: 3, attention: 3, failed: 0, folder: null, recoveryKey: null, ...change });

test("the end says what was done and what was left", () => {
  const drawn = resultWords(result("encrypt"));
  assert.equal(drawn.done, "is now encrypted");
  assert.equal(drawn.counts, "4,797 files done, 3 need you");
  assert.equal(drawn.left, "Three files were not encrypted and are still readable by anyone.");
  assert.equal(drawn.needYou, 3);
  // Files left as they are cannot be tried again, only looked at: the app has a retry for failed files only.
  assert.equal(drawn.again, "");
  const failed = resultWords(result("encrypt", { skipped: 14, attention: 1, failed: 2 }));
  assert.equal(failed.counts, "4,797 files done, 3 need you");
  assert.equal(failed.again, "Try the 2 files again");
  assert.equal(failed.others, "13 notes of other programs were left as they are.");
  const one = resultWords(result("encrypt", { converted: 1, skipped: 1, attention: 0, failed: 1 }));
  assert.deepEqual([one.counts, one.left, one.again, one.others], ["1 file done, 1 needs you", "One file was not encrypted and is still readable by anyone.", "Try the file again", "One note of another program was left as it is."]);
});

test("nothing left: only what was done", () => {
  const clean = resultWords(result("encrypt", { skipped: 0, attention: 0 }));
  assert.deepEqual([clean.counts, clean.left, clean.others, clean.again, clean.needYou], ["4,797 files done", "", "", "", 0]);
});

test("each kind of work says its own end and what its left files mean", () => {
  const said = (kind) => { const w = resultWords(result(kind, { skipped: 12, attention: 0, failed: 12 })); return [w.done, w.left]; };
  assert.deepEqual(said("decrypt"), ["still has encrypted files", "12 files were not changed and are still encrypted."]);
  assert.deepEqual(said("rekey"), ["still has files using the old key", "12 files were not changed and still open with the old key."]);
  assert.deepEqual(said("export_plain"), ["was not fully exported", "12 files were not copied and are missing from the export."]);
});
