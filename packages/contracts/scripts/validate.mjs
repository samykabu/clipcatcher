#!/usr/bin/env node
/**
 * Validate the sample fixtures in packages/contracts/fixtures against the
 * JSON Schemas in packages/contracts/schemas. Exits non-zero on any failure.
 *
 * Usage: node packages/contracts/scripts/validate.mjs   (or npm run contracts:validate)
 */
import { readFileSync, readdirSync, mkdtempSync, rmSync, rmdirSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import Ajv from "ajv/dist/2020.js";
import addFormats from "ajv-formats";
import { validateBridgeEnvelope } from "../../../scripts/envelope-validator.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const contractsRoot = join(here, "..");
const schemaDir = join(contractsRoot, "schemas");
const fixtureDir = join(contractsRoot, "fixtures");

const ajv = new Ajv({ strict: false, allErrors: false });
addFormats(ajv);

// Round-19: the 26 whitespace code points shared by every consumer
// (extension, host, schemas, core's endpoint view): U+0009-U+000D, U+0020,
// U+0085, U+00A0, U+1680, U+2000-U+200A, U+2028, U+2029, U+202F, U+205F,
// U+3000, U+FEFF. Empirically (node + rustc over U+0000..U+FFFF): JS \s and
// Rust char::is_whitespace() differ only on U+0085 (JS \s, not Rust
// White_Space) and U+FEFF (Rust White_Space, not JS \s); this set is their
// union, so all runtimes reject the same endpoint chars.
const SHARED_WS = new Set([
  0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x20, 0x85, 0xa0, 0x1680,
  0x2000, 0x2001, 0x2002, 0x2003, 0x2004, 0x2005, 0x2006, 0x2007, 0x2008,
  0x2009, 0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000, 0xfeff,
]);

ajv.addKeyword({
  keyword: "x-clipsRelativePath",
  type: "string",
  // Round-17 D2/D3 (mirrors bridge.ts isValidDestinationPath, the host's
  // clips_relative_ok and the schema patterns): each segment must start and
  // end with a boundary char (no / \ : control or SHARED whitespace; interior
  // dots and spaces are fine), must not be blank-then-dot on its TRIMMED
  // form, and the first segment's TRIMMED form must not equal "clips"
  // ignoring ASCII case.
  //
  // Round-19 whitespace rule (review #11): "whitespace" is the EXPLICIT set
  // SHARED_WS below, agreed byte-for-byte between JS and Rust. JS \s and Rust
  // char::is_whitespace() disagree on exactly two chars (verified empirically
  // over U+0000..U+FFFF with node + rustc): U+0085 NEL is \s in JS but NOT
  // White_Space in Rust (Unicode 4.1 property), and U+FEFF BOM is White_Space
  // in Rust but NOT \s in JS. The shared set is their union (26 code points;
  // U+200B ZWSP is in NEITHER and stays allowed). This closes the review-18
  // G2 table: NEL and BOM endpoints are rejected everywhere. Interior checks
  // still use String.prototype.trim, whose set (the shared set minus U+0085)
  // is a superset-compatible view: a segment passing the endpoint rule can
  // never have an interior char the other runtime's trim would miss.
  validate: (_enabled, data) => {
    if (!data || data.includes("\\") || data.includes(":")) return false;
    for (const ch of data) {
      const cp = ch.codePointAt(0);
      if (cp < 0x20 || cp === 0x7f) return false;
    }
    // Boundary char: not / \ : control (C0 or DEL) and not shared whitespace.
    const boundary = (ch) => ch !== undefined && !SHARED_WS.has(ch.codePointAt(0)) &&
      !"/\\: \t".includes(ch) && !(ch.codePointAt(0) <= 0x1f) && ch.codePointAt(0) !== 0x7f;
    const segments = data.split("/");
    return segments.every((seg, i) => {
      if (seg.length === 0) return false;
      const first = seg[0], last = seg[seg.length - 1];
      if (!boundary(first) || !boundary(last)) return false; // blank/dot/whitespace endpoints
      const trimmed = seg.trim();
      if (trimmed.length === 0) return false; // whitespace-only component
      if (trimmed.startsWith(".") || trimmed.endsWith(".")) return false; // hidden on the trimmed form
      return !(i === 0 && trimmed.toLowerCase() === "clips"); // D2: trimmed first segment
    });
  },
  errors: false,
});
ajv.addKeyword({
  keyword: "x-maxUtf8Bytes",
  type: "string",
  validate: (limit, data) => Buffer.byteLength(data, "utf8") <= limit,
  errors: false,
});

ajv.addKeyword({ keyword: "x-trimmed", type: "string", validate: (_, value) => value === value.trim(), errors: false });
ajv.addKeyword({ keyword: "x-sqliteGeneration", type: "string",
  validate: (_, value) => value.length < 19 || (value.length === 19 && value <= "9223372036854775807"), errors: false });
ajv.addKeyword({ keyword: "x-uniqueClassifierSubscriptions", type: "array",
  validate: (_, values) => new Set(values.map((topic) => topic?.subscriptionId)).size === values.length, errors: false });

function loadJson(path) {
  return JSON.parse(readFileSync(path, "utf8"));
}

// Compile every schema file, keyed by its $id and by file path.
// Cross-file $refs are resolved by pre-registering all schema objects first
// (issue 9: compile failures must be fatal, not silently skipped).
const schemaFiles = [];
(function walk(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, entry.name);
    if (entry.isDirectory()) walk(p);
    else if (entry.name.endsWith(".json")) schemaFiles.push(p);
  }
})(schemaDir);

// Two-pass registration: add every schema object first so cross-file $refs
// (relative refs like "error.json", absolute $ids) resolve, then compile.
// Compile failures are fatal (issue 9): a schema that cannot be compiled
// makes every fixture against it unverifiable.
const schemasById = new Map();
for (const file of schemaFiles) {
  const schema = loadJson(file);
  if (!schema.$id) continue;
  try {
    ajv.addSchema(schema, schema.$id);
    schemasById.set(schema.$id, schema);
  } catch (err) {
    console.error(`FAIL registering schema ${file}: ${err.message}`);
    process.exitCode = 1;
  }
}
const validateById = new Map();
for (const file of schemaFiles) {
  const schema = loadJson(file);
  if (!schema.$id) continue;
  try {
    validateById.set(schema.$id, ajv.getSchema(schema.$id));
  } catch (err) {
    console.error(`FAIL compiling schema ${file}: ${err.message}`);
    process.exitCode = 1;
  }
}

