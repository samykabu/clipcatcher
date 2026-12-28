// Reading clips and articles out of a vault: cards, filters, sorts and groups.
import type { ClipCard, ClipDocument, ClipGroup, ClipGroupBy, ClipLinks, ClipQuery, LinkRef } from "../../api/contract/clips";
import type { ArticleCard, ArticleGroup, ArticleGroupBy, ArticleQuery, ArticleScope } from "../../api/contract/feeds";
import type { ArticleRec, ClipRec, VaultData, VaultRec } from "./types";
import { parseMarkdown, readable, type MarkdownNode } from "../../views/markdownSource.ts";
import { isSealed } from "./protect.ts";
import { DATE_GROUPS, dateGroup, excerptOf, hostOf, lastPart, revisionOf, slug, wordsOf, ymd } from "./util.ts";

export function relPath(c: Pick<ClipRec, "folder" | "title" | "savedAt">): string {
  return `clips/${c.folder ? `${c.folder}/` : ""}${c.savedAt === null ? "" : `${ymd(c.savedAt)}-`}${slug(c.title)}.md`;
}

export function clipCard(v: VaultRec, c: ClipRec): ClipCard {
  return {
    id: c.id, title: c.title, folder: c.folder, relativePath: storedPath(v, c), excerpt: excerptOf(c.markdown), tags: [...c.tags],
    categoryId: c.categoryId, suggestedCategoryId: c.suggestedCategoryId, site: c.source ? hostOf(c.source) : null,
    feedTitle: c.feedTitle, savedAt: c.savedAt, minutes: c.minutes, read: c.read, rtl: c.rtl, picture: c.picture, own: c.own,
    ...(v.data && isSealed(v.data, c.folder) ? { sealed: true as const } : {}),
  };
}

export function inFolder(folder: string, wanted: string, below: boolean): boolean {
  if (folder === wanted) return true;
  if (!below) return false;
  return wanted === "" || folder.startsWith(`${wanted}/`);
}

export function clipGroupKey(c: ClipRec, by: ClipGroupBy, now: number): string {
  switch (by) {
    case "folder": return c.folder;
    case "category": return c.categoryId ?? "";
    case "source": return (c.source ? hostOf(c.source) : null) ?? "";
    case "status": return c.read ? "read" : "unread";
    case "date": return dateGroup(c.savedAt, now);
    default: return "";
  }
}

/** Clips of a query, without the status filter when `anyStatus` is set (for the counts). */
export function filterClips(d: VaultData, q: ClipQuery, now: number, anyStatus = false): ClipRec[] {
  const words = wordsOf(q.search);
  return d.clips.filter((c) => {
    if (q.folder !== undefined && !inFolder(c.folder, q.folder, q.subfolders !== false)) return false;
    if (!anyStatus && q.status && q.status !== "all" && c.read !== (q.status === "read")) return false;
    if (q.categoryId !== undefined && c.categoryId !== q.categoryId) return false;
    if (q.tag !== undefined && !c.tags.includes(q.tag)) return false;
    if (q.flag === "to_file" && c.suggestedCategoryId === null) return false;
    if (q.flag === "own_notes" && !c.own) return false;
    if (q.group && q.group.by !== "none" && clipGroupKey(c, q.group.by, now) !== q.group.key) return false;
    if (words.length) {
      const text = `${c.title} ${excerptOf(c.markdown)} ${c.tags.join(" ")}`.toLowerCase();
      if (!words.every((word) => text.includes(word))) return false;
    }
    return true;
  });
}

export function sortClips(list: ClipRec[], sort: ClipQuery["sort"]): ClipRec[] {
  const site = (c: ClipRec): string => (c.source ? hostOf(c.source) : null) ?? "\uffff";
  // As the hub: clips of the same second follow their titles, numbers by value; the id settles the rest.
  const byTitle = (a: ClipRec, b: ClipRec): number => a.title.localeCompare(b.title, "en", { numeric: true, sensitivity: "base" });
  const tie = (a: ClipRec, b: ClipRec): number => byTitle(a, b) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
  const byNew = (a: ClipRec, b: ClipRec): number => (b.savedAt ?? 0) - (a.savedAt ?? 0) || tie(a, b);
  const order: Record<string, (a: ClipRec, b: ClipRec) => number> = {
    new: byNew,
    old: (a, b) => (a.savedAt ?? 0) - (b.savedAt ?? 0) || tie(a, b),
    title: (a, b) => byTitle(a, b) || byNew(a, b),
    minutes: (a, b) => a.minutes - b.minutes || byNew(a, b),
    source: (a, b) => site(a).localeCompare(site(b), "en") || byNew(a, b),
  };
  return [...list].sort(order[sort ?? "new"] ?? byNew);
}

