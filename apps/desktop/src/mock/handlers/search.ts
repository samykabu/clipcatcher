// Search over clips and articles, the search words, and the quick switcher.
import type { SavedSearch, SearchHit, SearchWord, SearchWordHelp, SwitcherItem, SwitcherKind } from "../../api/contract/feeds";
import type { SomeHandlers } from "../engine/ctx";
import { pageOf } from "../engine/paging.ts";
import { inFolder } from "../engine/query.ts";
import type { ArticleRec, ClipRec, VaultData } from "../engine/types";
import { clamp, fail, hostOf, lastPart, mark, plain, snippetAround } from "../engine/util.ts";
import { nowS, open } from "../engine/world.ts";

const KEYS = ["tag", "folder", "feed", "is", "in"] as const;
const IS = ["read", "unread", "own", "later", "starred"];
const IN = ["clips", "articles"];

interface Parsed {
  words: SearchWord[];
  /** Plain words and phrases: every one must occur. */
  needles: string[];
}

/** Splits what was typed into search words, phrases and plain words. */
function parse(d: VaultData, text: unknown): Parsed {
  const words: SearchWord[] = [];
  const needles: string[] = [];
  const token = /(\w+):"([^"]*)"|(\w+):(\S+)|"([^"]*)"|(\S+)/g;
  for (const m of String(text ?? "").matchAll(token)) {
    const key = (m[1] ?? m[3])?.toLowerCase();
    const value = (m[2] ?? m[4] ?? "").trim();
    if (key && (KEYS as readonly string[]).includes(key)) {
      const lower = value.toLowerCase();
      const valid = key === "is" ? IS.includes(lower)
        : key === "in" ? IN.includes(lower)
        : key === "tag" ? d.clips.some((c) => c.tags.includes(lower))
        : key === "folder" ? d.folders.some((f) => folderFits(f, lower))
        : d.feeds.some((f) => f.title.toLowerCase().includes(lower));
      words.push({ key: key as SearchWord["key"], value, valid: valid && value !== "" });
    } else if (m[5] !== undefined) {
      const phrase = m[5].trim();
      if (phrase) {
        words.push({ key: "phrase", value: phrase, valid: true });
        needles.push(phrase.toLowerCase());
      }
    } else {
      needles.push((m[0] as string).toLowerCase());
    }
  }
  return { words, needles };
}

function folderFits(folder: string, wanted: string): boolean {
  const f = folder.toLowerCase();
  return f === wanted || f.startsWith(`${wanted}/`) || lastPart(f) === wanted || inFolder(f, wanted, true);
}

function given(p: Parsed, key: SearchWord["key"]): string[] {
  return p.words.filter((w) => w.key === key && w.valid).map((w) => w.value.toLowerCase());
}

function clipFits(c: ClipRec, p: Parsed): boolean {
  if (given(p, "in").some((v) => v !== "clips")) return false;
  if (!given(p, "tag").every((t) => c.tags.includes(t))) return false;
  if (!given(p, "folder").every((f) => folderFits(c.folder, f))) return false;
  if (!given(p, "feed").every((f) => (c.feedTitle ?? "").toLowerCase().includes(f))) return false;
  for (const is of given(p, "is")) {
    if (is === "read" && !c.read) return false;
    if (is === "unread" && c.read) return false;
    if (is === "own" && !c.own) return false;
    if (is === "later" || is === "starred") return false;
  }
  if (!p.needles.length) return true;
  const text = `${c.title} ${plain(c.markdown)} ${c.tags.join(" ")}`.toLowerCase();
  return p.needles.every((n) => text.includes(n));
}

function articleFits(d: VaultData, a: ArticleRec, p: Parsed): boolean {
  if (given(p, "in").some((v) => v !== "articles")) return false;
  if (given(p, "tag").length || given(p, "folder").length) return false;
  const feed = d.feeds.find((f) => f.id === a.feedId)?.title ?? "";
  if (!given(p, "feed").every((f) => feed.toLowerCase().includes(f))) return false;
  for (const is of given(p, "is")) {
    if (is === "read" && !a.read) return false;
    if (is === "unread" && a.read) return false;
    if (is === "later" && !a.later) return false;
    if (is === "starred" && !a.starred) return false;
    if (is === "own") return false;
  }
  if (!p.needles.length) return true;
  const text = `${a.title} ${a.excerpt} ${plain(a.content ?? "")}`.toLowerCase();
  return p.needles.every((n) => text.includes(n));
}

function clipHit(c: ClipRec, needles: string[]): SearchHit {
  return {
    kind: "clip", id: c.id, title: mark(c.title, needles), snippet: mark(snippetAround(plain(c.markdown), needles), needles),
    place: c.folder, tags: [...c.tags], at: c.savedAt, minutes: c.minutes, read: c.read, rtl: c.rtl, picture: c.picture,
  };
}

function articleHit(d: VaultData, a: ArticleRec, needles: string[]): SearchHit {
  return {
    kind: "article", id: a.id, title: mark(a.title, needles), snippet: mark(snippetAround(a.excerpt, needles), needles),
    place: d.feeds.find((f) => f.id === a.feedId)?.title ?? "", tags: [], at: a.publishedAt, minutes: a.minutes, read: a.read,
    rtl: a.rtl, picture: a.picture,
  };
}

function switcherItem(d: VaultData, kind: SwitcherKind, id: string): SwitcherItem | null {
  if (kind === "folder") return d.folders.includes(id) ? { kind, id, title: lastPart(id), detail: id, rtl: false } : null;
  if (kind === "clip") {
    const c = d.clips.find((x) => x.id === id);
    return c ? { kind, id, title: c.title, detail: c.folder, rtl: c.rtl } : null;
  }
  if (kind === "view") {
    const v = d.views.find((x) => x.id === id);
    return v ? { kind, id, title: v.name, detail: v.kind === "clips" ? "View of clips" : "View of articles", rtl: false } : null;
  }
  if (kind === "canvas") {
    const c = d.canvases.find((x) => x.id === id);
    return c ? { kind, id, title: c.name, detail: "Canvas", rtl: false } : null;
  }
  if (kind === "note") {
    const n = d.notes.find((x) => x.id === id);
    return n ? { kind, id, title: n.title, detail: n.path, rtl: false } : null;
  }
  if (kind === "feed") {
    const f = d.feeds.find((x) => x.id === id);
    return f ? { kind, id, title: f.title, detail: d.categories.find((c) => c.id === f.categoryId)?.name ?? hostOf(f.url) ?? f.site, rtl: f.rtl } : null;
  }
  const a = d.articles.find((x) => x.id === id);
  return a ? { kind, id, title: a.title, detail: d.feeds.find((f) => f.id === a.feedId)?.title ?? "", rtl: a.rtl } : null;
}

const IN_SCOPES: readonly string[] = ["everything", "clips", "articles"];
/** Newest first; searches kept in the same second stay in the order they were kept, newest first. */
const savedOf = (d: VaultData): SavedSearch[] => d.searches.map((s, i) => [s, i] as const).sort((a, b) => b[0].savedAt - a[0].savedAt || b[1] - a[1]).map(([s]) => s);

export const search = {
  search_page(input, w) {
    const { d } = open(w);
    const p = parse(d, input.text);
    const scope = input.scope ?? "everything";
    const empty = !p.needles.length && !p.words.some((x) => x.valid);
    const clips = empty ? [] : d.clips.filter((c) => clipFits(c, p)).sort((a, b) => (b.savedAt ?? 0) - (a.savedAt ?? 0) || (a.id < b.id ? -1 : 1));
    const articles = empty ? [] : d.articles.filter((a) => articleFits(d, a, p)).sort((a, b) => (b.publishedAt ?? 0) - (a.publishedAt ?? 0) || (a.id < b.id ? -1 : 1));
    const all: (ClipRec | ArticleRec)[] = [...(scope === "articles" ? [] : clips), ...(scope === "clips" ? [] : articles)];
    const page = pageOf(all, input, ["search", input.vaultId, String(input.text ?? ""), scope], 20);
    return {
      ...page,
      items: page.items.map((x) => ("feedId" in x ? articleHit(d, x, p.needles) : clipHit(x, p.needles))),
      clips: clips.length, articles: articles.length, words: p.words,
    };
  },

  search_words(_input, w) {
    const { d } = open(w);
    const count = new Map<string, number>();
    for (const c of d.clips) for (const t of c.tags) count.set(t, (count.get(t) ?? 0) + 1);
    const tags = [...count].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])).map(([t]) => t).slice(0, 20);
    const folders = d.folders.slice(0, 20);
    const feedNames = d.feeds.map((f) => f.title).slice(0, 20);
    const quote = (v: string): string => (/\s/.test(v) ? `"${v}"` : v);
    const help: SearchWordHelp[] = [
      { key: "tag", example: `tag:${tags[0] ?? "reading"}`, values: tags },
      { key: "folder", example: `folder:${quote(folders[0] ?? "Inbox")}`, values: folders },
      { key: "feed", example: `feed:${quote(feedNames[0] ?? "news")}`, values: feedNames },
      { key: "is", example: "is:unread", values: IS },
      { key: "in", example: "in:clips", values: IN },
      { key: "phrase", example: "\"exact words\"", values: [] },
    ];
    return help;
  },

  layout_get: (_input, w) => ({ layout: open(w).d.layout ?? null }),
  layout_set(input, w) {
    const { d } = open(w);
    const text = JSON.stringify(input.layout ?? null);
    if (input.layout !== null && (typeof input.layout !== "object" || Array.isArray(input.layout) || text.length > 512 * 1024)) fail("invalid_input", "Check the supplied details.");
    d.layout = JSON.parse(text) as Record<string, unknown> | null;
    return null;
  },

  searches_list: (_input, w) => savedOf(open(w).d),
  search_save(input, w) {
    const { d } = open(w);
    const text = typeof input.text === "string" ? input.text.trim() : "";
    if (!text || text.length > 400) fail("invalid_input", "A search to keep needs 1 to 400 characters.", { kind: "field", field: "text" });
    if (!IN_SCOPES.includes(input.scope)) fail("invalid_input", "That place to search is not known.", { kind: "field", field: "scope" });
    if (!d.searches.some((s) => s.scope === input.scope && s.text.toLowerCase() === text.toLowerCase())) {
      if (d.searches.length >= 50) fail("conflict", "50 searches are kept already. Remove one first.");
      d.searches.push({ id: `${input.vaultId}/search/${w.seq += 1}`, text, scope: input.scope, savedAt: nowS(w) });
    }
    return savedOf(d);
  },
  search_delete(input, w) {
    const { d } = open(w);
    const at = d.searches.findIndex((s) => s.id === input.id);
    if (at < 0) fail("not_found", "That saved search is gone.");
    d.searches.splice(at, 1);
    return savedOf(d);
  },

  switcher_find(input, w) {
    const { d } = open(w);
    const limit = clamp(Math.floor(typeof input.limit === "number" && input.limit > 0 ? input.limit : 12), 1, 50);
    const words = String(input.text ?? "").toLowerCase().split(/\s+/).filter(Boolean);
    if (!words.length) {
      const out: SwitcherItem[] = [];
      for (const r of d.recent) {
        const item = switcherItem(d, r.kind, r.id);
        if (item) out.push(item);
        if (out.length >= limit) break;
      }
      return out;
    }
    const all: SwitcherItem[] = [];
    const add = (kind: SwitcherKind, ids: string[]): void => {
      for (const id of ids) {
        const item = switcherItem(d, kind, id);
        if (item) all.push(item);
      }
    };
    add("folder", d.folders);
    add("view", d.views.map((v) => v.id));
    add("canvas", d.canvases.map((c) => c.id));
    add("feed", d.feeds.map((f) => f.id));
    add("clip", d.clips.map((c) => c.id));
    add("note", d.notes.map((n) => n.id));
    add("article", d.articles.map((a) => a.id));
    const scored: { item: SwitcherItem; score: number; at: number }[] = [];
    all.forEach((item, at) => {
      const title = item.title.toLowerCase();
      if (!words.every((word) => title.includes(word))) return;
      const first = words[0] as string;
      scored.push({ item, at, score: title === words.join(" ") ? 0 : title.startsWith(first) ? 1 : 2 });
    });
    return scored.sort((a, b) => a.score - b.score || a.at - b.at).slice(0, limit).map((s) => s.item);
  },
} satisfies SomeHandlers;