// Each fixture: { "file": "...", "schema": "<$id or relative path>", "expect": "valid"|"invalid", "label": "..." }
// We map fixtures to schemas by naming convention:
//   fixtures/bridge-v1/<message>.valid.json / .invalid.json  -> schemas/bridge/v1/<message>.json
//   fixtures/events/<event>.valid.json / .invalid.json       -> schemas/events/v1.json (payload branch checked)
//   fixtures/manifest/<name>.valid.json / .invalid.json      -> schemas/plugin-manifest/v1.json
// The envelope fixtures additionally test the full envelope.

function compileForKind(kind, baseName) {
  if (kind === "bridge-v1") {
    const id = `https://clipperfeed.dev/schemas/bridge/v1/${baseName}.json`;
    const v = validateById.get(id);
    if (!v) throw new Error(`No compiled schema for ${id}`);
    return v;
  }
  if (kind === "events") return validateById.get("https://clipperfeed.dev/schemas/events/v1.json");
  if (kind === "manifest") return validateById.get("https://clipperfeed.dev/schemas/plugin-manifest/v1.json");
  throw new Error(`Unknown kind ${kind}`);
}

// Envelope: validate full { protocolVersion, type, payload } against envelope.json,
// but envelope references payload files by relative $ref which ajv resolves lazily;
// instead we validate payloads directly and separately check envelope structure.
let passed = 0;
let failed = 0;

function runCase(kind, baseName, expect, file) {
  const validator = compileForKind(kind, baseName);
  const data = loadJson(file);
  const ok = validator(data);
  const wantOk = expect === "valid";
  if (ok === wantOk) {
    passed++;
    console.log(`PASS [${expect}] ${kind}/${baseName}`);
  } else {
    failed++;
    console.error(`FAIL [expected ${expect}] ${kind}/${baseName}`);
    if (ok) {
      console.error(`  fixture was unexpectedly VALID: ${file}`);
    } else {
      for (const e of validator.errors ?? []) {
        console.error(`  - ${e.instancePath || "/"} ${e.keyword}: ${e.message}`);
      }
    }
  }
}

const bridgeMessages = [
  "status", "listDestinations", "clip-save", "clip-result",
  "feed-subscribe", "feed-result", "hub-status", "error",
  // Additive v1 messages for several vaults (BRIDGE-VAULTS.md).
  "vault-list", "vault-list-result", "waiting-list", "waiting-list-result",
  "feed-count", "feed-count-result",
];

for (const msg of bridgeMessages) {
  for (const expect of ["valid", "invalid"]) {
    const path = join(fixtureDir, "bridge-v1", `${msg}.${expect}.json`);
    try {
      runCase("bridge-v1", msg, expect, path);
    } catch (err) {
      // Issue 9: read/parse failures are fatal failures, never silent SKIPs —
      // an expected-failure fixture that cannot be read must not pass quietly.
      failed++;
      console.error(`FAIL (read/parse) bridge-v1/${msg}.${expect}: ${err.message}`);
    }
  }
}

// Events: fixtures are full envelopes (eventId/type/occurredAt/payload).
for (const ev of ["clip-saved", "clip-classified", "feed-item-upserted"]) {
  for (const expect of ["valid", "invalid"]) {
    const path = join(fixtureDir, "events", `${ev}.${expect}.json`);
    try {
      runCase("events", ev, expect, path);
    } catch (err) {
      failed++;
      console.error(`FAIL (read/parse) events/${ev}.${expect}: ${err.message}`);
    }
  }
}

// Plugin manifest fixtures.
for (const mf of ["minimal", "full", "folder-action", "folder-action-output"]) {
  for (const expect of ["valid", "invalid"]) {
    const path = join(fixtureDir, "manifest", `${mf}.${expect}.json`);
    try {
      runCase("manifest", mf, expect, path);
    } catch (err) {
      failed++;
      console.error(`FAIL (read/parse) manifest/${mf}.${expect}: ${err.message}`);
    }
  }
}

// Round-3 extra result fixtures (review: "Ajv accepted clip success WITH an
// error"): success-with-error must FAIL on both result schemas. These run
// against the standalone result schemas directly.
for (const [base, schema] of [
  ["clip-result.invalid-success-with-error", "clip-result"],
  ["feed-result.invalid-success-with-error", "feed-result"],
]) {
  const path = join(fixtureDir, "bridge-v1", `${base}.json`);
  try {
    runCase("bridge-v1", schema, "invalid", path);
  } catch (err) {
    failed++;
    console.error(`FAIL (read/parse) bridge-v1/${base}: ${err.message}`);
  }
}

// Envelope fixtures (issue 9): full { protocolVersion, type, payload } frames
// validated against envelope.json with the type bound to its payload schema.
// Fixture kinds:
//   fixtures/bridge-v1/envelope-<name>.valid.json / .invalid.json  -> envelope.json
//   fixtures/events/envelope-<name>.valid.json / .invalid.json     -> events/v1.json (envelope)
const envelopeValidator = validateById.get("https://clipperfeed.dev/schemas/bridge/v1/envelope.json");
const eventsValidator = validateById.get("https://clipperfeed.dev/schemas/events/v1.json");

function runEnvelopeCase(dir, baseName, expect, file) {
  const validator = dir === "events" ? eventsValidator : envelopeValidator;
  const data = loadJson(file);
  const ok = validator(data);
  const wantOk = expect === "valid";
  const shared = dir === "bridge-v1" ? validateBridgeEnvelope(data) : null;
  if (shared && shared.valid !== wantOk) {
    failed++;
    console.error(`FAIL [shared mismatch] envelope/${dir}/${baseName}`);
    for (const e of shared.errors ?? []) {
      console.error(`  - shared ${e.instancePath || "/"} ${e.keyword}: ${e.message}`);
    }
  }
  if (ok === wantOk) {
    passed++;
    console.log(`PASS [${expect}] envelope/${dir}/${baseName}`);
  } else {
    failed++;
    console.error(`FAIL [expected ${expect}] envelope/${dir}/${baseName}`);
    if (ok) {
      console.error(`  fixture was unexpectedly VALID: ${file}`);
    } else {
      for (const e of validator.errors ?? []) {
        console.error(`  - ${e.instancePath || "/"} ${e.keyword}: ${e.message}`);
      }
    }
  }
}