export function clipGroups(d: VaultData, list: ClipRec[], by: ClipGroupBy, now: number): ClipGroup[] {
  const map = new Map<string, ClipGroup>();
  for (const c of list) {
    const key = clipGroupKey(c, by, now);
    let g = map.get(key);
    if (!g) map.set(key, (g = { key, name: key, clips: 0, minutes: 0 }));
    g.clips += 1;
    g.minutes += c.minutes;
  }
  const groups = [...map.values()];
  if (by === "folder") {
    for (const g of groups) g.name = g.key === "" ? "No folder" : lastPart(g.key);
    return groups.sort((a, b) => d.folders.indexOf(a.key) - d.folders.indexOf(b.key));
  }
  if (by === "category") {
    const ids = d.categories.map((c) => c.id);
    for (const g of groups) g.name = d.categories.find((c) => c.id === g.key)?.name ?? "No category";
    return groups.sort((a, b) => (a.key === "" ? 1e9 : ids.indexOf(a.key)) - (b.key === "" ? 1e9 : ids.indexOf(b.key)));
  }
  if (by === "date") return groups.sort((a, b) => DATE_GROUPS.indexOf(a.key as never) - DATE_GROUPS.indexOf(b.key as never));
  if (by === "status") {
    for (const g of groups) g.name = g.key === "unread" ? "Unread" : "Read";
    return groups.sort((a, b) => (a.key === b.key ? 0 : a.key === "unread" ? -1 : 1));
  }
  if (by === "source") {
    for (const g of groups) if (g.key === "") g.name = "Own notes";
    return groups.sort((a, b) => b.clips - a.clips || a.key.localeCompare(b.key));
  }
  for (const g of groups) g.name = "All";
  return groups;
}

const LINK = /\[\[([^\]\n]+)\]\]/g;
export function linkTitles(markdown: string): string[] {
  return [...new Set([...markdown.matchAll(LINK)].map((m) => (m[1] as string).trim()))];
}
export function storedPath(v: VaultRec, c: ClipRec) {
  return relPath(c) + (v.encryption !== "none" && c.origin !== "other" ? ".age" : "");
}
export function linkRef(v: VaultRec, c: ClipRec): LinkRef {
  return { id: c.id, title: c.title, folder: c.folder, relativePath: storedPath(v, c) };
}
export function clipLinks(v: VaultRec, d: VaultData, c: ClipRec): ClipLinks {
  const from: LinkRef[] = [];
  const unresolved: string[] = [];
  for (const title of linkTitles(c.markdown)) {
    const hit = d.clips.find((x) => x.title === title);
    if (hit) from.push(linkRef(v, hit));
    else unresolved.push(title);
  }
  const to = d.clips.filter((x) => x.id !== c.id && linkTitles(x.markdown).includes(c.title)).map(x => linkRef(v, x));
  return { to, from, unresolved };
}

export function clipRevision(c: ClipRec) {
  return revisionOf(c.id, c.version, c.markdown, c.modifiedMs);
}

/** The pictures of a clip's text that are still on the web, as the reader finds them, last first. */
export function webPictures(markdown: string): { address: string; put: (text: string, name: string) => string }[] {
  const found: { address: string; put: (text: string, name: string) => string }[] = [];
  const walk = (node: MarkdownNode) => {
    if (node.kind === "image" && /^https?:\/\//i.test(node.target ?? "")) {
      const { start, end, suffixStart = start } = node, link = markdown[start] !== "!";
      // The whole written destination gives way; an older clip's link becomes a picture.
      found.unshift({ address: node.target!, put: (text, name) => link ? text.slice(0, start) + `![](${name})` + text.slice(end)
        : text.slice(0, suffixStart + 2) + text.slice(suffixStart + 2, end).replace(/^(\s*<)[^>\n]+>|^(\s*)(?:\\.|[^\s\\])+?(?=\s|\)$)/, (_, open?: string, lead?: string) => open ? open + name + ">" : lead + name) + text.slice(end) });
    }
    node.children?.forEach(walk);
  };
  readable(parseMarkdown(markdown), markdown, true).forEach(walk);
  return found;
}

