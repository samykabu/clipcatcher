// Saved views, canvases and categories.
import type { Canvas, CanvasCard, CanvasSummary, SavedView } from "../../api/contract/clips";
import type { Category } from "../../api/contract/feeds";
import type { SomeHandlers } from "../engine/ctx";
import { ALL_CLIPS } from "../data/make.ts";
import { inFolder } from "../engine/query.ts";
import type { CanvasRec, VaultData, World } from "../engine/types";
import { fail, isText, lastPart, uuid } from "../engine/util.ts";
import { changed, newId, nowS, open, remember } from "../engine/world.ts";

// --- Views --------------------------------------------------------------------

function viewsOf(d: VaultData, kind: unknown): SavedView[] {
  return d.views.filter((v) => v.kind === kind).sort((a, b) => a.order - b.order);
}

// --- Canvases -------------------------------------------------------------------

const WHOLE = "whole-library";

/** The made-up canvas: one group per folder that holds clips, with the newest clips of each as cards. */
function wholeLibrary(d: VaultData, now: number): CanvasRec {
  const rec: CanvasRec = { id: WHOLE, name: "Whole library", revision: 0, view: { x: 0, y: 0, zoom: 0.6 }, nodes: [], groups: [], edges: [], updatedAt: now };
  let column = 0;
  for (const folder of d.folders) {
    const clips = d.clips.filter((c) => c.folder === folder);
    if (!clips.length) continue;
    const shown = [...clips].sort((a, b) => (b.savedAt ?? 0) - (a.savedAt ?? 0)).slice(0, 6);
    const x = 40 + (column % 4) * 560;
    const y = 40 + Math.floor(column / 4) * 560;
    rec.groups.push({ id: `g-${column}`, name: lastPart(folder), categoryId: shown[0]?.categoryId ?? null, folder, x, y, w: 520, h: 500 });
    shown.forEach((c, i) => rec.nodes.push({ id: `n-${column}-${i}`, type: "clip", ref: c.id, x: x + 20 + (i % 2) * 250, y: y + 50 + Math.floor(i / 2) * 145, w: 230, h: 120, text: null }));
    column += 1;
  }
  return rec;
}

function canvasesOf(d: VaultData, now: number): CanvasRec[] {
  return [wholeLibrary(d, now), ...d.canvases];
}

function canvasRec(d: VaultData, id: unknown, now: number): CanvasRec {
  return canvasesOf(d, now).find((c) => c.id === id) ?? fail("not_found", "That canvas is gone.");
}

function summary(rec: CanvasRec): CanvasSummary {
  const box = ({ x, y, w, h }: { x: number; y: number; w: number; h: number }) => ({ x, y, w, h });
  return {
    id: rec.id, name: rec.name, nodes: rec.nodes.length, updatedAt: rec.updatedAt, generated: rec.id === WHOLE,
    thumbnail: { nodes: rec.nodes.slice(0, 60).map(box), groups: rec.groups.map(box) },
  };
}

export function canvasSummaries(d: VaultData, now: number): CanvasSummary[] {
  return canvasesOf(d, now).map(summary);
}

function full(d: VaultData, rec: CanvasRec): Canvas {
  const cards: Record<string, CanvasCard> = {};
  for (const node of rec.nodes) {
    if (node.ref === null) continue;
    const clip = node.type === "clip" ? d.clips.find((c) => c.id === node.ref) : undefined;
    const article = node.type === "article" ? d.articles.find((a) => a.id === node.ref) : undefined;
    const hit = clip ?? article;
    cards[node.ref] = hit ? { title: hit.title, picture: hit.picture, rtl: hit.rtl, missing: false } : { title: "", picture: null, rtl: false, missing: true };
  }
  return { id: rec.id, name: rec.name, revision: rec.revision, view: rec.view, nodes: rec.nodes, groups: rec.groups, edges: rec.edges, cards, generated: rec.id === WHOLE };
}

function freeCanvasName(d: VaultData, name: unknown, except?: string): string {
  if (!isText(name)) return fail("invalid_input", "Give the canvas a name.", { kind: "field", field: "name" });
  const clean = name.trim();
  if (clean.toLowerCase() === "whole library" || d.canvases.some((c) => c.id !== except && c.name.toLowerCase() === clean.toLowerCase())) {
    fail("already_exists", "A canvas with that name is already there.");
  }
  return clean;
}

// --- Categories -----------------------------------------------------------------

