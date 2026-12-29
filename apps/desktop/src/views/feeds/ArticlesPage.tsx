// The feed reader: one list of articles in five layouts, with the unread and read filter, grouping, a
// search inside the list, and the article beside it in the wide side page.
import { UnreadTab } from "../../ui/UnreadTab";
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { createPortal } from "react-dom";
import type { KeyboardEvent as ReactKeyboardEvent, ReactNode } from "react";
import { app, articles as articlesApi, toCommandError } from "../../api/index.ts";
import type { ArticleCard, ArticleScope, ReadStatus } from "../../api/index.ts";
import { Crumb, PageActions, PeekNav, RightPanel, StatusItem, locOf, shell, useKeys, useLayout, usePage, usePageTitle } from "../../shell/index";
import type { PageProps } from "../../shell/index";
import { Banner, Button, EmptyState, ErrorState, Field, Icon, IconButton, InfiniteList, LoadingCards, LoadingRows, Pic, cx, listCount, openMenu, say, startDrag } from "../../ui/index";
import type { MenuItem } from "../../ui/index";
import { ARTICLE, SEARCH, ago, articleKeys, articleMenu, checkFeeds, clipArticle, clipMenu, clipTargets, fail, folderName, markAllRead, openArticle, openClip, openManage, openScope,
  problemText, scopeName, setFlag, setRead, swatchOf } from "./actions";
import { LAYOUTS, lookOf, onChange, patchLib, reloadLib, setLook, useLib, useSession } from "./data.ts";
import type { Lib } from "./data.ts";
import { ArticleList, listFor, openLists, peekLists, queryKey } from "./lists.ts";
import type { ListQuery, Row } from "./lists.ts";
import { openAddFeed } from "./overlays";
import { Fav, Locked, Windowed, focusRow, piecesOf } from "./parts";

export interface ArticlesParams { scope: ArticleScope; status: ReadStatus | null; q: string }

const api = {
  page: (vaultId: string) => (query: Parameters<typeof articlesApi.articlesPage>[0]["query"], cursor: string | null, limit: number) => articlesApi.articlesPage({ vaultId, query, cursor, limit }),
  groups: (vaultId: string) => (query: Parameters<typeof articlesApi.articlesGroups>[0]["query"], by: Parameters<typeof articlesApi.articlesGroups>[0]["by"]) => articlesApi.articlesGroups({ vaultId, query, by }),
};
const DATE_NAMES: Record<string, string> = { today: "Today", yesterday: "Yesterday", this_week: "Earlier this week", last_week: "Last week", earlier: "Earlier" };


function useList(vaultId: string, query: ListQuery): ArticleList {
  const key = queryKey(vaultId, query);
  const list = useMemo(() => listFor(key, () => new ArticleList(query, { page: api.page(vaultId), groups: api.groups(vaultId) }, toCommandError)),
    // The key holds every part of the query.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [key]);
  useSyncExternalStore(list.subscribe, list.getVersion, list.getVersion);
  // A list that comes back from behind (another filter, another tab) is read again; its rows keep their place.
  useEffect(() => { if (!list.ready) { if (!list.busy) void list.more(); } else void list.refresh(); }, [list]);
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const stop = onChange((kinds) => { if (!kinds.has("articles") && !kinds.has("feeds")) return; clearTimeout(timer); timer = setTimeout(() => void list.refresh(), 120); });
    return () => { stop(); clearTimeout(timer); };
  }, [list]);
  return list;
}

