import assert from "node:assert/strict";
import { test } from "node:test";
import { initiallyClosed, label, leaf, newFolderPath, parentOf, treeRows } from "../dist/folders.js";

const folders = ["Work/Design", "Reading 10", "Work", "Reading 2", "تصميم", "Work/Design/Icons"].map((path) => ({ path, clips: 1 }));
const paths = (rows) => rows.map(({ path }) => path);

test("the tree keeps children under their parent and sorts numbers by value", () => {
  const rows = treeRows(folders, 9, new Set(), "");
  assert.deepEqual(paths(rows), ["", "Reading 2", "Reading 10", "Work", "Work/Design", "Work/Design/Icons", "تصميم"]);
  assert.deepEqual(rows.map(({ level }) => level), [1, 2, 2, 2, 3, 4, 2]);
  assert.deepEqual(paths(treeRows(folders, 9, new Set(["Work"]), "")), ["", "Reading 2", "Reading 10", "Work", "تصميم"]);
  assert.deepEqual(paths(treeRows(folders, 9, new Set([""]), "")), [""]);
});

test("search matches any part of the path, closed folders included", () => {
  assert.deepEqual(paths(treeRows(folders, 9, new Set(["Work"]), " design ")), ["Work/Design", "Work/Design/Icons"]);
  assert.deepEqual(paths(treeRows(folders, 9, new Set(), "تصميم")), ["تصميم"]);
  assert.deepEqual(treeRows(folders, 9, new Set(), "nothing"), []);
});

test("a large tree opens only the way to the chosen folder", () => {
  const many = Array.from({ length: 70 }, (_, i) => [{ path: `F${i}` }, { path: `F${i}/A` }]).flat();
  const closed = initiallyClosed(many, "F3/A");
  assert.equal(closed.has("F3"), false);
  assert.equal(closed.size, 69);
  assert.equal(initiallyClosed(folders, "").size, 0);
});

test("names shown for paths", () => {
  assert.equal(leaf(""), "Clips");
  assert.equal(leaf("Work/Design"), "Design");
  assert.equal(parentOf("Work/Design"), "Work");
  assert.equal(label("Work/Design"), "Clips / Work / Design");
});

test("a new folder name cannot leave its parent or break Windows rules", () => {
  assert.deepEqual(newFolderPath("Work", " Ideas ", folders), { path: "Work/Ideas" });
  assert.deepEqual(newFolderPath("", "أفكار", folders), { path: "أفكار" });
  assert.deepEqual(newFolderPath("", "work", folders), { path: "Work" }, "Windows treats these as one folder");
  for (const name of ["", "..", ".", "a/b", "a\\b", "C:", "a?", "nul", "CON.txt", ".git", "end.", "a\u0000b"]) {
    assert.ok("error" in newFolderPath("Work", name, folders), JSON.stringify(name));
  }
});
