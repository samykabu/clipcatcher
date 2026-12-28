// What is open in the window: panes, their tabs, each tab's history, and the sizes of the sidebars.
// Plain data and pure functions, so it can be kept per vault and tested without a browser.

/** One place a tab can show: a registered page and its parameters. Must survive JSON. */
export interface Loc { view: string; params: Record<string, unknown>; /** A second page in the wide side page. */ peek?: Loc | null }
export interface Tab { id: string; pinned: boolean; hist: Loc[]; pos: number; /** Last known title, shown until the page sets it again. */ title?: string }
export interface Pane { tabs: Tab[]; active: string; stacked: boolean }
export interface Side { open: boolean; w: number; panel: string }
export interface Layout {
  v: 1; panes: Pane[]; /** The pane that has the focus. */ cur: number; splitDir: "row" | "col"; ratio: number;
  left: Side; right: Side; /** Width of the side page, in percent of its pane. */ peekW: number;
  /** Open and closed things by key: tree folders, sidebar sections. Missing means the part's own default. */
  open: Record<string, boolean>; seq: number;
}

export const NEW_TAB = "shell.new";
export const LIMITS = { left: [200, 440], right: [220, 440], ratio: [0.25, 0.75], peek: [30, 78], history: 50 } as const;
const clamp = (value: number, [low, high]: readonly [number, number]) => Math.max(low, Math.min(high, value));
export const loc = (view: string, params: Record<string, unknown> = {}): Loc => ({ view, params });

function addTab(layout: Layout, where: Loc, pinned = false): [Layout, Tab] {
  const tab: Tab = { id: "t" + (layout.seq + 1), pinned, hist: [where], pos: 0 };
  return [{ ...layout, seq: layout.seq + 1 }, tab];
}
/** The layout a vault starts with. The first of the given home pages is pinned. */
export function defaultLayout(home?: Loc[]): Layout {
  const pin = !!home?.length;
  home = pin ? home! : [loc(NEW_TAB)];
  let layout: Layout = { v: 1, panes: [], cur: 0, splitDir: "row", ratio: 0.5, left: { open: true, w: 268, panel: "lib" },
    right: { open: false, w: 288, panel: "" }, peekW: 58, open: {}, seq: 0 };
  const tabs: Tab[] = [];
  home.forEach((where, i) => { const [next, tab] = addTab(layout, where, i === 0 && pin); layout = next; tabs.push(tab); });
  return { ...layout, panes: [{ tabs, active: tabs[0]!.id, stacked: false }] };
}

export const curPane = (layout: Layout): Pane => layout.panes[layout.cur] ?? layout.panes[0]!;
export const activeTab = (pane: Pane): Tab => pane.tabs.find((tab) => tab.id === pane.active) ?? pane.tabs[0]!;
export const curTab = (layout: Layout): Tab => activeTab(curPane(layout));
export const locOf = (tab: Tab): Loc => tab.hist[tab.pos] ?? tab.hist[0]!;
export const curLoc = (layout: Layout): Loc => locOf(curTab(layout));
export const canBack = (tab: Tab) => tab.pos > 0;
export const canForward = (tab: Tab) => tab.pos < tab.hist.length - 1;
export function findTab(layout: Layout, id: string): [number, Tab] | null {
  for (let i = 0; i < layout.panes.length; i++) { const tab = layout.panes[i]!.tabs.find((item) => item.id === id); if (tab) return [i, tab]; }
  return null;
}
/** Stable comparison of parameters, whatever the order of their keys. */
export function sameParams(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  const ka = Object.keys(a as object).filter((k) => (a as Record<string, unknown>)[k] !== undefined);
  const kb = Object.keys(b as object).filter((k) => (b as Record<string, unknown>)[k] !== undefined);
  return ka.length === kb.length && ka.every((k) => sameParams((a as Record<string, unknown>)[k], (b as Record<string, unknown>)[k]));
}
export const sameLoc = (a: Loc, b: Loc): boolean => a.view === b.view && sameParams(a.params, b.params) && (a.peek ? !!b.peek && sameLoc(a.peek, b.peek) : !b.peek);

const withPane = (layout: Layout, index: number, change: (pane: Pane) => Pane): Layout =>
  ({ ...layout, panes: layout.panes.map((pane, i) => i === index ? change(pane) : pane) });