/* ---------- one article in each layout ---------- */
interface ItemProps {
  card: ArticleCard; index: number; total: number; lib: Lib; pictures: boolean; current: boolean; open: boolean; tabStop: boolean;
  onOpen: (card: ArticleCard, event?: { ctrlKey: boolean; metaKey: boolean }) => void; onFocus: (id: string) => void;
  /** A compact row tells when the pointer rests on it, for the small preview beside it. */ onHover?: (card: ArticleCard | null, row?: HTMLElement) => void;
}
const dirOf = (card: ArticleCard) => card.rtl ? { dir: "rtl" as const, lang: "ar" } : {};
function StateIcons({ card, only }: { card: ArticleCard; only?: "starred" }) {
  return <>{!card.read && !only && <UnreadTab />}{card.later && !only && <span className="state-ic" data-tip="Read later" role="img" aria-label="Read later"><Icon name="later" size={13} /></span>}
    {card.starred && <span className="state-ic" data-tip="Starred" role="img" aria-label="Starred"><Icon name="star" size={13} /></span>}
    {card.clipIds.length > 0 && !only && <span className="state-ic" data-tip="Clipped to your vault" role="img" aria-label="Clipped to your vault"><Icon name="clip" size={13} /></span>}</>;
}
function FootActions({ card, tab }: { card: ArticleCard; tab: boolean }) {
  const t = tab ? 0 : -1, stop = (event: { stopPropagation(): void }) => event.stopPropagation();
  const clipped = card.clipIds[0];
  return <span className="fa-row" onClick={stop} onKeyDown={(event) => { if (event.key === "Enter" || event.key === " ") stop(event); }}>
    {clipped ? <button type="button" className="fa done" tabIndex={t} data-tip="Already in your vault. Open the clip" onClick={() => openClip(clipped)}><Icon name="check" size={14} />Clipped</button>
      : <button type="button" className="fa" tabIndex={t} data-tip={`Clip to ${folderName(clipTargets()[0] ?? "")}`} onClick={() => void clipArticle(card)}><Icon name="clip" size={14} />Clip</button>}
    <IconButton icon="later" label={card.later ? "Remove from read later" : "Read later"} on={card.later} tabIndex={t} onClick={() => void setFlag(card, "later", !card.later)} />
    <IconButton icon="check" label={card.read ? "Mark as unread" : "Mark as read"} tabIndex={t} onClick={() => void setRead(card, !card.read)} />
    <IconButton icon="more" label="More" aria-haspopup="menu" tabIndex={t} onClick={(event) => openMenu(event.currentTarget, articleMenu(card, null), { right: true, label: card.title })} /></span>;
}
function itemProps(p: ItemProps, className: string) {
  const { card, index } = p;
  return {
    className: cx(className, card.read && "read", p.current && "cur", p.open && "open"), "data-idx": index, "data-id": card.id, tabIndex: p.tabStop ? 0 : -1, draggable: true,
    role: "option", "aria-selected": p.open, "aria-posinset": index + 1, "aria-setsize": p.total, "aria-label": `${card.title}, ${card.feedTitle}, ${card.read ? "read" : "unread"}`,
    onFocus: (event: React.FocusEvent) => { if (event.target === event.currentTarget) p.onFocus(card.id); },
    onClick: (event: React.MouseEvent) => p.onOpen(card, event),
    onAuxClick: (event: React.MouseEvent) => { if (event.button === 1) { event.preventDefault(); openArticle(card.id, { newTab: true }); } },
    onKeyDown: (event: ReactKeyboardEvent) => {
      if (event.target !== event.currentTarget) return;
      if (event.key === "Enter") { event.preventDefault(); p.onOpen(card, event); }
      else if (event.key === "ContextMenu" || event.key === "F10" && event.shiftKey) { event.preventDefault(); openMenu(event.currentTarget, articleMenu(card, () => p.onOpen(card)), { label: card.title }); }
    },
    onContextMenu: (event: React.MouseEvent) => { event.preventDefault(); openMenu({ x: event.clientX, y: event.clientY }, articleMenu(card, () => p.onOpen(card)), { label: card.title }); },
    onDragStart: (event: React.DragEvent) => startDrag(event, "article:" + card.id),
  };
}
const favOf = (card: ArticleCard, lib: Lib) => <Fav name={card.feedTitle} swatch={swatchOf(lib.feeds?.find((feed) => feed.id === card.feedId)?.categoryId ?? null, lib.categories)} />;
const hasPic = (p: ItemProps) => p.pictures && !!p.card.picture;

