/**
 * Manifest validation (F11, T011).
 *
 * Validates a plugin manifest object against the plugin-manifest v1 JSON
 * Schema shipped in packages/contracts/schemas/plugin-manifest/v1.json.
 * Uses ajv (already a contracts dev-dependency) for schema validation.
 */

import Ajv from "ajv/dist/2020.js";
import addFormats from "ajv-formats";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import type { Field, PluginManifest } from "./types.ts";

/** Typed validation result. */
export interface ManifestValidationResult {
  valid: boolean;
  /** Populated when valid=false; one entry per schema violation. */
  errors: string[];
}

/** In the v1 schema, but refused at install (`REFUSED_CAPABILITIES` in manifest.rs). */
const REFUSED_CAPABILITIES = ["vault.write", "ui.contribution"];

let cachedSchema: Record<string, unknown> | null = null;

/** Load the plugin-manifest v1 schema from packages/contracts. */
function loadSchema(): Record<string, unknown> {
  if (cachedSchema) return cachedSchema;
  const here = dirname(fileURLToPath(import.meta.url));
  // The emitted dist/validate-manifest.js sits one level deeper than the
  // source: packages/plugin-sdk/dist -> packages/contracts/schemas/... The
  // source tree (used by the strip-types tests) is packages/plugin-sdk/src.
  // Try both: dist first (the published package), then the source layout.
  const candidates = [
    resolve(here, "../../contracts/schemas/plugin-manifest/v1.json"),
    resolve(here, "../contracts/schemas/plugin-manifest/v1.json"),
  ];
  for (const schemaPath of candidates) {
    try {
      cachedSchema = JSON.parse(readFileSync(schemaPath, "utf8")) as Record<string, unknown>;
      return cachedSchema;
    } catch {
      // Try the next candidate.
    }
  }
  throw new Error(
    "plugin-manifest v1 schema not found (expected packages/contracts/schemas/plugin-manifest/v1.json)",
  );
}

/**
 * Validate a manifest object against the plugin-manifest v1 schema.
 * Returns typed errors naming the failing path/keyword.
 *
 * ajv is a hard runtime dependency (RS-8 T046): the validator throws when the
 * schema or ajv is unavailable rather than silently falling back to a weaker
 * structural check (the old fallback hid validation bugs).
 */
