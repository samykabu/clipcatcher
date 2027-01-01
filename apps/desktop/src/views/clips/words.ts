// Words and small sums the clip screens share. No React, no backend: tested in test/library-words.test.mjs.
import { unescaped } from "../markdownSource.ts";

/** "Engineering/Local-first" as people read it: "Engineering / Local-first". The top of the vault has its own name. */
export const folderLabel = (path: string): string => path ? path.split("/").join(" / ") : "Top of the vault";
export const leaf = (path: string): string => path.split("/").pop() ?? path;
export const parentOf = (path: string): string => path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "";

const DAY = 86_400;
const startOfDay = (seconds: number) => { const d = new Date(seconds * 1000); d.setHours(0, 0, 0, 0); return d.getTime() / 1000; };
/** Whole days between two moments, by the calendar of this computer. */
export const daysAgo = (then: number, now: number): number => Math.round((startOfDay(now) - startOfDay(then)) / DAY);

const dayMonth = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short" });
const dayMonthYear = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short", year: "numeric" });
/** "today", "yesterday", "3 days ago", then "12 Dec" and, in another year, "12 Dec 2025". For "saved …". */
export function savedOn(savedAt: number | null, now: number): string {
  if (savedAt === null) return "some time ago";
  const days = daysAgo(savedAt, now);
  if (days <= 0) return "today";
  if (days === 1) return "yesterday";
  if (days < 7) return `${days} days ago`;
  const then = new Date(savedAt * 1000);
  return then.getFullYear() === new Date(now * 1000).getFullYear() ? dayMonth.format(then) : dayMonthYear.format(then);
}
const clockTime = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit" });
/** "Today, 10:42", "Yesterday, 18:05", then "22 Dec, 09:12". For a list of what happened. */
export function whenSaid(at: number, now: number): string {
  const days = daysAgo(at, now), day = days <= 0 ? "Today" : days === 1 ? "Yesterday" : savedOnDate(at, now);
  return `${day}, ${clockTime.format(new Date(at * 1000))}`;
}
const savedOnDate = (at: number, now: number): string => (new Date(at * 1000).getFullYear() === new Date(now * 1000).getFullYear() ? dayMonth : dayMonthYear).format(new Date(at * 1000));
/** "24 Dec 2026", for a table cell or a property. */
export const dateOf = (seconds: number | null): string => seconds === null ? "" : dayMonthYear.format(new Date(seconds * 1000));
/** A date as written in a file ("2026-12-21" or a full date-time) in the same words. Anything else is shown as it is. */
export function dateWritten(text: string | null): string {
  if (!text) return "";
  const at = Date.parse(/^\d{4}-\d{2}-\d{2}$/.test(text) ? text + "T12:00:00" : text);
  return Number.isNaN(at) ? text : dayMonthYear.format(new Date(at));
}
let clock: () => number = () => Date.now();
/** The browser mock has its own "today"; it hands its clock over, so "saved today" fits its sample dates. */
export function setClock(now: () => number) { clock = now; }
export const nowSeconds = (): number => Math.floor(clock() / 1000);

export const DATE_GROUPS: Record<string, string> = { today: "Today", yesterday: "Yesterday", this_week: "Earlier this week", last_week: "Last week", earlier: "Earlier" };

export const count = (n: number, one: string, many = one + "s"): string => `${n.toLocaleString("en")} ${n === 1 ? one : many}`;

/** A typed tag as it is stored: no "#", lower case, spaces as dashes. Empty when nothing is left. */
export const cleanTag = (typed: string): string => typed.trim().replace(/^#+/, "").trim().toLowerCase().replace(/\s+/g, "-").slice(0, 60);

/** The site of an address, for "Source". Not an address: the text as it is. */
export function siteOf(address: string | null): string {
  if (!address) return "";
  try { return new URL(address).host.replace(/^www\./, ""); } catch { return address; }
}
/** Only web addresses are ever handed to the browser. */
export const isWebAddress = (text: string | null | undefined): boolean => !!text && /^https?:\/\/[^\s]+$/i.test(text);

/** A folder path typed by a person: slashes either way, no empty or dotted parts. null when nothing usable is left. */
export function cleanFolderName(typed: string): string | null {
  const parts = typed.split(/[\\/]/).map((part) => part.trim()).filter(Boolean);
  if (!parts.length || parts.some((part) => part === "." || part === "..")) return null;
  return parts.join("/");
}

/** The lines between the two `---` at the top of a file, and the rest. `head` is "" when there are none. */
export function splitFile(text: string): { head: string; body: string } {
  const found = /^\uFEFF?---[ \t]*\r?\n[\s\S]*?\r?\n---[ \t]*(?:\r?\n|$)/.exec(text);
  return found ? { head: found[0], body: text.slice(found[0].length) } : { head: "", body: text };
}

/** The headings of a file's text with their line numbers, for the outline beside the editor. Properties and code are skipped. */
export function headingLines(text: string): { line: number; text: string; level: number }[] {
  const out: { line: number; text: string; level: number }[] = [], rows = text.split(/\r?\n/);
  let at = 0, fence = "";
  if (rows[0]?.trim() === "---") { const end = rows.indexOf("---", 1); if (end > 0) at = end + 1; }
  for (; at < rows.length; at++) {
    const row = rows[at]!, mark = /^\s{0,3}(`{3,}|~{3,})/.exec(row)?.[1];
    if (mark) { if (!fence) fence = mark[0]!; else if (mark[0] === fence) fence = ""; continue; }
    const hit = fence ? null : /^\s{0,3}(#{1,6})\s+(.+?)\s*#*\s*$/.exec(row);
    if (hit) out.push({ line: at + 1, level: hit[1]!.length, text: hit[2]!.replace(/[*_`]|\[\[|\]\]/g, "") });
  }
  return out;
}
/** The way from one file of the vault to another, as a relative Markdown link ("../Rust/2026-12-24-title.md"). */
export function relativeLink(fromFile: string, toFile: string): string {
  const a = fromFile.split("/").slice(0, -1), b = toFile.replace(/\.md\.age$/i, ".md").split("/");
  let same = 0;
  while (same < a.length && same < b.length - 1 && a[same] === b[same]) same++;
  return [...a.slice(same).map(() => ".."), ...b.slice(same)].map(encodeURIComponent).join("/");
}

export function pictureUrl(pictures: Map<string, string>, target: string): string | null {
  const address = unescaped(target);
  try { return pictures.get(target) ?? pictures.get(address) ?? pictures.get(decodeURI(address)) ?? null; }
  catch { return null; }
}
/**
 * Where the window asks for a picture that a clip names by its web address. The app fetches it through
 * its guarded picture service (the one behind the pictures of feeds); the window never contacts the site.
 */
export const webPictureUrl = (address: string): string => "http://picture.localhost/" + encodeURIComponent("clip:" + address);

/** What "Get pictures" did, in a sentence or two. */
export function picturesGot(got: { kept: number; failed: number; left: number }): string {
  if (!got.kept && !got.failed && !got.left) return "This clip has no pictures on the web to get.";
  const said = [got.kept ? `${count(got.kept, "picture")} kept in the vault.` : "No picture was kept."];
  if (got.failed) said.push(`${count(got.failed, "picture")} could not be fetched and ${got.failed === 1 ? "stays" : "stay"} on the web.`);
  if (got.left) said.push(`${count(got.left, "more picture")} to go: choose Get pictures again.`);
  return said.join(" ");
}
