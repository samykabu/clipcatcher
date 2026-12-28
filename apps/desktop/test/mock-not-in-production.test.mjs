// The mock backend never reaches a production build.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync, statSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { MOCK_MARKER } from "../src/mock/marker.ts";

const desktop = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const src = path.join(desktop, "src");
const mockDir = path.join(src, "mock");
const SAMPLE_TITLE = "Your files should outlive the app";

function filesUnder(dir) {
  const out = [];
  for (const name of readdirSync(dir)) {
    const full = path.join(dir, name);
    if (statSync(full).isDirectory()) out.push(...filesUnder(full));
    else out.push(full);
  }
  return out;
}

const inside = (dir, file) => !path.relative(dir, file).startsWith("..");

test("the marker and the sample title really are in the mock's code", () => {
  assert.match(MOCK_MARKER, /^cf-mock-/);
  const code = filesUnder(mockDir).filter((f) => f.endsWith(".ts"));
  const text = (name) => readFileSync(path.join(mockDir, name), "utf8");
  assert.ok(text("marker.ts").includes(MOCK_MARKER));
  assert.match(text("index.ts"), /marker: MOCK_MARKER/, "index.ts uses the marker, so a bundle of the mock would hold it");
  assert.ok(code.some((f) => readFileSync(f, "utf8").includes(SAMPLE_TITLE)));
});

test("nothing outside src/mock imports the mock, and index.html does not name it", () => {
  const sources = filesUnder(src).filter((f) => /\.(ts|tsx|mts|js|jsx|mjs|css|html)$/.test(f) && !inside(mockDir, f));
  assert.ok(sources.length > 20, "the app's sources were found");
  const importing = /(?:\bfrom\s*|\bimport\s*\(?\s*|\brequire\s*\(\s*)["']([^"']+)["']/g;
  const offenders = [];
  for (const file of sources) {
    const text = readFileSync(file, "utf8");
    for (const m of text.matchAll(importing)) {
      const target = m[1];
      if (!target.startsWith(".") && !target.startsWith("/")) continue;
      const resolved = target.startsWith("/") ? path.join(desktop, target) : path.resolve(path.dirname(file), target);
      if (inside(mockDir, resolved)) offenders.push(`${path.relative(desktop, file)} imports ${target}`);
    }
    if (text.includes(MOCK_MARKER) || text.includes("__CF_MOCK__")) offenders.push(`${path.relative(desktop, file)} names the mock`);
  }
  assert.deepEqual(offenders, []);
  const html = readFileSync(path.join(desktop, "index.html"), "utf8");
  assert.doesNotMatch(html, /mock/i);
});

test("a production build holds neither the marker nor the sample data", { timeout: 600_000 }, () => {
  const outDir = mkdtempSync(path.join(os.tmpdir(), "cf-mock-proof-"));
  try {
    const vite = path.join(desktop, "..", "..", "node_modules", "vite", "bin", "vite.js");
    const local = path.join(desktop, "node_modules", "vite", "bin", "vite.js");
    let bin = vite;
    try {
      statSync(local);
      bin = local;
    } catch { /* hoisted to the workspace root */ }
    const built = spawnSync(process.execPath, [bin, "build", "--outDir", outDir, "--emptyOutDir"], {
      cwd: desktop, encoding: "utf8", timeout: 540_000, env: { ...process.env, NODE_ENV: "production" },
    });
    assert.equal(built.error, undefined, `the build could not start: ${built.error?.message}`);
    assert.equal(built.status, 0, `the production build failed:\n${built.stdout}\n${built.stderr}`);

    const emitted = filesUnder(outDir);
    assert.ok(emitted.some((f) => f.endsWith(".html")), "the build wrote index.html");
    const scripts = emitted.filter((f) => f.endsWith(".js"));
    assert.ok(scripts.length > 0, "the build wrote scripts");
    assert.ok(scripts.some((f) => statSync(f).size > 50_000), "the app itself is in the build");
    for (const file of emitted) {
      const text = readFileSync(file, "latin1");
      const name = path.relative(outDir, file);
      assert.ok(!text.includes(MOCK_MARKER), `${name} holds the mock's marker`);
      assert.ok(!text.includes(SAMPLE_TITLE), `${name} holds sample data`);
      assert.ok(!text.includes("__CF_MOCK__"), `${name} names the mock`);
      assert.ok(!/mock\/install/.test(text), `${name} loads the mock`);
    }
  } finally {
    rmSync(outDir, { recursive: true, force: true });
  }
});