const envelopeFixtures = [
  // Valid clip.save envelope: type bound to a valid clip.save payload.
  { dir: "bridge-v1", base: "clip-save", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.valid.json") },
  // Mismatched type/payload (issue 9): clip.save type with a hub.status payload must FAIL.
  { dir: "bridge-v1", base: "mismatch-clip-save-hub-status", file: join(fixtureDir, "bridge-v1", "envelope-mismatch-clip-save-hub-status.invalid.json") },
  // Issue 9 r2: over-exclusion regression — status and listDestinations share
  // the requestId-only shape; a request-ID-only status must PASS even though
  // the same payload is also a valid listDestinations payload (binding is by
  // the outer discriminant ALONE, no else-exclusion cross-rejections).
  { dir: "bridge-v1", base: "status-request-id-only", file: join(fixtureDir, "bridge-v1", "envelope-status-request-id-only.valid.json") },
  { dir: "bridge-v1", base: "listdestinations-request-id-only", file: join(fixtureDir, "bridge-v1", "envelope-listdestinations-request-id-only.valid.json") },
  // Same overlap viewed from the wrong direction: type=status carrying a
  // destinations array (a valid listDestinations.result payload) must FAIL.
  { dir: "bridge-v1", base: "status-with-destinations", file: join(fixtureDir, "bridge-v1", "envelope-status-valid-listdestinations-overlap.invalid.json") },
  // Valid hub.status envelope (correlated unavailable state, issue 8).
  { dir: "bridge-v1", base: "hub-status-unavailable", file: join(fixtureDir, "bridge-v1", "envelope-hub-status-unavailable.valid.json") },
  // Valid connected hub.status envelope.
  { dir: "bridge-v1", base: "hub-status-connected", file: join(fixtureDir, "bridge-v1", "envelope-hub-status-connected.valid.json") },
  // Error envelope with null requestId (uncorrelatable failure, issue 8).
  { dir: "bridge-v1", base: "error-null-request-id", file: join(fixtureDir, "bridge-v1", "envelope-error-null-request-id.valid.json") },
  // Error envelope with empty-string requestId must FAIL (issue 8).
  { dir: "bridge-v1", base: "error-empty-request-id", file: join(fixtureDir, "bridge-v1", "envelope-error-empty-request-id.invalid.json") },
  // listDestinations.result envelope (issue 11). Round-3 frozen convention:
  // clips-relative destinations.
  { dir: "bridge-v1", base: "list-destinations-result", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result.valid.json") },
  // Issue 11 r3: dot segments, drive letters and absolute paths must FAIL.
  { dir: "bridge-v1", base: "list-destinations-result-dot-segments", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-dot-segments.invalid.json") },
  { dir: "bridge-v1", base: "list-destinations-result-absolute", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-absolute.invalid.json") },
  { dir: "bridge-v1", base: "list-destinations-result-129-e", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-129-e.invalid.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "list-destinations-result-del", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-del.invalid.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "list-destinations-result-clips-prefix", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-clips-prefix.invalid.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "list-destinations-result-65-emoji", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-65-emoji.invalid.json"), expect: "invalid" },
  // Issue 11 r4: ONE clips-relative rule on clip.save targetFolder too —
  // traversal, drive prefixes and a repeated leading clips/ must FAIL.
  { dir: "bridge-v1", base: "clip-save-traversal-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-traversal-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-drive-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-drive-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-clips-prefix-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-clips-prefix-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-129-e-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-129-e-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-65-emoji-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-65-emoji-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-del-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-del-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-128-e-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.valid-128-e-targetfolder.json"), expect: "valid" },
  // Round-17 D2/D3: the shared destination table across clip.save targetFolder
  // and listDestinations.result. Accepts: "Reading List/AI", "AI/clips",
  // 64 📚 (256 bytes). Rejects: trimmed-first-segment clips in any case with
  // blanks (" clips/AI", " CLiPS", " clips "), dot/blank segments on the
  // trimmed form (" .drafts", "AI/ .drafts", "AI/   /notes", "AI/notes. "),
  // and 257-byte strings (64 📚 + A, 128 é + A).
  { dir: "bridge-v1", base: "clip-save-reading-list-ai-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.valid-reading-list-ai-targetfolder.json"), expect: "valid" },
  { dir: "bridge-v1", base: "clip-save-ai-clips-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.valid-ai-clips-targetfolder.json"), expect: "valid" },
  { dir: "bridge-v1", base: "clip-save-64-book-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.valid-64-book-targetfolder.json"), expect: "valid" },
  { dir: "bridge-v1", base: "clip-save-clips-leading-space-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-clips-leading-space-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-clips-mixed-case-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-clips-mixed-case-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-clips-trailing-space-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-clips-trailing-space-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-dot-leading-space-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-dot-leading-space-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-dot-inner-segment-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-dot-inner-segment-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-blank-segment-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-blank-segment-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-dot-trailing-space-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-dot-trailing-space-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-64-book-plus-a-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-64-book-plus-a-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-128-e-plus-a-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-128-e-plus-a-targetfolder.json"), expect: "invalid" },
  // Round-18 #11 lower bound: single-character segments are VALID (the round-17
  // pattern required two endpoint characters per segment and rejected these;
  // client, host and core all accepted them).
  { dir: "bridge-v1", base: "clip-save-single-char-a-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.valid-single-char-a-targetfolder.json"), expect: "valid" },
  { dir: "bridge-v1", base: "clip-save-single-char-a-b-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.valid-single-char-a-b-targetfolder.json"), expect: "valid" },
  { dir: "bridge-v1", base: "clip-save-ai-b-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.valid-ai-b-targetfolder.json"), expect: "valid" },
  { dir: "bridge-v1", base: "clip-save-book-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.valid-book-targetfolder.json"), expect: "valid" },
  { dir: "bridge-v1", base: "list-destinations-result-d2-table", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-d2-table.invalid.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "list-destinations-result-single-char", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-single-char.valid.json"), expect: "valid" },
  { dir: "bridge-v1", base: "list-destinations-result-d2-accepts", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-d2-accepts.valid.json"), expect: "valid" },
  { dir: "bridge-v1", base: "list-destinations-result-64-book", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-64-book.valid.json"), expect: "valid" },
  { dir: "bridge-v1", base: "list-destinations-result-64-book-plus-a", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-64-book-plus-a.invalid.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "list-destinations-result-128-e-plus-a", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-128-e-plus-a.invalid.json"), expect: "invalid" },
  // Round-19 #11 whitespace parity: EVERY row of the review-18 G2 table is
  // rejected by clip.save targetFolder AND listDestinations.result under the
  // shared whitespace endpoint rule (NEL/BOM endpoints were the JS/Rust
  // disagreement; ASCII-space endpoints were already rejected by schemas and
  // host but written under a trimmed name by core — now rejected everywhere).
  { dir: "bridge-v1", base: "clip-save-nel-segment-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-nel-segment-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-nel-only-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-nel-only-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-nel-clips-prefix-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-nel-clips-prefix-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-bom-segment-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-bom-segment-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-bom-only-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-bom-only-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-bom-clips-prefix-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-bom-clips-prefix-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-leading-space-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-leading-space-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-trailing-space-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-trailing-space-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "clip-save-space-after-slash-targetfolder", file: join(fixtureDir, "bridge-v1", "envelope-clip-save.invalid-space-after-slash-targetfolder.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "list-destinations-result-nel-segment", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-nel-segment.invalid.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "list-destinations-result-nel-only", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-nel-only.invalid.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "list-destinations-result-nel-clips-prefix", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-nel-clips-prefix.invalid.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "list-destinations-result-bom-segment", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-bom-segment.invalid.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "list-destinations-result-bom-only", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-bom-only.invalid.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "list-destinations-result-bom-clips-prefix", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-bom-clips-prefix.invalid.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "list-destinations-result-leading-space", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-leading-space.invalid.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "list-destinations-result-trailing-space", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-trailing-space.invalid.json"), expect: "invalid" },
  { dir: "bridge-v1", base: "list-destinations-result-space-after-slash", file: join(fixtureDir, "bridge-v1", "envelope-list-destinations-result-space-after-slash.invalid.json"), expect: "invalid" },
  // operationStatus request envelope (issue 11).
  { dir: "bridge-v1", base: "operation-status", file: join(fixtureDir, "bridge-v1", "envelope-operation-status.valid.json") },
  // operationStatus.result envelope (issue 11).
  { dir: "bridge-v1", base: "operation-status-result", file: join(fixtureDir, "bridge-v1", "envelope-operation-status-result.valid.json") },
  // Issue 11 r2: retrieval contract — 'done' carries the stored result inline.
  { dir: "bridge-v1", base: "operation-status-result-done-with-result", file: join(fixtureDir, "bridge-v1", "envelope-operation-status-result-done-with-result.valid.json") },
  { dir: "bridge-v1", base: "operation-status-result-done-missing-result", file: join(fixtureDir, "bridge-v1", "envelope-operation-status-result-done-missing-result.invalid.json") },
  { dir: "bridge-v1", base: "operation-status-result-pending-with-result", file: join(fixtureDir, "bridge-v1", "envelope-operation-status-result-pending-with-result.invalid.json") },
  // Events envelope: valid clip.saved.
  // Additive v1 messages for the redesigned popup.
  { dir: "bridge-v1", base: "app-open-clip-without-item", file: join(fixtureDir, "bridge-v1", "envelope-app-open-clip-without-item.invalid.json") },
  { dir: "bridge-v1", base: "app-open-clip", file: join(fixtureDir, "bridge-v1", "envelope-app-open-clip.valid.json") },
  { dir: "bridge-v1", base: "app-open-program", file: join(fixtureDir, "bridge-v1", "envelope-app-open-program.invalid.json") },
  { dir: "bridge-v1", base: "app-open-result-bad-state", file: join(fixtureDir, "bridge-v1", "envelope-app-open-result-bad-state.invalid.json") },
  { dir: "bridge-v1", base: "app-open-result", file: join(fixtureDir, "bridge-v1", "envelope-app-open-result.valid.json") },
  { dir: "bridge-v1", base: "app-open", file: join(fixtureDir, "bridge-v1", "envelope-app-open.valid.json") },
  { dir: "bridge-v1", base: "clip-undo-missing-op", file: join(fixtureDir, "bridge-v1", "envelope-clip-undo-missing-op.invalid.json") },
  { dir: "bridge-v1", base: "clip-undo-path", file: join(fixtureDir, "bridge-v1", "envelope-clip-undo-path.invalid.json") },
  { dir: "bridge-v1", base: "clip-undo-result-bad-state", file: join(fixtureDir, "bridge-v1", "envelope-clip-undo-result-bad-state.invalid.json") },
  { dir: "bridge-v1", base: "clip-undo-result", file: join(fixtureDir, "bridge-v1", "envelope-clip-undo-result.valid.json") },
  { dir: "bridge-v1", base: "clip-undo", file: join(fixtureDir, "bridge-v1", "envelope-clip-undo.valid.json") },
  { dir: "bridge-v1", base: "list-folders-extra-key", file: join(fixtureDir, "bridge-v1", "envelope-list-folders-extra-key.invalid.json") },
  { dir: "bridge-v1", base: "list-folders-result-absolute", file: join(fixtureDir, "bridge-v1", "envelope-list-folders-result-absolute.invalid.json") },
  { dir: "bridge-v1", base: "list-folders-result-missing-truncated", file: join(fixtureDir, "bridge-v1", "envelope-list-folders-result-missing-truncated.invalid.json") },
  { dir: "bridge-v1", base: "list-folders-result-negative-count", file: join(fixtureDir, "bridge-v1", "envelope-list-folders-result-negative-count.invalid.json") },
  { dir: "bridge-v1", base: "list-folders-result-too-many", file: join(fixtureDir, "bridge-v1", "envelope-list-folders-result-too-many.invalid.json") },
  { dir: "bridge-v1", base: "list-folders-result-traversal", file: join(fixtureDir, "bridge-v1", "envelope-list-folders-result-traversal.invalid.json") },
  { dir: "bridge-v1", base: "list-folders-result", file: join(fixtureDir, "bridge-v1", "envelope-list-folders-result.valid.json") },
  { dir: "bridge-v1", base: "list-folders", file: join(fixtureDir, "bridge-v1", "envelope-list-folders.valid.json") },
  { dir: "bridge-v1", base: "page-lookup-file-url", file: join(fixtureDir, "bridge-v1", "envelope-page-lookup-file-url.invalid.json") },
  { dir: "bridge-v1", base: "page-lookup-page-text", file: join(fixtureDir, "bridge-v1", "envelope-page-lookup-page-text.invalid.json") },
  { dir: "bridge-v1", base: "page-lookup-result-count-without-clip", file: join(fixtureDir, "bridge-v1", "envelope-page-lookup-result-count-without-clip.invalid.json") },
  { dir: "bridge-v1", base: "page-lookup-result-none", file: join(fixtureDir, "bridge-v1", "envelope-page-lookup-result-none.valid.json") },
  { dir: "bridge-v1", base: "page-lookup-result", file: join(fixtureDir, "bridge-v1", "envelope-page-lookup-result.valid.json") },
  { dir: "bridge-v1", base: "page-lookup-too-many-feeds", file: join(fixtureDir, "bridge-v1", "envelope-page-lookup-too-many-feeds.invalid.json") },
  { dir: "bridge-v1", base: "page-lookup", file: join(fixtureDir, "bridge-v1", "envelope-page-lookup.valid.json") },
  // Additive v1 for several vaults (BRIDGE-VAULTS.md): hub.status features,
  // vault.list, the target vault on requests ("target-..."), waiting and
  // locked answers, the vault error codes, waiting.list and feed.count.
  { dir: "bridge-v1", base: "hub-status-vault", file: join(fixtureDir, "bridge-v1", "envelope-hub-status-vault.valid.json") },
  { dir: "bridge-v1", base: "hub-status-vault-locked", file: join(fixtureDir, "bridge-v1", "envelope-hub-status-vault-locked.valid.json") },
  { dir: "bridge-v1", base: "hub-status-vault-no-features", file: join(fixtureDir, "bridge-v1", "envelope-hub-status-vault-no-features.valid.json") },
  { dir: "bridge-v1", base: "hub-status-vault-disconnected", file: join(fixtureDir, "bridge-v1", "envelope-hub-status-vault-disconnected.invalid.json") },
  { dir: "bridge-v1", base: "hub-status-vault-name-disconnected", file: join(fixtureDir, "bridge-v1", "envelope-hub-status-vault-name-disconnected.invalid.json") },
  { dir: "bridge-v1", base: "hub-status-vault-locked-disconnected", file: join(fixtureDir, "bridge-v1", "envelope-hub-status-vault-locked-disconnected.invalid.json") },
  { dir: "bridge-v1", base: "hub-status-vault-features-disconnected", file: join(fixtureDir, "bridge-v1", "envelope-hub-status-vault-features-disconnected.invalid.json") },
  { dir: "bridge-v1", base: "hub-status-vault-uppercase-id", file: join(fixtureDir, "bridge-v1", "envelope-hub-status-vault-uppercase-id.invalid.json") },
  { dir: "bridge-v1", base: "hub-status-vault-unknown-feature", file: join(fixtureDir, "bridge-v1", "envelope-hub-status-vault-unknown-feature.invalid.json") },
  { dir: "bridge-v1", base: "hub-status-vault-duplicate-feature", file: join(fixtureDir, "bridge-v1", "envelope-hub-status-vault-duplicate-feature.invalid.json") },
  { dir: "bridge-v1", base: "hub-status-vault-long-name", file: join(fixtureDir, "bridge-v1", "envelope-hub-status-vault-long-name.invalid.json") },
  { dir: "bridge-v1", base: "hub-status-vault-without-path", file: join(fixtureDir, "bridge-v1", "envelope-hub-status-vault-without-path.invalid.json") },
  { dir: "bridge-v1", base: "vault-list", file: join(fixtureDir, "bridge-v1", "envelope-vault-list.valid.json") },
  { dir: "bridge-v1", base: "vault-list-extra-key", file: join(fixtureDir, "bridge-v1", "envelope-vault-list-extra-key.invalid.json") },
  { dir: "bridge-v1", base: "vault-list-result", file: join(fixtureDir, "bridge-v1", "envelope-vault-list-result.valid.json") },
  { dir: "bridge-v1", base: "vault-list-result-none-open", file: join(fixtureDir, "bridge-v1", "envelope-vault-list-result-none-open.valid.json") },
  { dir: "bridge-v1", base: "vault-list-result-empty", file: join(fixtureDir, "bridge-v1", "envelope-vault-list-result-empty.valid.json") },
  { dir: "bridge-v1", base: "vault-list-result-64", file: join(fixtureDir, "bridge-v1", "envelope-vault-list-result-64.valid.json") },
  { dir: "bridge-v1", base: "vault-list-result-too-many", file: join(fixtureDir, "bridge-v1", "envelope-vault-list-result-too-many.invalid.json") },
  { dir: "bridge-v1", base: "vault-list-result-path", file: join(fixtureDir, "bridge-v1", "envelope-vault-list-result-path.invalid.json") },
  { dir: "bridge-v1", base: "vault-list-result-negative-waiting", file: join(fixtureDir, "bridge-v1", "envelope-vault-list-result-negative-waiting.invalid.json") },
  { dir: "bridge-v1", base: "vault-list-result-missing-available", file: join(fixtureDir, "bridge-v1", "envelope-vault-list-result-missing-available.invalid.json") },
  { dir: "bridge-v1", base: "vault-list-result-locked-not-encrypted", file: join(fixtureDir, "bridge-v1", "envelope-vault-list-result-locked-not-encrypted.invalid.json") },
  { dir: "bridge-v1", base: "vault-list-result-bad-id", file: join(fixtureDir, "bridge-v1", "envelope-vault-list-result-bad-id.invalid.json") },
  { dir: "bridge-v1", base: "vault-list-result-long-name", file: join(fixtureDir, "bridge-v1", "envelope-vault-list-result-long-name.invalid.json") },
  { dir: "bridge-v1", base: "vault-list-result-bad-open-id", file: join(fixtureDir, "bridge-v1", "envelope-vault-list-result-bad-open-id.invalid.json") },
  { dir: "bridge-v1", base: "target-clip-save", file: join(fixtureDir, "bridge-v1", "envelope-target-clip-save.valid.json") },
  { dir: "bridge-v1", base: "target-clip-save-bad-id", file: join(fixtureDir, "bridge-v1", "envelope-target-clip-save-bad-id.invalid.json") },
  { dir: "bridge-v1", base: "target-feed-subscribe", file: join(fixtureDir, "bridge-v1", "envelope-target-feed-subscribe.valid.json") },
  { dir: "bridge-v1", base: "target-feed-subscribe-bad-id", file: join(fixtureDir, "bridge-v1", "envelope-target-feed-subscribe-bad-id.invalid.json") },
  { dir: "bridge-v1", base: "target-list-folders", file: join(fixtureDir, "bridge-v1", "envelope-target-list-folders.valid.json") },
  { dir: "bridge-v1", base: "target-list-folders-bad-id", file: join(fixtureDir, "bridge-v1", "envelope-target-list-folders-bad-id.invalid.json") },
  { dir: "bridge-v1", base: "target-list-destinations", file: join(fixtureDir, "bridge-v1", "envelope-target-list-destinations.valid.json") },
  { dir: "bridge-v1", base: "target-list-destinations-bad-id", file: join(fixtureDir, "bridge-v1", "envelope-target-list-destinations-bad-id.invalid.json") },
  { dir: "bridge-v1", base: "target-page-lookup", file: join(fixtureDir, "bridge-v1", "envelope-target-page-lookup.valid.json") },
  { dir: "bridge-v1", base: "target-page-lookup-bad-id", file: join(fixtureDir, "bridge-v1", "envelope-target-page-lookup-bad-id.invalid.json") },
  { dir: "bridge-v1", base: "target-clip-undo", file: join(fixtureDir, "bridge-v1", "envelope-target-clip-undo.valid.json") },
  { dir: "bridge-v1", base: "target-clip-undo-bad-id", file: join(fixtureDir, "bridge-v1", "envelope-target-clip-undo-bad-id.invalid.json") },
  { dir: "bridge-v1", base: "target-operation-status", file: join(fixtureDir, "bridge-v1", "envelope-target-operation-status.valid.json") },
  { dir: "bridge-v1", base: "target-operation-status-bad-id", file: join(fixtureDir, "bridge-v1", "envelope-target-operation-status-bad-id.invalid.json") },
  { dir: "bridge-v1", base: "target-app-open", file: join(fixtureDir, "bridge-v1", "envelope-target-app-open.valid.json") },
  { dir: "bridge-v1", base: "target-app-open-feeds", file: join(fixtureDir, "bridge-v1", "envelope-target-app-open-feeds.valid.json") },
  { dir: "bridge-v1", base: "target-app-open-bad-id", file: join(fixtureDir, "bridge-v1", "envelope-target-app-open-bad-id.invalid.json") },
  { dir: "bridge-v1", base: "target-clip-result", file: join(fixtureDir, "bridge-v1", "envelope-target-clip-result.valid.json") },
  { dir: "bridge-v1", base: "target-clip-result-waiting", file: join(fixtureDir, "bridge-v1", "envelope-target-clip-result-waiting.valid.json") },
  { dir: "bridge-v1", base: "target-clip-result-waiting-false", file: join(fixtureDir, "bridge-v1", "envelope-target-clip-result-waiting-false.invalid.json") },
  { dir: "bridge-v1", base: "target-clip-result-failure-waiting", file: join(fixtureDir, "bridge-v1", "envelope-target-clip-result-failure-waiting.invalid.json") },
  { dir: "bridge-v1", base: "target-clip-result-failure", file: join(fixtureDir, "bridge-v1", "envelope-target-clip-result-failure.valid.json") },
  { dir: "bridge-v1", base: "target-clip-result-bad-id", file: join(fixtureDir, "bridge-v1", "envelope-target-clip-result-bad-id.invalid.json") },
  { dir: "bridge-v1", base: "target-feed-result", file: join(fixtureDir, "bridge-v1", "envelope-target-feed-result.valid.json") },
  { dir: "bridge-v1", base: "target-feed-result-waiting", file: join(fixtureDir, "bridge-v1", "envelope-target-feed-result-waiting.valid.json") },
  { dir: "bridge-v1", base: "target-feed-result-waiting-false", file: join(fixtureDir, "bridge-v1", "envelope-target-feed-result-waiting-false.invalid.json") },
  { dir: "bridge-v1", base: "target-feed-result-failure-waiting", file: join(fixtureDir, "bridge-v1", "envelope-target-feed-result-failure-waiting.invalid.json") },
  { dir: "bridge-v1", base: "target-feed-result-waiting-already", file: join(fixtureDir, "bridge-v1", "envelope-target-feed-result-waiting-already.invalid.json") },
  { dir: "bridge-v1", base: "target-operation-status-result-waiting", file: join(fixtureDir, "bridge-v1", "envelope-target-operation-status-result-waiting.valid.json") },
  { dir: "bridge-v1", base: "target-operation-status-result-waiting-false", file: join(fixtureDir, "bridge-v1", "envelope-target-operation-status-result-waiting-false.invalid.json") },
  { dir: "bridge-v1", base: "target-page-lookup-result", file: join(fixtureDir, "bridge-v1", "envelope-target-page-lookup-result.valid.json") },
  { dir: "bridge-v1", base: "target-page-lookup-result-locked", file: join(fixtureDir, "bridge-v1", "envelope-target-page-lookup-result-locked.valid.json") },
  { dir: "bridge-v1", base: "target-page-lookup-result-locked-clip", file: join(fixtureDir, "bridge-v1", "envelope-target-page-lookup-result-locked-clip.invalid.json") },
  { dir: "bridge-v1", base: "target-page-lookup-result-locked-count", file: join(fixtureDir, "bridge-v1", "envelope-target-page-lookup-result-locked-count.invalid.json") },
  { dir: "bridge-v1", base: "target-page-lookup-result-locked-following", file: join(fixtureDir, "bridge-v1", "envelope-target-page-lookup-result-locked-following.invalid.json") },
  { dir: "bridge-v1", base: "target-page-lookup-result-locked-categories", file: join(fixtureDir, "bridge-v1", "envelope-target-page-lookup-result-locked-categories.invalid.json") },
  { dir: "bridge-v1", base: "target-page-lookup-result-locked-suggestion", file: join(fixtureDir, "bridge-v1", "envelope-target-page-lookup-result-locked-suggestion.invalid.json") },
  { dir: "bridge-v1", base: "target-page-lookup-result-locked-false", file: join(fixtureDir, "bridge-v1", "envelope-target-page-lookup-result-locked-false.invalid.json") },
  { dir: "bridge-v1", base: "target-list-folders-result", file: join(fixtureDir, "bridge-v1", "envelope-target-list-folders-result.valid.json") },
  { dir: "bridge-v1", base: "target-list-folders-result-locked", file: join(fixtureDir, "bridge-v1", "envelope-target-list-folders-result-locked.valid.json") },
  { dir: "bridge-v1", base: "target-list-folders-result-locked-folder-count", file: join(fixtureDir, "bridge-v1", "envelope-target-list-folders-result-locked-folder-count.invalid.json") },
  { dir: "bridge-v1", base: "target-list-folders-result-locked-total", file: join(fixtureDir, "bridge-v1", "envelope-target-list-folders-result-locked-total.invalid.json") },
  { dir: "bridge-v1", base: "target-list-folders-result-locked-false", file: join(fixtureDir, "bridge-v1", "envelope-target-list-folders-result-locked-false.invalid.json") },
  { dir: "bridge-v1", base: "error-vault-locked", file: join(fixtureDir, "bridge-v1", "envelope-error-vault-locked.valid.json") },
  { dir: "bridge-v1", base: "error-vault-changed", file: join(fixtureDir, "bridge-v1", "envelope-error-vault-changed.valid.json") },
  { dir: "bridge-v1", base: "error-vault-unknown", file: join(fixtureDir, "bridge-v1", "envelope-error-vault-unknown.valid.json") },
  { dir: "bridge-v1", base: "error-vault-bad-id", file: join(fixtureDir, "bridge-v1", "envelope-error-vault-bad-id.invalid.json") },
  { dir: "bridge-v1", base: "error-vault-path", file: join(fixtureDir, "bridge-v1", "envelope-error-vault-path.invalid.json") },
  { dir: "bridge-v1", base: "error-vault-gone-code", file: join(fixtureDir, "bridge-v1", "envelope-error-vault-gone-code.invalid.json") },
  { dir: "bridge-v1", base: "waiting-list", file: join(fixtureDir, "bridge-v1", "envelope-waiting-list.valid.json") },
  { dir: "bridge-v1", base: "waiting-list-open-vault", file: join(fixtureDir, "bridge-v1", "envelope-waiting-list-open-vault.valid.json") },
  { dir: "bridge-v1", base: "waiting-list-bad-id", file: join(fixtureDir, "bridge-v1", "envelope-waiting-list-bad-id.invalid.json") },
  { dir: "bridge-v1", base: "waiting-list-result", file: join(fixtureDir, "bridge-v1", "envelope-waiting-list-result.valid.json") },
  { dir: "bridge-v1", base: "waiting-list-result-empty", file: join(fixtureDir, "bridge-v1", "envelope-waiting-list-result-empty.valid.json") },
  { dir: "bridge-v1", base: "waiting-list-result-100", file: join(fixtureDir, "bridge-v1", "envelope-waiting-list-result-100.valid.json") },
  { dir: "bridge-v1", base: "waiting-list-result-too-many", file: join(fixtureDir, "bridge-v1", "envelope-waiting-list-result-too-many.invalid.json") },
  { dir: "bridge-v1", base: "waiting-list-result-title", file: join(fixtureDir, "bridge-v1", "envelope-waiting-list-result-title.invalid.json") },
  { dir: "bridge-v1", base: "waiting-list-result-url", file: join(fixtureDir, "bridge-v1", "envelope-waiting-list-result-url.invalid.json") },
  { dir: "bridge-v1", base: "waiting-list-result-bad-state", file: join(fixtureDir, "bridge-v1", "envelope-waiting-list-result-bad-state.invalid.json") },
  { dir: "bridge-v1", base: "waiting-list-result-no-timezone", file: join(fixtureDir, "bridge-v1", "envelope-waiting-list-result-no-timezone.invalid.json") },
  { dir: "bridge-v1", base: "waiting-list-result-missing-vault", file: join(fixtureDir, "bridge-v1", "envelope-waiting-list-result-missing-vault.invalid.json") },
  { dir: "bridge-v1", base: "waiting-list-result-negative", file: join(fixtureDir, "bridge-v1", "envelope-waiting-list-result-negative.invalid.json") },
  { dir: "bridge-v1", base: "feed-count", file: join(fixtureDir, "bridge-v1", "envelope-feed-count.valid.json") },
  { dir: "bridge-v1", base: "feed-count-open-vault", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-open-vault.valid.json") },
  { dir: "bridge-v1", base: "feed-count-extra-key", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-extra-key.invalid.json") },
  { dir: "bridge-v1", base: "feed-count-result", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-result.valid.json") },
  { dir: "bridge-v1", base: "feed-count-result-minimal", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-result-minimal.valid.json") },
  { dir: "bridge-v1", base: "feed-count-result-locked", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-result-locked.valid.json") },
  { dir: "bridge-v1", base: "feed-count-result-200", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-result-200.valid.json") },
  { dir: "bridge-v1", base: "feed-count-result-too-many", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-result-too-many.invalid.json") },
  { dir: "bridge-v1", base: "feed-count-result-locked-feeds", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-result-locked-feeds.invalid.json") },
  { dir: "bridge-v1", base: "feed-count-result-locked-unread", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-result-locked-unread.invalid.json") },
  { dir: "bridge-v1", base: "feed-count-result-locked-failing", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-result-locked-failing.invalid.json") },
  { dir: "bridge-v1", base: "feed-count-result-locked-items", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-result-locked-items.invalid.json") },
  { dir: "bridge-v1", base: "feed-count-result-missing-unread", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-result-missing-unread.invalid.json") },
  { dir: "bridge-v1", base: "feed-count-result-missing-locked", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-result-missing-locked.invalid.json") },
  { dir: "bridge-v1", base: "feed-count-result-negative", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-result-negative.invalid.json") },
  { dir: "bridge-v1", base: "feed-count-result-item-long-title", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-result-item-long-title.invalid.json") },
  { dir: "bridge-v1", base: "feed-count-result-item-address", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-result-item-address.invalid.json") },
  { dir: "bridge-v1", base: "feed-count-result-item-moved-string", file: join(fixtureDir, "bridge-v1", "envelope-feed-count-result-item-moved-string.invalid.json") },
  { dir: "events", base: "clip-saved", file: join(fixtureDir, "events", "envelope-clip-saved.valid.json") },
  // Events envelope: mismatched type/payload must FAIL.
  { dir: "events", base: "mismatch-clip-classified-feed-item", file: join(fixtureDir, "events", "envelope-mismatch-clip-classified-feed-item.invalid.json") },
];

for (const fx of envelopeFixtures) {
  const expect = fx.expect ?? (fx.file.endsWith(".invalid.json") ? "invalid" : "valid");
  try {
    runEnvelopeCase(fx.dir, fx.base, expect, fx.file);
  } catch (err) {
    // Issue 9: a read/parse failure is a FAILED fixture, never a silent SKIP.
    failed++;
    console.error(`FAIL (read/parse) envelope/${fx.dir}/${fx.base}: ${err.message}`);
  }
}

// Classifier v1 fixtures (F09 local classifier). Each fixture maps to its
// standalone schema by the schemas/classifier/v1/<base>.json $id. The base
// name before the first dot is the schema; the suffix encodes the expectation.
const classifierFixtures = [
  ["category", "valid"],
  ["category", "invalid-empty-name"],
  ["category", "invalid-missing"],
  ["confirmed-label", "valid"],
  ["confirmed-label", "invalid-missing-clippath"],
  ["feed-topic", "valid"],
  ["feed-topic", "invalid-missing-subscription"],
  ["classifier-suggestion", "valid-suggest"],
  ["classifier-suggestion", "valid-abstain"],
  ["classifier-suggestion", "invalid-abstain-with-category"],
  ["classifier-suggestion", "invalid-suggest-no-category"],
  ["classifier-settings", "valid"],
  ["classifier-settings", "invalid-missing"],
];
for (const [schema, variant] of classifierFixtures) {
  const expect = variant.startsWith("invalid") ? "invalid" : "valid";
  const file = join(fixtureDir, "classifier-v1", `${schema}.${variant}.json`);
  const id = `https://clipperfeed.dev/schemas/classifier/v1/${schema}.json`;
  const validator = validateById.get(id);
  if (!validator) {
    failed++;
    console.error(`FAIL (no schema) classifier-v1/${schema}.${variant}: ${id} not registered`);
    continue;
  }
  try {
    const data = loadJson(file);
    const ok = validator(data);
    if (ok === (expect === "valid")) {
      passed++;
      console.log(`PASS [${expect}] classifier-v1/${schema}.${variant}`);
    } else {
      failed++;
      console.error(`FAIL [expected ${expect}] classifier-v1/${schema}.${variant}`);
      for (const e of validator.errors ?? []) {
        console.error(`  - ${e.instancePath || "/"} ${e.keyword}: ${e.message}`);
      }
    }
  } catch (err) {
    failed++;
    console.error(`FAIL (read/parse) classifier-v1/${schema}.${variant}: ${err.message}`);
  }
}

const classifierV2 = "https://clipperfeed.dev/schemas/classifier/v2/commands.json";
function classifierCase(ref, value, expect, label = ref) {
  const check = ajv.getSchema(ref.startsWith("#") ? classifierV2 + ref : ref);
  if (check && check(value) === expect) {
    passed++;
    console.log("PASS [classifier contract] " + label);
  } else {
    failed++;
    console.error("FAIL [classifier contract] " + label, check?.errors ?? "");
  }
}
const selectionSchema = "https://clipperfeed.dev/schemas/classifier/v1/clip-selection.json";
const revision = { size_bytes: 3, modified_ms: 4, content_hash: "a".repeat(64) };
for (const [clipKey, expect] of [
  ["ع".repeat(768), true], ["ع".repeat(768) + "x", false],
  ["a".repeat(1536), true], ["a".repeat(1537), false], ["key\0id", false],
]) {
  classifierCase(selectionSchema, { clipKey, revision }, expect,
    "selection at " + Buffer.byteLength(clipKey, "utf8") + " UTF-8 bytes (" + expect + ")");
}
classifierCase(selectionSchema, { clipKey: "a", revision: { ...revision, extra: 1 } }, false, "selection with unknown field");
classifierCase(selectionSchema, { clipKey: "a", revision: { ...revision, size_bytes: 2 ** 53 } }, false, "unsafe selection size");
const samplesDir = mkdtempSync(join(tmpdir(), "clipperfeed-wire-"));
const samplesPath = join(samplesDir, "rust-examples.json");
try {
  const rust = spawnSync("cargo", ["test", "--locked", "-p", "clipperfeed-desktop", "--lib",
    "classifier_wire_samples", "--", "--exact", "tests::classifier_wire_samples"], {
    cwd: join(contractsRoot, "..", ".."), encoding: "utf8", timeout: 1_200_000, // a first build is part of it
    env: { ...process.env, CLIPPERFEED_CLASSIFIER_WIRE_SAMPLES: samplesPath },
  });
  if (rust.error || rust.status !== 0) {
    throw new Error(rust.error?.message ?? (rust.stdout + rust.stderr));
  }
  const examples = loadJson(samplesPath);
  const definitions = schemasById.get(classifierV2).$defs;
  const names = new Set(examples.map(([name]) => name));
  for (const name of Object.keys(definitions).filter((name) => name.endsWith("_request") || name.endsWith("_result"))) {
    if (!names.has(name)) throw new Error("Missing live Rust example for " + name);
  }
  for (const [name, value] of examples) {
    classifierCase("#/$defs/" + name, value, true, "Rust " + name);
  }
  const [_, stamp] = examples.find(([name]) => name === "classifier_classify_clip_result");
  const abstention = examples.find(([name, value]) => name === "classifier_get_suggestion_result" && value?.suggestion?.abstain)?.[1];
  if (!abstention) throw new Error("Rust emits no abstention");
  classifierCase("#/$defs/stampedSuggestion", { ...stamp, suggestion: { ...stamp.suggestion, reason: null } },
    false, "reject inactive reason on an actual Rust suggestion");
  classifierCase("#/$defs/stampedSuggestion", { ...abstention, suggestion: { ...abstention.suggestion, category: null } },
    false, "reject inactive category on an actual Rust abstention");
} catch (error) {
  failed++;
  console.error("FAIL [classifier Rust examples]", error.message);
} finally {
  rmSync(samplesPath, { force: true });
  rmdirSync(samplesDir);
}


const homeV1 = "https://clipperfeed.dev/schemas/home/v1/commands.json";
try {
  const examples = loadJson(join(fixtureDir, "home", "wire.json"));
  const covered = new Set(examples.filter(({ valid }) => valid).map(({ definition }) => definition));
  for (const name of Object.keys(schemasById.get(homeV1).$defs)) {
    if (/(?:_request|_result|_event)$/.test(name) && !covered.has(name)) {
      throw new Error("Missing valid Home fixture for " + name);
    }
  }
  for (const { name, definition, valid, value } of examples) {
    const check = ajv.getSchema(homeV1 + "#/$defs/" + definition);
    if (!check) throw new Error("Missing Home schema for " + definition);
    // JSON Schema expresses the nullable pair. Endpoint equality is a
    // cross-field check on the command boundary.
    const windows = {
      home_set_window_request: value?.input,
      home_get_window_result: value?.result,
      home_set_window_result: value?.result,
      home_get_snapshot_result: value?.result?.window,
    };
    const window = windows[definition];
    const equalEndpoints = typeof window?.startMinute === "number" && window.startMinute === window.endMinute;
    if ((check(value) && !equalEndpoints) === valid) {
      passed++;
      console.log("PASS [Home wire] " + name + " (" + definition + ")");
    } else {
      failed++;
      console.error("FAIL [Home wire] " + name + " (" + definition + ")", check.errors ?? []);
    }
  }

  const rust = spawnSync("cargo", ["test", "--locked", "-p", "clipperfeed-core", "--test",
    "home_wire", "--", "--exact", "home_wire_samples", "--nocapture"], {
    cwd: join(contractsRoot, "..", ".."), encoding: "utf8", timeout: 1_200_000, // a first build is part of it
  });
  if (rust.error || rust.status !== 0) {
    throw new Error(rust.error?.message ?? (rust.stdout + rust.stderr));
  }
  process.stdout.write(rust.stdout);
} catch (error) {
  failed++;
  console.error("FAIL [Home wire]", error.message);
}

console.log(`\n${passed} passed, ${failed} failed`);
if (failed > 0) process.exitCode = 1;
