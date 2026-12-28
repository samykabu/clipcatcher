// The "Feeds" part of the Library panel: the shelves (all, read later, starred) and the feeds under their
// categories, each with its number of unread articles. Also the feed lines of the status bar.
import { useState } from "react";
import { categories as categoriesApi } from "../../api/index.ts";
import { curLoc, shell, useLayout } from "../../shell/index";
import { Chip, Icon, IconButton, LoadingRows, Tree, ask, openMenu, toast } from "../../ui/index";
import type { TreeNode } from "../../ui/index";
import { ARTICLES, ago, checkFeeds, fail, feedMenu, markAllRead, moveFeed, openFeed, openManage, openScope, problemText, renameFeed, swatchOf } from "./actions";
import type { ArticlesParams } from "./ArticlesPage";
import { openVaultId, useLib, useSession } from "./data.ts";
import { openAddFeed } from "./overlays";
import { Fav } from "./parts";

const NONE = "cat:\u0000none";
export async function newCategory() {
  const vaultId = openVaultId();
  if (!vaultId) return;
  const name = await ask({ title: "New category", label: "Name", action: "Add category", hint: "A category groups feeds and gives them a colour." });
  if (!name) return;
  try { await categoriesApi.categoryAdd({ vaultId, name }); toast(`Added the category ${name}.`); } catch (reason) { fail(reason); }
}

