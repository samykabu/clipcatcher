// What can be done with an article or a feed, in one place, so that a button, a menu entry and a key do
// exactly the same. Each action changes the screen at once and puts it back when the hub says no.
import { expired } from "../../api/client";
import { isLocked } from "../clips/Protection";
import { onReset, sessionEpoch } from "../../api/session";
import { app, articles as articlesApi, errorText, feeds as feedsApi, folders as foldersApi, listen } from "../../api/index.ts";
import type { ArticleCard, ArticleScope, Category, Feed, FolderPath } from "../../api/index.ts";
import { shell } from "../../shell/index";
import { ask, confirm, dismissToast, openMenu, say, toast } from "../../ui/index";
import type { MenuItem } from "../../ui/index";
import { cleanArticle } from "./clean.ts";
import { getLib, openVaultId, patchLib, reloadLib } from "./data.ts";
import { articleMarkdown, printPage } from "./markdown.ts";
import type { ArticleFacts } from "./markdown.ts";
import { openLists } from "./lists.ts";

/* ---------- words ---------- */
export const fail = (reason: unknown) => { if (reason !== expired) toast(errorText(reason), { bad: true }); };
/** "Engineering / Local-first"; the top folder has no name of its own. */
export const folderName = (path: FolderPath) => path ? path.split("/").join(" / ") : "Clips, top folder";
export function ago(at: number | null, now = Date.now() / 1000): string {
  if (at === null) return "no date";
  const s = Math.max(0, now - at);
  if (s < 3600) return `${Math.max(1, Math.round(s / 60))} min ago`;
  if (s < 86400) return `${Math.round(s / 3600)} h ago`;
  if (s < 30 * 86400) return `${Math.round(s / 86400)} d ago`;
  return new Date(at * 1000).toLocaleDateString("en", { day: "numeric", month: "short", year: "numeric" });
}
export const EVERY: readonly [number, string][] = [[15, "15 minutes"], [60, "1 hour"], [360, "6 hours"], [1440, "1 day"]];
export const everyName = (minutes: number) => EVERY.find(([value]) => value === minutes)?.[1] ?? `${minutes} minutes`;
const SWATCHES = ["eng", "des", "res", "ar"];
/** The colour of a category: its place in the list decides, so it is the same everywhere. */
export function swatchOf(categoryId: string | null, all: Category[] | null = getLib().categories): string {
  const at = categoryId === null ? -1 : all?.findIndex((category) => category.id === categoryId) ?? -1;
  return at < 0 ? "none" : SWATCHES[at % SWATCHES.length]!;
}
export const categoryName = (id: string | null, all: Category[] | null = getLib().categories) => all?.find((category) => category.id === id)?.name ?? "No category";
export const problemText = (feed: Feed): string => {
  const kind = feed.problem?.kind;
  return kind === "moved" ? "The feed moved" : kind === "unreachable" ? "The feed could not be reached" : kind === "not_a_feed" ? "The address no longer gives a feed"
    : kind === "blocked" ? "The site refused the app" : kind === "gone" ? "The feed is gone" : "";
};
export function scopeName(scope: ArticleScope, lib = getLib()): string {
  if (scope.kind === "later") return "Read later";
  if (scope.kind === "starred") return "Starred";
  if (scope.kind === "feed") return lib.feeds?.find((feed) => feed.id === scope.id)?.title ?? "Feed";
  if (scope.kind === "category") return scope.id === null ? "No category" : categoryName(scope.id, lib.categories);
  return "All articles";
}

/* ---------- pages ---------- */
export const ARTICLES = "feeds.articles", ARTICLE = "feeds.article", MANAGE = "feeds.manage", SEARCH = "search.all", CLIP = "clips.clip";
export const openScope = (scope: ArticleScope, more: Record<string, unknown> = {}, how?: { newTab?: boolean }) => shell.open(ARTICLES, { scope, status: null, q: "", ...more }, how);
export const openFeed = (feed: Feed, how?: { newTab?: boolean }) => openScope({ kind: "feed", id: feed.id }, feed.unread ? {} : { status: "all" }, how);
export const openArticle = (id: string, how?: { newTab?: boolean }) => shell.open(ARTICLE, { id }, how);
export const openClip = (id: string) => shell.open(CLIP, { id });
export const openManage = (tab: "feeds" | "categories" | "opml" = "feeds") => shell.open(MANAGE, { tab });

