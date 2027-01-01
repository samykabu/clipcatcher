// The clip library: one collection seen through saved views. Cards, board, table and timeline over the
// same question; filters, sorting and grouping; search inside the folder; selection with bulk actions.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrivalRows } from "./arrivals";
import { UnlockCard, isLocked } from "./Protection";
import { sessionEpoch } from "../../api/session";
import { clips, views as viewsApi } from "../../api/index";
import type { ClipCard, ClipLayout, ClipQuery, ClipSort, SavedView } from "../../api/index";
import { Crumb, PageActions, PeekNav, RightPanel, StatusItem, shell, useKeys, useLayout, usePage, usePageTitle } from "../../shell/index";
import type { PageProps } from "../../shell/index";
import { Banner, Button, EmptyState, ErrorState, Field, Icon, IconButton, InfiniteList, LoadingCards, LoadingRows, ask, confirm, listCount, openMenu, say, toast } from "../../ui/index";
import type { IconName, MenuItem } from "../../ui/index";
import { addClipsToCanvas } from "../canvas/add";
import { PAGES, failed, markClips, moveMenu, newCanvas, newFolder, newNote, onNewView, openClip, openLibrary, removeClips, takeNewView } from "./actions";
import { useClipTools } from "./Card";
import type { ClipTools } from "./Card";
import { Board, CardGrid, TableView, Timeline } from "./Layouts";
import type { Marks } from "./Layouts";
import { capture, hold, keepPlace, placeOf } from "./place";
import type { Anchor } from "./place";
import { STEP, useClipList } from "./list";
import { OtherNotes } from "./OtherNotes";
import { useExports } from "./plugins";
import { touch, useAppSettings, useCanvases, useLoad, useTags, useTree, useVault, useVaultSettings, useVersion } from "./vault";
import { ALL_CLIPS, ANY, COLUMNS, GROUPS, LAYOUT_NAMES, SORTS, effective, isChanged, lookOf, queryOf, redraft, toDraft } from "./view";
import type { Draft, Look } from "./view";
import { count, folderLabel, leaf, nowSeconds, parentOf } from "./words";

export interface LibraryParams { folder: string | null; view?: string; draft: Draft; q: string; sel: string[]; other: boolean; picking?: boolean }
export const libraryDefaults: LibraryParams = { folder: null, draft: {}, q: "", sel: [], other: false };
const LAYOUT_ICON: Record<ClipLayout, IconName> = { cards: "cards", board: "board", table: "table", timeline: "timeline" };

/** Calm words for a vault that is not open. No titles, no counts. */
export function Closed({ what = "your clips" }: { what?: string }) {
  const { locked, session, problem } = useVault();
  if (locked) return <EmptyState icon="lock" title="This vault is locked">Unlock it to see {what}.</EmptyState>;
  if (!session) return problem ? <ErrorState message={problem.message} /> : <LoadingCards count={8} label="Opening your vault" />;
  if (session.state === "none") return <EmptyState icon="vault" title="No vault is open">Choose or create a vault to keep {what} in.</EmptyState>;
  if (session.state === "unavailable") return <EmptyState icon="warn" title="This vault cannot be opened">{session.problem?.message ?? "Its folder cannot be found or reached."}</EmptyState>;
  return <LoadingCards count={8} label="Opening your vault" />;
}

