import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { build, check } from "../scripts/package.mjs";
import { unzip, zip } from "../scripts/zip.mjs";

const { version } = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));

test("the store package passes its own check, without the development key", () => {
  const archive = build();
  assert.deepEqual(check(archive, version), []);
  const files = unzip(archive);
  assert.equal("key" in JSON.parse(files.get("manifest.json")), false);
  assert.ok([...files.keys()].some((name) => name.includes("turndown-LICENSE")));
  assert.deepEqual(build(), archive, "the same build gives the same file");
});

test("the check names what is wrong", () => {
  const change = (edit) => {
    const files = unzip(build());
    edit(files);
    return check(zip([...files]), version).join("; ");
  };
  const manifest = (extra) => (files) => files.set("manifest.json", Buffer.from(JSON.stringify({ ...JSON.parse(files.get("manifest.json")), ...extra })));
  assert.match(change(manifest({ key: "x" })), /must not have key/);
  assert.match(change(manifest({ permissions: ["tabs"] })), /permissions changed/);
  assert.match(change(manifest({ optional_host_permissions: ["<all_urls>"] })), /optional host permissions changed/);
  assert.match(change(manifest({ host_permissions: ["https://*/*"] })), /must not have host_permissions/);
  assert.match(change((files) => files.delete("options.html")), /options.html is used but missing/);
  assert.match(change((files) => files.delete("icons/locked-16.png")), /locked-16.png is used but missing/);
  assert.match(change((files) => files.set("options.html", Buffer.from('<script>x</script><script src="dist/options.js"></script>'))), /inline code/);
  assert.match(change(manifest({ version: "9" })), /version must be/);
  assert.match(change((files) => files.delete("icons/icon-48.png")), /icon-48.png is used but missing/);
  assert.match(change((files) => files.delete("dist/folders.js")), /folders.js is used but missing/);
  assert.match(change((files) => files.set("src/popup.ts", Buffer.from("x"))), /does not belong/);
  assert.match(change((files) => files.set("dist/extra.js", Buffer.from("eval(x)"))), /loads code at run time.*not used/);
  assert.throws(() => check(Buffer.from("nothing"), version));
});
