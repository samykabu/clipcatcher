// docs/desktop-api.md lists every command and event. Its tables are made
// from the contract files, and this test fails when the document is behind.
// To rewrite the tables: CF_WRITE_DOC=1 node --experimental-strip-types --test test/contract-doc.test.mjs
import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { COMMANDS, COMMON_ERRORS, LEGACY_COMMANDS, VAULT_ERRORS } from "../src/api/contract/commands.ts";
import { EVENTS, LEGACY_EVENTS } from "../src/api/contract/events.ts";

const here = dirname(fileURLToPath(import.meta.url));
const docPath = resolve(here, "../../../docs/desktop-api.md");
const contract = (name) => readFileSync(resolve(here, "../src/api/contract", name), "utf8");

/** `name: Cmd<In, Out>;` lines of the CommandMap, split at the top-level comma. */
function signatures() {
  const found = new Map();
  for (const line of contract("commands.ts").split(/\r?\n/)) {
    const match = /^ {2}([a-z_]+): Cmd<(.*)>;$/.exec(line);
    if (!match) continue;
    let depth = 0, cut = -1;
    const body = match[2];
    for (let i = 0; i < body.length; i++) {
      const ch = body[i];
      if ("<{([".includes(ch)) depth++;
      else if (">})]".includes(ch)) depth--;
      else if (ch === "," && depth === 0) cut = i;
    }
    assert.ok(cut > 0, `cannot split ${match[1]}`);
    found.set(match[1], [body.slice(0, cut).trim(), body.slice(cut + 1).trim()]);
  }
  return found;
}

/** Payload types of the EventMap, by event name. */
function payloads() {
  const found = new Map();
  for (const line of contract("events.ts").split(/\r?\n/)) {
    const match = /^ {2}"([a-z-]+)": (.*);$/.exec(line);
    if (match && !found.has(match[1])) found.set(match[1], match[2]);
  }
  return found;
}

const code = (text) => "`" + text.replaceAll("|", "\\|") + "`";
const input = (text) => text === "None" ? "nothing" : code(text.replace(/^V$/, "{ vaultId }").replace(/^V<(.*)>$/, "{ vaultId } & $1"));
const scopes = { app: "app", vault: "open vault", named: "any listed vault", either: "vault optional" };

const titles = {
  app: "App", vaults: "Vaults", lock: "Lock, unlock and waiting clips", encryption: "Encryption and migration",
  folders: "Folders", clips: "Clips: lists with paging, reading and editing, properties", links: "Links between clips",
  views: "Saved views", canvas: "Canvas", categories: "Categories", feeds: "Feeds", articles: "Articles, layouts and grouping",
  home: "Home", search: "Search and search words", settings: "Settings per vault", plugins: "Plugins", catalog: "Catalog",
  pdf: "Save as PDF", agents: "AI agents",
};

function tables() {
  const sign = signatures();
  const out = [];
  for (const [area, title] of Object.entries(titles)) {
    out.push(`### ${title}`, "", "| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |", "|---|---|---|---|---|---|---|---|");
    for (const [name, meta] of Object.entries(COMMANDS)) {
      if (meta.area !== area) continue;
      const [takes, gives] = sign.get(name);
      out.push(`| \`${name}\` | ${scopes[meta.scope]} | ${input(takes)} | ${code(gives)} | ${meta.errors || "-"} | ${meta.part} | ${meta.today ? "grows from " + meta.today.split(", ").map((old) => "`" + old + "`").join(", ") : "new"} | ${meta.what} |`);
    }
    out.push("");
  }
  return out.join("\n");
}

function eventTable() {
  const types = payloads();
  const out = ["| Event | Payload | Built by | Today | When |", "|---|---|---|---|---|"];
  for (const [name, meta] of Object.entries(EVENTS)) {
    out.push(`| \`${name}\` | ${code(types.get(name))} | ${meta.part} | ${meta.today ? "grows from `" + meta.today + "`" : "new"} | ${meta.what} |`);
  }
  return out.join("\n");
}

function fill(text, mark, body) {
  const start = `<!-- ${mark}:start -->`, end = `<!-- ${mark}:end -->`;
  const from = text.indexOf(start), to = text.indexOf(end);
  assert.ok(from >= 0 && to > from, `the document has no ${mark} block`);
  return text.slice(0, from + start.length) + "\n" + body.trimEnd() + "\n" + text.slice(to);
}

function expected(text) {
  let next = fill(text, "commands", tables());
  next = fill(next, "events", eventTable());
  next = fill(next, "legacy", !LEGACY_COMMANDS.length && !LEGACY_EVENTS.length ? "None." : "Commands: " + LEGACY_COMMANDS.map((name) => "`" + name + "`").join(", ") + ".\n\nEvents: " +
    LEGACY_EVENTS.map((name) => "`" + name + "`").join(", ") + ".");
  return next;
}

test("the contract document lists every command and event as the contract files have them", () => {
  const text = readFileSync(docPath, "utf8").replaceAll("\r\n", "\n");
  const next = expected(text);
  if (process.env.CF_WRITE_DOC === "1" && next !== text) writeFileSync(docPath, next);
  else assert.equal(text, next, "docs/desktop-api.md is behind the contract files. Run this test with CF_WRITE_DOC=1.");
  for (const name of Object.keys(COMMANDS)) assert.ok(next.includes("| `" + name + "` |"), name);
  for (const name of Object.keys(EVENTS)) assert.ok(next.includes("| `" + name + "` |"), name);
});

test("every command has a signature, an area with a heading, and a description", () => {
  const sign = signatures();
  assert.deepEqual([...sign.keys()].sort(), Object.keys(COMMANDS).sort());
  for (const [name, meta] of Object.entries(COMMANDS)) {
    assert.ok(titles[meta.area], `${name}: area ${meta.area}`);
    assert.ok(meta.what.length > 8 && !meta.what.endsWith("."), name);
    assert.ok(["vaults", "encrypt", "migrate", "plugins", "update"].includes(meta.part), name);
  }
  assert.deepEqual([...payloads().keys()].sort(), Object.keys(EVENTS).sort());
});

test("every vault request carries the vault id, and new names never reuse an old command", () => {
  const sign = signatures();
  const old = new Set(LEGACY_COMMANDS);
  const source = contract("commands.ts") + contract("clips.ts") + contract("feeds.ts") + contract("vaults.ts") + contract("plugins.ts");
  for (const [name, meta] of Object.entries(COMMANDS)) {
    assert.ok(!old.has(name), `${name} is also a command of the earlier window`);
    const [takes] = sign.get(name);
    if (meta.scope === "vault" || meta.scope === "named") {
      const named = /^[A-Z][A-Za-z]+$/.exec(takes.replace(/ & .*/, ""))?.[0];
      const carries = takes === "V" || takes.startsWith("V<") || (named && new RegExp(
        `(interface ${named} extends InVault|type ${named} = InVault|type ${named} = V[<;])`).test(source));
      assert.ok(carries, `${name} (${takes}) does not carry vaultId`);
    }
    if (meta.scope === "either") assert.match(takes, /vaultId\?/, name);
    if (meta.scope === "app") assert.doesNotMatch(takes, /^V\b|vaultId:/, name);
    for (const error of meta.errors ? meta.errors.split(", ") : []) {
      assert.match(contract("common.ts"), new RegExp(`\\| "${error}"`), `${name}: unknown error ${error}`);
      assert.ok(!COMMON_ERRORS.includes(error), `${name}: ${error} is common already`);
      if (meta.scope === "vault") assert.ok(!VAULT_ERRORS.includes(error), `${name}: ${error} comes with the scope`);
    }
  }
});