/* ---------- articles ---------- */
const everywhere = (id: string, change: Partial<ArticleCard>, stay = false) => openLists().forEach((list) => list.patch(id, change, stay));
const seen = new Set<(id: string, change: Partial<ArticleCard>) => void>();
/** An open article page hears what changed about its article. */
export function onArticlePatch(fn: (id: string, change: Partial<ArticleCard>) => void) { seen.add(fn); return () => { seen.delete(fn); }; }
function patch(id: string, change: Partial<ArticleCard>, stay = false) { everywhere(id, change, stay); seen.forEach((fn) => fn(id, change)); }

export async function setRead(card: ArticleCard, read: boolean, quiet = false) {
  const vaultId = openVaultId();
  if (!vaultId || card.read === read) return;
  patch(card.id, { read }, true);
  if (!quiet) say(read ? "Marked as read." : "Marked as unread.");
  try { await articlesApi.articlesMark({ vaultId, ids: [card.id], read }); } catch (reason) { if (reason === expired) return; patch(card.id, { read: !read }); fail(reason); }
}
/** The page that opened an article tells the lists; the hub marked it already. */
export const noteRead = (id: string) => patch(id, { read: true }, true);

export async function setFlag(card: ArticleCard, flag: "later" | "starred", on: boolean, withUndo = true) {
  const vaultId = openVaultId();
  if (!vaultId) return;
  patch(card.id, { [flag]: on });
  try {
    await articlesApi.articleFlag({ vaultId, id: card.id, flag, on });
    if (flag === "later" && on && withUndo) toast("Kept for later.", { undo: () => void setFlag({ ...card, later: true }, "later", false, false), ms: 3500 });
    else say(flag === "later" ? (on ? "Kept for later." : "Removed from read later.") : on ? "Starred." : "Star removed.");
  } catch (reason) { if (reason === expired) return; patch(card.id, { [flag]: !on }); fail(reason); }
}

/** Files a copy of the article as a clip. Without a folder it goes where the next clip goes. */
export async function clipArticle(card: ArticleCard, folder?: FolderPath): Promise<string | null> {
  const vaultId = openVaultId();
  if (!vaultId) return null;
  const was = getLib().folders?.defaultFolder;
  try {
    const done = await articlesApi.articleClip({ vaultId, id: card.id, ...(folder === undefined ? {} : { folder }) });
    if (!done.waiting) patch(card.id, { clipIds: [...card.clipIds, done.clipId] });
    // A folder chosen by hand becomes the folder of the next clip, as the status bar then says.
    let moved = false;
    if (folder !== undefined && was !== undefined && folder !== was) moved = await foldersApi.folderSetDefault({ vaultId, path: folder }).then((tree) => { patchLib({ folders: tree }); return true; }, () => false);
    const undo = done.undo;
    toast(<>Saved a copy to <b dir="auto">{folderName(done.folder)}</b>.{done.waiting && " Unlock the folder to read it."}{moved && " The next clip goes there too."}</>, {
      undo: undo ? () => void articlesApi.articleClipUndo({ vaultId, token: undo.token }).then(async () => {
        patch(card.id, { clipIds: card.clipIds });
        if (moved && was !== undefined) await foldersApi.folderSetDefault({ vaultId, path: was }).then((tree) => patchLib({ folders: tree }), () => {});
        toast("The copy was taken back.");
      }, fail) : undefined,
      action: done.waiting ? undefined : ["Open clip", () => openClip(done.clipId)] });
    return done.waiting ? null : done.clipId;
  } catch (reason) { fail(reason); return null; }
}
export function clipTargets(): FolderPath[] {
  const tree = getLib().folders;
  if (!tree) return [];
  const all = tree.folders.map((item) => item.path);
  return [...new Set([tree.defaultFolder, ...tree.recentFolders, ...all])].filter((path) => path === "" || all.includes(path)).slice(0, 9);
}
/** "File a copy in": the nine folders the digit keys stand for, then every folder. */
export function clipMenu(at: Element | { x: number; y: number }, card: ArticleCard, targets: FolderPath[] = clipTargets()) {
  const tree = getLib().folders;
  const icon = (path: string) => isLocked(tree?.folders.find(f => f.path === path)) ? "lock" : "folder";
  const rest = (tree?.folders ?? []).map((item) => item.path).filter((path) => !targets.includes(path));
  openMenu(at, [{ head: "File a copy in" }, ...targets.map((path, i): MenuItem => ({ label: folderName(path), icon: icon(path), keys: String(i + 1), run: () => void clipArticle(card, path) })),
    ...(rest.length ? ["-" as const, { head: "Other folders" }, ...rest.map((path): MenuItem => ({ label: folderName(path), icon: icon(path), run: () => void clipArticle(card, path) }))] : [])],
  { right: true, label: "Clip to a folder" });
}
export function articleKeys(target: (event: KeyboardEvent) => ArticleCard | null | undefined) {
  const act = (run: (card: ArticleCard) => void) => (event: KeyboardEvent) => {
    const card = target(event);
    if (!card) return false;
    run(card);
  };
  return {
    M: act(card => setRead(card, !card.read)),
    S: act(card => setFlag(card, "starred", !card.starred)),
    L: act(card => setFlag(card, "later", !card.later)),
    O: act(openOriginal),
  };
}