function withTab(layout: Layout, id: string, change: (tab: Tab) => Tab): Layout {
  const hit = findTab(layout, id);
  if (!hit) return layout;
  const next = change(hit[1]);
  // Nothing changed: the same object goes back, so nothing is drawn or saved again.
  return next === hit[1] ? layout : withPane(layout, hit[0], (pane) => ({ ...pane, tabs: pane.tabs.map((tab) => tab === hit[1] ? next : tab) }));
}
const push = (tab: Tab, where: Loc): Tab => {
  const hist = [...tab.hist.slice(0, tab.pos + 1), where].slice(-LIMITS.history);
  return { ...tab, hist, pos: hist.length - 1, title: undefined };
};

/** A new tab in the focused pane, shown at once. */
export function openTab(layout: Layout, where: Loc, options: { background?: boolean } = {}): Layout {
  const [next, tab] = addTab(layout, where);
  return withPane(next, next.cur, (pane) => ({ ...pane, tabs: [...pane.tabs, tab], active: options.background ? pane.active : tab.id }));
}
/** Go somewhere in the focused tab, as a new step of its history. A pinned tab stays; the place opens beside it. */
export function navigate(layout: Layout, where: Loc, tabId = curTab(layout).id): Layout {
  const hit = findTab(layout, tabId);
  if (!hit) return openTab(layout, where);
  const [, tab] = hit;
  if (tab.pinned) return openTab(layout, where);
  if (sameLoc(locOf(tab), where)) return layout;
  // The empty "new tab" page is not a step worth going back to.
  if (tab.hist.length === 1 && locOf(tab).view === NEW_TAB) return withTab(layout, tabId, (item) => ({ ...item, hist: [where], pos: 0, title: undefined }));
  return withTab(layout, tabId, (item) => push(item, where));
}
/** Change the current step without adding one: filters, the selected row, anything "back" should not undo. */
export function replaceLoc(layout: Layout, tabId: string, where: Loc): Layout {
  return withTab(layout, tabId, (tab) => sameLoc(locOf(tab), where) ? tab : { ...tab, hist: tab.hist.map((item, i) => i === tab.pos ? where : item) });
}
export function focusTab(layout: Layout, pane: number, id: string): Layout {
  if (!layout.panes[pane]?.tabs.some((tab) => tab.id === id)) return layout;
  return withPane({ ...layout, cur: pane }, pane, (item) => ({ ...item, active: id }));
}
/**
 * Show a place, reusing a tab that already shows the same thing. `match` says what "the same" is; a tab
 * that is in front in its pane wins over one that is behind. When the tab shows the thing with other
 * parameters, the new ones become a step in its history.
 */
export function show(layout: Layout, where: Loc, match: (open: Loc) => boolean): Layout {
  let hit: [number, Tab] | null = null;
  for (const front of [true, false]) for (let i = 0; i < layout.panes.length && !hit; i++) {
    const pane = layout.panes[i]!;
    const tab = front ? (match(locOf(activeTab(pane))) ? activeTab(pane) : undefined) : pane.tabs.find((item) => match(locOf(item)));
    if (tab) hit = [i, tab];
  }
  if (!hit) {
    const here = curTab(layout);
    return here.hist.length === 1 && locOf(here).view === NEW_TAB && !here.pinned ? navigate(layout, where) : openTab(layout, where);
  }
  const [pane, tab] = hit;
  const focused = focusTab(layout, pane, tab.id);
  if (sameLoc(locOf(tab), where)) return focused;
  // A pinned tab may still move within its own page.
  return withTab(focused, tab.id, (item) => push(item, where));
}
export const back = (layout: Layout, tabId = curTab(layout).id) => withTab(layout, tabId, (tab) => canBack(tab) ? { ...tab, pos: tab.pos - 1, title: undefined } : tab);
export const forward = (layout: Layout, tabId = curTab(layout).id) => withTab(layout, tabId, (tab) => canForward(tab) ? { ...tab, pos: tab.pos + 1, title: undefined } : tab);