export function LibraryPage({ params }: PageProps<LibraryParams>) {
  const page = usePage();
  const { vaultId, readOnly } = useVault();
  const folder = params.folder ?? null, draft = params.draft ?? {}, sel = params.sel ?? [];
  const title = params.other ? "Other notes" : folder ? leaf(folder) : "Clips";
  usePageTitle(title);

  const saved = useLoad((id) => viewsApi.viewsList({ vaultId: id, kind: "clips" }), [useVersion("views")]);
  const all = saved.data ?? [];
  const current = all.find((view) => view.id === params.view) ?? all[0] ?? null;
  const settings = useVaultSettings();
  const base = lookOf(current);
  const lookNow = effective(base, draft, !!settings?.clipsUnreadOnly);
  // The same object while nothing in it changed, so the lists below need not be worked out again on every key.
  const look = useMemo(() => lookNow, [JSON.stringify(lookNow)]);
  // "Pictures in lists" of the app's settings turns them off everywhere; the view's own switch only where they are on.
  const [appSettings] = useAppSettings();
  const pictures = look.pictures && appSettings.pictures !== false;
  const tableLook = useMemo(() => pictures === look.pictures ? look : { ...look, pictures }, [look, pictures]);
  const carry = useRef<(layout: ClipLayout) => void>(() => {});
  const set = useCallback((patch: Draft) => { if (patch.layout) carry.current(patch.layout); page.setParams({ draft: redraft(base, draft, patch, settings?.clipsUnreadOnly), sel: [], picking: false }); }, [page, base, draft, settings?.clipsUnreadOnly]);

  const [typed, setTyped] = useState(params.q ?? "");
  useEffect(() => { setTyped(params.q ?? ""); }, [params.q, folder]);
  useEffect(() => {
    if (typed === (params.q ?? "")) return;
    const timer = setTimeout(() => page.setParams({ q: typed, sel: [] }), 220);
    return () => clearTimeout(timer);
  }, [typed, params.q, page]);

  const query = useMemo(() => queryOf(look, folder, params.q ?? ""), [JSON.stringify(look), folder, params.q]);
  const tree = useTree().data;
  const closed = !!folder && isLocked(tree?.folders.find(f => f.path === folder));
  const paged = look.layout !== "board";
  const list = useClipList(vaultId && !closed && !params.other && paged ? query : null);
  // The board has no single list; its numbers come from one small page.
  const head = useClipList(vaultId && !closed && !params.other && !paged ? query : null, 1);
  const counts = (paged ? list : head).counts;
  const total = paged ? list.total : head.total;
  // "saved today" is worked out against one moment per load, so every row keeps what it was handed.
  const now = useMemo(nowSeconds, [list.loading, head.loading]);
  const tags = useTags();
  const canvases = useCanvases();
  const exports = useExports();

  /* ---------- the side page ---------- */
  const peekId = useLayout((l) => { const tab = l.panes.flatMap((p) => p.tabs).find((t) => t.id === page.tabId); const peek = tab?.hist[tab.pos]?.peek;
    return peek?.view === PAGES.clip ? (peek.params.id as string | undefined) ?? null : null; });
  const host = useRef<HTMLDivElement>(null);
  const scroller = () => host.current?.querySelector<HTMLElement>("[data-list]") ?? null;
  // Thousands of rows may be on screen. What they are handed must not change from draw to draw, so the
  // callbacks read the latest values from here instead of being made again.
  const live = useRef({ list, page, peekId, sel });
  live.current = { list, page, peekId, sel };
  // The side page makes the list narrower, so its rows move. The row at the top is remembered and put
  // back at the same height when the side page closes.
  const beside = useRef<Anchor | null>(null);
  const peek = useCallback((card: ClipCard) => {
    const now = live.current, el = scroller();
    if (!now.peekId && el) beside.current = capture(el);
    now.list.keep([card.id]); now.page.openPeek(PAGES.clip, { id: card.id });
  }, []);
  const tools = useClipTools({ peek, changed: list.patch, keep: list.keep, forget: list.forget, picked: () => live.current.sel });
  useLayoutEffect(() => {
    const el = scroller();
    if (!el) return;
    if (peekId) { el.querySelector<HTMLElement>(`[data-id="${CSS.escape(peekId)}"]`)?.scrollIntoView({ block: "nearest" }); return; }
    const at = beside.current;
    beside.current = null;
    if (at) return hold(el, at);
  }, [peekId]);
  // The place in the list, by the row at the top: noted while scrolling, found again when the list is shown
  // again after a tab switch or on the way back from a clip.
  const placeFor = (layout: ClipLayout) => `${page.tabId}:${folder ?? ""}:${current?.id ?? ""}:${layout}:${params.q ?? ""}`;
  const placeKey = placeFor(look.layout);
  // The row the list starts at: parts of a long list around it are drawn at once, the rest as they come near.
  // Worked out when the list is shown, not while it is scrolled.
  const listed = list.items.length > 0;
  const startAt = useMemo(() => { const id = placeOf(placeKey)?.id; return id ? list.items.findIndex((item) => item.id === id) : -1; }, [placeKey, listed]);
  const shownRows = paged ? list.items.length > 0 : false;
  useLayoutEffect(() => {
    const el = scroller();
    if (!el || !shownRows) return;
    const epoch = sessionEpoch();
    const back = placeOf(placeKey);
    const stop = back ? hold(el, back) : undefined;
    let frame = 0;
    // Noted a moment after the scrolling pauses: asking the browser what is at a point costs a layout.
    let timer: ReturnType<typeof setTimeout> | undefined;
    const save = () => { timer = undefined; if (epoch === sessionEpoch() && !live.current.peekId && el.isConnected) keepPlace(placeKey, el.scrollTop > 0 ? capture(el) : null); };
    const note = () => { clearTimeout(timer); timer = setTimeout(save, 140); };
    el.addEventListener("scroll", note, { passive: true });
    return () => { stop?.(); if (timer) { clearTimeout(timer); save(); } el.removeEventListener("scroll", note); };
  }, [placeKey, shownRows]);
  // Another layout shows the same clips: the row at the top goes along, so the reader stays where they were.
  carry.current = (layout) => { const el = scroller(); if (layout === look.layout || !el || !paged) return;
    keepPlace(placeFor(layout), peekId ? { id: peekId, offset: 60 } : el.scrollTop > 0 ? capture(el) : null); };
  const rows = () => [...(host.current?.querySelectorAll<HTMLElement>("[data-list] [data-id]") ?? [])];
  /** The row of a clip of the list. A row far from the window is not drawn; its part is brought near first. */
  const rowOf = async (index: number): Promise<HTMLElement | null> => {
    const find = () => host.current?.querySelector<HTMLElement>(`[data-list] [data-idx="${index}"]`) ?? null;
    let row = find();
    if (row) return row;
    [...(host.current?.querySelectorAll<HTMLElement>("[data-list] .far") ?? [])].find((part) => Number(part.dataset.from) <= index && index < Number(part.dataset.to))?.scrollIntoView({ block: "center" });
    for (let tries = 0; tries < 40 && !row; tries++) { await new Promise((done) => requestAnimationFrame(() => done(null))); row = find(); }
    return row;
  };
  const at = paged ? list.items.findIndex((item) => item.id === peekId) : -1;
  const step = useCallback(async (by: 1 | -1) => {
    const all = rows();
    const now = peekId ? all.findIndex((el) => el.dataset.id === peekId) : all.indexOf(document.activeElement as HTMLElement);
    let next = all[now + by];
    if (paged) {
      // By the place in the list, not by what happens to be drawn.
      const here = peekId ? list.items.findIndex((item) => item.id === peekId) : Number(all[now]?.dataset.idx ?? -1);
      if (here < 0 && !peekId) next = all[by > 0 ? 0 : -1];
      else {
        if (by > 0 && here + 1 >= list.items.length && list.items.length < list.total) await list.more();
        next = here + by >= 0 ? await rowOf(here + by) ?? undefined : undefined;
      }
    }
    if (!next) { if (by > 0 && now >= 0) say("This is the last clip of the view."); return; }
    next.scrollIntoView({ block: "nearest" });
    if (peekId) { const id = next.dataset.id!; list.keep([id]); page.openPeek(PAGES.clip, { id }); } else next.focus();
  }, [peekId, paged, list, page]);

  /* ---------- selection ---------- */
  const picking = !!params.picking || sel.length > 0;
  const pick = useCallback((card: ClipCard) => { const { sel: now, page: here } = live.current;
    here.setParams({ sel: now.includes(card.id) ? now.filter((id) => id !== card.id) : [...now, card.id], picking: true }); }, []);
  const setRef = useRef(set);
  setRef.current = set;
  const sortBy = useCallback((sort: ClipSort) => setRef.current({ sort }), []);
  const marks = useMemo<Marks>(() => ({ peekId, sel: new Set(sel), picking }), [peekId, sel, picking]);
  const clear = () => page.setParams({ sel: [], picking: false });
  const focused = (): ClipCard | null => {
    const id = (document.activeElement as HTMLElement | null)?.closest<HTMLElement>("[data-id]")?.dataset.id ?? peekId;
    return list.items.find((item) => item.id === id) ?? null;
  };
  const location = useLayout(layout => layout.panes.flatMap(p => p.tabs).find(t => t.id === page.tabId)?.pos);
  const selection = useRef(0);
  useLayoutEffect(() => () => { selection.current++; }, [vaultId, page.tabId, location, params, query, typed]);
  const selectAll = async () => {
    const request = ++selection.current;
    if (!vaultId) return;
    try {
      const ids: string[] = [];
      let cursor: string | null = null;
      do {
        const answer: Awaited<ReturnType<typeof clips.clipsPage>> = await clips.clipsPage({ vaultId, query, cursor, limit: 200 });
        if (request !== selection.current) return;
        ids.push(...answer.items.map((item) => item.id));
        cursor = answer.nextCursor;
      } while (cursor);
      page.setParams({ sel: ids, picking: true });
      say(`${count(ids.length, "clip")} selected.`);
    } catch (error) { failed(error); }
  };
  const bulkDelete = async () => {
    if (!vaultId || !sel.length) return;
    if (sel.length > 20 && !await confirm({ title: `Delete ${sel.length} clips?`, body: "They are kept for 30 days and can be brought back with Undo.", action: "Delete", danger: true })) return;
    const ids = [...sel];
    if (await removeClips(vaultId, ids)) { list.forget(ids, true); clear(); }
  };

  useKeys({
    J: () => void step(1), K: () => void step(-1),
    M: () => { const card = focused(); if (!card) return false; tools.toggleRead(card); },
    E: () => { const card = focused(); if (!card || readOnly) return false; openClip(card.id, { edit: true }); },
    O: () => { const card = focused(); if (!card) return false; tools.menu(card, document.activeElement ?? document.body); },
    X: () => { const card = focused(); if (!card) return false; pick(card); },
    Delete: () => { if (readOnly) return false; if (sel.length) { void bulkDelete(); return; } const card = focused(); if (!card) return false; tools.remove([card]); },
    "/": () => { host.current?.querySelector<HTMLInputElement>(".fsearch input")?.select(); },
    Escape: () => { if (!picking) return false; clear(); },
  });

  /* ---------- saved views ---------- */
  const useView = (id: string) => page.setParams({ view: id, draft: {}, sel: [], picking: false });
  const saveView = async () => {
    if (!vaultId || !current) return;
    try { await viewsApi.viewSave({ vaultId, view: toDraft(current, look) }); touch("views"); page.setParams({ draft: {} }); toast(<>Saved the view <b dir="auto">{current.name}</b>.</>); }
    catch (error) { failed(error); }
  };
  const addView = async (from: Look, suggested: string) => {
    if (!vaultId) return;
    const typedName = await ask({ title: "New view", label: "Name", action: "Create view", initial: suggested, hint: "It keeps the layout, filters, sorting and grouping you see now.",
      check: (value) => !value.trim() ? "Give the view a name." : all.some((view) => view.name.toLowerCase() === value.trim().toLowerCase()) ? "A view with that name is already there." : null });
    if (!typedName?.trim()) return;
    try {
      const made = await viewsApi.viewSave({ vaultId, view: { ...toDraft({ id: "", name: "" } as SavedView, from, typedName.trim()), id: undefined } });
      touch("views"); page.setParams({ view: made.id, draft: {}, sel: [], picking: false }); toast(<>Made the view <b dir="auto">{made.name}</b>.</>);
    } catch (error) { failed(error); }
  };
  // "New view of clips" from the sidebar, the New menu or the palette lands here.
  const startView = useRef(() => {});
  startView.current = () => { if (vaultId && !readOnly && !params.other && saved.data && takeNewView()) void addView(look, "New view"); };
  const viewsReady = !!saved.data;
  useEffect(() => { startView.current(); return onNewView(() => startView.current()); }, [viewsReady, vaultId, readOnly]);
  const viewMenu = (view: SavedView, where: Element | { x: number; y: number }) => {
    if (!vaultId) return;
    const index = all.indexOf(view);
    const order = (to: number) => { const ids = all.map((item) => item.id); ids.splice(index, 1); ids.splice(to, 0, view.id);
      viewsApi.viewsOrder({ vaultId, kind: "clips", ids }).then(() => touch("views"), failed); };
    openMenu(where, [
      { label: "Rename", icon: "edit", keys: "F2", run: () => void ask({ title: "Rename view", label: "Name", action: "Rename", initial: view.name }).then((next) => {
        if (next?.trim() && next.trim() !== view.name) viewsApi.viewSave({ vaultId, view: toDraft(view, lookOf(view), next.trim()) }).then(() => touch("views"), failed); }) },
      { label: "Duplicate", icon: "copy", run: () => void addView(view.id === current?.id ? look : lookOf(view), view.name + " copy") },
      { label: "Move left", icon: "chevL", disabled: index <= 0, run: () => order(index - 1) },
      { label: "Move right", icon: "chevR", disabled: index >= all.length - 1, run: () => order(index + 1) },
      "-", { label: "Delete view", icon: "trash", danger: true, disabled: all.length <= 1 || view.id === ALL_CLIPS, run: () => void confirm({ title: `Delete the view ${view.name}?`, body: "Only the view goes. No clip is touched.", action: "Delete view", danger: true })
        .then((yes) => { if (yes) viewsApi.viewDelete({ vaultId, id: view.id }).then(() => { touch("views"); if (view.id === current?.id) page.setParams({ view: undefined, draft: {}, sel: [], picking: false }); toast(<>Deleted the view <b dir="auto">{view.name}</b>.</>); }, failed); }) },
    ], { label: view.name });
  };

  /* ---------- menus of the tool row ---------- */
  const filterMenu = (button: HTMLElement) => openMenu(button, [
    { head: "Category" }, { label: "Any category", checked: look.categoryId === undefined, run: () => set({ categoryId: ANY }) },
    ...tools.cats.list.map((cat): MenuItem => ({ label: cat.name, swatch: tools.cats.tone(cat.id), checked: look.categoryId === cat.id, run: () => set({ categoryId: cat.id }) })),
    { label: "No category yet", checked: look.categoryId === null, run: () => set({ categoryId: null }) },
    "-", { head: "Show only" },
    { label: "Waiting to be filed", checked: look.flag === "to_file", run: () => set({ flag: look.flag === "to_file" ? null : "to_file" }) },
    { label: "Notes written here", checked: look.flag === "own_notes", run: () => set({ flag: look.flag === "own_notes" ? null : "own_notes" }) },
    "-", { head: "Tag" }, { label: "Any tag", checked: !look.tag, run: () => set({ tag: null }) },
    ...tags.slice(0, 40).map((tag): MenuItem => ({ label: `#${tag.tag}  (${tag.clips})`, checked: look.tag === tag.tag, run: () => set({ tag: tag.tag }) })),
  ], { label: "Filter" });
  const sortMenu = (button: HTMLElement) => openMenu(button, SORTS.map(([id, label]): MenuItem => ({ label, checked: look.sort === id, run: () => set({ sort: id }) })), { label: "Sort" });
  const layoutMenu = (button: HTMLElement) => openMenu(button, [
    { head: "Layout" }, ...(Object.keys(LAYOUT_NAMES) as ClipLayout[]).map((id): MenuItem => ({ label: LAYOUT_NAMES[id], icon: LAYOUT_ICON[id], checked: look.layout === id, run: () => set({ layout: id }) })),
    "-", { head: "Board columns" }, ...GROUPS.map(([id, label]): MenuItem => ({ label, checked: (look.group === "none" ? "folder" : look.group) === id && look.layout === "board", run: () => set({ group: id, layout: "board" }) })),
    "-", { head: "Table columns" }, ...COLUMNS.map(([id, label]): MenuItem => ({ label, checked: !look.hide.includes(id), keep: true,
      run: () => set({ hide: look.hide.includes(id) ? look.hide.filter((column) => column !== id) : [...look.hide, id], layout: look.layout }) })),
  ], { label: "Layout and grouping" });
  const canvasMenu = (button: HTMLElement) => {
    if (!vaultId) return;
    const ids = [...sel];
    openMenu(button, [{ head: `Add ${count(ids.length, "clip")} to` }, ...canvases.filter((item) => !item.generated).map((item): MenuItem => ({ label: item.name, icon: "canvas", run: () => {
      addClipsToCanvas(vaultId, item.id, ids).then((added) => { touch("canvases", "home"); clear();
        toast(<>Added {count(added, "clip")} to <b dir="auto">{item.name}</b>.</>, { action: ["Open canvas", () => shell.open(PAGES.canvas, { id: item.id })] }); }, failed); } })),
    { label: "New canvas…", icon: "plus", run: () => void newCanvas(vaultId, { clipIds: ids }).then(clear) }], { label: "Add to canvas" });
  };

  if (!vaultId) return <div className="content lib"><Crumb><Icon name="clip" size={14} /><b>Clips</b></Crumb><Closed /></div>;
  const crumb = <Crumb><Icon name="clip" size={14} />{folder || params.other ? <button type="button" onClick={() => page.go({ ...libraryDefaults, view: params.view })}>Clips</button> : <b>Clips</b>}
    {folder && <><Icon name="chevR" size={12} /><b dir="auto">{folderLabel(folder)}</b></>}
    {params.other ? <><Icon name="chevR" size={12} /><b>Other notes</b></> : current && <><Icon name="chevR" size={12} /><span dir="auto">{current.name}</span></>}</Crumb>;
  if (folder && closed) return <div className="content lib">{crumb}<UnlockCard key={folder} vaultId={vaultId} path={folder}/></div>;
  if (params.other) return <div className="content lib">{crumb}<OtherNotes /></div>;

  const shown = paged ? list.items.length : total;

  const anyFilter = look.categoryId !== undefined || !!look.tag || !!look.flag;
  const body = () => {
    if (saved.error && !saved.data) return <ErrorState message={saved.error.message} detail={saved.error.code} onRetry={saved.reload} />;
    const source = paged ? list : head;
    if (source.error && !source.items.length) return <ErrorState title="Your clips could not be read" message={source.error.message} detail={source.error.code} onRetry={source.reload} />;
    if (source.loading || !saved.data) return look.layout === "cards" || !saved.data ? <LoadingCards count={8} label="Reading your clips" /> : <div className="scroll"><LoadingRows count={10} label="Reading your clips" /></div>;
    if (!total) return <Nothing look={look} query={query} counts={counts} folder={folder} search={params.q ?? ""} readOnly={readOnly}
      onAll={() => set({ status: "all" })} onClear={() => { setTyped(""); page.setParams({ draft: redraft(base, {}, { status: "all" }, settings?.clipsUnreadOnly), q: "", sel: [], picking: false }); }} onNote={() => void newNote(vaultId, folder)} />;
    if (look.layout === "board") return <div className="scroll" data-list><Board query={query} by={look.group === "none" ? "folder" : look.group} tools={tools} pictures={pictures} now={now}
      peekId={peekId} sel={marks.sel} picking={picking} onPick={pick} /></div>;
    return <InfiniteList keepKey={`clips:${page.tabId}:${folder ?? ""}:${current?.id ?? ""}:${look.layout}`} shown={list.items.length} total={list.total} noun="clips" onMore={list.more} busy={list.busy}
      problem={list.moreProblem} label={title}>
      {look.layout === "table" ? <TableView items={list.items} total={list.total} look={tableLook} tools={tools} marks={marks} onPick={pick} onSort={sortBy} at={startAt} />
        : look.layout === "timeline" ? <Timeline items={list.items} query={query} tools={tools} marks={marks} onPick={pick} pictures={pictures} now={now} at={startAt} />
          : <CardGrid items={list.items} tools={tools} marks={marks} pictures={pictures} onPick={pick} now={now} at={startAt} />}
    </InfiniteList>;
  };

  return <div className="content lib" ref={host}>{crumb}
    <PageActions>{!readOnly && <IconButton icon="folderPlus" label={folder ? "New folder here" : "New folder"} onClick={() => void newFolder(vaultId, folder ?? "").then((made) => { if (made) openLibrary({ folder: made, view: params.view }); })} />}
      {!readOnly && <IconButton icon="canvas" label={folder ? "Make a canvas of this folder" : "Open the whole library canvas"}
        onClick={() => folder ? void newCanvas(vaultId, { folder }) : shell.open(PAGES.canvas, {})} />}</PageActions>
    <div className="base-h"><h1 dir="auto">{title}{folder && parentOf(folder) && <small dir="auto"> in {folderLabel(parentOf(folder))}</small>}</h1>
      <div className="vtabs" role="tablist" aria-label="Saved views" onKeyDown={(event) => {
        const stepBy = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : 0;
        if (!stepBy || !current) return;
        const next = all[(all.indexOf(current) + stepBy + all.length) % all.length];
        if (next) { event.preventDefault(); useView(next.id); requestAnimationFrame(() => host.current?.querySelector<HTMLElement>('.vtab[aria-selected="true"]')?.focus()); }
      }}>
        {all.map((view) => <button key={view.id} type="button" className="vtab" role="tab" aria-selected={view.id === current?.id} tabIndex={view.id === current?.id ? 0 : -1}
          onClick={() => useView(view.id)} onContextMenu={(event) => { event.preventDefault(); if (!readOnly) viewMenu(view, { x: event.clientX, y: event.clientY }); }}
          onKeyDown={(event) => { if (readOnly) return; if (event.key === "F2" || event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey)) { event.preventDefault(); viewMenu(view, event.currentTarget); } }}>
          <Icon name={LAYOUT_ICON[view.id === current?.id ? look.layout : lookOf(view).layout]} size={14} /><span dir="auto">{view.name}</span></button>)}
        {!readOnly && saved.data && <IconButton icon="plus" label="New view from what you see now" onClick={() => void addView(look, "New view")} />}
      </div></div>
    <div className="base-f">
      <div className="seg" role="group" aria-label="Show">{(["unread", "read", "all"] as const).map((id) => <button key={id} type="button" aria-pressed={look.status === id} onClick={() => set({ status: id })}>
        {id === "unread" ? "Unread" : id === "read" ? "Read" : "All"} {counts && <span className="muted">{counts[id].toLocaleString("en")}</span>}</button>)}</div>
      {look.categoryId !== undefined && <button type="button" className={"chip cat cat-" + tools.cats.tone(look.categoryId)} aria-label="Remove the category filter" onClick={() => set({ categoryId: ANY })}>
        <span dir="auto">{tools.cats.name(look.categoryId)}</span><Icon name="x" size={11} /></button>}
      {look.tag && <button type="button" className="chip on" aria-label="Remove the tag filter" onClick={() => set({ tag: null })}><span dir="auto">#{look.tag}</span><Icon name="x" size={11} /></button>}
      {look.flag && <button type="button" className="chip on" aria-label="Remove this filter" onClick={() => set({ flag: null })}>{look.flag === "to_file" ? "Waiting to be filed" : "Notes written here"}<Icon name="x" size={11} /></button>}
      <Field className="fsearch" icon="search" label="Search in this list" placeholder={folder ? "Search in this folder" : "Search in these clips"} autoComplete="off" value={typed}
        onChange={(event) => setTyped(event.target.value)} onKeyDown={(event) => { if (event.key === "Escape" && typed) { event.stopPropagation(); setTyped(""); } }} />
      <button type="button" className={"tool" + (anyFilter ? " on" : "")} aria-label="Filter" aria-haspopup="menu" onClick={(event) => filterMenu(event.currentTarget)}><Icon name="filter" /><span className="tlb">Filter</span></button>
      <button type="button" className="tool" aria-label={"Sort: " + (SORTS.find(([id]) => id === look.sort)?.[1] ?? "")} aria-haspopup="menu" onClick={(event) => sortMenu(event.currentTarget)}>
        <Icon name="sort" /><span className="tlb">{SORTS.find(([id]) => id === look.sort)?.[2] ?? "Sort"}</span></button>
      <button type="button" className="tool" aria-label={"Layout and grouping: " + LAYOUT_NAMES[look.layout]} aria-haspopup="menu" onClick={(event) => layoutMenu(event.currentTarget)}>
        <Icon name={LAYOUT_ICON[look.layout]} /><span className="tlb">{LAYOUT_NAMES[look.layout]}</span></button>
      {appSettings.pictures !== false && <IconButton icon="image" label={look.pictures ? "Hide pictures" : "Show pictures"} aria-pressed={look.pictures} onClick={() => set({ pictures: !look.pictures })} />}
      <span className="sp" />
      {isChanged(draft) && current && !readOnly && <span className="dirty">Changed<Button size="sm" onClick={() => void saveView()}>Save view</Button>
        <Button size="sm" kind="quiet" onClick={() => page.setParams({ draft: {}, sel: [], picking: false })}>Reset</Button></span>}
      <span className="count" data-tip="Loaded so far, of everything in this view">{shown.toLocaleString("en")} of {total.toLocaleString("en")}</span>
      <IconButton icon="checks" label={picking ? "Stop selecting" : "Select several"} on={picking} aria-pressed={picking} onClick={() => picking ? clear() : page.setParams({ picking: true })} />
    </div>
    {readOnly && <Banner title="This vault can only be read">Clips cannot be moved, edited or deleted until writing to its folder works again.</Banner>}
    {picking && <div className="selbar" role="toolbar" aria-label="Selected clips"><b role="status">{sel.length ? `${sel.length.toLocaleString("en")} selected` : "Tick the clips you want"}</b>
      {!readOnly && <Button size="sm" icon="arrow" disabled={!sel.length} aria-haspopup="menu" onClick={(event) => moveMenu(event.currentTarget, vaultId, tree, sel, sel.length === 1 ? list.items.find(item => item.id === sel[0])?.folder ?? null : null)}>Move to…</Button>}
      <Button size="sm" icon="check" disabled={!sel.length} aria-haspopup="menu" onClick={(event) => openMenu(event.currentTarget, [
        { label: "Mark as read", icon: "check", run: () => void markClips(vaultId, sel, true) }, { label: "Mark as unread", icon: "eye", run: () => void markClips(vaultId, sel, false) }])}>Mark…</Button>
      {sel.length > 0 && exports(vaultId, sel).length > 0 && <Button size="sm" icon="pdf" aria-haspopup="menu" onClick={(event) => openMenu(event.currentTarget, exports(vaultId, sel), { label: "Save as" })}>Save as…</Button>}
      {!readOnly && <Button size="sm" icon="canvas" disabled={!sel.length} aria-haspopup="menu" onClick={(event) => canvasMenu(event.currentTarget)}>Add to canvas</Button>}
      {!readOnly && <Button size="sm" kind="danger" icon="trash" disabled={!sel.length} onClick={() => void bulkDelete()}>Delete</Button>}
      <span className="grow" />{sel.length < total && <Button size="sm" kind="quiet" onClick={() => void selectAll()}>Select all {total.toLocaleString("en")}</Button>}
      <Button size="sm" kind="quiet" onClick={clear}>{sel.length ? "Clear" : "Done"}</Button></div>}
    {folder && <ArrivalRows path={folder} />}
    {body()}
    {peekId && <PeekNav index={paged ? at : rows().findIndex((el) => el.dataset.id === peekId)} total={paged ? list.total : rows().length} onStep={(by) => void step(by)} />}
    <StatusItem>{listCount(shown, total, "clips")}</StatusItem>
    <RightPanel id="props"><h3>This view</h3>{[["Name", current?.name ?? "All clips"], ["Folder", folder ? folderLabel(folder) : "Every folder"], ["Layout", LAYOUT_NAMES[look.layout]],
      ["Shows", look.status === "all" ? "read and unread" : look.status], ["Sorted", (SORTS.find(([id]) => id === look.sort)?.[1] ?? "").toLowerCase()],
      ["Grouped", look.layout === "board" ? "by " + (GROUPS.find(([id]) => id === (look.group === "none" ? "folder" : look.group))?.[1] ?? "folder").toLowerCase() : look.layout === "timeline" ? "by day saved" : "no"],
      ["Items", total.toLocaleString("en")]].map(([k, v]) => <div className="rprop" key={k}><span className="k">{k}</span><span className="v" dir="auto">{v}</span></div>)}
      <div className="empty-s">Open a clip to see its properties, outline and links.</div></RightPanel>
  </div>;
}