export const openOriginal = (card: ArticleCard) => { void app.appOpenAddress({ url: card.url }).then(() => say("Opened in your browser."), fail); };
export function copyText(text: string, done: string) {
  void navigator.clipboard.writeText(text).then(() => toast(done), () => toast("Copying did not work.", { bad: true }));
}

/* ---------- the whole article: as Markdown, on paper, as a PDF ---------- */
async function wholeArticle(card: ArticleCard): Promise<{ facts: ArticleFacts; html: string; rtl: boolean } | null> {
  const vaultId = openVaultId();
  if (!vaultId) return null;
  try {
    const got = await articlesApi.articleGet({ vaultId, id: card.id });
    const esc = (text: string) => text.replace(/[&<>]/g, (ch) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;" })[ch]!);
    // A feed that sends only a summary gives that summary; nothing is fetched from the site.
    const html = got.content ? cleanArticle(got.content, got.card.title, document, location.origin).html : `<p>${esc(got.card.excerpt)}</p>`;
    return { facts: { title: got.card.title, url: got.card.url, feedTitle: got.card.feedTitle, authors: got.card.authors, publishedAt: got.card.publishedAt }, html, rtl: got.card.rtl };
  } catch (reason) { fail(reason); return null; }
}
export async function copyMarkdown(card: ArticleCard) {
  const whole = await wholeArticle(card);
  if (whole) copyText(articleMarkdown(whole.facts, whole.html, document), "Copied the article as Markdown.");
}
let stopPrint: (() => void) | undefined;
onReset(() => stopPrint?.());
/** Sends the article to the printer on a page of its own, without the app around it. */
export async function printArticle(card: ArticleCard) {
  const whole = await wholeArticle(card);
  if (!whole) return;
  stopPrint?.();
  const frame = document.createElement("iframe");
  frame.dataset.print = card.id;
  frame.setAttribute("sandbox", "allow-same-origin allow-modals");
  frame.setAttribute("aria-hidden", "true");
  frame.tabIndex = -1;
  frame.style.cssText = "position:fixed;right:0;bottom:0;width:0;height:0;border:0";
  frame.srcdoc = printPage(whole.facts, whole.html, whole.rtl);
  const timeout = setTimeout(remove, 120_000);
  function remove() {
    clearTimeout(timeout);
    frame.onload = null;
    frame.remove();
    if (stopPrint === remove) stopPrint = undefined;
  }
  stopPrint = remove;
  frame.onload = () => {
    const page = frame.contentWindow;
    if (!page) return;
    page.addEventListener("afterprint", remove);
    page.focus();
    page.print();
  };
  document.body.appendChild(frame);
  say("Opening the print window.");
}
/** The PDF path belongs to the plugins part (Clip to PDF). Whoever keeps its runner mounted puts it here. */
export interface PdfPath { ready(): boolean; run(clipId: string): void }
let pdfPath: PdfPath | null = null;
export function setPdfPath(path: PdfPath | null) { pdfPath = path; }
/** A PDF is made of a clip, so an article is clipped first (to the next-clip folder) unless it already is. */
export async function savePdf(card: ArticleCard) {
  if (!pdfPath?.ready()) { toast("Clip to PDF is not turned on."); return; }
  const clipId = card.clipIds[0] ?? await clipArticle(card);
  if (clipId) pdfPath.run(clipId);
}

/** Canvases belong to the library part. The window puts its way of adding a clip to one here; a canvas holds clips, so an article is clipped first. */
export interface CanvasPath { list(): { id: string; name: string }[]; add(canvasId: string, name: string, clipId: string): void; create(clipId: string, name: string): void }
let canvasPath: CanvasPath | null = null;
export function setCanvasPath(path: CanvasPath | null) { canvasPath = path; }
async function toCanvas(card: ArticleCard, then: (clipId: string) => void) {
  const clipId = card.clipIds[0] ?? await clipArticle(card);
  if (clipId) then(clipId);
}

export function articleMenu(card: ArticleCard, peek: (() => void) | null): MenuItem[] {
  const targets = clipTargets().slice(0, 4);
  return [
    peek && { label: "Open in side page", icon: "sideR", keys: "Enter", run: peek },
    { label: "Open in new tab", icon: "plus", keys: "Ctrl+click", run: () => openArticle(card.id, { newTab: true }) },
    { label: "Open to the right", icon: "split", run: () => { openArticle(card.id, { newTab: true }); shell.split("row"); } },
    "-",
    { label: card.read ? "Mark as unread" : "Mark as read", icon: "check", keys: "M", run: () => void setRead(card, !card.read) },
    { label: card.later ? "Remove from read later" : "Read later", icon: "later", keys: "L", run: () => void setFlag(card, "later", !card.later) },
    { label: card.starred ? "Remove star" : "Star", icon: "star", keys: "S", run: () => void setFlag(card, "starred", !card.starred) },
    "-", { head: "Clip to" },
    ...targets.map((path, i): MenuItem => ({ label: folderName(path), icon: "folder", keys: String(i + 1), run: () => void clipArticle(card, path) })),
    ...card.clipIds.slice(0, 1).map((id): MenuItem => ({ label: "Open the clip", icon: "clip", run: () => openClip(id) })),
    "-",
    { label: "Copy address", icon: "link", run: () => copyText(card.url, "Copied the article address.") },
    { label: "Copy as Markdown link", icon: "link", run: () => copyText(`[${card.title.replace(/[[\]]/g, "\\$&")}](${card.url})`, "Copied a Markdown link to the article.") },
    { label: "Copy as Markdown", icon: "copy", run: () => void copyMarkdown(card) },
    pdfPath?.ready() && { label: "Save as PDF", icon: "pdf", run: () => void savePdf(card) },
    { label: "Print", icon: "print", run: () => void printArticle(card) },
    ...(canvasPath ? ["-" as const, { head: "Add to canvas" },
      ...canvasPath.list().slice(0, 6).map((item): MenuItem => ({ label: item.name, icon: "canvas", run: () => void toCanvas(card, (clipId) => canvasPath?.add(item.id, item.name, clipId)) })),
      { label: "New canvas with this article…", icon: "plus", run: () => void toCanvas(card, (clipId) => canvasPath?.create(clipId, card.title.slice(0, 60))) } satisfies MenuItem, "-" as const] : []),
    { label: "Open original", icon: "ext", keys: "O", run: () => openOriginal(card) },
  ];
}

/** Marks everything in a scope read, or only what is older. Undo is offered for as long as the hub keeps it. */
export async function markAllRead(scope: ArticleScope, olderThan?: "day" | "week") {
  const vaultId = openVaultId();
  if (!vaultId) return;
  try {
    // Marking everything read is a clean sweep: rows kept because they were just opened go too.
    openLists().forEach((list) => list.keep.clear());
    const done = await articlesApi.articlesMarkAll({ vaultId, scope, ...(olderThan ? { olderThan } : {}) });
    if (!done.changed) { toast("Nothing unread here."); openLists().forEach((list) => void list.refresh()); return; }
    const undo = done.undo;
    toast(`Marked ${done.changed.toLocaleString("en")} ${done.changed === 1 ? "article" : "articles"} as read.`,
      { undo: undo ? () => void articlesApi.articlesMarkUndo({ vaultId, token: undo.token }).then(() => say("They are unread again."), fail) : undefined });
  } catch (reason) { fail(reason); }
}

/* ---------- feeds ---------- */
let checking: string | null = null;
/** Checks all feeds, or the named ones, and says what came of it. */
export async function checkFeeds(ids?: string[]) {
  const vaultId = openVaultId();
  if (!vaultId) return;
  if (checking) { toast("A check is already running."); return; }
  const before = getLib().counts?.unread ?? 0;
  try {
    const job = await feedsApi.feedsCheck({ vaultId, ...(ids ? { ids } : {}) });
    checking = job.id;
    const epoch = sessionEpoch();
    const count = ids?.length ?? getLib().feeds?.filter((feed) => feed.enabled).length ?? 0;
    const note = toast(<span className="row"><span className="spin" />Checking {count === 1 ? "1 feed" : `${count} feeds`}</span>, { ms: 60_000 });
    const finish = (ok: boolean, text?: string) => {
      if (sessionEpoch() !== epoch) return;
      clear();
      dismissToast(note);
      if (!ok) { toast(text ?? "The check did not finish.", { bad: true }); return; }
      // The new numbers arrive a moment after the job ends.
      setTimeout(() => {
        if (sessionEpoch() !== epoch) return;
        const lib = getLib(), fresh = Math.max(0, (lib.counts?.unread ?? 0) - before), failing = lib.counts?.failing ?? 0;
        toast(`Feeds checked. ${fresh ? `${fresh} new ${fresh === 1 ? "article" : "articles"}` : "Nothing new"}${failing ? `, and ${failing === 1 ? "1 feed needs" : `${failing} feeds need`} a fix` : ""}.`,
          failing ? { action: ["Show fix", () => openManage("feeds")] } : {});
      }, 350);
    };
    const stop = listen("job-changed", ({ job: now }) => {
      if (now.id !== job.id) return;
      if (now.phase === "done") finish(true); else if (now.phase === "failed" || now.phase === "cancelled") finish(false, now.error?.message);
    });
    const clear = () => { unsubscribe(); checking = null; void stop.then(off => off()); };
    const unsubscribe = onReset(clear);
    if (job.phase === "done") finish(true);
  } catch (reason) { fail(reason); }
}

export async function changeFeed(feed: Feed, change: Parameters<typeof feedsApi.feedChange>[0]["change"], done?: string, undo?: () => void) {
  const vaultId = openVaultId();
  if (!vaultId) return false;
  const feeds = getLib().feeds;
  if (feeds) patchLib({ feeds: feeds.map((item) => item.id === feed.id ? { ...item, ...change } as Feed : item) });
  try {
    await feedsApi.feedChange({ vaultId, id: feed.id, change });
    if (done) toast(done, { undo });
    return true;
  } catch (reason) { void reloadLib(); fail(reason); return false; }
}
export function moveFeed(feed: Feed, categoryId: string | null) {
  if (feed.categoryId === categoryId) return;
  const back = feed.categoryId;
  void changeFeed(feed, { categoryId }, `${feed.title} is now in ${categoryName(categoryId)}.`, () => void changeFeed({ ...feed, categoryId }, { categoryId: back }));
}
export async function renameFeed(feed: Feed, title?: string) {
  const name = title ?? await ask({ title: "Rename the feed", label: "Name", action: "Rename", initial: feed.title });
  if (name && name !== feed.title) await changeFeed(feed, { title: name });
}
export async function unfollow(feed: Feed) {
  const vaultId = openVaultId();
  if (!vaultId) return;
  if (!await confirm({ title: `Unfollow ${feed.title}?`, body: "Its articles leave the app. Clips you made from them stay in your vault.", action: "Unfollow", danger: true })) return;
  try {
    const { undo } = await feedsApi.feedUnfollow({ vaultId, id: feed.id });
    toast(<>Unfollowed <b dir="auto">{feed.title}</b>. Your clips from it stay.</>, { undo: undo ? () => void feedsApi.feedUnfollowUndo({ vaultId, token: undo.token }).then(() => say("Following again."), fail) : undefined });
  } catch (reason) { fail(reason); }
}
/** Without asking: the undo of "Follow". */
export async function unfollowQuiet(id: string) {
  const vaultId = openVaultId();
  if (!vaultId) return;
  try { await feedsApi.feedUnfollow({ vaultId, id }); toast("Unfollowed again."); } catch (reason) { fail(reason); }
}
export function feedMenu(feed: Feed, rename?: () => void): MenuItem[] {
  const lib = getLib();
  return [
    { label: "Open", icon: "feed", run: () => openFeed(feed) },
    { label: "Open in new tab", icon: "plus", run: () => openFeed(feed, { newTab: true }) },
    { label: "Mark all as read", icon: "checks", disabled: !feed.unread, run: () => void markAllRead({ kind: "feed", id: feed.id }) },
    { label: "Check now", icon: "refresh", run: () => void checkFeeds([feed.id]) },
    { label: "Rename", icon: "edit", keys: "F2", run: rename ?? (() => void renameFeed(feed)) },
    { label: "Suggest its articles first", icon: "wand", checked: feed.suggestFirst, run: () => void changeFeed(feed, { suggestFirst: !feed.suggestFirst }) },
    "-", { head: "Category" },
    ...(lib.categories ?? []).map((category): MenuItem => ({ label: category.name, swatch: swatchOf(category.id), checked: undefined, run: () => moveFeed(feed, category.id) })),
    feed.categoryId !== null && { label: "No category", swatch: "none", run: () => moveFeed(feed, null) },
    "-", { label: "Copy feed address", icon: "link", run: () => copyText(feed.url, "Copied the feed address.") },
    { label: "Unfollow", icon: "trash", danger: true, run: () => void unfollow(feed) },
  ];
}
