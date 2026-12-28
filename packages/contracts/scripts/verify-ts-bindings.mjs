#!/usr/bin/env node
/**
 * Issue 9 r2 — tsc-level check that the contracts envelopes are mapped
 * unions: mismatched default BridgeMessage/DomainEvent pairs must be
 * COMPILE errors.
 *
 * - test/ts-binding.probe.ts     must FAIL to compile (mismatched pairs,
 *   each guarded by @ts-expect-error; if any pair compiles, tsc reports an
 *   unused '@ts-expect-error' directive and exits non-zero).
 * - test/ts-binding.positive.ts  must compile cleanly.
 *
 * Run via contracts:validate. Requires typescript (workspace hoisted).
 */
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const here = dirname(fileURLToPath(import.meta.url));
const contractsRoot = join(here, "..");
const repoRoot = join(contractsRoot, "..", "..");

// Locate the tsc entry point: workspace-hoisted typescript first.
const candidates = [
  join(repoRoot, "node_modules", "typescript", "bin", "tsc"),
  join(contractsRoot, "node_modules", "typescript", "bin", "tsc"),
];
const tsc = candidates.find((p) => existsSync(p));
if (!tsc) {
  console.error("FAIL: typescript not found; run npm install at the repo root");
  process.exit(1);
}

// Temporary tsconfig per probe: `types: []` pins the ambient-types list to
// EMPTY so @types packages hoisted by OTHER workspaces (e.g. @types/react
// pulled in by apps/desktop) are not auto-included. Without this, tsc's
// default auto-inclusion drags in TS2583/TS2304 "Cannot find name
// 'Set'/'Map'/'Iterable'" errors from those packages' .d.ts files — errors
// that have nothing to do with the envelope probes. `--types ""` on the CLI
// is not accepted (TS6044); a project config is the reliable way. The config
// is written next to the probe file so relative `files` paths resolve, and
// removed afterwards.
import { writeFileSync, rmSync } from "node:fs";

function runTsc(file) {
  const dir = dirname(file);
  const cfgPath = join(dir, ".ts-binding-probe.tsconfig.json");
  writeFileSync(
    cfgPath,
    JSON.stringify(
      {
        compilerOptions: {
          strict: true,
          noEmit: true,
          // apps/desktop/src/api/index.ts (read by the classifier probe) imports
          // its parts with a ".ts" ending, as the desktop tsconfig allows.
          allowImportingTsExtensions: true,
          types: [],
          moduleResolution: "bundler",
          module: "ESNext",
          target: "ES2022",
          lib: ["ES2022", "DOM", "ESNext.Disposable"],
        },
        files: [file],
      },
      null,
      2,
    ),
    "utf8",
  );
  try {
    return spawnSync(process.execPath, [tsc, "--project", cfgPath], {
      encoding: "utf8",
      cwd: repoRoot,
    });
  } finally {
    rmSync(cfgPath, { force: true });
  }
}

let failed = 0;

// Positive probe must compile.
const pos = runTsc(join(contractsRoot, "test", "ts-binding.positive.ts"));
if (pos.status === 0) {
  console.log("PASS [compile] ts-binding.positive.ts");
} else {
  failed++;
  console.error("FAIL [expected compile] ts-binding.positive.ts");
  console.error(pos.stdout || pos.stderr);
}