export async function validateManifest(manifest: unknown): Promise<ManifestValidationResult> {
  if (manifest && typeof manifest === "object" && "apiRange" in manifest && typeof manifest.apiRange === "string") {
    const range = checkApiRange({ apiRange: manifest.apiRange });
    if (!range.compatible) return { valid:false, errors:[range.reason!] };
  }
  const schema = loadSchema();
  // The plugin-manifest schema is JSON Schema draft 2020-12; use ajv's 2020
  // entry point (matches packages/contracts/scripts/validate.mjs).
  const ajv = new Ajv({ allErrors: true, strict: false });
  addFormats(ajv);
  const validate = ajv.compile(schema);
  const ok = validate(manifest);
  if (ok) {
    // The rules JSON Schema can't say; the hub has them too.
    const { commands = [], folderActions = [], capabilities } = manifest as PluginManifest;
    const names = commands.map((c) => c.name);
    const used = folderActions.map((a) => a.command);
    const refused = REFUSED_CAPABILITIES.filter((c) => (capabilities as string[]).includes(c))
      .map((c) => `/capabilities: ClipCatcher gives '${c}' to no plugin`);
    const errors = refused.concat(used.flatMap((command, i) => [
      ...(names.includes(command) ? [] : [`/folderActions/${i}/command: '${command}' is not one of the commands`]),
      ...(used.indexOf(command) === i ? [] : [`/folderActions/${i}/command: '${command}' is duplicated`]),
    ]));
    const m = manifest as PluginManifest;
    const {settings=[], options=[], previews=[], contributes={}} = m;
    const check = (ok:unknown, field:string) => {if (!ok) errors.push("Invalid " + field)};
    const has = (cap:string) => (capabilities as string[]).includes(cap);
    check(m.network ? has("network.request") : !has("network.request") || checkApiRange(m,"1.2.0").compatible,"network.hosts");
    check(!m.entryPoint.split("/").some(part=>!part||part==="."||part===".."),"entryPoint");
    check(new Set(names).size===names.length,"commands");
    check(new Set(previews.map(p=>p.id)).size===previews.length,"previews");
    check(settings.length+options.length<=40,"fields");
    for (const fields of [settings,options]) {
      check(new Set(fields.map(f=>f.key)).size===fields.length,"keys");
      for (const f of fields) {
        check(fields===settings ? !("remember" in f) : !("scope" in f),f.key);
        check(!("scope" in f && f.scope==="app") || ["toggle","choice","colour","number"].includes(f.type),f.key);
        check((f.step??1)>0 && (f.min??-Infinity)<=(f.max??Infinity), f.key);
        check(f.type!=="choice" || f.choices?.length,f.key);
        if ("default" in f) check(validValue(f,f.default),f.key);
        for (const [key,value] of Object.entries(f.showWhen??{}))
          check(fields.some(g=>g!==f && g.key===key && validValue(g,value)),f.key);
      }
    }
    for (const c of commands) {
      if(c.preview) check(previews.some(p=>p.id===c.preview),"preview");
      for(const k of c.options??[]) check(options.some(o=>o.key===k),"option");
      const required = {none:"",selection:"editor.selection.read",block:"editor.block.read",document:"editor.document.read",clip:"clip.current.read",clips:"jobs.clips.read"}[c.input??"none"];
      check(!required || has(required),"input");
      if(c.output==="edit")check(has("editor.selection.replace"),"edit");
      if(c.output==="pdf")check(has("jobs.document.write"),"pdf");
      if(c.output==="file")check(has("jobs.file.write")&&contributes.export?.some(e=>e.command===c.name),"file");
    }
    for (const [place,items] of Object.entries(contributes)) for(const item of items){
      if("command" in item) check(names.includes(item.command) && (place!=="folderMenu"||!used.includes(item.command)),place);
      else check(previews.some(p=>p.id===item.preview) && (place==="codeBlocks"?has("editor.codeblock.read"):item.input!=="clip"||has("clip.current.read")),place);
    }
    return { valid: errors.length === 0, errors };
  }
  const errors = (validate.errors ?? []).map((e) => {
    const path = e.instancePath || "(root)";
    return `${path}: ${e.message ?? "invalid"}`;
  });
  return { valid: false, errors };
}

/**
 * The hub API version this SDK targets (mirrors the Rust `HOST_API_VERSION`).
 * Review R15: the TS side must be able to check apiRange compatibility so a
 * developer sees the same refusal the hub gives.
 */
export const HOST_API_VERSION = "1.3.0";

/** Result of an apiRange compatibility check. */
export interface ApiRangeCheckResult {
  compatible: boolean;
  /** Human-readable reason when incompatible. */
  reason?: string;
}

/**
 * Check a manifest's `apiRange` against a host API version (default: the SDK's
 * `HOST_API_VERSION`). Review R15: the hub refuses a plugin whose range
 * excludes the host version; this lets the SDK give the same answer before the
 * plugin is loaded. Supports the range forms the schema allows: `>=x.y.z`,
 * `>x.y.z`, `<=x.y.z`, `<x.y.z`, `=x.y.z`, `^x.y.z`, `~x.y.z`, exact `x.y.z`,
 * space-separated conjunctions (`>=1.0.0 <2.0.0`, with or without a space
 * after `<`), and `||` alternatives.
 */
export function checkApiRange(
  manifest: { apiRange?: string },
  hostVersion: string = HOST_API_VERSION,
): ApiRangeCheckResult {
  const range = manifest.apiRange;
  if (typeof range !== "string" || range.trim() === "") {
    return { compatible: false, reason: "apiRange is missing or empty" };
  }
  const host = parseVersion(hostVersion);
  if (!host) {
    return { compatible: false, reason: `host version '${hostVersion}' unparseable` };
  }
  // `||` alternatives: compatible if ANY alternative matches.
  if (range.includes("||")) {
    const alts = range.split("||").map((a) => a.trim());
    for (const alt of alts) {
      if (matchesConjunction(alt, host)) {
        return { compatible: true };
      }
    }
    return {
      compatible: false,
      reason: `apiRange '${range}' excludes host ${hostVersion}`,
    };
  }
  if (matchesConjunction(range, host)) {
    return { compatible: true };
  }
  return {
    compatible: false,
    reason: `apiRange '${range}' excludes host ${hostVersion}`,
  };
}