function ListRow(p: ItemProps) {
  const { card } = p;
  // The row's tools exist only while the pointer or the keyboard is on it: a long list stays light.
  const [hot, setHot] = useState(false);
  return <div {...itemProps(p, "rw")} onMouseEnter={(event) => { setHot(true); p.onHover?.(card, event.currentTarget); }} onMouseLeave={() => { setHot(false); p.onHover?.(null); }}>{favOf(card, p.lib)}<span className="rs" dir="auto">{card.feedTitle}</span>
    <span className="rt" {...dirOf(card)}><b>{card.title}</b> <span className="rd">{card.excerpt}</span></span><StateIcons card={card} />
    {(hot || p.current || p.tabStop) && <span className="ra"><FootActions card={card} tab={p.tabStop} /></span>}<span className="rg">{ago(card.publishedAt).replace(" ago", "")}</span></div>;
}
function ColumnRow(p: ItemProps) {
  const { card } = p;
  return <div {...itemProps(p, "crow")} {...dirOf(card)}><h3>{card.title}</h3>
    <div className="src" dir="ltr">{favOf(card, p.lib)}<span dir="auto" className="trunc">{card.feedTitle}</span><span className="sep">·</span><span>{ago(card.publishedAt)}</span><StateIcons card={card} /></div></div>;
}
function MagazineRow(p: ItemProps) {
  const { card } = p;
  return <article {...itemProps(p, "mg")}>{hasPic(p) && <Pic src={card.picture} />}
    <div className="grow" {...dirOf(card)}><h3>{card.title}</h3><p>{card.excerpt}</p>
      <div className="cf" dir="ltr"><span className="src">{favOf(card, p.lib)}<span dir="auto">{card.feedTitle}</span></span><span className="age">{ago(card.publishedAt)}</span>
        {!card.read && <UnreadTab />}<StateIcons card={card} only="starred" /><span className="sp" /><FootActions card={card} tab={p.tabStop} /></div></div></article>;
}
function CardItem(p: ItemProps) {
  const { card } = p, pic = hasPic(p);
  return <article {...itemProps(p, cx("card", !pic && "text"))} {...dirOf(card)}>{!card.read && <UnreadTab />}{pic && <Pic src={card.picture} />}
    <div className="cb"><h3>{card.title}</h3><p>{card.excerpt}</p><div className="src" dir="ltr">{favOf(card, p.lib)}<span dir="auto">{card.feedTitle}</span></div></div>
    <div className="cf" dir="ltr"><span className="age">{ago(card.publishedAt)}</span><StateIcons card={card} only="starred" /><span className="sp" /><FootActions card={card} tab={p.tabStop} /></div></article>;
}
function ExpandedItem(p: ItemProps) {
  const { card } = p, base = itemProps(p, "ex");
  return <article {...base} onClick={undefined}><div {...dirOf(card)}>
    <h2 onClick={(event) => p.onOpen(card, event)}>{card.title}</h2>
    <div className="src" dir="ltr">{favOf(card, p.lib)}<span dir="auto">{card.feedTitle}</span><span className="sep">·</span><span>{ago(card.publishedAt)}</span><span className="sep">·</span><span>{card.minutes} min</span><StateIcons card={card} /></div>
    {hasPic(p) && <Pic src={card.picture} />}<div className="prose"><p>{card.excerpt}</p></div></div>
    <div className="cf"><Button size="sm" kind="quiet" tabIndex={p.tabStop ? 0 : -1} onClick={() => p.onOpen(card)}>Read the rest<Icon name="arrow" size={14} /></Button><span className="sp" /><FootActions card={card} tab={p.tabStop} /></div></article>;
}
// Only rows whose own data changed draw again, so a list of thousands stays quick while more load.
const ITEM = { list: memo(ListRow), column: memo(ColumnRow), magazine: memo(MagazineRow), card: memo(CardItem), expanded: memo(ExpandedItem) };
const WRAP = { list: "rows", column: "crows", magazine: "mag", card: "cards", expanded: "exp" };