function category(d: VaultData, c: { id: string; name: string }): Category {
  const feeds = d.feeds.filter((f) => f.categoryId === c.id);
  const ids = new Set(feeds.map((f) => f.id));
  return {
    id: c.id, name: c.name, clips: d.clips.filter((x) => x.categoryId === c.id).length, feeds: feeds.length,
    unread: d.articles.filter((a) => ids.has(a.feedId) && !a.read).length,
  };
}

function freeCategoryName(d: VaultData, name: unknown, except?: string): string {
  if (!isText(name)) return fail("invalid_input", "Give the category a name.", { kind: "field", field: "name" });
  const clean = name.trim();
  if (d.categories.some((c) => c.id !== except && c.name.toLowerCase() === clean.toLowerCase())) fail("already_exists", "A category with that name is already there.");
  return clean;
}

function categoryOf(d: VaultData, id: unknown) {
  return d.categories.find((c) => c.id === id) ?? fail("not_found", "That category is gone.");
}

function touch(w: World): void {
  changed(w, ["categories", "feeds", "clips"]);
}

export const library = {
  views_list: (input, w) => viewsOf(open(w).d, input.kind),
  view_save(input, w) {
    const { d } = open(w);
    const draft = input.view;
    if (!draft || !isText(draft.name)) fail("invalid_input", "Give the view a name.", { kind: "field", field: "name" });
    if (draft.kind !== "clips" && draft.kind !== "articles") fail("invalid_input", "That kind of view is not known.", { kind: "field", field: "kind" });
    const name = draft.name.trim();
    if (d.views.some((v) => v.kind === draft.kind && v.id !== draft.id && v.name.toLowerCase() === name.toLowerCase())) fail("already_exists", "A view with that name is already there.");
    let saved: SavedView;
    if (draft.id !== undefined) {
      const at = d.views.findIndex((v) => v.id === draft.id);
      const old = d.views[at] ?? fail("not_found", "That view is gone.");
      saved = { ...old, ...draft, id: old.id, kind: old.kind, name, order: old.order };
      d.views[at] = saved;
    } else {
      const order = Math.max(-1, ...viewsOf(d, draft.kind).map((v) => v.order)) + 1;
      saved = { ...draft, id: uuid(`view/${newId(w, "view")}`), name, order };
      d.views.push(saved);
    }
    changed(w, ["views"]);
    return saved;
  },
  view_delete(input, w) {
    const { d } = open(w);
    const view = d.views.find((v) => v.id === input.id) ?? fail("not_found", "That view is gone.");
    if (view.id === ALL_CLIPS || viewsOf(d, view.kind).length <= 1) fail("conflict", "This view stays. Every vault keeps it.");
    d.views = d.views.filter((v) => v.id !== view.id);
    viewsOf(d, view.kind).forEach((v, i) => { v.order = i; });
    d.recent = d.recent.filter((r) => !(r.kind === "view" && r.id === view.id));
    changed(w, ["views"]);
    return viewsOf(d, view.kind);
  },
  views_order(input, w) {
    const { d } = open(w);
    const ids = input.ids ?? [];
    const list = viewsOf(d, input.kind);
    const place = (v: SavedView): number => (ids.includes(v.id) ? ids.indexOf(v.id) : ids.length + v.order);
    [...list].sort((a, b) => place(a) - place(b)).forEach((v, i) => { v.order = i; });
    changed(w, ["views"]);
    return viewsOf(d, input.kind);
  },

  canvases_list: (_i, w) => canvasSummaries(open(w).d, nowS(w)),
  canvas_get(input, w) {
    const { d } = open(w);
    const rec = canvasRec(d, input.id, nowS(w));
    remember(d, "canvas", rec.id);
    return full(d, rec);
  },
  canvas_create(input, w) {
    const { d } = open(w);
    const name = freeCanvasName(d, input.name);
    const rec: CanvasRec = { id: uuid(`canvas/${newId(w, "canvas")}`), name, revision: 1, view: { x: 0, y: 0, zoom: 1 }, nodes: [], groups: [], edges: [], updatedAt: nowS(w) };
    let ids = input.clipIds ?? [];
    if (input.folder !== undefined) {
      if (input.folder !== "" && !d.folders.includes(input.folder)) fail("not_found", "That folder does not exist.");
      const folder = input.folder;
      ids = d.clips.filter((c) => inFolder(c.folder, folder, false)).slice(0, 60).map((c) => c.id);
      const rows = Math.max(1, Math.ceil(ids.length / 4));
      rec.groups.push({ id: "g1", name: lastPart(folder) || "Clips", categoryId: null, folder, x: 20, y: 20, w: 4 * 250 + 30, h: rows * 140 + 70 });
    }
    ids.forEach((id, i) => {
      if (d.clips.some((c) => c.id === id)) rec.nodes.push({ id: `n${i + 1}`, type: "clip", ref: id, x: 40 + (i % 4) * 250, y: 70 + Math.floor(i / 4) * 140, w: 230, h: 120, text: null });
    });
    d.canvases.push(rec);
    changed(w, ["canvases", "home"]);
    return full(d, rec);
  },
  canvas_save(input, w) {
    const { d } = open(w);
    const given = input.canvas;
    if (!given || given.id === WHOLE) fail("unsupported", "The whole library canvas is made by the app and cannot be saved.");
    const rec = d.canvases.find((c) => c.id === given.id) ?? fail("not_found", "That canvas is gone.");
    if (rec.revision !== input.expectedRevision) fail("conflict", "This canvas changed somewhere else. Nothing was saved.", { kind: "conflict", revision: null });
    rec.name = given.name !== rec.name ? freeCanvasName(d, given.name, rec.id) : rec.name;
    rec.view = given.view;
    rec.nodes = given.nodes ?? [];
    rec.groups = given.groups ?? [];
    rec.edges = (given.edges ?? []).filter((e) => rec.nodes.some((n) => n.id === e.from) && rec.nodes.some((n) => n.id === e.to));
    rec.revision += 1;
    rec.updatedAt = nowS(w);
    changed(w, ["canvases", "home"]);
    return { revision: rec.revision };
  },
  canvas_rename(input, w) {
    const { d } = open(w);
    if (input.id === WHOLE) fail("unsupported", "The whole library canvas cannot be renamed.");
    const rec = d.canvases.find((c) => c.id === input.id) ?? fail("not_found", "That canvas is gone.");
    rec.name = freeCanvasName(d, input.name, rec.id);
    // As in the hub: a rename is a change, so a save or a delete that names the revision before it is refused.
    rec.revision += 1;
    rec.updatedAt = nowS(w);
    changed(w, ["canvases", "home"]);
    return summary(rec);
  },
  canvas_delete(input, w) {
    const { d } = open(w);
    const rec = d.canvases.find((c) => c.id === input.id) ?? fail("not_found", "That canvas is gone.");
    if (input.expectedRevision != null && rec.revision !== input.expectedRevision) fail("conflict", "This canvas changed somewhere else. Nothing was deleted.", { kind: "conflict", revision: null });
    d.canvases = d.canvases.filter((c) => c.id !== input.id);
    d.recent = d.recent.filter((r) => !(r.kind === "canvas" && r.id === input.id));
    changed(w, ["canvases", "home"]);
    return null;
  },

  categories_list: (_i, w) => {
    const { d } = open(w);
    return d.categories.map((c) => category(d, c));
  },
  category_add(input, w) {
    const { d } = open(w);
    const c = { id: uuid(`category/${newId(w, "category")}`), name: freeCategoryName(d, input.name) };
    d.categories.push(c);
    touch(w);
    return category(d, c);
  },
  category_rename(input, w) {
    const { d } = open(w);
    const c = categoryOf(d, input.id);
    c.name = freeCategoryName(d, input.name, c.id);
    touch(w);
    return category(d, c);
  },
  category_delete(input, w) {
    const { d } = open(w);
    const c = categoryOf(d, input.id);
    if (d.categories.length <= 1) fail("conflict", "The last category cannot be deleted.");
    const to = input.moveFeedsTo ?? null;
    if (to !== null && (to === c.id || !d.categories.some((x) => x.id === to))) fail("not_found", "That category is gone.");
    for (const f of d.feeds) if (f.categoryId === c.id) f.categoryId = to;
    for (const clip of d.clips) {
      if (clip.categoryId === c.id) clip.categoryId = null;
      if (clip.suggestedCategoryId === c.id) clip.suggestedCategoryId = null;
    }
    for (const canvas of d.canvases) for (const g of canvas.groups) if (g.categoryId === c.id) g.categoryId = null;
    d.categories = d.categories.filter((x) => x.id !== c.id);
    for (const v of d.views) if (v.categoryId === c.id) delete v.categoryId;
    touch(w);
    return d.categories.map((x) => category(d, x));
  },
} satisfies SomeHandlers;