/** Whether a space-separated conjunction of comparators matches `host`. */
function matchesConjunction(range: string, host: Version): boolean {
  // Tokenise into comparators: an operator (optionally attached) + version.
  const comparators = tokenizeComparators(range);
  if (comparators.length === 0) return false;
  for (const comp of comparators) {
    if (!compareComparator(comp, host)) return false;
  }
  return true;
}

interface Version {
  major: number;
  minor: number;
  patch: number;
  prerelease?: string;
}

interface Comparator {
  op: string; // ">=", ">", "<=", "<", "=", "^", "~", "" (exact)
  version: Version;
}

function parseVersion(v: string): Version | null {
  const m = /^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z-.]+))?$/.exec(v.trim());
  if (!m) return null;
  return {
    major: Number(m[1]),
    minor: Number(m[2]),
    patch: Number(m[3]),
    prerelease: m[4],
  };
}

/** Split a range into comparators, handling `>=1.0.0 < 2.0.0` and `>=1.0.0 <2.0.0`. */
function tokenizeComparators(range: string): Comparator[] {
  const comps: Comparator[] = [];
  // Normalize: ensure an operator is attached to its version. We walk tokens.
  const tokens = range.trim().split(/\s+/);
  let i = 0;
  while (i < tokens.length) {
    const token = tokens[i] ?? "";
    let op = "";
    let versionStr = "";
    // Extract a leading operator.
    const opMatch = /^([>=<~^]*)\s*(\d.*)$/.exec(token);
    if (opMatch) {
      op = opMatch[1] ?? "";
      versionStr = opMatch[2] ?? "";
    } else {
      // A bare `<` or operator separated from its version by whitespace.
      if (/^[>=<~^]+$/.test(token)) {
        op = token;
        // The version is the next token.
        i++;
        if (i >= tokens.length) break;
        versionStr = tokens[i] ?? "";
      } else {
        // Exact version (no operator).
        versionStr = token;
        op = "";
      }
    }
    const version = parseVersion(versionStr);
    if (!version) {
      i++;
      continue;
    }
    comps.push({ op: op || "", version });
    i++;
  }
  return comps;
}

function compareComparator(comp: Comparator, host: Version): boolean {
  const target = comp.version;
  const cmp = compareVersions(host, target);
  switch (comp.op) {
    case ">=":
      return cmp >= 0;
    case ">":
      return cmp > 0;
    case "<=":
      return cmp <= 0;
    case "<":
      return cmp < 0;
    case "=":
    case "":
      return cmp === 0;
    case "^": {
      // Caret: same major, and >= target (for 0.x, same minor).
      if (target.major !== 0) {
        return host.major === target.major && cmp >= 0;
      }
      if (target.minor !== 0) {
        return host.major === 0 && host.minor === target.minor && cmp >= 0;
      }
      return host.major === 0 && host.minor === 0 && host.patch === target.patch;
    }
    case "~": {
      // Tilde: same major.minor, and >= target.
      return host.major === target.major && host.minor === target.minor && cmp >= 0;
    }
    default:
      return false;
  }
}

function compareVersions(a: Version, b: Version): number {
  if (a.major !== b.major) return a.major - b.major;
  if (a.minor !== b.minor) return a.minor - b.minor;
  if (a.patch !== b.patch) return a.patch - b.patch;
  // Prerelease: a version WITH a prerelease is LOWER than one without.
  if (a.prerelease && !b.prerelease) return -1;
  if (!a.prerelease && b.prerelease) return 1;
  if (a.prerelease && b.prerelease) return a.prerelease < b.prerelease ? -1 : a.prerelease > b.prerelease ? 1 : 0;
  return 0;
}

function validValue(f:Field, v:unknown) {
  if (f.type==="toggle") return typeof v==="boolean";
  if (f.type==="number") {
    if(typeof v!=="number" || v<(f.min??-Infinity) || v>(f.max??Infinity))return false;
    const q=(v-(f.min??0))/(f.step??1);
    return !f.step || Math.abs(q-Math.round(q))<1e-8;
  }
  if(f.type==="choice") return f.choices?.some(c=>c.value===v);
  if(typeof v!=="string" || [...v].length>(f.maxLength??4096)) return false;
  if(f.type==="colour")return /^#[0-9a-f]{6}$/i.test(v);
  if(f.type==="folder")return !/[\\:\0]/.test(v)&&v.split("/").every(p=>p&&!/[. ]$/.test(p));
  return f.type!=="info";
}
export type { PluginManifest };