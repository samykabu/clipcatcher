#!/usr/bin/env node
/**
 * Extension build (issue 12 r4 / "Extension build · Keep #12 working").
 *
 * 1. `tsc -p tsconfig.json` — emits dist/{bridge,background,popup}.js.
 *    The emitted worker and bridge still carry BARE runtime imports of
 *    "@clipperfeed/contracts" (byte-budget constants). A manifest-loaded
 *    browser module cannot resolve a bare specifier, and Node workspace
 *    resolution masked that in tests. Type-only imports vanish at emit and
 *    are untouched.
 * 2. `generate-constants.mjs` — writes the local runtime constants module
 *    `dist/contracts-runtime.js` FROM the shared source (packages/contracts
 *    src/index.ts), then rewrites every `from "@clipperfeed/contracts"`
 *    runtime import in dist/*.js to that local file, so every emitted
 *    import resolves as a local extension URL with NO Node resolution.
 */
import { spawnSync } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { existsSync } from "node:fs";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const here = dirname(fileURLToPath(import.meta.url));
const extensionRoot = join(here, "..");
const repoRoot = join(extensionRoot, "..", "..");

// 1. tsc
const tscCandidates = [
  join(repoRoot, "node_modules", "typescript", "bin", "tsc"),
  join(extensionRoot, "node_modules", "typescript", "bin", "tsc"),
];
const tsc = tscCandidates.find((p) => existsSync(p));
if (!tsc) {
  console.error("FAIL: typescript not found; run npm install at the repo root");
  process.exit(1);
}
const tscResult = spawnSync(process.execPath, [tsc, "-p", join(extensionRoot, "tsconfig.json")], {
  encoding: "utf8",
  cwd: extensionRoot,
});
if (tscResult.status !== 0) {
  console.error(tscResult.stdout || "");
  console.error(tscResult.stderr || "");
  console.error("FAIL: tsc build failed");
  process.exit(tscResult.status ?? 1);
}
console.log("PASS [tsc] extension build");

// 2. local runtime constants + import rewrite
const gen = join(here, "generate-constants.mjs");
const genResult = spawnSync(process.execPath, [gen], { encoding: "utf8", cwd: extensionRoot });
process.stdout.write(genResult.stdout || "");
process.stderr.write(genResult.stderr || "");
process.exit(genResult.status ?? 0);
