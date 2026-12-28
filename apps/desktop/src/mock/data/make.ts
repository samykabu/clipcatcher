// Builders shared by the sample vaults.
import type { SavedView } from "../../api/contract/clips";
import type { VaultSettings } from "../../api/contract/settings";
import type { ArticleRec, ClipRec, FeedRec, VaultData } from "../engine/types";
import { countWords, hash32, uuid } from "../engine/util.ts";

const COLOURS = ["#2f6f73", "#b4552d", "#4a5a8c", "#7a6a2b", "#5d7a4a", "#8a4a6f", "#3d6a8a", "#9a5b3a"];

/** A small picture as an inline address. Never a network address. */
export function picture(seed: string): string {
  const h = hash32(seed);
  const a = COLOURS[h % COLOURS.length] as string;
  const b = COLOURS[(h >>> 8) % COLOURS.length] as string;
  const x = 20 + ((h >>> 4) % 60);
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 80"><rect width="120" height="80" fill="${a}"/>`
    + `<circle cx="${x}" cy="${30 + (h % 20)}" r="${14 + (h % 9)}" fill="${b}" opacity="0.8"/>`
    + `<rect x="0" y="62" width="120" height="18" fill="#000" opacity="0.18"/></svg>`;
  return `data:image/svg+xml,${encodeURIComponent(svg)}`;
}

export interface ClipSeed {
  vault: string;
  title: string;
  folder: string;
  markdown: string;
  savedAt: number;
  tags?: string[];
  categoryId?: string | null;
  suggestedCategoryId?: string | null;
  site?: string | null;
  author?: string | null;
  feedTitle?: string | null;
  minutes?: number;
  read?: boolean;
  rtl?: boolean;
  own?: boolean;
  progress?: number;
  picture?: boolean;
}

export function makeClip(s: ClipSeed): ClipRec {
  const id = uuid(`${s.vault}/clip/${s.title}`);
  const own = s.own ?? false;
  const site = own ? null : s.site ?? "longreads.example";
  const words = s.minutes ? s.minutes * 220 : countWords(s.markdown);
  return {
    id,
    title: s.title,
    folder: s.folder,
    markdown: s.markdown,
    tags: s.tags ?? [],
    categoryId: s.categoryId ?? null,
    suggestedCategoryId: s.suggestedCategoryId ?? null,
    source: site ? `https://${site}/posts/${hash32(s.title).toString(36)}` : null,
    author: own ? null : s.author ?? null,
    published: own ? null : new Date((s.savedAt - 3 * 86400) * 1000).toISOString().slice(0, 10),
    savedAt: s.savedAt,
    feedTitle: s.feedTitle ?? null,
    minutes: s.minutes ?? Math.max(1, Math.round(words / 220)),
    words,
    read: s.read ?? true,
    rtl: s.rtl ?? false,
    picture: s.picture === false ? null : picture(id),
    own,
    progress: s.progress ?? ((s.read ?? true) ? 100 : 0),
    origin: "app",
    version: 1,
    modifiedMs: s.savedAt * 1000,
    attachments: [],
    draft: null,
  };
}

export function makeFeed(vault: string, title: string, site: string, more: Partial<FeedRec> = {}): FeedRec {
  return {
    id: uuid(`${vault}/feed/${title}`), url: `https://${site}/feed.xml`, title, site, categoryId: null, everyMinutes: 360,
    suggestFirst: false, enabled: true, rtl: false, lastCheckedAt: null, retryAfter: null, problem: null, ...more,
  };
}

export function makeArticle(feed: FeedRec, title: string, excerpt: string, publishedAt: number, more: Partial<ArticleRec> = {}): ArticleRec {
  const id = uuid(`${feed.id}/article/${title}`);
  const h = hash32(title);
  return {
    id, feedId: feed.id, title, url: `https://${feed.site}/${h.toString(36)}`, excerpt,
    content: `<h1>${title}</h1><p>${excerpt}</p><p>${excerpt}</p>`,
    authors: feed.rtl ? ["فريق التحرير"] : [["Ines Calder", "Tom Okoye", "Rhea Lindqvist"][h % 3] as string],
    publishedAt, minutes: 3 + (h % 11), read: true, later: false, starred: false, clipIds: [], rtl: feed.rtl,
    picture: h % 3 === 0 ? null : picture(id), ...more,
  };
}

export function view(vault: string, order: number, v: Partial<SavedView> & Pick<SavedView, "kind" | "name" | "layout">): SavedView {
  return {
    id: uuid(`${vault}/view/${v.kind}/${v.name}`), status: "all", sort: "new", group: "none", flag: null, tag: null, hide: [],
    pictures: true, order, ...v,
  };
}

export function settings(defaultFolder: string, exportFolder: string): VaultSettings {
  return {
    defaultFolder, whatToSave: "article", keepPictures: true, clipsUnreadOnly: false, feedsUnreadOnly: true,
    articleLayout: "card", showOtherNotes: true, learnFromReading: true, exportFolder,
  };
}

/** A vault on its first day, as the hub makes it: no folders, clips go to the top of the vault, the starter views. */
export function emptyData(exportFolder: string): VaultData {
  return {
    protected: [], protectSetups: [], folders: [], protectedFolders: {}, memoryProtection: "normal", defaultFolder: "", recentFolders: [], clips: [], notes: [], categories: [], feeds: [],
    articles: [], views: starterViews(), searches: [], canvases: [], waiting: [], skipped: [], recent: [],
    settings: { ...settings("", exportFolder), articleLayout: "list", learnFromReading: false },
    pdfNames: [], pdfJobId: null, pdfOrder: null, rememberedOptions: {}, pluginValues: {}, lastCheckedAt: null,
  };
}

/** The view of every clip. The hub puts it back when it is missing and never deletes it. */
export const ALL_CLIPS = "all-clips";

/** The views the hub makes once for every vault (`starter_views` in src-tauri/src/library/documents.rs). */
export function starterViews(): SavedView[] {
  const make = (id: string, order: number, name: string, layout: SavedView["layout"], more: Partial<SavedView> = {}): SavedView => ({
    id, kind: "clips", name, layout, status: "all", sort: "new", group: "none", flag: null, tag: null, hide: [], pictures: true, order, ...more,
  });
  return [
    make(ALL_CLIPS, 0, "All clips", "cards"),
    make("by-folder", 1, "By folder", "board", { group: "folder" }),
    make("table", 2, "Table", "table", { sort: "title" }),
    make("saved-by-day", 3, "Saved by day", "timeline", { group: "date" }),
    make("to-file", 4, "To file", "cards", { flag: "to_file" }),
  ];
}

/** The starter views, and the view of articles a vault has once its reader was arranged. */
export function basicViews(vault: string): SavedView[] {
  return [...starterViews(), view(vault, 0, { kind: "articles", name: "All articles", layout: "card", status: "unread", group: "date" })];
}
