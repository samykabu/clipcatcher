// A saved view, what the person changed in it since, and the question both put to the hub.
// No React: tested in test/library-words.test.mjs.
import type { ClipFlag, ClipGroupBy, ClipLayout, ClipQuery, ClipSort, ReadStatus, SavedView, TableColumn, ViewDraft } from "../../api/index";

/** "Any category" in a draft, where leaving the key out would mean "as saved". */
export const ANY = "*";
export interface Look {
  layout: ClipLayout; status: ReadStatus; explicitAll?: boolean; sort: ClipSort; group: ClipGroupBy; flag: ClipFlag | null;
  /** undefined: any. null: no category yet. */ categoryId: string | null | undefined;
  tag: string | null; hide: TableColumn[]; pictures: boolean;
}
/** Changes on top of the saved view. Kept in the tab, so it must survive JSON: `categoryId` uses ANY for "any". */
export type Draft = Partial<Omit<Look, "categoryId" | "explicitAll"> & { categoryId: string | null }>;

export const PLAIN: Look = { layout: "cards", status: "all", sort: "new", group: "none", flag: null, categoryId: undefined, tag: null, hide: [], pictures: true };
const LAYOUTS: ClipLayout[] = ["cards", "board", "table", "timeline"];

/** The view of every clip. The hub makes it for every vault and refuses to delete it. */
export const ALL_CLIPS = "all-clips";

export function lookOf(view: SavedView | null | undefined): Look {
  if (!view) return PLAIN;
  return { layout: LAYOUTS.includes(view.layout as ClipLayout) ? view.layout as ClipLayout : "cards", status: view.status, explicitAll: view.explicitAll, sort: view.sort, group: view.group, flag: view.flag,
    categoryId: view.categoryId, tag: view.tag, hide: view.hide ?? [], pictures: view.pictures !== false };
}
const same = (a: unknown, b: unknown) => Array.isArray(a) && Array.isArray(b) ? a.length === b.length && [...a].sort().join() === [...b].sort().join() : (a ?? null) === (b ?? null);

/** The view as shown: saved, with the draft on top. `unreadFirst`: the vault's setting "show unread clips only". */
export function effective(saved: Look, draft: Draft, unreadFirst = false): Look {
  const out: Look = { ...saved, ...draft, categoryId: "categoryId" in draft ? (draft.categoryId === ANY ? undefined : draft.categoryId) : saved.categoryId };
  if (draft.status !== undefined) out.explicitAll = draft.status === "all";
  if (unreadFirst && out.status === "all" && !out.explicitAll && !out.flag) out.status = "unread";
  return out;
}
/** A draft with `patch` applied, without the keys that say what the saved view says anyway. */
export function redraft(saved: Look, draft: Draft, patch: Draft, unreadFirst = false): Draft {
  const next: Record<string, unknown> = { ...draft, ...patch };
  for (const key of Object.keys(next)) {
    const value = next[key], kept = (saved as unknown as Record<string, unknown>)[key];
    if (value === undefined) delete next[key];
    else if (key === "categoryId") { if (value === ANY ? kept === undefined : kept !== undefined && value === kept) delete next[key]; }
    else if (key === "status" && unreadFirst && value === "all" && !saved.explicitAll) continue;
    else if (same(value, kept)) delete next[key];
  }
  return next as Draft;
}
export const isChanged = (draft: Draft) => Object.keys(draft).length > 0;

export function queryOf(look: Look, folder: string | null, search: string): ClipQuery {
  const query: ClipQuery = { status: look.status, sort: look.sort };
  if (folder !== null) { query.folder = folder; query.subfolders = true; }
  if (look.categoryId !== undefined) query.categoryId = look.categoryId;
  if (look.tag) query.tag = look.tag;
  if (look.flag) query.flag = look.flag;
  if (search.trim()) query.search = search.trim();
  return query;
}
/** What to store when "Save view" is pressed. */
export function toDraft(view: SavedView, look: Look, name = view.name): ViewDraft {
  const out: ViewDraft = { id: view.id, kind: "clips", name, layout: look.layout, status: look.status, sort: look.sort, group: look.group, flag: look.flag, tag: look.tag, hide: look.hide, pictures: look.pictures };
  if (look.explicitAll) out.explicitAll = true;
  if (look.categoryId !== undefined) out.categoryId = look.categoryId;
  return out;
}
export const SORTS: [ClipSort, string, string][] = [["new", "Newest first", "Newest"], ["old", "Oldest first", "Oldest"], ["title", "Title, A to Z", "Title"], ["minutes", "Shortest first", "Shortest"], ["source", "By source", "Source"]];
export const LAYOUT_NAMES: Record<ClipLayout, string> = { cards: "Cards", table: "Table", board: "Board", timeline: "Timeline" };
export const GROUPS: [ClipGroupBy, string][] = [["folder", "Folder"], ["category", "Category"], ["source", "Source"], ["status", "Reading state"], ["date", "Day saved"]];
export const COLUMNS: [TableColumn, string][] = [["folder", "Folder"], ["category", "Category"], ["tags", "Tags"], ["saved", "Saved"], ["minutes", "Time"]];