function Nothing({ look, query, counts, folder, search, readOnly, onAll, onClear, onNote }: {
  look: Look; query: ClipQuery; counts: { unread: number; read: number; all: number } | null; folder: string | null; search: string; readOnly: boolean;
  onAll: () => void; onClear: () => void; onNote: () => void;
}) {
  void query;
  if (search.trim()) return <EmptyState icon="search" title={`No clip here matches "${search.trim()}"`} actions={<Button onClick={onClear}>Clear the search and filters</Button>}>
    The search looks at titles, first lines and tags of {folder ? "this folder" : "these clips"}. All the words must be there.</EmptyState>;
  if (look.status === "unread" && counts && counts.all > 0) return <EmptyState icon="check" title="You are all caught up" actions={<Button onClick={onAll}>Show read too</Button>}>
    Nothing unread here. {count(counts.all, "read clip")} {counts.all === 1 ? "is" : "are"} still in this view.</EmptyState>;
  if (look.flag === "to_file") return <EmptyState icon="check" title="Everything is filed">New clips with a suggested category show up here until you accept or change it.</EmptyState>;
  if (look.categoryId !== undefined || look.tag || look.flag || look.status !== "all") return <EmptyState icon="filter" title="Nothing fits these filters" actions={<Button onClick={onClear}>Clear filters</Button>}>
    No clip {folder ? "in this folder" : "in this vault"} has all of them.</EmptyState>;
  return <EmptyState icon="folder" title={folder ? "This folder is empty" : "No clips yet"} actions={!readOnly && <Button icon="edit" onClick={onNote}>New note</Button>}>
    Clip a page from your browser, {folder ? "or drag clips here from another folder." : "or write a note of your own."}</EmptyState>;
}
