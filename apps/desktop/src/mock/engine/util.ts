// Small pure helpers: hashing, a seeded random source, text and time.
import type { CommandError, ErrorCode, ErrorDetail, Revision, Segment } from "../../api/contract/common";
import type { DateGroup } from "../../api/contract/clips";

/** Every failed command throws one of these plain objects. */
export function fail(code: ErrorCode, message: string, detail?: ErrorDetail): never {
  const error: CommandError = detail ? { code, message, detail } : { code, message };
  throw error;
}

export function isCommandError(value: unknown): value is CommandError {
  return typeof value === "object" && value !== null && typeof (value as CommandError).code === "string"
    && typeof (value as CommandError).message === "string";
}

export function clone<T>(value: T): T {
  return value === undefined ? value : structuredClone(value);
}

/** FNV-1a, 32 bit. */
export function hash32(text: string, seed = 0x811c9dc5): number {
  let h = seed >>> 0;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h >>> 0;
}

export function hex8(n: number): string {
  return (n >>> 0).toString(16).padStart(8, "0");
}

/** 64 lowercase hex digits made from a text. */
export function hex64(text: string): string {
  let out = "";
  for (let i = 0; i < 8; i++) out += hex8(hash32(text, 0x811c9dc5 + i * 0x9e3779b1));
  return out;
}

/** A stable id in UUID form. */
export function uuid(seed: string): string {
  const h = hex64(seed);
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-4${h.slice(13, 16)}-a${h.slice(17, 20)}-${h.slice(20, 32)}`;
}

/** mulberry32: the same seed always gives the same numbers. */
export function rng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** Item `i` of a list, wrapping around. The list must not be empty. */
export function nth<T>(list: readonly T[], i: number): T {
  return list[((i % list.length) + list.length) % list.length] as T;
}

export function revisionOf(id: string, version: number, markdown: string, modifiedMs: number): Revision {
  return { sizeBytes: markdown.length + 180, modifiedMs, contentHash: hex64(`${id}#${version}#${markdown.length}`) };
}

export function sameRevision(a: Revision, b: Revision | undefined): boolean {
  return !!b && a.contentHash === b.contentHash && a.modifiedMs === b.modifiedMs && a.sizeBytes === b.sizeBytes;
}

/** Title as a file name: letters and digits of any script, joined with dashes. */
export function slug(title: string): string {
  const s = title.toLowerCase().normalize("NFC").replace(/[^\p{L}\p{N}\p{M}]+/gu, "-").replace(/^-+|-+$/g, "");
  return s.slice(0, 80) || "untitled";
}

export function ymd(seconds: number): string {
  return new Date(seconds * 1000).toISOString().slice(0, 10);
}

export function hostOf(url: string): string | null {
  const m = /^https?:\/\/([^/?#:]+)/i.exec(url);
  return m ? (m[1] as string).toLowerCase() : null;
}

export function lastPart(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? "";
}

/** Markdown reduced to plain words, for excerpts and search. */
export function plain(markdown: string): string {
  return markdown
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/!\[[^\]]*\]\([^)]*\)/g, " ")
    .replace(/\[\[([^\]]+)\]\]/g, "$1")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(/^[#>\-*]+\s*/gm, "")
    .replace(/[*_`]/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

export function excerptOf(markdown: string): string {
  const text = plain(markdown);
  return text.length <= 240 ? text : `${text.slice(0, 239).trimEnd()}…`;
}

export function countWords(text: string): number {
  return plain(text).split(" ").filter(Boolean).length;
}

export function wordsOf(text: string | undefined): string[] {
  return (text ?? "").toLowerCase().split(/\s+/).filter(Boolean);
}

export function dateGroup(seconds: number | null, nowSeconds: number): DateGroup {
  if (seconds === null) return "earlier";
  const days = Math.floor(nowSeconds / 86400) - Math.floor(seconds / 86400);
  if (days <= 0) return "today";
  if (days === 1) return "yesterday";
  if (days <= 6) return "this_week";
  if (days <= 13) return "last_week";
  return "earlier";
}
export const DATE_GROUPS: DateGroup[] = ["today", "yesterday", "this_week", "last_week", "earlier"];

/** Split a text into parts, marking every place one of the needles occurs (case does not matter). */
export function mark(text: string, needles: string[]): Segment[] {
  const lower = text.toLowerCase();
  const ranges: [number, number][] = [];
  for (const needle of needles) {
    const n = needle.toLowerCase();
    if (!n) continue;
    for (let at = lower.indexOf(n); at !== -1; at = lower.indexOf(n, at + n.length)) ranges.push([at, at + n.length]);
  }
  ranges.sort((a, b) => a[0] - b[0]);
  const out: Segment[] = [];
  let pos = 0;
  for (const [from, to] of ranges) {
    if (to <= pos) continue;
    const start = Math.max(from, pos);
    if (start > pos) out.push({ text: text.slice(pos, start), hit: false });
    out.push({ text: text.slice(start, to), hit: true });
    pos = to;
  }
  if (pos < text.length || out.length === 0) out.push({ text: text.slice(pos), hit: false });
  return out;
}

/** About `width` characters around the first needle found. */
export function snippetAround(text: string, needles: string[], width = 170): string {
  const lower = text.toLowerCase();
  let first = -1;
  for (const needle of needles) {
    const at = needle ? lower.indexOf(needle.toLowerCase()) : -1;
    if (at !== -1 && (first === -1 || at < first)) first = at;
  }
  if (text.length <= width) return text;
  const start = first <= 40 ? 0 : Math.min(first - 40, text.length - width);
  const cut = text.slice(start, start + width).trim();
  return `${start > 0 ? "…" : ""}${cut}${start + width < text.length ? "…" : ""}`;
}

export function clamp(n: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, n));
}

export function isText(value: unknown): value is string {
  return typeof value === "string" && value.trim().length > 0;
}
