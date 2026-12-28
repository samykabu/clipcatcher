// The reader part: pages, the Feeds section of the sidebar, status lines and commands. Call
// registerReader() once before the window is drawn; see plan/cutting-mat-frontend.md.
import { leftPanels, newItems, registerCommand, registerPage, rightPanels, shell, sidebarSections, statusItems, curLoc } from "../../shell/index";
import { app as appApi, listen } from "../../api/index.ts";
import { toast } from "../../ui/index";
import { ARTICLE, ARTICLES, MANAGE, checkFeeds, markAllRead, openManage, openScope, scopeName } from "./actions";
import { ArticlePage } from "./ArticlePage";
import type { ArticleParams } from "./ArticlePage";
import { ArticlesPage } from "./ArticlesPage";
import type { ArticlesParams } from "./ArticlesPage";
import { LAYOUTS, getLib, openVaultId, patchLib, setLook, startData } from "./data.ts";
import { ManagePage } from "./ManagePage";
import { openAddFeed } from "./overlays";
import { FeedsActions, FeedsSection, FeedsStatus, newCategory, useUnreadBadge } from "./Sidebar";
import "./feeds.css";

export { openAddFeed, openManage, openScope };
export { ARTICLE, ARTICLES, MANAGE };

let done = false;
export function registerReader() {
  if (done) return;
  done = true;
  startData();
  const all: ArticlesParams = { scope: { kind: "all" }, status: null, q: "" };
  registerPage<ArticlesParams>({ id: ARTICLES, title: (params) => scopeName(params.scope), icon: (params) => params.scope.kind === "later" ? "later" : params.scope.kind === "starred" ? "star" : "feed",
    component: ArticlesPage, params: all, same: (open, asked) => JSON.stringify(open.scope) === JSON.stringify(asked.scope),
    ribbon: { order: 40, label: "Feeds", useBadge: useUnreadBadge }, start: { order: 30, label: "Read your feeds" } });
  registerPage<ArticleParams>({ id: ARTICLE, title: "Article", icon: "file", component: ArticlePage, same: (open, asked) => open.id === asked.id });
  registerPage<{ tab: "feeds" | "categories" | "opml" }>({ id: MANAGE, title: "Manage feeds", icon: "feed", component: ManagePage, params: { tab: "feeds" } });

  leftPanels.add({ id: "lib", order: 10, icon: "folder", label: "Library" });
  sidebarSections.add({ id: "feeds", panel: "lib", order: 30, title: "Feeds", component: FeedsSection, actions: FeedsActions });
  newItems.add({ id: "feed", order: 30, label: "Follow a feed", icon: "feed", run: () => openAddFeed() });
  statusItems.add({ id: "feeds.status", order: 20, side: "right", component: FeedsStatus });
  rightPanels.add({ id: "props", order: 10, icon: "props", label: "Properties", empty: "Open an article or a clip to see its properties here." });
  rightPanels.add({ id: "outline", order: 20, icon: "outline", label: "Outline and links", empty: "Open an article or a clip to see its outline and links here." });

  // The browser extension, the tray or a second start asks for the feeds, or for one feed.
  void listen("open-request", (event) => {
    if (!openVaultId() || event.view !== "feeds" || (event.vaultId !== null && event.vaultId !== openVaultId())) return;
    if (event.itemId && getLib().feeds?.some((feed) => feed.id === event.itemId)) openScope({ kind: "feed", id: event.itemId }, { status: "all" }); else openScope({ kind: "all" });
  });

  const feeds = "Feeds", vault = () => !!openVaultId(), reading = () => vault() && curLoc(shell.layout()).view === ARTICLES;
  const add = registerCommand;
  add({ id: "feeds.all", title: "Open all articles", group: feeds, when: vault, run: () => openScope({ kind: "all" }) });
  add({ id: "feeds.later", title: "Open read later", group: feeds, when: vault, run: () => openScope({ kind: "later" }) });
  add({ id: "feeds.starred", title: "Open starred articles", group: feeds, when: vault, run: () => openScope({ kind: "starred" }) });
  add({ id: "feeds.follow", title: "Follow a feed", group: feeds, when: vault, run: () => openAddFeed() });
  add({ id: "feeds.check", title: "Check feeds now", group: feeds, when: () => vault() && (getLib().feeds?.some(feed => feed.enabled) ?? true), run: () => void checkFeeds() });
  add({ id: "feeds.markAll", title: "Mark all articles as read", group: feeds, when: vault, run: () => void markAllRead({ kind: "all" }) });
  add({ id: "feeds.manage", title: "Manage feeds and categories", group: feeds, when: vault, run: () => openManage("feeds") });
  add({ id: "feeds.categories", title: "Manage categories", group: feeds, when: vault, run: () => openManage("categories") });
  add({ id: "feeds.newCategory", title: "New category", group: feeds, when: vault, run: () => void newCategory() });
  add({ id: "feeds.opml", title: "Import or export feeds as OPML", group: feeds, when: vault, run: () => openManage("opml") });
  for (const layout of LAYOUTS) add({ id: "feeds.layout." + layout.id, title: "Article layout: " + layout.label, group: feeds, when: vault,
    run: () => { if (!reading()) openScope({ kind: "all" }); void setLook({ layout: layout.id }).catch(() => toast("The layout could not be kept.", { bad: true })); } });
  add({ id: "feeds.pictures", title: "Show or hide pictures", group: "Window", run: () => { const now = getLib().app; if (!now) return; patchLib({ app: { ...now, pictures: !now.pictures } });
    void appApi.appSettingsSet({ change: { pictures: !now.pictures } }).catch(() => {}); } });
}