/** Close a tab. The window never ends without one: the last tab makes way for the "new tab" page. */
export function closeTab(layout: Layout, id: string): Layout {
  const hit = findTab(layout, id);
  if (!hit) return layout;
  const [index] = hit, pane = layout.panes[index]!, at = pane.tabs.findIndex((tab) => tab.id === id);
  const tabs = pane.tabs.filter((tab) => tab.id !== id);
  if (tabs.length) return withPane(layout, index, (item) => ({ ...item, tabs, active: item.active === id ? (tabs[at] ?? tabs[at - 1])!.id : item.active }));
  if (layout.panes.length > 1) return { ...layout, panes: layout.panes.filter((_, i) => i !== index), cur: 0 };
  const [next, tab] = addTab(layout, loc(NEW_TAB));
  return withPane(next, index, (item) => ({ ...item, tabs: [tab], active: tab.id }));
}
/** Close every tab of the pane except this one and the pinned ones. */
export function closeOthers(layout: Layout, id: string): Layout {
  const hit = findTab(layout, id);
  if (!hit) return layout;
  return withPane(layout, hit[0], (pane) => ({ ...pane, tabs: pane.tabs.filter((tab) => tab.id === id || tab.pinned), active: id }));
}
/** Pinned tabs sit first, keep a short title and cannot be closed by accident. */
export function togglePin(layout: Layout, id: string): Layout {
  const hit = findTab(layout, id);
  if (!hit) return layout;
  return withPane(layout, hit[0], (pane) => {
    const tabs = pane.tabs.map((tab) => tab.id === id ? { ...tab, pinned: !tab.pinned } : tab);
    return { ...pane, tabs: [...tabs.filter((tab) => tab.pinned), ...tabs.filter((tab) => !tab.pinned)] };
  });
}
/** Move a tab before another one, or to the end; within its pane or into the other. Pinned tabs stay in front. */
export function moveTab(layout: Layout, id: string, toPane: number, beforeId: string | null): Layout {
  const hit = findTab(layout, id);
  if (!hit || !layout.panes[toPane] || beforeId === id) return layout;
  const [from, tab] = hit;
  let panes = layout.panes.map((pane, i) => i === from ? { ...pane, tabs: pane.tabs.filter((item) => item.id !== id) } : pane);
  panes = panes.map((pane, i) => {
    if (i !== toPane) return pane;
    const at = beforeId === null ? -1 : pane.tabs.findIndex((item) => item.id === beforeId);
    const tabs = [...pane.tabs];
    tabs.splice(at < 0 ? tabs.length : at, 0, tab);
    return { ...pane, tabs: [...tabs.filter((item) => item.pinned), ...tabs.filter((item) => !item.pinned)], active: id };
  });
  let cur = toPane;
  if (!panes[from]!.tabs.length) { panes = panes.filter((_, i) => i !== from); cur = 0; }
  else if (from !== toPane) panes = panes.map((pane, i) => i === from && pane.active === id ? { ...pane, active: pane.tabs[0]!.id } : pane);
  return { ...layout, panes, cur };
}
/** Move a tab one place left or right with the keyboard. */
export function nudgeTab(layout: Layout, id: string, step: -1 | 1): Layout {
  const hit = findTab(layout, id);
  if (!hit) return layout;
  const tabs = layout.panes[hit[0]]!.tabs, at = tabs.findIndex((tab) => tab.id === id), to = at + step;
  if (to < 0 || to >= tabs.length || tabs[to]!.pinned !== tabs[at]!.pinned) return layout;
  const next = [...tabs];
  [next[at], next[to]] = [next[to]!, next[at]!];
  return withPane(layout, hit[0], (pane) => ({ ...pane, tabs: next }));
}
/**
 * With one pane: open a second one beside ("row") or below ("col") that shows the same place.
 * With two: send the focused tab over to the other pane. Returns the same layout when it is the pane's only tab.
 */
