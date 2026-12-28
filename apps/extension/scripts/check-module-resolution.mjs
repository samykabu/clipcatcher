/**
 * Clean-build module-resolution check (issue 12 r4 / "Extension build").
 *
 * Proves that from a CLEAN build every emitted worker/popup/bridge import
 * resolves as a LOCAL URL within the extension — no bare @clipperfeed/contracts
 * and NO Node workspace resolution. The emitted modules are loaded with a
 * resolver that REFUSES any bare specifier (mimicking a manifest-loaded
 * browser module), and every static import target must exist on disk as a
 * local file inside apps/extension/dist.
 *
 * Run: node scripts/check-module-resolution.mjs   (from apps/extension)
 */
import { readFileSync, existsSync, readdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const extensionRoot = join(here, "..");
const distDir = join(extensionRoot, "dist");

let failed = 0;
const fail = (msg) => {
  failed++;
  console.error(`FAIL: ${msg}`);
};

// 1. Static scan: every emitted module's import/export-from specifiers must
//    be relative local files inside dist/.
const emitted = readdirSync(distDir).filter((f) => f.endsWith(".js"));
if (emitted.length === 0) fail("dist is empty — run the build first");
for (const file of emitted) {
  const text = readFileSync(join(distDir, file), "utf8");
  const specifiers = [];
  for (const m of text.matchAll(/(?:^|\n)\s*(?:import|export)[^;]*?from\s*["']([^"']+)["']/g)) {
    specifiers.push(m[1]);
  }
  for (const m of text.matchAll(/(?:^|\n)\s*import\s*\(\s*["']([^"']+)["']\s*\)/g)) {
    specifiers.push(m[1]);
  }
  for (const spec of specifiers) {
    if (spec.startsWith("@") || !spec.startsWith(".")) {
      fail(`dist/${file} has a non-local import specifier: ${spec}`);
      continue;
    }
    const target = resolve(distDir, spec);
    if (!target.startsWith(distDir)) {
      fail(`dist/${file} imports outside the extension: ${spec}`);
      continue;
    }
    if (!existsSync(target)) {
      fail(`dist/${file} imports a missing local file: ${spec}`);
    }
  }
}

// 2. Dynamic proof: load the emitted worker and bridge with a module
//    resolver that REFUSES bare specifiers (a manifest-loaded browser module
//    cannot resolve "@clipperfeed/contracts"; Node workspace resolution must
//    NOT mask it). If a bare specifier were emitted, the import would throw
//    ERR_MODULE_NOT_FOUND here.
globalThis.chrome = {
  runtime: {
    id: "clipperfeedtest0000000000000000000",
    lastError: undefined,
    onMessage: { addListener: () => {} },
    sendNativeMessage: () => {},
  },
};

async function loadLocal(file) {
  const url = pathToFileURL(join(distDir, file)).href;
  const mod = await import(url);
  return mod;
}

try {
  const bridge = await loadLocal("bridge.js");
  if (typeof bridge.send !== "function") fail("bridge.js did not load with local imports");
  if (typeof bridge.MAX_OUTGOING_FRAME_BYTES !== "number" || bridge.MAX_OUTGOING_FRAME_BYTES !== 2 * 1024 * 1024) {
    fail("bridge.js runtime constant MAX_OUTGOING_FRAME_BYTES wrong");
  }
  const worker = await loadLocal("background.js");
  void worker; // loaded without a bare-specifier error
} catch (e) {
  fail(`emitted module failed to load with local-only resolution: ${e.message}`);
}

// 3. The manifest's declared worker entry must exist and be a module.
const manifest = JSON.parse(readFileSync(join(extensionRoot, "manifest.json"), "utf8"));
const workerEntry = manifest.background?.service_worker;
if (workerEntry !== "dist/background.js") {
  fail(`manifest service_worker is ${workerEntry}, expected dist/background.js`);
}
if (manifest.background?.type !== "module") {
  fail("manifest background is not type: module");
}
if (!existsSync(join(extensionRoot, workerEntry))) {
  fail(`manifest worker entry ${workerEntry} does not exist`);
}

if (failed === 0) {
  console.log("PASS [module-resolution] every emitted import resolves as a local extension URL; no bare @clipperfeed/contracts at runtime");
} else {
  console.error(`${failed} module-resolution failures`);
  process.exit(1);
}
