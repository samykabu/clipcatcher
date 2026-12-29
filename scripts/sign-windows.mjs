import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { basename } from "node:path";

const read = file => readFileSync(file, "utf8").trim();
const config = JSON.parse(read("apps/desktop/src-tauri/tauri.conf.json"));
const { version } = config;
const pubkey = config.plugins.updater.pubkey;
assert.equal(process.env.GITHUB_REPOSITORY, "samykabu/clipcatcher");
assert.equal(process.env.GITHUB_REF, "refs/heads/main");
assert.equal(version, process.env.RELEASE_VERSION);
assert.ok(process.env.TAURI_SIGNING_PRIVATE_KEY, "Missing updater signing key");

// Check the Minisign key ID and signed version before publishing. The app verifies the full signature.
function packet(encoded) {
  const lines = Buffer.from(encoded, "base64").toString("utf8").split(/\r?\n/);
  const bytes = Buffer.from(lines[1], "base64");
  return { id: bytes.subarray(2, 10), bytes, comment: lines[2] };
}
const key = packet(pubkey);
assert.equal(key.bytes.length, 42, "Invalid updater public key");
const platforms = {};
for (const [arch, platform] of [["x64", "windows-x86_64"], ["arm64", "windows-aarch64"]]) {
  const file = arch + "/ClipCatcher_" + version + "_" + arch + "-setup.exe";
  execFileSync(process.execPath, ["node_modules/@tauri-apps/cli/tauri.js", "signer", "sign", "--app-version", version, file],
    { stdio: ["ignore", "ignore", "inherit"], env: { ...process.env, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: "" } });
  const signature = read(file + ".sig");
  const signed = packet(signature);
  assert.equal(signed.bytes.length, 74);
  assert.deepEqual(signed.id, key.id, "Installer was signed with an unexpected key");
  assert.ok(signed.comment.split("\t").includes("version:" + version), "Missing signed version");
  platforms[platform] = {
    signature,
    url: "https://github.com/samykabu/clipcatcher/releases/download/windows-v" + version + "/" + basename(file),
  };
}
const notes = read("apps/desktop/release-notes/" + version + ".md");
writeFileSync("latest.json", JSON.stringify({ version, notes, pub_date: new Date().toISOString(), platforms }, null, 2) + "\n");
