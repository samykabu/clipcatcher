// Where the parts of the app tell the frame what exists: pages, sidebar panels and sections, ribbon
// buttons, status items and the vault. The frame reads these lists; adding to them never needs a change in the frame.
import { useSyncExternalStore } from "react";
import type { ComponentType } from "react";
import type { IconName, MenuItem, VaultKind } from "../ui/index";
import type { Gone } from "../api/session.ts";
import type { Loc } from "./layout";

/** A list that parts add to. Adding an id again replaces the earlier entry, so a new part can take over an old one. */
export interface Registry<T extends { id: string; order?: number }> {
  add(item: T): () => void; get(id: string): T | undefined; all(): T[]; subscribe(fn: () => void): () => void; clear(): void;
}
export function createRegistry<T extends { id: string; order?: number }>(): Registry<T> {
  const items = new Map<string, T>();
  const listeners = new Set<() => void>();
  let sorted: T[] = [];
  const changed = () => { sorted = [...items.values()].sort((a, b) => (a.order ?? 100) - (b.order ?? 100)); listeners.forEach((fn) => fn()); };
  return {
    add(item) { items.set(item.id, item); changed(); return () => { if (items.get(item.id) === item) { items.delete(item.id); changed(); } }; },
    get: (id) => items.get(id),
    all: () => sorted,
    subscribe(fn) { listeners.add(fn); return () => { listeners.delete(fn); }; },
    clear() { items.clear(); changed(); },
  };
}
export function useRegistry<T extends { id: string; order?: number }>(registry: Registry<T>): T[] {
  return useSyncExternalStore(registry.subscribe, registry.all, registry.all);
}

/* ---------- pages ---------- */
export interface PageProps<P = Record<string, unknown>> {
  params: P;
  /** In a tab, or in the wide side page of another tab. */ place: "tab" | "peek";
  /** True when this page is the one the keyboard belongs to. */ active: boolean;
}
export interface PageDef<P = any> {
  /** "clips.library", "feeds.article": the part's name, a dot, the page. */ id: string;
  /** Shown on the tab until the page sets its own with usePage().setTitle. */ title: string | ((params: P) => string);
  icon: IconName | ((params: P) => IconName);
  component: ComponentType<PageProps<P>>;
  /** Parameters a new tab starts with. Opening with fewer keeps these for the rest. */ params?: P;
  /**
   * When is an open tab "the same thing" as what is asked for? Then that tab comes to the front instead of a new one.
   * Leave it out for a page that exists once (Home, Search): any tab of the page is reused.
   * A page per item gives `(a, b) => a.id === b.id`.
   */
  same?: (open: P, asked: P) => boolean;
  /** A button in the ribbon that opens the page. */
  ribbon?: { order: number; label?: string; keys?: string; /** Below the gap, with the settings. */ bottom?: boolean; /** A hook that returns a number for the badge. */ useBadge?: () => number };
  /** A row on the "new tab" page. */ start?: { order: number; label: string };
  /** False for pages that must not come back after a restart or a vault switch. */ keep?: boolean;
  /**
   * What a place of this page becomes when protected folders lock, or for what is kept of a vault's tabs:
   * null when it shows something of such a folder and must go, else its parameters (the same object when
   * nothing in them changes). Without it the place stays.
   */
  after?: (params: P, gone: Gone) => P | null;
}
export const pages = createRegistry<PageDef>();
export const registerPage = <P,>(def: PageDef<P>) => pages.add(def as PageDef);
export function pageTitle(where: Loc): string {
  const def = pages.get(where.view);
  return !def ? "Not available" : typeof def.title === "function" ? def.title(where.params) : def.title;
}
export function pageIcon(where: Loc): IconName {
  const def = pages.get(where.view);
  return !def ? "warn" : typeof def.icon === "function" ? def.icon(where.params) : def.icon;
}
/** The test that decides whether an open tab already shows `asked`. */
export function matcher(asked: Loc): (open: Loc) => boolean {
  const same = pages.get(asked.view)?.same;
  return (open) => open.view === asked.view && (!same || same(open.params, asked.params));
}

/* ---------- ribbon buttons that are not pages ---------- */
export interface RibbonAction {
  id: string; order: number; icon: IconName | (() => IconName); label: string | (() => string); keys?: string; run: (button: HTMLElement) => void;
  /** "top" with the pages, "mid" after the gap (commands), "bottom" with the settings. */ place: "top" | "mid" | "bottom"; useBadge?: () => number;
}
export const ribbonActions = createRegistry<RibbonAction>();

/* ---------- sidebars ---------- */
/** A tab of the left sidebar. Without `component` it shows the sections registered for it. */
export interface LeftPanel { id: string; order: number; icon: IconName; label: string; component?: ComponentType }
export const leftPanels = createRegistry<LeftPanel>();
/** A part of a left panel under its own heading, such as "Clips" or "Feeds" in the Library. */
export interface SidebarSection {
  id: string; panel: string; order: number; /** Empty for a part without a heading. */ title: string; component: ComponentType;
  /** Small buttons beside the heading. */ actions?: ComponentType;
}
export const sidebarSections = createRegistry<SidebarSection>();
/** The buttons of the "New" menu at the top of the left sidebar. */
export interface NewItem { id: string; order: number; label: string; icon: IconName; run: () => void }
export const newItems = createRegistry<NewItem>();
/** A tab of the right sidebar. Pages fill it with <RightPanel id>; `empty` shows when the page in front has nothing for it. */
export interface RightPanelDef { id: string; order: number; icon: IconName; label: string; empty: string }
export const rightPanels = createRegistry<RightPanelDef>();

/* ---------- status bar ---------- */
/** Something always in the status bar. `side` is where it sits; pages add their own with <StatusItem>. */
export interface StatusDef { id: string; order: number; side: "left" | "right"; component: ComponentType }
export const statusItems = createRegistry<StatusDef>();

/* ---------- the vault ---------- */
export interface VaultInfo { /** Names what is remembered: tabs and sizes are kept per id. */ id: string; name: string; /** "Encrypted, unlocked", "Not encrypted". */ note: string; /** A shorter note for the status bar: "encrypted". */ brief?: string; path?: string; /** Its state, for the symbol: shield, padlock, folder. */ look?: VaultKind }
export interface VaultSlot { /** A hook: the vault in view, or null while none is. */ useVault: () => VaultInfo | null; /** The switcher's menu. */ menu: (vault: VaultInfo) => MenuItem[]; /** Draws the vault in the status bar itself (state, file work, its card), in place of name and note. */ status?: ComponentType }
let vaultSlot: VaultSlot = { useVault: () => null, menu: () => [] };
/** Call once, before the window is drawn. The part that owns vaults replaces the first one. */
export function setVaultSlot(slot: VaultSlot) { vaultSlot = slot; }
export const getVaultSlot = () => vaultSlot;

/** For tests. */
export function resetRegistries() { for (const r of [pages, ribbonActions, leftPanels, sidebarSections, newItems, rightPanels, statusItems]) r.clear(); vaultSlot = { useVault: () => null, menu: () => [] }; }