export function split(layout: Layout, dir: "row" | "col" = "row"): Layout {
  if (layout.panes.length > 1) {
    const pane = curPane(layout);
    if (pane.tabs.length < 2) return layout;
    return moveTab(layout, pane.active, 1 - layout.cur, null);
  }
  const [next, tab] = addTab(layout, JSON.parse(JSON.stringify(curLoc(layout))) as Loc);
  return { ...next, splitDir: dir, panes: [...next.panes, { tabs: [tab], active: tab.id, stacked: false }], cur: 1 };
}
/** Close the focused pane; its tabs join the other one. */
export function closePane(layout: Layout): Layout {
  if (layout.panes.length < 2) return layout;
  const gone = curPane(layout), keep = layout.panes[1 - layout.cur]!;
  const tabs = [...keep.tabs, ...gone.tabs];
  return { ...layout, cur: 0, panes: [{ ...keep, tabs: [...tabs.filter((tab) => tab.pinned), ...tabs.filter((tab) => !tab.pinned)] }] };
}
export const toggleStack = (layout: Layout, pane = layout.cur) => withPane(layout, pane, (item) => ({ ...item, stacked: !item.stacked }));
export function cycleTab(layout: Layout, step: 1 | -1): Layout {
  const pane = curPane(layout), at = pane.tabs.findIndex((tab) => tab.id === pane.active);
  return focusTab(layout, layout.cur, pane.tabs[(at + step + pane.tabs.length) % pane.tabs.length]!.id);
}
export const setRatio = (layout: Layout, ratio: number): Layout => ({ ...layout, ratio: clamp(ratio, LIMITS.ratio) });
export const setPeekWidth = (layout: Layout, percent: number): Layout => ({ ...layout, peekW: clamp(percent, LIMITS.peek) });
export function setSide(layout: Layout, side: "left" | "right", change: Partial<Side>): Layout {
  const next = { ...layout[side], ...change };
  return { ...layout, [side]: { ...next, w: clamp(next.w, LIMITS[side]) } };
}
export const setOpen = (layout: Layout, key: string, open: boolean): Layout => layout.open[key] === open ? layout : { ...layout, open: { ...layout.open, [key]: open } };
export const setTitle = (layout: Layout, id: string, title: string): Layout => findTab(layout, id)?.[1].title === title ? layout : withTab(layout, id, (tab) => ({ ...tab, title }));
/** Open, change or close (null) the side page of a tab. It is part of the current step, not a new one. */
export function setPeek(layout: Layout, tabId: string, peek: Loc | null): Layout {
  const hit = findTab(layout, tabId);
  if (!hit) return layout;
  const { peek: _old, ...rest } = locOf(hit[1]);
  return replaceLoc(layout, tabId, peek ? { ...rest, peek } : rest);
}
/** The side page becomes a tab of its own, and closes where it was. */
export function peekToTab(layout: Layout, tabId: string, match: (open: Loc) => boolean): Layout {
  const peek = findTab(layout, tabId)?.[1] && locOf(findTab(layout, tabId)![1]).peek;
  if (!peek) return layout;
  return show(setPeek(layout, tabId, null), peek, match);
}

/** Make kept data safe to use: unknown pages go, numbers are brought into range. Returns null when nothing usable is left. */
export function restore(raw: unknown, known: (view: string) => boolean): Layout | null {
  if (typeof raw !== "object" || raw === null || (raw as Layout).v !== 1 || !Array.isArray((raw as Layout).panes)) return null;
  const from = raw as Layout, base = defaultLayout();
  const cleanLoc = (value: unknown): Loc | null => {
    if (typeof value !== "object" || value === null) return null;
    const item = value as Loc;
    if (typeof item.view !== "string" || !known(item.view) || typeof item.params !== "object" || item.params === null) return null;
    const peek = item.peek ? cleanLoc(item.peek) : null;
    // A restored tab must never arm a bulk action from a previous session.
    const params = item.view === "clips.library" ? { ...item.params, sel: [], picking: false } : item.params;
    return peek ? { view: item.view, params, peek } : { view: item.view, params };
  };
  const ids = new Set<string>();
  let seq = Number.isSafeInteger(from.seq) && from.seq > 0 ? from.seq : 0;
  // New ids must not meet kept ones, whatever the kept counter says.
  for (const pane of from.panes) for (const tab of Array.isArray(pane?.tabs) ? pane.tabs : []) { const n = /^t(\d+)$/.exec(String(tab?.id)); if (n) seq = Math.max(seq, Number(n[1])); }
  const panes: Pane[] = [];
  for (const pane of from.panes.slice(0, 2)) {
    if (typeof pane !== "object" || pane === null || !Array.isArray(pane.tabs)) continue;
    const tabs: Tab[] = [];
    for (const tab of pane.tabs) {
      if (typeof tab !== "object" || tab === null || !Array.isArray(tab.hist)) continue;
      const pos = Number.isSafeInteger(tab.pos) ? tab.pos : 0;
      const kept = tab.hist.map(cleanLoc);
      const hist = kept.filter((item): item is Loc => !!item).slice(-LIMITS.history);
      if (!hist.length) continue;
      // Stay on the same step when it survived; otherwise on the last one.
      const at = kept[pos] ? hist.indexOf(kept[pos]!) : -1;
      const id = typeof tab.id === "string" && !ids.has(tab.id) ? tab.id : "t" + ++seq;
      ids.add(id);
      tabs.push({ id, pinned: tab.pinned === true, hist, pos: at >= 0 ? at : hist.length - 1, ...(typeof tab.title === "string" && at >= 0 ? { title: tab.title.slice(0, 300) } : {}) });
    }
    if (!tabs.length) continue;
    const sorted = [...tabs.filter((tab) => tab.pinned), ...tabs.filter((tab) => !tab.pinned)];
    panes.push({ tabs: sorted, active: sorted.some((tab) => tab.id === pane.active) ? pane.active : sorted[0]!.id, stacked: pane.stacked === true });
  }
  if (!panes.length) return null;
  const side = (value: unknown, fallback: Side, limits: readonly [number, number]): Side => {
    const item = (typeof value === "object" && value !== null ? value : {}) as Partial<Side>;
    return { open: typeof item.open === "boolean" ? item.open : fallback.open, w: clamp(Number.isFinite(item.w) ? item.w! : fallback.w, limits),
      panel: typeof item.panel === "string" ? item.panel : fallback.panel };
  };
  const open: Record<string, boolean> = {};
  if (typeof from.open === "object" && from.open !== null) for (const [key, value] of Object.entries(from.open).slice(0, 2000)) if (typeof value === "boolean") open[key] = value;
  return { v: 1, panes, cur: from.cur === 1 && panes.length > 1 ? 1 : 0, splitDir: from.splitDir === "col" ? "col" : "row",
    ratio: clamp(Number.isFinite(from.ratio) ? from.ratio : 0.5, LIMITS.ratio), left: side(from.left, base.left, LIMITS.left), right: side(from.right, base.right, LIMITS.right),
    peekW: clamp(Number.isFinite(from.peekW) ? from.peekW : 58, LIMITS.peek), open, seq };
}

