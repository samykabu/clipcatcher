/**
 * Shared bridge envelope validator (issue 13 r4): compiles the bridge v1
 * schemas from packages/contracts ONCE and exposes them to both the
 * validate-envelope.mjs stdin CLI and scripts/test-handshake.mjs.
 *
 * Importing this module has no side effects beyond schema compilation — it
 * never reads stdin and never exits the process.
 */
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const here = dirname(fileURLToPath(import.meta.url));
// scripts/ lives at <repo>/scripts, so the repo root is one level up.
const repoRoot = join(here, "..");
const contractsRoot = join(repoRoot, "packages", "contracts");

// Ajv lives in the workspace root node_modules (contracts devDependency,
// hoisted by npm workspaces). Resolve from the repo root.
const Ajv = require("ajv/dist/2020.js").default ?? require("ajv/dist/2020.js");
const addFormats = require("ajv-formats");

const schemaFiles = [];
(function walk(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, entry.name);
    if (entry.isDirectory()) walk(p);
    else if (entry.name.endsWith(".json")) schemaFiles.push(p);
  }
})(join(contractsRoot, "schemas"));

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
for (const file of schemaFiles) {
  const schema = JSON.parse(readFileSync(file, "utf8"));
  if (schema.$id) ajv.addSchema(schema, schema.$id);
}

export const ENVELOPE_SCHEMA_ID =
  "https://clipperfeed.dev/schemas/bridge/v1/envelope.json";

const validateEnvelope = ajv.getSchema(ENVELOPE_SCHEMA_ID);
if (!validateEnvelope) {
  throw new Error(`envelope schema not compiled: ${ENVELOPE_SCHEMA_ID}`);
}

/**
 * Validates one parsed envelope against the complete bridge v1 schema.
 * @param {unknown} reply parsed JSON value
 * @returns {{valid: boolean, errors: Array<{instancePath: string, keyword: string, message: string}>}}
 */
export function validateBridgeEnvelope(reply) {
  const valid = validateEnvelope(reply);
  return {
    valid: valid !== false,
    errors: valid ? [] : validateEnvelope.errors ?? [],
  };
}

/** Formats Ajv errors as short "path keyword: message" strings (capped). */
export function formatSchemaErrors(errors, max = 8) {
  return (errors ?? []).slice(0, max).map((e) => {
    const path = e.instancePath || "/";
    return `${path} ${e.keyword}: ${e.message}`;
  });
}