// Negative probe must NOT compile. The probe carries two kinds of lines:
// guarded mismatched pairs (@ts-expect-error) and UNGUARDED must-reject pairs.
// With working mapped unions, every must-reject line is a real compile error
// (nonzero exit) and no guarded pair reports an unused directive. With a
// broken union, every line compiles and the file exits 0. So:
//   - exit 0            => FAIL (unions not rejecting)
//   - exit nonzero + an "Unused '@ts-expect-error'" line => FAIL (a guarded
//     pair compiled, i.e. the union widened that pair to any-of)
//   - exit nonzero + only real mismatch errors on the probe file => PASS
const neg = runTsc(join(contractsRoot, "test", "ts-binding.probe.ts"));
if (neg.status !== 0) {
  const out = (neg.stdout || "") + (neg.stderr || "");
  const mentionsProbe = out.includes("ts-binding.probe.ts");
  const hasUnusedDirective = out.includes("Unused '@ts-expect-error'");
  if (!mentionsProbe) {
    failed++;
    console.error("FAIL: probe failed for an unexpected reason (module resolution?)");
    console.error(out);
  } else if (hasUnusedDirective) {
    failed++;
    console.error("FAIL: a guarded mismatched pair compiled (unused @ts-expect-error) — unions are NOT mapped");
    console.error(out);
  } else {
    console.log("PASS [reject] ts-binding.probe.ts (mismatched pairs are compile errors)");
  }
} else {
  failed++;
  console.error("FAIL [expected reject] ts-binding.probe.ts compiled — envelope unions are NOT mapped");
}

const classifierSource = `
import { clips, categories, settings, articles, type CommandName, type In, type Out } from "../../../apps/desktop/src/api/index";
type Handler<K extends CommandName> = (input: In<K>) => Promise<Out<K>>;
const bindings = {
  categories_list: categories.categoriesList,
  clips_set_category: clips.clipsSetCategory,
  clip_suggestion_dismiss: clips.clipSuggestionDismiss,
  clip_save: clips.clipSave,
  article_clip: articles.articleClip,
  learning_clear: settings.learningClear,
  learning_reset: settings.learningReset,
  learning_undo: settings.learningUndo,
};
const checked: { [K in keyof typeof bindings]: Handler<K> } = bindings;
`;
const classifierProbe = join(contractsRoot, "test", ".classifier-binding-probe.ts");
writeFileSync(classifierProbe, classifierSource);
try {
  const classifier = runTsc(classifierProbe);
  if (classifier.status === 0) console.log("PASS [compile] classifier command and result bindings");
  else {
    failed++;
    console.error("FAIL [compile] classifier command and result bindings");
    console.error(classifier.stdout || classifier.stderr);
  }
} finally {
  rmSync(classifierProbe, { force: true });
}


const homeProbe = join(contractsRoot, "test", ".home-binding-probe.ts");
try {
  const fixtures = JSON.parse(readFileSync(join(contractsRoot, "fixtures", "home", "wire.json"), "utf8"));
  const source = [
    'import type { HomeEnvelope, HomeResult, HomeCommands, HomeEvents, HomeNotifications, HomeCommandError } from "../src/index";',
  ];
  const accepted = fixtures.filter(({ valid, rejectType }) => valid || rejectType);
  for (const [index, { definition, rejectType, value }] of accepted.entries()) {
    let binding = "HomeCommandError";
    if (definition !== "error") {
      const [, route, direction] = /^(.*)_(request|result|event)$/.exec(definition);
      const key = JSON.stringify(route);
      if (direction === "event") binding = "HomeEnvelope<HomeEvents[" + key + "]>";
      else if (direction === "result") binding = "HomeResult<HomeCommands[" + key + "][1]>";
      else if (route === "home_batch_rendered") binding = "HomeEnvelope<HomeNotifications[" + key + "]>";
      else binding = "HomeEnvelope<HomeCommands[" + key + "][0]>";
    }
    if (rejectType) source.push("// @ts-expect-error Wire shape must be rejected.");
    source.push("const sample" + index + ": " + binding + " = " + JSON.stringify(value) + ";");
  }
  writeFileSync(homeProbe, source.join("\r\n") + "\r\n");
  const home = runTsc(homeProbe);
  if (home.status === 0) {
    console.log("PASS [compile] Home wire bindings (" + accepted.length + " probes)");
  } else {
    failed++;
    console.error("FAIL [compile] Home wire bindings");
    console.error(home.stdout || home.stderr);
  }
} catch (error) {
  failed++;
  console.error("FAIL [Home wire bindings]", error.message);
} finally {
  rmSync(homeProbe, { force: true });
}

process.exit(failed === 0 ? 0 : 1);