/**
 * The layout without the places `keep` says no to (it answers null), and with the others as it returns
 * them. A step that goes takes its place in the tab's history with it; the tab then stands on the step
 * before it. A tab left without a step closes, and the tab that was in front falls back to its neighbour.
 * A side page that goes only closes. Nothing else is touched; the same object comes back when nothing went.
 */
export function without(layout: Layout, keep: (where: Loc) => Loc | null): Layout {
  let changed = false;
  const clean = (where: Loc): Loc | null => {
    const main = keep({ view: where.view, params: where.params });
    if (!main) { changed = true; return null; }
    const peek = where.peek ? keep(where.peek) : null;
    if (main.params !== where.params || (where.peek ?? null) !== peek) changed = true;
    else return where;
    return peek ? { view: main.view, params: main.params, peek } : { view: main.view, params: main.params };
  };
  const panes: Pane[] = [];
  let cur = layout.cur;
  layout.panes.forEach((pane, index) => {
    const tabs: Tab[] = [];
    let active = pane.active, lost = -1;
    pane.tabs.forEach((tab) => {
      const kept = tab.hist.map(clean);
      const hist = kept.filter((item): item is Loc => !!item);
      if (!hist.length) { if (tab.id === pane.active) lost = tabs.length; return; }
      if (hist.length === tab.hist.length && hist.every((item, i) => item === tab.hist[i])) { tabs.push(tab); return; }
      // The step in front, or the nearest one before it that stayed, or the first that did.
      let pos = -1;
      for (let i = tab.pos; i >= 0 && pos < 0; i--) if (kept[i]) pos = hist.indexOf(kept[i]!);
      const moved = !kept[tab.pos];
      tabs.push({ ...tab, hist, pos: Math.max(0, pos), ...(moved ? { title: undefined } : {}) });
    });
    if (!tabs.length) { if (index <= layout.cur && cur > 0) cur -= 1; return; }
    if (lost >= 0) active = (tabs[lost] ?? tabs[lost - 1] ?? tabs[0])!.id;
    panes.push(active === pane.active && tabs.length === pane.tabs.length && tabs.every((tab, i) => tab === pane.tabs[i]) ? pane : { ...pane, tabs, active });
  });
  if (!changed) return layout;
  if (!panes.length) {
    const [next, tab] = addTab(layout, loc(NEW_TAB));
    return { ...next, panes: [{ tabs: [tab], active: tab.id, stacked: false }], cur: 0 };
  }
  return { ...layout, panes, cur: Math.min(cur, panes.length - 1) };
}
