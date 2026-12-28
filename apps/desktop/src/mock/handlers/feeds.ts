// Feeds, articles and Home.
import type { ArticleScope, Feed, FeedCandidate } from "../../api/contract/feeds";
import { makeArticle, makeClip, makeFeed } from "../data/make.ts";
import type { SomeHandlers } from "../engine/ctx";
import { activeJobs, publicJob, startJob } from "../engine/jobs.ts";
import { pageOf } from "../engine/paging.ts";
import { needUnlocked } from "../engine/protect.ts";
import { articleCard, articleGroups, clipCard, filterArticles, filterClips, inScope, sortClips } from "../engine/query.ts";
import type { ArticleRec, FeedRec, VaultData, World } from "../engine/types";
import { fail, hostOf, isText, wordsOf } from "../engine/util.ts";
import { changed, emitFeedCounts, feedCounts, keepUndo, nowS, open, remember, takeUndo, touchFolder } from "../engine/world.ts";
import { canvasSummaries } from "./library.ts";

const EVERY = [15, 60, 360, 1440];

function feedOf(d: VaultData, id: unknown): FeedRec {
  return d.feeds.find((f) => f.id === id) ?? fail("not_found", "That feed is gone.");
}
function articleOf(d: VaultData, id: unknown): ArticleRec {
  return d.articles.find((a) => a.id === id) ?? fail("not_found", "That article is gone.");
}

function feed(d: VaultData, f: FeedRec): Feed {
  const own = d.articles.filter((a) => a.feedId === f.id);
  return { ...f, unread: own.filter((a) => !a.read).length, total: own.length };
}

function normal(url: unknown): string {
  const text = String(url ?? "").trim();
  if (!text) return fail("invalid_input", "Type an address.", { kind: "field", field: "url" });
  const full = /^https?:\/\//i.test(text) ? text : `https://${text}`;
  if (!hostOf(full) || !hostOf(full)?.includes(".")) fail("invalid_input", "That is not a web address.", { kind: "field", field: "url" });
  return full.replace(/\/+$/, "");
}

function checkCategory(d: VaultData, id: string | null | undefined): void {
  if (id !== undefined && id !== null && !d.categories.some((c) => c.id === id)) fail("not_found", "That category is gone.");
}
function checkEvery(n: number | undefined): void {
  if (n !== undefined && !EVERY.includes(n)) fail("invalid_input", "Choose 15 minutes, 1 hour, 6 hours or 1 day.", { kind: "field", field: "everyMinutes" });
}

function touched(w: World, articles = true): void {
  changed(w, articles ? ["feeds", "articles", "categories", "home"] : ["feeds", "categories"]);
  emitFeedCounts(w);
}

function follow(w: World, d: VaultData, vaultId: string, url: string, title: string | undefined, more: Partial<FeedRec>): FeedRec {
  const site = hostOf(url) as string;
  const name = isText(title) ? title.trim() : site.replace(/\.[a-z]+$/, "").replace(/^www\./, "").replace(/(^|[-.])(\w)/g, (_m, sep: string, ch: string) => `${sep ? " " : ""}${ch.toUpperCase()}`);
  const f = makeFeed(`${vaultId}/${w.seq += 1}`, name, site, { ...more, url, lastCheckedAt: nowS(w) });
  d.feeds.push(f);
  ["Welcome to the feed", "Notes from this week", "A longer read for the weekend"].forEach((t, i) => {
    d.articles.push(makeArticle(f, `${name}: ${t}`, "A short piece with one clear idea and a worked example you can try today.", nowS(w) - (i * 20 + 1) * 3600, { read: false }));
  });
  return f;
}

/** The feeds an OPML file holds. The mock reads the same list from any file. */
function opmlFeeds(d: VaultData, path: unknown) {
  if (!isText(path) || !/\.(opml|xml)$/i.test(path)) return fail("not_found", "That file could not be read as a feed list.");
  const known = d.feeds[0];
  const rows = [
    { url: known?.url ?? "https://fieldnotes.example/feed.xml", title: known?.title ?? "Field Notes", category: "Design" },
    { url: "https://paperweight.example/feed.xml", title: "Paperweight", category: "Design" },
    { url: "https://sidelines.example/rss", title: "Sidelines", category: null },
    { url: "https://tinytools.example/atom.xml", title: "Tiny Tools", category: "Engineering" },
    { url: "ftp://old.example/feed", title: "Old server", category: null },
  ];
  return rows.map((r) => ({ ...r, refused: !/^https?:/.test(r.url), fresh: /^https?:/.test(r.url) && !d.feeds.some((f) => f.url === r.url) }));
}