export function FeedsSection() {
  const session = useSession(), lib = useLib();
  const where = useLayout((l) => { const at = curLoc(l); return at.view === ARTICLES ? JSON.stringify((at.params as unknown as ArticlesParams).scope) : null; });
  const open = useLayout((l) => l.open);
  const onlyUnread = !!open["feeds:onlyUnread"];
  const [renaming, setRenaming] = useState<string | null>(null);
  if (session && session.state !== "open") return <div className="empty-s">{session.state === "locked" ? "Locked. Feeds show when the vault is unlocked." : "No vault is open."}</div>;
  if (!lib.feeds || !lib.categories) return lib.error ? <div className="empty-s" role="alert">{lib.error.message}</div> : <LoadingRows count={4} label="Reading your feeds" />;
  const { feeds, categories, counts } = lib;
  const scope = where ? JSON.parse(where) as ArticlesParams["scope"] : null;
  const selected = !scope ? null : scope.kind === "feed" ? "feed:" + scope.id : scope.kind === "category" ? scope.id === null ? NONE : "cat:" + scope.id : scope.kind;
  const shelves: TreeNode[] = [
    { id: "all", label: "All articles", icon: "feed", strong: true, count: counts?.unread ?? 0 },
    { id: "later", label: "Read later", icon: "later", count: counts?.later ?? 0 }, { id: "starred", label: "Starred", icon: "star", count: counts?.starred ?? 0 }];
  const feedNode = (feed: (typeof feeds)[number]): TreeNode => ({ id: "feed:" + feed.id, label: feed.title, lead: <Fav name={feed.title} swatch={swatchOf(feed.categoryId, categories)} />, count: feed.unread,
    className: feed.unread ? "unread" : "", drag: "feed:" + feed.id, canRename: true,
    extra: feed.problem ? <Chip kind="warn" icon="warn" title={problemText(feed)}>needs a fix</Chip> : undefined });
  const shown = (list: typeof feeds) => onlyUnread ? list.filter((feed) => feed.unread > 0 || "feed:" + feed.id === selected) : list;
  const loose = shown(feeds.filter((feed) => feed.categoryId === null || !categories.some((category) => category.id === feed.categoryId)));
  const nodes: TreeNode[] = [
    ...categories.map((category): TreeNode => { const own = feeds.filter((feed) => feed.categoryId === category.id);
      return { id: "cat:" + category.id, label: category.name, swatch: swatchOf(category.id, categories), strong: true, accepts: ["feed"], canRename: true, count: own.reduce((sum, feed) => sum + feed.unread, 0), children: shown(own).map(feedNode) }; })
      .filter((node) => !onlyUnread || node.children!.length > 0 || node.id === selected),
    ...(loose.length ? [{ id: NONE, label: "No category", swatch: "none", strong: true, accepts: ["feed"], count: loose.reduce((sum, feed) => sum + feed.unread, 0), children: loose.map(feedNode) }] : [])];
  const feedOf = (node: TreeNode) => feeds.find((feed) => "feed:" + feed.id === node.id);
  const categoryOf = (node: TreeNode) => node.id === NONE ? null : node.id.slice(4);
  const go = (node: TreeNode, how: { newTab: boolean }) => {
    const feed = feedOf(node);
    if (feed) openFeed(feed, how);
    else if (node.id.startsWith("cat:")) openScope({ kind: "category", id: categoryOf(node) }, {}, how);
    else openScope({ kind: node.id as "all" | "later" | "starred" }, {}, how);
  };
  const rename = (node: TreeNode, name: string) => {
    const feed = feedOf(node), vaultId = openVaultId();
    if (feed) void renameFeed(feed, name);
    else if (vaultId && node.id !== NONE) void categoriesApi.categoryRename({ vaultId, id: node.id.slice(4), name }).catch(fail);
  };
  return <>
    <Tree label="Shelves" nodes={shelves} open={{}} onToggle={() => {}} selected={selected} onOpen={go}
      onMenu={(node, at) => openMenu(at, [{ label: "Open", icon: "feed", run: () => go(node, { newTab: false }) }, { label: "Open in new tab", icon: "plus", run: () => go(node, { newTab: true }) },
        node.id === "all" && { label: "Mark all as read", icon: "checks", run: () => void markAllRead({ kind: "all" }) }, node.id === "all" && { label: "Check feeds now", icon: "refresh", run: () => void checkFeeds() }], { label: node.label })} />
    {nodes.length > 0 ? <div style={{ height: 6 }} /> : <div className="empty-s">{feeds.length ? "No feed has unread articles." : "No feeds yet. Use the plus above to follow one."}</div>}
    <Tree label="Feeds by category" nodes={nodes} open={Object.fromEntries(nodes.map((node) => [node.id, open["tree:feeds:" + node.id] ?? true]))} selected={selected}
      onToggle={(id, on) => shell.setOpen("tree:feeds:" + id, on)} onOpen={go} renaming={renaming} onRenaming={setRenaming} onRename={rename}
      onDrop={(what, onto) => { const feed = feeds.find((item) => item.id === what.id); if (feed) moveFeed(feed, categoryOf(onto)); }}
      onMenu={(node, at) => { const feed = feedOf(node);
        openMenu(at, feed ? feedMenu(feed, () => setRenaming(node.id)) : [
          { label: "Open", icon: "feed", run: () => go(node, { newTab: false }) }, { label: "Open in new tab", icon: "plus", run: () => go(node, { newTab: true }) },
          { label: "Mark all as read", icon: "checks", disabled: !node.count, run: () => void markAllRead({ kind: "category", id: categoryOf(node) }) },
          node.id !== NONE && { label: "Rename", icon: "edit", keys: "F2", run: () => setRenaming(node.id) },
          { label: "Manage categories", icon: "settings", run: () => openManage("categories") }], { label: node.label }); }} />
  </>;
}
export function FeedsActions() {
  const [onlyUnread, setOnlyUnread] = [useLayout((l) => !!l.open["feeds:onlyUnread"]), (on: boolean) => shell.setOpen("feeds:onlyUnread", on)];
  // Without an open vault there is nothing these could act on.
  const session = useSession();
  if (session?.state !== "open") return null;
  return <><IconButton small icon="plus" label="Follow a feed" onClick={() => openAddFeed()} /><IconButton small icon="folderPlus" label="New category" onClick={() => void newCategory()} />
    <IconButton small icon="filter" label={onlyUnread ? "Show all feeds" : "Show only feeds with unread articles"} pressed={onlyUnread} onClick={() => setOnlyUnread(!onlyUnread)} /></>;
}

/** "1 feed needs a fix" and "12 unread, checked 4 min ago" at the right of the status bar. */
export function FeedsStatus() {
  const lib = useLib(), counts = lib.counts;
  if (!counts || !lib.vaultId) return null;
  const bad = counts.failing;
  return <>{bad > 0 && <button type="button" className="si warn" onClick={() => openManage("feeds")}><Icon name="warn" size={14} /><span>{bad === 1 ? "1 feed needs a fix" : `${bad} feeds need a fix`}</span></button>}
    <button type="button" className="si" data-tip={counts.paused === "offline" ? "Offline. Try to check all feeds" : "Check all feeds now"} disabled={counts.checking} onClick={() => void checkFeeds()}>
      <Icon name={counts.paused === "offline" ? "offline" : "refresh"} size={14} /><span>{counts.unread.toLocaleString("en")} unread, {counts.checking ? "checking now" : counts.paused === "offline" ? "offline"
        : counts.lastCheckedAt ? "checked " + ago(counts.lastCheckedAt) : "not checked yet"}</span></button></>;
}
export function useUnreadBadge(): number { return useLib().counts?.unread ?? 0; }
