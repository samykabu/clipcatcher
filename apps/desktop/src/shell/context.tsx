// What a page gets from the frame: its parameters, ways to move, and places in the frame it may fill
// (the line of crumbs, the tools beside it, the status bar, the right sidebar).
import { createContext, useCallback, useContext, useEffect, useMemo, useRef } from "react";
import type { ReactNode } from "react";
import { createPortal } from "react-dom";
import { IconButton } from "../ui/index";
import { addBlocker, shell } from "./api";

export interface Slots { crumb: HTMLElement | null; acts: HTMLElement | null; status: HTMLElement | null; right: HTMLElement | null; rightPanel: string; peekNav: HTMLElement | null }
export interface PageInfo {
  tabId: string; view: string; place: "tab" | "peek"; pane: number;
  /** The keyboard belongs to this page: its pane has the focus and its tab is in front. */ active: boolean;
  /** This page is the one the status bar and the right sidebar describe. */ lead: boolean;
  slots: Slots;
}
export const PageContext = createContext<PageInfo | null>(null);

/* ---------- keys that belong to the page in front ---------- */
type KeyMap = Record<string, (event: KeyboardEvent) => void | false>;
const scoped: { map: { current: KeyMap }; peek: boolean }[] = [];
/** Used by the frame's key handler. Side pages answer first. Returns true when a page took the key. */
export function pageKey(keys: string, event: KeyboardEvent): boolean {
  for (const entry of [...scoped].sort((a, b) => Number(b.peek) - Number(a.peek))) {
    const handler = entry.map.current[keys];
    if (handler && handler(event) !== false) return true;
  }
  return false;
}

export function usePage() {
  const page = useContext(PageContext);
  if (!page) throw new Error("usePage must be used inside a page of the frame");
  const { tabId, view, place } = page;
  return useMemo(() => ({
    ...page,
    /** Change parameters of this step. "Back" will not undo it; use it for filters, sorting, the selected row. */
    setParams: (patch: Record<string, unknown>) => shell.setParams(tabId, patch, place),
    /** Go on inside this tab, as a step "back" returns from. Without `to`, the same page with other parameters. */
    go: (params: Record<string, unknown>, to = view) => place === "peek" ? shell.peek(to, params, tabId) : shell.navigate(to, params, tabId),
    /** The tab's title, when it depends on loaded data. Before that the page's registered title shows. */
    setTitle: (title: string) => { if (place === "tab") shell.setTitle(tabId, title); },
    /** Show another page in the wide side page of this tab. */
    openPeek: (to: string, params?: Record<string, unknown>) => shell.peek(to, params, tabId),
    closePeek: () => shell.closePeek(tabId),
  }), [page, tabId, view, place]);
}
/** Sets the tab's title once data is there. */
export function usePageTitle(title: string | null | undefined) {
  const page = useContext(PageContext);
  useEffect(() => { if (title && page?.place === "tab") shell.setTitle(page.tabId, title); }, [title, page?.tabId, page?.place]);
}
/**
 * Keys for this page while it is in front, for example { J: next, K: previous, "/": focusSearch }.
 * Plain keys do not fire while the person types. Return false from a handler to let the key through.
 */
export function useKeys(map: KeyMap) {
  const page = useContext(PageContext);
  const ref = useRef(map);
  ref.current = map;
  const active = !!page?.active, peek = page?.place === "peek";
  useEffect(() => {
    if (!active) return;
    const entry = { map: ref, peek };
    scoped.push(entry);
    return () => { scoped.splice(scoped.indexOf(entry), 1); };
  }, [active, peek]);
}
/** While `reason` is a text, the tab cannot be closed, left or switched away from; the text is shown instead. */
export function useUnsaved(reason: string | null) {
  const page = useContext(PageContext);
  const ref = useRef(reason);
  ref.current = reason;
  const tabId = page?.tabId, place = page?.place;
  useEffect(() => tabId && place ? addBlocker(tabId, place, () => ref.current) : undefined, [tabId, place]);
}

function Into({ slot, children }: { slot: keyof Omit<Slots, "rightPanel">; children: ReactNode }) {
  const target = useContext(PageContext)?.slots[slot];
  return target ? createPortal(children, target) : null;
}
/** The path at the top of the page: <Crumb><button>Clips</button><Icon name="chevR" size={12} /><b>Rust</b></Crumb>. */
export const Crumb = ({ children }: { children: ReactNode }) => <Into slot="crumb">{children}</Into>;
/** Tools at the right of the page's top line. In a side page they sit in its header. */
export const PageActions = ({ children }: { children: ReactNode }) => <Into slot="acts">{children}</Into>;
/** A piece of the status bar while this page is in front: <StatusItem>4 min read, 812 words</StatusItem>. */
export function StatusItem({ children, onClick, warn, tip }: { children: ReactNode; onClick?: () => void; warn?: boolean; tip?: string }) {
  const page = useContext(PageContext);
  if (!page?.lead || !page.slots.status) return null;
  const className = "si" + (warn ? " warn" : "");
  return createPortal(onClick ? <button type="button" className={className} data-tip={tip} onClick={onClick}>{children}</button>
    : <span className={className} data-tip={tip}>{children}</span>, page.slots.status);
}
/** Content for a tab of the right sidebar (see rightPanels in registry.ts) while this page is in front. */
export function RightPanel({ id, children }: { id: string; children: ReactNode }) {
  const page = useContext(PageContext);
  if (!page?.lead || !page.slots.right || page.slots.rightPanel !== id) return null;
  return createPortal(children, page.slots.right);
}
/**
 * Rendered by the page that owns a side page: "3 of 18" with previous and next, at the left of the side
 * page's header. J and K are the usual keys; bind them with useKeys.
 */
export function PeekNav({ index, total, onStep }: { index: number; total: number; onStep: (step: 1 | -1) => void }) {
  const step = useCallback((by: 1 | -1) => () => onStep(by), [onStep]);
  return <Into slot="peekNav"><IconButton icon="chevU" label="Previous" keys="K" disabled={index <= 0} onClick={step(-1)} />
    <IconButton icon="chevD" label="Next" keys="J" disabled={index >= total - 1} onClick={step(1)} />
    <span className="pos">{index >= 0 ? `${index + 1} of ${total.toLocaleString("en")}` : ""}</span></Into>;
}
