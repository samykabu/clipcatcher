// Pack-and-typecheck test (RS-8 T019/T020, FR-015, SC-002).
//
// Packs the SDK (npm pack) into a temp directory, installs it into a fresh
// external project, and typechecks a consumer file against the emitted
// dist/*.d.ts. Asserts zero type errors — proving an external author can
// consume the packaged SDK without reaching into src/.
import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const sdkRoot = resolve(here, "..");

function run(cmd: string, args: string[], cwd: string) {
  return execFileSync(cmd, args, { cwd, stdio: ["ignore", "pipe", "pipe"], shell: process.platform === "win32" ? "cmd.exe" : undefined });
}

test("packed SDK typechecks a temp external consumer project (SC-002)", async () => {
  const work = join(tmpdir(), `clipperfeed-pack-check-${process.pid}`);
  rmSync(work, { recursive: true, force: true });
  mkdirSync(work, { recursive: true });
  try {
    // 1. Build the SDK (dist/ JS + .d.ts).
    run("npm", ["run", "build"], sdkRoot);

    // 2. Pack it into a tarball inside the temp dir.
    const packOut = run("npm", ["pack", "--pack-destination", work], sdkRoot).toString();
    const tarballName = packOut.trim().split(/\r?\n/).pop() ?? "";
    const tarball = join(work, tarballName);
    assert.ok(existsSync(tarball), `npm pack produced a tarball (got: ${packOut.trim()})`);

    // 3. Create a fresh external consumer project.
    const consumer = join(work, "consumer");
    mkdirSync(consumer, { recursive: true });
    writeFileSync(
      join(consumer, "package.json"),
      JSON.stringify(
        {
          name: "external-consumer",
          version: "0.0.0",
          type: "module",
          private: true,
          dependencies: { "@clipperfeed/plugin-sdk": `file:${tarball}` },
          devDependencies: { typescript: "^5.6.0" },
        },
        null,
        2,
      ),
    );
    writeFileSync(
      join(consumer, "tsconfig.json"),
      JSON.stringify(
        {
          compilerOptions: {
            target: "ES2022",
            module: "ESNext",
            moduleResolution: "bundler",
            strict: true,
            noEmit: true,
            skipLibCheck: true,
          },
          include: ["main.ts"],
        },
        null,
        2,
      ),
    );
    // A consumer file that imports the SDK's public API and exercises the
    // types the external author needs (manifest, harness, ABI types).
    writeFileSync(
      join(consumer, "main.ts"),
      [
        `import { createTestHarness, validateManifest, checkApiRange } from "@clipperfeed/plugin-sdk";`,
        `import type { PluginManifest, HostApi, Capability } from "@clipperfeed/plugin-sdk";`,
        ``,
        `const manifest: PluginManifest = {`,
        `  pluginId: "dev.external.consumer",`,
        `  publisher: "External Author",`,
        `  version: "0.1.0",`,
        `  apiRange: ">=1.0.0 <2.0.0",`,
        `  entryPoint: "plugin.wasm",`,
        `  capabilities: ["events.clip.saved", "commands.item.read"] satisfies Capability[],`,
        `};`,
        `const harness = createTestHarness({ grantedCapabilities: manifest.capabilities });`,
        `const host: HostApi = harness.host;`,
        `void host;`,
        `const check = await validateManifest(manifest);`,
        `if (!check.valid) throw new Error(check.errors.join("; "));`,
        `const range = checkApiRange(manifest);`,
        `if (!range.compatible) throw new Error(range.reason ?? "incompatible");`,
        ``,
      ].join("\n"),
    );

    // 4. Install the tarball + typescript, then typecheck. Zero errors = pass.
    run("npm", ["install", "--no-audit", "--no-fund", "--ignore-scripts"], consumer);
    const tsc = run("npx", ["tsc", "--noEmit", "-p", "tsconfig.json"], consumer);
    assert.equal(tsc.toString(), "", "external consumer typechecks with zero errors");
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});
