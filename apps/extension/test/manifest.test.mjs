import assert from "node:assert/strict";
import { createHash, createPublicKey } from "node:crypto";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const RELEASE_EXTENSION_ID = "mmeglmijabmlcanjieiamdbbegmpfcdd";

test("MV3 manifest preserves the release extension ID", () => {
  const manifest = JSON.parse(readFileSync(new URL("../manifest.json", import.meta.url), "utf8"));
  assert.equal(manifest.manifest_version, 3);
  assert.ok(typeof manifest.key === "string" && manifest.key.length > 0);

  const publicKeyDer = Buffer.from(manifest.key, "base64");
  assert.equal(publicKeyDer.toString("base64"), manifest.key);
  const publicKey = createPublicKey({ key: publicKeyDer, format: "der", type: "spki" });
  assert.deepEqual(publicKey.export({ format: "der", type: "spki" }), publicKeyDer);

  const hashPrefix = createHash("sha256").update(publicKeyDer).digest("hex").slice(0, 32);
  const id = hashPrefix.replace(/./g, (digit) => String.fromCharCode(97 + Number.parseInt(digit, 16)));
  assert.match(id, /^[a-p]{32}$/); // Same ID constraint as register-host.ps1.
  assert.equal(id, RELEASE_EXTENSION_ID);
});

const manifest = JSON.parse(readFileSync(new URL("../manifest.json", import.meta.url), "utf8"));

test("the manifest asks for nothing the extension does not use", () => {
  assert.deepEqual(manifest.permissions, ["nativeMessaging", "activeTab", "scripting", "storage"]);
  for (const key of ["host_permissions", "optional_permissions", "content_scripts",
    "web_accessible_resources", "externally_connectable"]) assert.equal(key in manifest, false, key);
  // Only the feed number on the icon may ask for more, and only when the owner turns it on.
  assert.deepEqual(manifest.optional_host_permissions, ["http://*/*", "https://*/*"]);
  assert.deepEqual(manifest.options_ui, { page: "options.html", open_in_tab: true });
  assert.deepEqual(Object.keys(manifest.commands), ["_execute_action"]);
  assert.match(manifest.content_security_policy.extension_pages, /default-src 'none'; script-src 'self';/);
  assert.doesNotMatch(manifest.content_security_policy.extension_pages, /unsafe|https?:|\*/);
  assert.ok(manifest.description.length <= 132);
});

test("every icon exists at its declared size", () => {
  assert.deepEqual(Object.keys(manifest.icons), ["16", "32", "48", "128"]);
  for (const [size, file] of [...Object.entries(manifest.icons), ...Object.entries(manifest.action.default_icon)]) {
    const png = readFileSync(new URL("../" + file, import.meta.url));
    assert.equal(png.toString("latin1", 1, 4), "PNG");
    assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [Number(size), Number(size)]);
  }
});

test("the icon's other looks exist at both sizes", () => {
  for (const look of ["off", "locked"]) for (const size of [16, 32]) {
    const png = readFileSync(new URL(`../icons/${look}-${size}.png`, import.meta.url));
    assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [size, size]);
  }
});

test("popup code has no way to turn text into markup or code", () => {
  for (const name of ["popup", "options", "markdown", "ui", "folders", "memory", "settings", "icon", "feed-badge", "feed-count", "background", "bridge"]) {
    const source = readFileSync(new URL(`../src/${name}.ts`, import.meta.url), "utf8");
    assert.doesNotMatch(source, /innerHTML|outerHTML|insertAdjacentHTML|document\.write|\beval\(|new Function|fetch\(|XMLHttpRequest/, name);
  }
});