/** The small preview beside a compact row: picture, title and first lines. Only for the eye; the row itself says the same. */
function HoverPreview({ at, pictures }: { at: { card: ArticleCard; rect: DOMRect }; pictures: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<{ left: number; top: number } | null>(null);
  useLayoutEffect(() => {
    const h = ref.current?.offsetHeight ?? 0, r = at.rect;
    let x = Math.min(r.left + 150, window.innerWidth - 308), y = r.bottom + 6;
    if (y + h > window.innerHeight - 8) y = Math.max(8, r.top - h - 6);
    setPlace({ left: Math.max(8, x), top: y });
  }, [at]);
  const { card } = at;
  return createPortal(<div ref={ref} className="hoverprev fd-hover" aria-hidden="true" style={place ?? { left: 0, top: 0, visibility: "hidden" }}>
    {pictures && card.picture && <Pic src={card.picture} />}
    <div className="hp" {...dirOf(card)}><h4>{card.title}</h4><p>{card.excerpt}</p><div className="meta" dir="ltr">{card.feedTitle} · {card.minutes} min</div></div></div>, document.getElementById("layer") ?? document.body);
}

/* ---------- the page ---------- */
export function ArticlesPage({ params, active }: PageProps<ArticlesParams>) {
  const page = usePage(), session = useSession(), lib = useLib();
  const vaultId = session?.state === "open" ? session.vault?.id ?? null : null;
  const title = scopeName(params.scope, lib);
  usePageTitle(lib.feeds ? title : null);
  if (!session) return <div className="content fd"><LoadingRows label="Opening" /></div>;
  if (!vaultId) return <div className="content fd"><Locked session={session} what="Feeds and articles" /></div>;
  if (!lib.feeds || !lib.settings) return <div className="content fd">{lib.error ? <ErrorState message={lib.error.message} detail={lib.error.code} onRetry={() => void reloadLib()} />
    : <LoadingCards label="Reading your feeds" />}</div>;
  return <Reader key={vaultId} vaultId={vaultId} params={params} lib={lib} title={title} active={active} page={page} />;
}

function Reader({ vaultId, params, lib, title, active, page }: { vaultId: string; params: ArticlesParams; lib: Lib; title: string; active: boolean; page: ReturnType<typeof usePage> }) {
  const look = lookOf(lib), flagged = params.scope.kind === "later" || params.scope.kind === "starred";
  const status: ReadStatus = params.status ?? (flagged ? "all" : lib.settings!.feedsUnreadOnly ? "unread" : lib.view?.status ?? "all");
  const [typed, setTyped] = useState(params.q ?? "");
  useEffect(() => { setTyped(params.q ?? ""); }, [params.q]);
  // The list follows the typing after a short rest, so a fast typist asks once.
  useEffect(() => { if (typed === (params.q ?? "")) return; const timer = setTimeout(() => page.setParams({ q: typed }), 220); return () => clearTimeout(timer); }, [typed, params.q, page]);
  const query = useMemo<ListQuery>(() => ({ scope: params.scope, status, sort: look.sort, search: params.q ?? "", group: look.group }), [JSON.stringify(params.scope), status, look.sort, params.q, look.group]);
  const list = useList(vaultId, query);
  const rows = list.rows, pictures = lib.app?.pictures ?? true;
  const peek = useLayout((l) => { for (const pane of l.panes) for (const tab of pane.tabs) if (tab.id === page.tabId) { const at = locOf(tab).peek; return at?.view === ARTICLE ? String(at.params.id) : at ? "" : null; } return null; });
  const [focusedId, setFocusedId] = useState<string>();
  const cur = focusedId ? list.indexOf(focusedId) : -1;
  const host = useRef<HTMLDivElement>(null), search = useRef<HTMLInputElement>(null);
  const feed = params.scope.kind === "feed" ? lib.feeds!.find((item) => item.id === (params.scope as { id: string }).id) ?? null : null;
  const canCheck = feed ? feed.enabled : lib.feeds?.some(item => item.enabled) ?? true;
  const column = look.layout === "column";

  const focusItem = useCallback((index: number) => focusRow(host.current, index), []);
  const openPeek = useCallback((card: ArticleCard, event?: { ctrlKey: boolean; metaKey: boolean }) => {
    if (event && (event.ctrlKey || event.metaKey)) { openArticle(card.id, { newTab: true }); return; }
    setFocusedId(card.id);
    page.openPeek(ARTICLE, { id: card.id });
  }, [page]);
  const step = useCallback((by: 1 | -1) => {
    const from = peek ? list.indexOf(peek) : cur, to = Math.max(0, Math.min(list.rows.length - 1, from + by));
    if (to === list.rows.length - 1 && !list.done) void list.more();
    const row = list.rows[to];
    if (!row || to === from) { if (by > 0 && list.done) say("This is the last article here."); return; }
    setFocusedId(row.card.id);
    if (peek) { page.openPeek(ARTICLE, { id: row.card.id }); focusRow(host.current, to, false); } else focusItem(to);
  }, [peek, cur, list, page, focusItem]);

  // The side page asks this list for the article after the one it shows.
  useEffect(() => {
    peekLists.set(page.tabId, { next: (id) => list.rows[list.indexOf(id) + 1]?.card ?? null, go: (id) => { const card = list.rows[list.indexOf(id)]?.card; if (card) openPeek(card); } });
    return () => { peekLists.delete(page.tabId); };
  }, [page.tabId, list, openPeek]);
  // Column layout always shows an article beside the list; closing it goes back to the plain list.
  const hadPeek = useRef(false);
  useEffect(() => {
    if (!column || !active) { hadPeek.current = !!peek; return; }
    if (peek === null && hadPeek.current) { hadPeek.current = false; void setLook({ layout: "list" }).catch(fail); return; }
    if (peek === null && rows[0]) { setFocusedId(rows[0].card.id); page.openPeek(ARTICLE, { id: rows[0].card.id }); }
    hadPeek.current = !!peek;
  }, [column, peek, rows.length > 0, active]);

  // The preview beside a row of the List layout, after the pointer rested there for a moment.
  const [hover, setHover] = useState<{ card: ArticleCard; rect: DOMRect } | null>(null);
  const hoverTimer = useRef<ReturnType<typeof setTimeout>>();
  const onHover = useCallback((card: ArticleCard | null, row?: HTMLElement) => {
    clearTimeout(hoverTimer.current);
    if (!card || !row) { setHover(null); return; }
    hoverTimer.current = setTimeout(() => { if (row.isConnected && row.matches(":hover")) setHover({ card, rect: row.getBoundingClientRect() }); }, 550);
  }, []);
  useEffect(() => {
    const hide = () => { clearTimeout(hoverTimer.current); setHover(null); };
    document.addEventListener("mousedown", hide, true); document.addEventListener("keydown", hide, true); document.addEventListener("scroll", hide, true);
    return () => { hide(); document.removeEventListener("mousedown", hide, true); document.removeEventListener("keydown", hide, true); document.removeEventListener("scroll", hide, true); };
  }, []);

  const current = peek ? list.indexOf(peek) : cur;
  const setLayout = (id: typeof look.layout) => {
    if (column && id !== "column") { hadPeek.current = false; page.closePeek(); }
    void setLook({ layout: id }).catch(fail);
    say("Layout: " + LAYOUTS.find((item) => item.id === id)!.label);
  };
  // Changing the filter lets go of the rows that were only kept because they had just been opened.
  const setStatus = (next: ReadStatus) => { openLists().forEach((other) => other.keep.clear()); page.setParams({ status: next }); };
  const unread = list.counts?.unread ?? 0;
  const markAll = (olderThan?: "day" | "week") => void markAllRead(params.scope, olderThan);
  const layoutKeys = Object.fromEntries(LAYOUTS.map((item, i) => [String(i + 1), () => setLayout(item.id)]));
  useKeys({
    J: () => step(1), K: () => step(-1), ArrowDown: (event) => { if (!(event.target as Element).closest?.("[data-list]")) return false; step(1); }, ArrowUp: (event) => { if (!(event.target as Element).closest?.("[data-list]")) return false; step(-1); },
    "/": () => { search.current?.focus(); search.current?.select(); }, R: () => { if (canCheck) void checkFeeds(feed ? [feed.id] : undefined); }, "Shift+A": () => markAll(),
    ...articleKeys(event => {
      const row = (event.target as Element).closest?.("[data-idx][data-id]");
      return row ? rows[list.indexOf(row.getAttribute("data-id")!)]?.card : peek ? null : rows[cur]?.card;
    }),
    ...layoutKeys,
  });

  const viewMenu = (button: HTMLElement) => openMenu(button, [{ head: "Layout" },
    ...LAYOUTS.map((item, i): MenuItem => ({ label: item.label, icon: item.icon, checked: look.layout === item.id, keys: String(i + 1), run: () => setLayout(item.id) })),
    "-", { head: "Sorting" }, { label: "Newest first", checked: look.sort === "new", run: () => void setLook({ sort: "new" }).catch(fail) }, { label: "Oldest first", checked: look.sort === "old", run: () => void setLook({ sort: "old" }).catch(fail) },
    "-", { head: "Grouping" }, { label: "None", checked: look.group === "none", run: () => void setLook({ group: "none" }).catch(fail) },
    { label: "By feed", checked: look.group === "feed", run: () => void setLook({ group: "feed" }).catch(fail) }, { label: "By date", checked: look.group === "date", run: () => void setLook({ group: "date" }).catch(fail) },
    "-", { label: "Show pictures", checked: pictures, run: () => { if (lib.app) patchLib({ app: { ...lib.app, pictures: !pictures } }); void app.appSettingsSet({ change: { pictures: !pictures } }).catch(fail); } }],
  { right: true, label: "Layout, sorting and grouping" });
  const scopeMenu = (button: HTMLElement) => {
    const n = (count: number) => count ? count.toLocaleString("en") : undefined, at = params.scope;
    openMenu(button, [
      { label: "All articles", icon: "feed", keys: n(lib.counts?.unread ?? 0), checked: at.kind === "all" || undefined, run: () => openScope({ kind: "all" }) },
      { label: "Read later", icon: "later", keys: n(lib.counts?.later ?? 0), checked: at.kind === "later" || undefined, run: () => openScope({ kind: "later" }) },
      { label: "Starred", icon: "star", keys: n(lib.counts?.starred ?? 0), checked: at.kind === "starred" || undefined, run: () => openScope({ kind: "starred" }) }, "-",
      ...[...(lib.categories ?? []), null].flatMap((category): MenuItem[] => {
        const own = lib.feeds!.filter((item) => item.categoryId === (category?.id ?? null));
        if (!category && !own.length) return [];
        return [{ label: category?.name ?? "No category", swatch: swatchOf(category?.id ?? null, lib.categories), keys: n(own.reduce((sum, item) => sum + item.unread, 0)), run: () => openScope({ kind: "category", id: category?.id ?? null }) },
          ...own.map((item): MenuItem => ({ label: "\u2003" + item.title + (item.problem ? "  (needs a fix)" : ""), keys: n(item.unread), run: () => openScope({ kind: "feed", id: item.id }, item.unread ? {} : { status: "all" }) }))];
      })], { label: "Choose what to read" });
  };

  let body: ReactNode;
  if (!list.ready) body = look.layout === "card" ? <LoadingCards label="Reading your articles" /> : <div className="scroll"><LoadingRows count={10} label="Reading your articles" /></div>;
  else if (list.error && !rows.length) body = <ErrorState message={list.error.code === "offline" ? "The app is offline, and these articles are not on this PC yet." : list.error.message} detail={list.error.code} onRetry={() => void list.refresh()} />;
  else if (!rows.length) body = <Empty canCheck={canCheck} params={params} status={status} any={list.counts?.all ?? 0} onStatus={setStatus} onClear={() => { setTyped(""); page.setParams({ q: "" }); }} title={title} />;
  else {
    const Item = ITEM[look.layout], grouped = look.group !== "none", stop = current >= 0 ? current : 0;
    const keepKey = `feeds:${page.tabId}:${queryKey(vaultId, query)}:${look.layout}`;
    // Blocks of sixty: a whole number of rows of cards at any width up to six columns, so the grid has no gaps.
    const pieces = piecesOf(rows.length, 60, (index) => grouped ? rows[index]!.group : "");
    const width = host.current?.clientWidth ?? 900, columns = Math.max(1, Math.floor((width - 24) / 274));
    const estimate = (piece: { from: number; to: number }) => { const n = piece.to - piece.from;
      return look.layout === "list" ? n * 34 : look.layout === "column" ? n * 66 : look.layout === "magazine" ? n * 147 : look.layout === "expanded" ? n * 420 : Math.ceil(n / columns) * 330; };
    body = <div className="fd-list" ref={host} role="listbox" aria-label={`${title}, ${listCount(rows.length, list.total, "articles")}`}>
      <InfiniteList keepKey={keepKey} shown={rows.length} total={list.total} noun="articles" onMore={() => list.more()} busy={list.busy}
        className={"lay-" + look.layout} problem={list.error && rows.length ? list.error.message : null}>
        <Windowed pieces={pieces} keepKey={keepKey} pin={stop} estimate={estimate} render={(piece) => {
          const first = rows[piece.from]!, info = list.groups.find((item) => item.key === first.group), groupFeed = look.group === "feed" ? lib.feeds!.find((item) => item.id === first.group) : null;
          return <>{grouped && (piece as { first?: boolean }).first && <h2 className="gh">{groupFeed && <Fav name={groupFeed.title} swatch={swatchOf(groupFeed.categoryId, lib.categories)} />}
            <span dir="auto">{look.group === "date" ? DATE_NAMES[first.group] ?? first.group : info?.name ?? first.group}</span><small>{(info?.total ?? 0).toLocaleString("en")}</small></h2>}
            <div className={WRAP[look.layout]} role="presentation">{rows.slice(piece.from, piece.to).map((row: Row, i) => { const index = piece.from + i;
              return <Item key={row.card.id} card={row.card} index={index} total={list.total} lib={lib} pictures={pictures} current={index === cur && !peek} open={row.card.id === peek} tabStop={index === stop} onOpen={openPeek} onFocus={setFocusedId} onHover={look.layout === "list" ? onHover : undefined} />; })}</div></>;
        }} /></InfiniteList></div>;
  }

  return <div className={cx("content fd", column && "col3")}>
    <Crumb><Icon name="feed" size={14} /><button type="button" onClick={() => openScope({ kind: "all" })}>Feeds</button><Icon name="chevR" size={12} /><b dir="auto">{title}</b></Crumb>
    <PageActions><IconButton icon="settings" label="Manage feeds" onClick={() => openManage()} /><IconButton icon="plus" label="Follow a feed" onClick={() => openAddFeed()} /></PageActions>
    <div className="feed-h">
      <button type="button" className="scope" aria-haspopup="menu" data-tip="Choose what to read" onClick={(event) => scopeMenu(event.currentTarget)}>
        {feed && <Fav name={feed.title} swatch={swatchOf(feed.categoryId, lib.categories)} />}<h1 dir="auto">{title}</h1><Icon name="chevD" size={14} /></button>
      <div className="seg" role="group" aria-label="Show">{([["unread", "Unread", list.counts?.unread], ["read", "Read", list.counts?.read], ["all", "All", list.counts?.all]] as const).map(([id, label, count]) =>
        <button key={id} type="button" aria-pressed={status === id} onClick={() => setStatus(id)}>{label} {count !== undefined && <span className="muted">{count.toLocaleString("en")}</span>}</button>)}</div>
      <Field ref={search} icon="search" label="Search in these articles" placeholder="Search in these articles" className="fsearch" autoComplete="off" value={typed}
        onChange={(event) => setTyped(event.target.value)} onKeyDown={(event) => { if (event.key === "Escape" && typed) { event.stopPropagation(); setTyped(""); } if (event.key === "ArrowDown") { event.preventDefault(); focusItem(0); } }} />
      <span className="sp" />
      <div className="split"><Button icon="checks" disabled={!unread} data-tip="Mark everything here as read" data-key="Shift+A" onClick={() => markAll()}><span className="tlb">Mark all read</span></Button>
        <button type="button" className="btn" aria-label="Mark older articles as read" aria-haspopup="menu" data-tip="Mark older articles as read" disabled={!unread} onClick={(event) => openMenu(event.currentTarget, [
          { label: "Everything here", icon: "checks", keys: "Shift+A", run: () => markAll() }, { label: "Older than a day", icon: "later", run: () => markAll("day") }, { label: "Older than a week", icon: "later", run: () => markAll("week") }],
        { right: true, label: "Mark as read" })}><Icon name="chevD" size={12} /></button></div>
      <IconButton icon="refresh" label="Check feeds now" keys="R" disabled={!canCheck || lib.counts?.checking} onClick={() => void checkFeeds(feed ? [feed.id] : undefined)} />
      <button type="button" className="btn" aria-haspopup="menu" data-tip="Layout, sorting and grouping" onClick={(event) => viewMenu(event.currentTarget)}>
        <Icon name={LAYOUTS.find((item) => item.id === look.layout)!.icon} /><span className="tlb">View</span><Icon name="chevD" size={12} /></button>
    </div>
    {feed?.problem && <Banner title={problemText(feed)} actions={<Button size="sm" onClick={() => openManage("feeds")}>Show the fix</Button>}>You are reading what was saved before.{feed.problem.kind === "moved" && " The new address is known."}</Banner>}
    {lib.counts?.paused === "offline" && <Banner icon="offline" title="You are offline" actions={<><Button size="sm" onClick={() => void checkFeeds()}>Try again</Button><Button size="sm" kind="quiet" onClick={() => openManage("feeds")}>Feed settings</Button></>}>You are seeing the articles saved on this PC. Reading, clipping and marking still work.</Banner>}
    {body}
    {hover && look.layout === "list" && <HoverPreview at={hover} pictures={pictures} />}
    {peek !== null && peek !== "" && <PeekNav index={list.indexOf(peek)} total={list.total} onStep={step} />}
    <StatusItem>{listCount(rows.length, list.total, "articles")}</StatusItem>
    <RightPanel id="props"><h3>This view</h3>{[["Shows", title], ["Layout", LAYOUTS.find((item) => item.id === look.layout)!.label], ["Filter", status === "all" ? "read and unread" : status],
      ["Sorted", look.sort === "new" ? "newest first" : "oldest first"], ["Grouped", look.group === "none" ? "no" : "by " + look.group], ["Articles", list.total.toLocaleString("en")]].map(([k, v]) =>
      <div className="rprop" key={k}><span className="k">{k}</span><span className="v" dir="auto">{v}</span></div>)}<div className="empty-s">Open an article to see its properties and outline.</div></RightPanel>
  </div>;
}

function Empty({ canCheck, params, status, any, onStatus, onClear, title }: { canCheck: boolean; params: ArticlesParams; status: ReadStatus; any: number; onStatus: (status: ReadStatus) => void; onClear: () => void; title: string }) {
  const kind = params.scope.kind;
  if (params.q?.trim()) return <EmptyState icon="search" title={`No article here matches "${params.q.trim()}"`} actions={<><Button onClick={onClear}>Clear the search</Button>
    <Button kind="quiet" onClick={() => shell.open(SEARCH, { q: params.q.trim() })}>Search everything</Button></>}>The search looks at titles, first lines and feed names in {title}.</EmptyState>;
  if (status === "unread" && any) return <EmptyState icon="checks" title="You are all caught up" actions={<Button onClick={() => onStatus("all")}>Show read too</Button>}>
    Nothing unread here. {any.toLocaleString("en")} read {any === 1 ? "article is" : "articles are"} still in this view.</EmptyState>;
  if (status === "read" && any) return <EmptyState icon="feed" title="Nothing read here yet" actions={<Button onClick={() => onStatus("all")}>Show unread too</Button>}>What you open moves here.</EmptyState>;
  if (kind === "later") return <EmptyState icon="later" title="Nothing waiting">Press L on an article to keep it for later.</EmptyState>;
  if (kind === "starred") return <EmptyState icon="star" title="No stars yet">Press S on an article you want to find again.</EmptyState>;
  if (kind === "all" || !canCheck) return <EmptyState icon="feed" title="No articles yet" actions={<><Button kind="primary" icon="plus" onClick={() => openAddFeed()}>Follow a feed</Button>{canCheck && <Button onClick={() => void checkFeeds()}>Check now</Button>}</>}>
    Follow a site you like and its new articles come here.</EmptyState>;
  return <EmptyState icon="feed" title="No articles here yet" actions={<Button onClick={() => void checkFeeds(kind === "feed" ? [(params.scope as { id: string }).id] : undefined)}>Check now</Button>}>
    {kind === "feed" ? "This feed has not sent anything. Check it now or come back later." : "The feeds in this category have not sent anything yet."}</EmptyState>;
}
