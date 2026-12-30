import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { strict as assert } from "node:assert";

const read = path => readFileSync(path, "utf8");
const config = "apps/desktop/src-tauri/tauri.conf.json";
const current = JSON.parse(read(config)).version;
const valid = v => /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(v);
const compare = (a, b) => a.localeCompare(b, "en", { numeric: true });

function next(base, tags) {
  assert(valid(base));
  const latest = tags.filter(t => t.startsWith("windows-v")).map(t => t.slice(9)).filter(valid).sort(compare).at(-1);
  if (!latest || compare(base, latest) > 0) return base;
  const [major, minor, patch] = latest.split(".");
  return major + "." + minor + "." + (Number(patch) + 1);
}

function apply(version) {
  assert(valid(version) && compare(version, current) >= 0 && version.split(".").every(n => Number(n) <= 65535));
  const files = new Map();
  for (const path of ["package.json", "apps/desktop/package.json", config, "package-lock.json"]) {
    const source = read(path);
    const data = JSON.parse(source);
    const entries = path === "package-lock.json" ? [data, data.packages[""], data.packages["apps/desktop"]] : [data];
    for (const entry of entries) {
      assert.equal(entry.version, current, path);
      entry.version = version;
    }
    if (path === "package-lock.json") files.set(path, JSON.stringify(data, null, 2) + "\n");
    else {
      const updated = source.replace(/("version"\s*:\s*")[^"]+"/, '$1' + version + '"');
      assert.equal(JSON.parse(updated).version, version, path);
      files.set(path, updated);
    }
  }
  for (const path of ["Cargo.toml", "Cargo.lock"]) {
    const pattern = path === "Cargo.lock" ? /(^name = "(?:clipperfeed-[^"]+|vault-crypto)"\r?\nversion = ")([^"]+)"/gm
      : /(^version = ")([^"]+)"/m;
    let count = 0;
    files.set(path, read(path).replace(pattern, (_, prefix, old) => {
      assert.equal(old, current, path);
      count++;
      return prefix + version + '"';
    }));
    assert.equal(count, path === "Cargo.lock" ? 6 : 1, path);
  }
  for (const [path, out] of files) writeFileSync(path, out);
  const notes = "apps/desktop/release-notes/" + version + ".md";
  if (!existsSync(notes)) writeFileSync(notes, "- ClipCatcher for Windows has been updated to version " + version + ".\n");
}

const [, , command, version] = process.argv;
if (command === "--next") {
  const tags = execFileSync("git", ["tag", "--list", "windows-v*"], { encoding: "utf8" }).split(/\r?\n/);
  console.log(next(current, tags));
} else if (command === "--apply") {
  apply(version);
} else if (command === "--test") {
  const tags = ["windows-v0.2.9", "extensions-v7.0.0", "windows-v0.2.10", "windows-v0.3.0-beta"];
  assert.equal(next("0.2.4", tags), "0.2.11");
  assert.equal(next("0.3.0", tags), "0.3.0");
  assert.equal(next("0.2.4", []), "0.2.4");
  assert.throws(() => apply("0.2.65536"));
} else throw Error("Use --next, --apply X.Y.Z or --test");