function scopeKey(scope: ArticleScope): unknown {
  return scope;
}

export const feeds = {
  feeds_list: (_i, w) => {
    const { d } = open(w);
    return d.feeds.map((f) => feed(d, f));
  },
  feeds_counts: (_i, w) => feedCounts(w, open(w).v),
  feed_find(input, w) {
    const { d } = open(w);
    const url = normal(input.url);
    const site = hostOf(url) as string;
    if (/nofeed|nothing/i.test(site)) fail("not_found", "No feed was found at that address.");
    const candidates: FeedCandidate[] = [
      { url: `https://${site}/feed.xml`, title: `${site} (all posts)`, description: "Everything the site publishes.", format: "RSS 2.0", following: false },
      { url: `https://${site}/atom.xml`, title: `${site} (essays)`, description: "Long pieces only.", format: "Atom", following: false },
    ];
    return candidates.map((c) => ({ ...c, following: d.feeds.some((f) => f.url === c.url) }));
  },
  feed_follow(input, w) {
    const { d } = open(w);
    const url = normal(input.url);
    if (d.feeds.some((f) => f.url.toLowerCase() === url.toLowerCase())) fail("already_exists", "You already follow this feed.");
    checkCategory(d, input.categoryId);
    checkEvery(input.everyMinutes);
    const f = follow(w, d, input.vaultId, url, input.title, {
      categoryId: input.categoryId ?? null, everyMinutes: input.everyMinutes ?? 360, suggestFirst: input.suggestFirst ?? false,
    });
    touched(w);
    return feed(d, f);
  },
  feed_change(input, w) {
    const { d } = open(w);
    const f = feedOf(d, input.id);
    const change = input.change ?? {};
    checkCategory(d, change.categoryId);
    checkEvery(change.everyMinutes);
    if (change.url !== undefined) {
      const url = normal(change.url);
      if (d.feeds.some((x) => x.id !== f.id && x.url.toLowerCase() === url.toLowerCase())) fail("already_exists", "You already follow this feed.");
      f.url = url;
      f.site = hostOf(url) as string;
      f.problem = null;
      f.retryAfter = null;
      f.lastCheckedAt = nowS(w);
    }
    if (change.title !== undefined) {
      if (!isText(change.title)) fail("invalid_input", "Give the feed a name.", { kind: "field", field: "title" });
      f.title = change.title.trim();
    }
    if (change.categoryId !== undefined) f.categoryId = change.categoryId;
    if (change.everyMinutes !== undefined) f.everyMinutes = change.everyMinutes;
    if (change.suggestFirst !== undefined) f.suggestFirst = change.suggestFirst;
    if (change.enabled !== undefined) f.enabled = change.enabled;
    touched(w, false);
    return feed(d, f);
  },
  feed_unfollow(input, w) {
    const { d } = open(w);
    const f = feedOf(d, input.id);
    const at = d.feeds.indexOf(f);
    const gone = d.articles.filter((a) => a.feedId === f.id);
    d.feeds.splice(at, 1);
    d.articles = d.articles.filter((a) => a.feedId !== f.id);
    d.recent = d.recent.filter((r) => !(r.kind === "feed" && r.id === f.id) && !(r.kind === "article" && gone.some((a) => a.id === r.id)));
    touched(w);
    return {
      undo: keepUndo(w, "feed", input.vaultId, () => {
        d.feeds.splice(Math.min(at, d.feeds.length), 0, f);
        d.articles.push(...gone);
        touched(w);
        return f;
      }),
    };
  },
  feed_unfollow_undo(input, w) {
    const { d } = open(w);
    return feed(d, takeUndo<FeedRec>(w, input.token, "feed", input.vaultId));
  },
  feeds_check(input, w) {
    const { v, d } = open(w);
    const wanted = input.ids ? input.ids.map((id) => feedOf(d, id)) : d.feeds.filter((f) => f.enabled);
    const running = activeJobs(w, v.id, ["feeds_check"])[0];
    if (running) return publicJob(w, running);
    const rec = startJob(w, {
      kind: "feeds_check", vaultId: v.id, total: Math.max(1, wanted.length), canPause: false, titles: wanted.map((f) => f.title), stepMs: 250,
      onDone() {
        const now = nowS(w);
        d.lastCheckedAt = now;
        let round = 0;
        for (const f of wanted) {
          if (f.problem) continue;
          f.lastCheckedAt = now;
          // The first two healthy feeds bring one new article each.
          if (round < 2) d.articles.push(makeArticle(f, `${f.rtl ? "جديد" : "New"}: ${f.title} #${w.seq += 1}`, f.rtl ? "مقال جديد وصل للتوّ." : "A new piece that arrived just now.", now, { read: false }));
          round += 1;
        }
        // Counts go out after the job itself is marked done.
        w.clock.setTimeout(() => { if (w.openVaultId === v.id && !v.locked) touched(w); }, 0);
      },
    });
    emitFeedCounts(w);
    return publicJob(w, rec);
  },
  opml_preview(input, w) {
    const rows = opmlFeeds(open(w).d, input.path);
    return {
      found: rows.length, fresh: rows.filter((r) => r.fresh).length, refused: rows.filter((r) => r.refused).length,
      feeds: rows.filter((r) => !r.refused).map((r) => ({ url: r.url, title: r.title, category: r.category, fresh: r.fresh })),
    };
  },
  opml_import(input, w) {
    const { d } = open(w);
    const rows = opmlFeeds(d, input.path);
    const wanted = rows.filter((r) => !r.refused && (!input.urls || input.urls.includes(r.url)));
    let added = 0;
    for (const r of wanted) {
      if (!r.fresh) continue;
      const cat = d.categories.find((c) => c.name === r.category);
      follow(w, d, input.vaultId, r.url, r.title, { categoryId: cat?.id ?? null });
      added += 1;
    }
    if (added) touched(w);
    return { added, existing: wanted.length - added, refused: rows.filter((r) => r.refused).length };
  },
  opml_export(input, w) {
    if (!isText(input.path)) fail("invalid_input", "Choose where to save the file.", { kind: "field", field: "path" });
    return { feeds: open(w).d.feeds.length };
  },

  // --- articles ---
  articles_page(input, w) {
    const { d } = open(w);
    const q = input.query ?? { scope: { kind: "all" } };
    if (q.scope.kind === "feed") feedOf(d, q.scope.id);
    const now = nowS(w);
    const any = filterArticles(d, q, now, true);
    const counts = { unread: any.filter((a) => !a.read).length, read: any.filter((a) => a.read).length, all: any.length };
    const wanted = !q.status || q.status === "all" ? any : any.filter((a) => a.read === (q.status === "read"));
    const page = pageOf(wanted, input, ["articles", input.vaultId, q]);
    return { ...page, items: page.items.map((a) => articleCard(d, a)), counts };
  },
  articles_groups(input, w) {
    const { d } = open(w);
    const now = nowS(w);
    return articleGroups(d, filterArticles(d, input.query, now), input.by, now);
  },
  article_get(input, w) {
    const { d } = open(w);
    const a = articleOf(d, input.id);
    remember(d, "article", a.id);
    if (input.markRead && !a.read) {
      a.read = true;
      changed(w, ["articles", "feeds", "categories", "home"]);
      emitFeedCounts(w);
    }
    const f = d.feeds.find((x) => x.id === a.feedId);
    const words = wordsOf(a.title).filter((x) => x.length > 4);
    const alike = d.clips.filter((c) => words.some((x) => c.title.toLowerCase().includes(x)));
    const category = f?.categoryId ?? null;
    const suggested = d.clips.find((c) => category !== null && c.categoryId === category)?.folder ?? null;
    const targets = [...new Set([...d.recentFolders, d.defaultFolder, ...d.folders])].filter((p) => d.folders.includes(p)).slice(0, 9);
    return {
      card: articleCard(d, a), content: a.content, categoryId: category,
      filing: { targets, suggested, alike: alike.length },
    };
  },
  articles_mark(input, w) {
    const { d } = open(w);
    const ids = new Set(input.ids ?? []);
    const hit = d.articles.filter((a) => ids.has(a.id) && a.read !== input.read);
    for (const a of hit) a.read = input.read;
    if (hit.length) touched(w);
    return { changed: hit.map((a) => a.id) };
  },
  articles_mark_all(input, w) {
    const { d } = open(w);
    if (input.scope.kind === "feed") feedOf(d, input.scope.id);
    const before = input.olderThan === "day" ? nowS(w) - 86400 : input.olderThan === "week" ? nowS(w) - 7 * 86400 : Infinity;
    const hit = d.articles.filter((a) => !a.read && inScope(d, a, input.scope) && (a.publishedAt ?? 0) < before);
    if (!hit.length) return { changed: 0, undo: null };
    for (const a of hit) a.read = true;
    touched(w);
    void scopeKey;
    const undo = keepUndo(w, "mark-all", input.vaultId, () => {
      let n = 0;
      for (const a of hit) if (d.articles.includes(a) && a.read) { a.read = false; n += 1; }
      touched(w);
      return n;
    });
    return { changed: hit.length, undo };
  },
  articles_mark_undo: (input, w) => ({ changed: takeUndo<number>(w, input.token, "mark-all", input.vaultId) }),
  article_flag(input, w) {
    const a = articleOf(open(w).d, input.id);
    if (input.flag !== "later" && input.flag !== "starred") fail("invalid_input", "That mark is not known.", { kind: "field", field: "flag" });
    a[input.flag] = input.on === true;
    changed(w, ["articles", "home"]);
    emitFeedCounts(w);
    return null;
  },
  article_clip(input, w) {
    const { v, d } = open(w);
    const a = articleOf(d, input.id);
    const folder = input.folder ?? d.defaultFolder;
    needUnlocked(d, folder);
    if (folder !== "" && !d.folders.includes(folder)) fail("not_found", "That folder does not exist.");
    if (a.title.length > 180) fail("name_too_long", "The title is too long for a file name.");
    const f = d.feeds.find((x) => x.id === a.feedId);
    const clip = makeClip({
      vault: `${v.id}/${w.seq += 1}`, title: a.title, folder, markdown: `${a.excerpt}\n\n${a.excerpt}\n`, savedAt: nowS(w),
      categoryId: f?.categoryId ?? null, site: f?.site, author: a.authors[0] ?? null, feedTitle: f?.title ?? null, minutes: a.minutes,
      read: a.read, rtl: a.rtl, picture: a.picture !== null,
    });
    clip.source = a.url;
    d.clips.push(clip);
    a.clipIds.push(clip.id);
    touchFolder(d, folder);
    changed(w, ["clips", "folders", "articles", "home"], { clipIds: [clip.id], folder });
    const undo = keepUndo(w, "article-clip", input.vaultId, () => {
      d.clips = d.clips.filter((c) => c.id !== clip.id);
      a.clipIds = a.clipIds.filter((id) => id !== clip.id);
      changed(w, ["clips", "folders", "articles", "home"], { clipIds: [clip.id], folder });
    });
    return { clipId: clip.id, title: clip.title, folder, relativePath: clipCard(v, clip).relativePath, undo };
  },
  article_clip_undo(input, w) {
    takeUndo(w, input.token, "article-clip", input.vaultId);
    return null;
  },

  // --- home ---
  home_overview(_i, w) {
    const { v, d } = open(w);
    const now = nowS(w);
    const newest = sortClips(d.clips, "new");
    const unread = filterArticles(d, { scope: { kind: "all" }, status: "unread" }, now).filter((a) => !d.skipped.includes(a.id));
    const first = unread.find((a) => d.feeds.find((f) => f.id === a.feedId)?.suggestFirst) ?? unread[0];
    const firstFeed = first ? d.feeds.find((f) => f.id === first.feedId) : undefined;
    const toFile = filterClips(d, { flag: "to_file" }, now);
    return {
      clips: d.clips.length,
      continueReading: newest.filter((c) => c.progress > 0 && c.progress < 100).slice(0, 3)
        .map((c) => ({ ...clipCard(v, c), progress: c.progress, minutesLeft: Math.max(1, Math.ceil((c.minutes * (100 - c.progress)) / 100)) })),
      recentClips: newest.slice(0, 6).map(c => clipCard(v, c)),
      waiting: { toFile: toFile.length, unread: d.clips.filter((c) => !c.read).length, rows: sortClips(toFile, "new").slice(0, 4).map(c => clipCard(v, c)) },
      readNext: first ? { article: articleCard(d, first), reason: firstFeed?.suggestFirst ? `From ${firstFeed.title}, which you read first.` : "The newest article you have not read." } : null,
      unreadArticles: unread.filter((a) => a !== first).slice(0, 5).map((a) => articleCard(d, a)),
      canvases: canvasSummaries(d, now).slice(0, 2),
    };
  },
  home_plan(input, w) {
    const { d } = open(w);
    const minutes = Math.max(1, Math.floor(Number(input.minutes) || 0));
    const unread = filterArticles(d, { scope: { kind: "all" }, status: "unread" }, nowS(w)).filter((a) => !d.skipped.includes(a.id));
    const picked: ArticleRec[] = [];
    let left = minutes;
    for (const a of unread) {
      if (picked.length >= 5) break;
      if (a.minutes <= left) {
        picked.push(a);
        left -= a.minutes;
      }
    }
    return { minutes, articles: picked.map((a) => articleCard(d, a)), total: unread.length };
  },
  home_skip(input, w) {
    const { d } = open(w);
    if (!d.skipped.includes(input.articleId)) d.skipped.push(input.articleId);
    changed(w, ["home"]);
    return null;
  },
} satisfies SomeHandlers;
