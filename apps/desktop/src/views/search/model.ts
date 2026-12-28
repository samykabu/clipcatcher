// The parts of search that need no screen: how a typed search is changed by a chip, how palette entries
// are ranked, and where saved searches are kept.
import type { SavedSearch, SearchScope, SearchWord, SwitcherKind } from "../../api/index.ts";

/* ---------- the typed search ---------- */
const needsQuotes = (value: string) => /\s/.test(value);
export const wordText = (word: Pick<SearchWord, "key" | "value">) => word.key === "phrase" ? `"${word.value}"` : `${word.key}:${needsQuotes(word.value) ? `"${word.value}"` : word.value}`;
/** The pieces of a search as typed: `tag:x`, `folder:"two words"`, `"a phrase"` and plain words. */
export const pieces = (text: string): string[] => text.match(/\w+:"[^"]*"?|"[^"]*"?|\S+/g) ?? [];
/** Adds a search word. One of `in:` or `is:` replaces the earlier one; the same word is not added twice. */
export function addWord(text: string, word: string): string {
  const key = /^(in|is):/i.exec(word)?.[1]?.toLowerCase();
  const kept = pieces(text).filter((piece) => piece.toLowerCase() !== word.toLowerCase() && !(key && piece.toLowerCase().startsWith(key + ":")));
  return [...kept, word].join(" ");
}
export function removeWord(text: string, word: Pick<SearchWord, "key" | "value">): string {
  const want = wordText(word).toLowerCase(), bare = `${word.key}:${word.value}`.toLowerCase();
  return pieces(text).filter((piece) => { const low = piece.toLowerCase(); return low !== want && low !== bare && low.replace(/"/g, "") !== bare.replace(/"/g, ""); }).join(" ");
}

/* ---------- ranking for the palette ---------- */
/** How well `name` fits what was typed: higher is better, below zero is no match. Every typed word must fit. */
export function score(name: string, typed: string): number {
  const text = name.toLowerCase(), words = typed.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return 0;
  let total = 0;
  for (const word of words) {
    const at = text.indexOf(word);
    if (at >= 0) { total += 100 - Math.min(at, 60) + (at === 0 || /[\s:/.-]/.test(text[at - 1] ?? " ") ? 20 : 0); continue; }
    // Letters in order: "mar" finds "Mark all read".
    let k = 0;
    for (const ch of text) if (ch === word[k]) k += 1;
    if (k < word.length) return -1;
    total += 10;
  }
  return total;
}
/** Where the typed text sits in a name, for the bold part. Null when it is not there as one piece. */
export function hitRange(name: string, typed: string): [number, number] | null {
  const word = typed.trim().toLowerCase();
  if (!word) return null;
  const at = name.toLowerCase().indexOf(word);
  return at < 0 ? null : [at, at + word.length];
}

export const KIND_NAMES: Record<SwitcherKind, string> = { folder: "Folders", clip: "Clips", view: "Views", canvas: "Canvases", note: "Other notes", feed: "Feeds", article: "Articles" };
export const KIND_ORDER: readonly SwitcherKind[] = ["folder", "clip", "view", "canvas", "note", "feed", "article"];

/* ---------- saved searches ---------- */
/** What a saved search is made of. The hub adds an id and the time it was kept. */
export interface SearchDraft { text: string; scope: SearchScope }
export interface Keeper { read(scope: string, key: string): Promise<unknown>; write(scope: string, key: string, value: unknown): Promise<void> }
/** The hub's three commands for one vault. */
export interface SavedApi { list(): Promise<SavedSearch[]>; save(draft: SearchDraft): Promise<SavedSearch[]>; remove(id: string): Promise<SavedSearch[]> }
const drafts = (raw: unknown): SearchDraft[] => Array.isArray(raw) ? raw.filter((item): item is SearchDraft => !!item && typeof item === "object" && typeof (item as SearchDraft).text === "string"
  && !!(item as SearchDraft).text.trim() && ["everything", "clips", "articles"].includes((item as SearchDraft).scope)).map((item) => ({ text: item.text, scope: item.scope })).slice(0, 50) : [];
/**
 * The saved searches of a vault. They live in the vault's own database, encrypted with it. An earlier
 * version kept those of a plain vault with the window's layout; what is found there is moved into the
 * vault once, in its old order, and then taken out of the layout store. A search that could not be moved
 * stays there for the next time.
 */
export async function loadSaved(vaultId: string, api: SavedApi, keeper: Keeper): Promise<SavedSearch[]> {
  let old: SearchDraft[] = [];
  try { old = drafts(await keeper.read(vaultId, "searches")); } catch { old = []; }
  if (!old.length) return api.list();
  const left = [...old];
  try {
    // The old list is newest first; saving the oldest first keeps that order in the vault.
    while (left.length) { await api.save(left[left.length - 1]!); left.pop(); }
  } catch { /* what is left is tried again at the next start */ }
  try { await keeper.write(vaultId, "searches", left); } catch { /* a double is refused by the hub, so trying again is harmless */ }
  return api.list();
}
export const sameSearch = (a: SearchDraft, b: SearchDraft) => a.scope === b.scope && a.text.trim().toLowerCase() === b.text.trim().toLowerCase();