export function clipDocument(v: VaultRec, d: VaultData, c: ClipRec, readOnlyVault: boolean): ClipDocument {
  // As the hub lists them: shown through the app's picture service, and what "Get pictures" can bring in.
  const onWeb = webPictures(c.markdown).reverse().map(({ address }) => ({ target: address, url: "http://picture.localhost/" + encodeURIComponent("clip:" + address), sizeBytes: 0, remote: true }));
  return {
    id: c.id, relativePath: storedPath(v, c), folder: c.folder, revision: clipRevision(c),
    properties: {
      title: c.title, source: c.source, author: c.author, published: c.published,
      saved: c.savedAt === null ? null : new Date(c.savedAt * 1000).toISOString(), categoryId: c.categoryId, tags: [...c.tags],
      feedSource: c.feedTitle,
    },
    markdown: c.markdown, readOnly: readOnlyVault || c.origin !== "app", origin: c.origin,
    encrypted: v.encryption !== "none" && c.origin !== "other", read: c.read, rtl: c.rtl, minutes: c.minutes, words: c.words,
    progress: c.progress, suggestedCategoryId: c.suggestedCategoryId, links: clipLinks(v, d, c),
    attachments: [...c.attachments.map((a) => ({ ...a })), ...onWeb], draft: c.draft ? { ...c.draft } : null,
    ...(isSealed(d, c.folder) ? { sealed: true as const } : {}),
  };
}

// --- Articles ---------------------------------------------------------------

export function articleCard(d: VaultData, a: ArticleRec): ArticleCard {
  const feed = d.feeds.find((f) => f.id === a.feedId);
  return {
    id: a.id, feedId: a.feedId, feedTitle: feed?.title ?? "", title: a.title, url: a.url, excerpt: a.excerpt, authors: [...a.authors],
    publishedAt: a.publishedAt, minutes: a.minutes, read: a.read, later: a.later, starred: a.starred, clipIds: [...a.clipIds],
    rtl: a.rtl, picture: a.picture,
  };
}

export function inScope(d: VaultData, a: ArticleRec, scope: ArticleScope): boolean {
  switch (scope.kind) {
    case "later": return a.later;
    case "starred": return a.starred;
    case "feed": return a.feedId === scope.id;
    case "category": return (d.feeds.find((f) => f.id === a.feedId)?.categoryId ?? null) === scope.id;
    default: return true;
  }
}

export function articleGroupKey(a: ArticleRec, by: ArticleGroupBy, now: number): string {
  return by === "feed" ? a.feedId : by === "date" ? dateGroup(a.publishedAt, now) : "";
}

export function filterArticles(d: VaultData, q: ArticleQuery, now: number, anyStatus = false): ArticleRec[] {
  const words = wordsOf(q.search);
  const list = d.articles.filter((a) => {
    if (!inScope(d, a, q.scope)) return false;
    if (!anyStatus && q.status && q.status !== "all" && a.read !== (q.status === "read")) return false;
    if (q.group && q.group.by !== "none" && articleGroupKey(a, q.group.by, now) !== q.group.key) return false;
    if (words.length) {
      const feed = d.feeds.find((f) => f.id === a.feedId)?.title ?? "";
      const text = `${a.title} ${a.excerpt} ${feed}`.toLowerCase();
      if (!words.every((word) => text.includes(word))) return false;
    }
    return true;
  });
  const dir = q.sort === "old" ? -1 : 1;
  return list.sort((a, b) => dir * ((b.publishedAt ?? 0) - (a.publishedAt ?? 0)) || (a.id < b.id ? -1 : 1));
}

export function articleGroups(d: VaultData, list: ArticleRec[], by: ArticleGroupBy, now: number): ArticleGroup[] {
  const map = new Map<string, ArticleGroup>();
  for (const a of list) {
    const key = articleGroupKey(a, by, now);
    let g = map.get(key);
    if (!g) map.set(key, (g = { key, name: by === "feed" ? d.feeds.find((f) => f.id === key)?.title ?? "" : key || "All", articles: 0, unread: 0 }));
    g.articles += 1;
    if (!a.read) g.unread += 1;
  }
  const groups = [...map.values()];
  if (by === "date") return groups.sort((a, b) => DATE_GROUPS.indexOf(a.key as never) - DATE_GROUPS.indexOf(b.key as never));
  if (by === "feed") return groups.sort((a, b) => d.feeds.findIndex((f) => f.id === a.key) - d.feeds.findIndex((f) => f.id === b.key));
  return groups;
}
