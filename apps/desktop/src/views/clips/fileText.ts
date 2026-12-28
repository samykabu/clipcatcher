// The editor works on one text: the properties between two `---` lines, then the Markdown. The hub
// gives and takes the two apart, so the window writes the first part itself and reads it back on save.
// Only the fixed properties exist; a line that is not one of them is refused, never dropped silently.
import type { ClipProperties, PropertyChange } from "../../api/index";
import { cleanTag, splitFile } from "./words.ts";

const KEYS = ["title", "source", "author", "published", "saved", "category", "tags"] as const;
type Key = typeof KEYS[number];

// A value is written bare when it reads back the same; otherwise in double quotes.
const plain = (value: string) => value !== "" && !/^[\s"'\[\]{}#&*!|>%@`-]|[\r\n]|:\s|\s#|\s$/.test(value) && !/^(?:true|false|null|~|yes|no)$/i.test(value);
const write = (value: string) => plain(value) ? value : JSON.stringify(value);
function read(text: string): string {
  const value = text.trim();
  if (/^".*"$/.test(value)) { try { return String(JSON.parse(value)); } catch { return value.slice(1, -1); } }
  if (/^'.*'$/.test(value)) return value.slice(1, -1).replace(/''/g, "'");
  return value;
}

/** The text handed to the editor. `categoryName` is the name of the clip's category, "" for none. */
export function composeFile(properties: ClipProperties, categoryName: string, markdown: string): string {
  const eol = /\r\n/.test(markdown) ? "\r\n" : "\n";
  const lines = ["---", "title: " + write(properties.title)];
  if (properties.source !== null) lines.push("source: " + write(properties.source));
  if (properties.author !== null) lines.push("author: " + write(properties.author));
  if (properties.published !== null) lines.push("published: " + write(properties.published));
  if (properties.saved !== null) lines.push("saved: " + write(properties.saved));
  lines.push("category: " + (categoryName ? write(categoryName) : ""));
  lines.push("tags: [" + properties.tags.map(write).join(", ") + "]");
  lines.push("---", "");
  return lines.join(eol) + markdown;
}

export interface ParsedFile {
  markdown: string;
  /** The properties as typed. A key that is missing keeps its value. `category` is a name. */
  typed: Partial<Record<Key, string | string[] | null>>;
  /** A plain sentence when the first part cannot be understood. Then nothing may be saved from it. */
  problem: string | null;
}

function list(text: string): string[] {
  const inner = text.trim().replace(/^\[/, "").replace(/\]$/, "");
  const out: string[] = [];
  for (const part of inner.match(/"(?:[^"\\]|\\.)*"|'[^']*'|[^,]+/g) ?? []) { const tag = cleanTag(read(part)); if (tag && !out.includes(tag)) out.push(tag); }
  return out;
}

/** Takes the editor's text apart again. */
export function parseFile(text: string): ParsedFile {
  const { head, body } = splitFile(text);
  const typed: ParsedFile["typed"] = {};
  if (!head) return { markdown: text.replace(/^\uFEFF/, ""), typed, problem: /^\uFEFF?---/.test(text) ? "The properties at the top need a closing --- line." : null };
  const lines = head.replace(/^\uFEFF/, "").split(/\r?\n/).slice(1);
  let tagsOpen = false;
  for (const line of lines) {
    if (/^---[ \t]*$/.test(line)) break;
    if (!line.trim() || /^\s*#/.test(line)) continue;
    const item = /^\s+-\s+(.*)$/.exec(line);
    if (item && tagsOpen) { const tag = cleanTag(read(item[1]!)); if (tag && !(typed.tags as string[]).includes(tag)) (typed.tags as string[]).push(tag); continue; }
    const pair = /^([A-Za-z_][\w-]*)[ \t]*:(.*)$/.exec(line);
    if (!pair) return { markdown: body, typed: {}, problem: `The properties at the top have a line the app cannot read: "${line.trim().slice(0, 40)}".` };
    const key = pair[1]!.toLowerCase() as Key, value = pair[2]!.trim();
    tagsOpen = false;
    if (!KEYS.includes(key)) return { markdown: body, typed: {}, problem: `"${pair[1]}" is not a property of a clip. The properties are ${KEYS.join(", ")}.` };
    if (key === "tags") { typed.tags = value ? list(value) : []; tagsOpen = !value; }
    else typed[key] = value ? read(value) : null;
  }
  if (typed.title !== undefined && !String(typed.title ?? "").trim()) return { markdown: body, typed: {}, problem: "A clip needs a title." };
  return { markdown: body, typed, problem: null };
}

/** What to send to the hub: only what differs from the clip as it was read. */
export function changeFrom(before: ClipProperties, typed: ParsedFile["typed"], categoryId: (name: string) => string | null | undefined): { change: PropertyChange; problem: string | null } {
  const change: PropertyChange = {};
  const text = (key: "title" | "source" | "author" | "published" | "saved") => {
    if (typed[key] === undefined) return;
    const next = typed[key] as string | null;
    if (next !== before[key]) (change as Record<string, string | null>)[key] = next;
  };
  text("title"); text("source"); text("author"); text("published"); text("saved");
  if (typed.category !== undefined) {
    const name = typed.category as string | null;
    const id = name ? categoryId(name) : null;
    if (id === undefined) return { change: {}, problem: `There is no category named "${name}". Pick one of yours, or leave it empty.` };
    if (id !== before.categoryId) change.categoryId = id;
  }
  if (typed.tags !== undefined) {
    const tags = typed.tags as string[];
    if (tags.length !== before.tags.length || tags.some((tag, i) => tag !== before.tags[i])) change.tags = tags;
  }
  return { change, problem: null };
}
