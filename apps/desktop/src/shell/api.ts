// `shell`: how any part opens pages and moves tabs. It works from components, commands and plain
// functions alike, because the layout lives in one small store outside React.
import { useSyncExternalStore } from "react";
import { toast } from "../ui/index";
import * as L from "./layout";
import type { Layout, Loc } from "./layout";
import { matcher, pages } from "./registry";

let layout: Layout = L.defaultLayout();
const listeners = new Set<() => void>();
const subscribe = (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn); }; };

/** A page that holds unsaved work says so here; while it does, nothing may take it off the screen. */
type Blocker = () => string | null;
const blockers = new Map<string, Blocker>();
export function addBlocker(tabId: string, place: "tab" | "peek", blocker: Blocker): () => void {
  const key = tabId + ":" + place;
  blockers.set(key, blocker);
  return () => { if (blockers.get(key) === blocker) blockers.delete(key); };
}
const shown = (state: Layout, key: string): Loc | null | undefined => {
  const [tabId, place] = key.split(":") as [string, string];
  const hit = L.findTab(state, tabId);
  if (!hit || state.panes[hit[0]]!.active !== tabId) return undefined;
  const where = L.locOf(hit[1]);
  return place === "peek" ? where.peek ?? undefined : { view: where.view, params: where.params };
};
/** The reason why the change cannot happen now, or null. */
function blocked(next: Layout): string | null {
  for (const [key, blocker] of blockers) {
    const before = shown(layout, key), after = shown(next, key);
    if (before && (!after || !L.sameLoc(before, after))) { const why = blocker(); if (why) return why; }
  }
  return null;
}

function update(change: (now: Layout) => Layout): boolean {
  const next = change(layout);
  if (next === layout) return true;
  const why = blocked(next);
  if (why) { toast(why); return false; }
  layout = next;
  listeners.forEach((fn) => fn());
  return true;
}
const place = (view: string, params?: Record<string, unknown>): Loc => L.loc(view, { ...pages.get(view)?.params as object, ...params });

export interface OpenOptions { /** Always a new tab, even when the thing is open already. */ newTab?: boolean; /** Keep looking at the current tab. */ background?: boolean }

export const shell = {
  layout: () => layout,
  subscribe,
  update,
  /** Replace everything, for a start or a vault switch. Ignores unsaved-work blockers: the caller has asked. */
  reset(next: Layout) { blockers.clear(); layout = next; listeners.forEach((fn) => fn()); },
  /** Replace the layout without asking the pages: for a protected folder that locked, whose unsaved work the caller has written. */
  put(next: Layout) { if (next === layout) return; layout = next; listeners.forEach((fn) => fn()); },
  /** Reasons that hold a switch or a close back right now. Empty when it is safe. */
  unsaved: () => [...blockers.values()].map((blocker) => blocker()).filter((why): why is string => !!why),

  /** Show a page. A tab that already shows it comes to the front; otherwise a tab opens. */
  open(view: string, params?: Record<string, unknown>, options: OpenOptions = {}) {
    const where = place(view, params);
    return update((now) => options.newTab || options.background ? L.openTab(now, where, { background: options.background }) : L.show(now, where, matcher(where)));
  },
  /** Go on in a tab (the focused one unless named), as a step "back" returns from. */
  navigate: (view: string, params?: Record<string, unknown>, tabId?: string) => update((now) => L.navigate(now, place(view, params), tabId)),
  /** Change the parameters of a tab's current step without adding to its history. */
  setParams(tabId: string, params: Record<string, unknown>, where: "tab" | "peek" = "tab") {
    return update((now) => {
      const hit = L.findTab(now, tabId);
      if (!hit) return now;
      const at = L.locOf(hit[1]);
      if (where === "peek") return at.peek ? L.replaceLoc(now, tabId, { ...at, peek: { ...at.peek, params: { ...at.peek.params, ...params } } }) : now;
      return L.replaceLoc(now, tabId, { ...at, params: { ...at.params, ...params } });
    });
  },
  newTab: () => update((now) => L.openTab(now, L.loc(L.NEW_TAB))),
  closeTab(id = L.curTab(layout).id) {
    const tab = L.findTab(layout, id)?.[1];
    if (tab?.pinned) { toast("This tab is pinned. Unpin it to close."); return false; }
    return update((now) => L.closeTab(now, id));
  },
  closeOthers: (id: string) => update((now) => L.closeOthers(now, id)),
  togglePin: (id = L.curTab(layout).id) => update((now) => L.togglePin(now, id)),
  moveTab: (id: string, toPane: number, beforeId: string | null) => update((now) => L.moveTab(now, id, toPane, beforeId)),
  nudgeTab: (step: -1 | 1, id = L.curTab(layout).id) => update((now) => L.nudgeTab(now, id, step)),
  focusTab: (pane: number, id: string) => update((now) => L.focusTab(now, pane, id)),
  focusPane: (pane: number) => update((now) => now.cur === pane || !now.panes[pane] ? now : { ...now, cur: pane }),
  cycleTab: (step: 1 | -1) => update((now) => L.cycleTab(now, step)),
  back: (tabId?: string) => update((now) => L.back(now, tabId)),
  forward: (tabId?: string) => update((now) => L.forward(now, tabId)),
  /** One pane becomes two; with two, the focused tab moves to the other pane. */
  split(dir: "row" | "col" = "row") {
    if (layout.panes.length > 1 && L.curPane(layout).tabs.length < 2) { toast("This is the only tab in the pane."); return false; }
    return update((now) => L.split(now, dir));
  },
  closePane: () => update(L.closePane),
  toggleStack: (pane?: number) => update((now) => L.toggleStack(now, pane)),
  setRatio: (ratio: number) => update((now) => L.setRatio(now, ratio)),
  toggleSide: (side: "left" | "right") => update((now) => L.setSide(now, side, { open: !now[side].open })),
  setSide: (side: "left" | "right", change: Partial<L.Side>) => update((now) => L.setSide(now, side, change)),
  setPeekWidth: (percent: number) => update((now) => L.setPeekWidth(now, percent)),
  setOpen: (key: string, open: boolean) => update((now) => L.setOpen(now, key, open)),
  setTitle: (tabId: string, title: string) => update((now) => L.setTitle(now, tabId, title)),
  /** Open a page in the wide side page of a tab (the focused one unless named). */
  peek: (view: string, params?: Record<string, unknown>, tabId = L.curTab(layout).id) => update((now) => L.setPeek(now, tabId, place(view, params))),
  closePeek: (tabId = L.curTab(layout).id) => update((now) => L.setPeek(now, tabId, null)),
  /** The side page becomes a full tab. */
  peekToTab(tabId = L.curTab(layout).id) {
    const peek = L.findTab(layout, tabId) && L.locOf(L.findTab(layout, tabId)![1]).peek;
    return !!peek && update((now) => L.peekToTab(now, tabId, matcher(peek)));
  },
};

/** Read a part of the layout in a component; it draws again only when that part changes. */
export function useLayout<T>(select: (layout: Layout) => T): T {
  return useSyncExternalStore(subscribe, () => select(layout), () => select(layout));
}
/** Open or closed, remembered per vault. `key` is yours: "tree:clips:Research". */
export function useOpen(key: string, initially: boolean): [boolean, (open: boolean) => void] {
  const open = useLayout((now) => now.open[key]) ?? initially;
  return [open, (next) => shell.setOpen(key, next)];
}
