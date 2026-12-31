import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

const read = path => readFileSync(path, "utf8").trim();
const entries = new Map();
function collect(dir, name, version, license, authors = []) {
  const key = name + " " + version;
  if (entries.has(key)) return;
  const files = readdirSync(dir, { withFileTypes: true }).filter(file =>
    file.isFile() && /^(licen[sc]e|copying|copyright|notice|ofl)([._-]|$)/i.test(file.name));
  const texts = files.map(file => read(join(dir, file.name)));
  if (name === "sqlcipher-src") texts.push("SQLCipher BSD-3-Clause\n" + read(join(dir, "sqlcipher/LICENSE-sqlcipher")));
  if (name === "ittapi-sys") texts.push(read(join(dir, "LICENSES/BSD-3-Clause.txt")));
  if (name === "ittapi") texts.push("See ittapi-sys for the Intel BSD-3-Clause license.");
  if (name === "age-core") texts.push("See age for the MIT license.");
  if (name.startsWith("webview2-com-")) texts.push("See webview2-com for the MIT license.");
  if (["age", "alloc-stdlib", "cookie-factory", "webview2-com"].includes(name)) {
    texts.push(read(new URL("./licenses/" + name + ".txt", import.meta.url)));
  }
  if (["dlopen2", "dlopen2_derive"].includes(name)) texts.push(read(new URL("./licenses/dlopen2.txt", import.meta.url)));
  if (["block2", "objc2", "objc2-encode", "objc2-foundation"].includes(name)) {
    const mit = read(new URL("./licenses/age.txt", import.meta.url));
    texts.push("Copyright Mads Marquart and the objc2 contributors\n" + mit.slice(mit.indexOf("Permission is hereby granted")));
  }
  if (!texts.length) {
    if (license?.includes("Apache-2.0")) texts.push(license.startsWith("Apache-2.0 WITH") ?
      "See the Apache 2.0 license with LLVM exceptions under wasmtime." : "See Apache 2.0 under the Apache-2.0 license entry.");
    else if (license === "MPL-2.0") texts.push("Mozilla Public License Version 2.0. Source: https://crates.io/crates/" + name + "/" + version);
    else throw Error("Missing license text for " + key);
  }
  entries.set(key, [license, ...authors, ...texts].filter(Boolean).join("\n"));
}

for (const [manifest, platform] of [["Cargo.toml", process.env.TAURI_ENV_TARGET_TRIPLE ?? "x86_64-pc-windows-msvc"],
    ["plugins/clip-to-pdf/Cargo.toml", "wasm32-unknown-unknown"], ["plugins/diagrams/Cargo.toml", "wasm32-unknown-unknown"]]) {
  const { packages } = JSON.parse(execFileSync("cargo", ["metadata", "--format-version", "1", "--locked",
    "--manifest-path", manifest, "--filter-platform", platform], { maxBuffer: 64 * 1024 * 1024 }));
  for (const pkg of packages) {
    if (pkg.source) collect(dirname(pkg.manifest_path), pkg.name, pkg.version, pkg.license, pkg.authors);
  }
}

const { packages } = JSON.parse(read("package-lock.json"));
const seen = new Set();
function dependencies(path) {
  if (seen.has(path)) return;
  seen.add(path);
  const pkg = packages[path];
  for (const name of Object.keys({ ...pkg.dependencies, ...pkg.peerDependencies })) {
    let parent = path;
    while (parent && !packages[parent + "/node_modules/" + name]) parent = parent.split("/node_modules/").slice(0, -1).join("/node_modules/");
    const sub = (parent ? parent + "/" : "") + "node_modules/" + name;
    const dep = packages[sub];
    if (!dep && pkg.peerDependenciesMeta?.[name]?.optional) continue;
    assert(dep, name);
    if (!dep.link) collect(sub, name, dep.version, dep.license);
    dependencies(dep.link ? dep.resolved : sub);
  }
}
dependencies("apps/desktop");
if (process.platform === "win32") entries.set("OpenSSL 4.1.1", "Copyright The OpenSSL Project Authors. Apache-2.0\n" +
  read(join(process.env.OPENSSL_DIR, "license.txt")));
entries.set("Apache-2.0 license", read("node_modules/typescript/LICENSE.txt"));
entries.set("SQLite", "Public domain. https://www.sqlite.org/copyright.html");
entries.set("Fonts", "The interface uses system fonts supplied by the operating system. No separate font files are distributed.");
const output = "ClipCatcher third-party notices (includes build and test dependencies)\n\n" +
  [...entries].sort(([a], [b]) => a.localeCompare(b, "en")).map(([key, text]) => key + "\n" + text).join("\n\n----------------------------------------\n\n");
if (process.platform === "win32") assert(output.includes("OpenSSL 4.1.1"));
for (const required of ["SQLCipher BSD", "age ", "@codemirror/view", "SQLite", "Fonts", "LLVM Exceptions", "Mozilla Public License Version 2.0", "2019 Jack Grigg"]) assert(output.includes(required), required);
writeFileSync(process.argv[2], output);
console.log(entries.size, "third-party entries");
