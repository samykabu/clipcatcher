import { sessionEpoch, sessionMap, onReset, sealedNow } from "../api/session.ts";
import type { Gone } from "../api/session.ts";
// The frame of the window. It draws what the registries hold, remembers the layout per vault and
// routes the keyboard. Parts add pages and panels (registry.ts); they never change this file.
import { useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { Dialog, Icon, Keys, Layer, Mark, closeMenu, openMenu } from "../ui/index";
import { shell, useLayout } from "./api";
import { pageKey } from "./context";
import * as K from "./keys";
import { NEW_TAB, curLoc, defaultLayout, locOf, restore, without } from "./layout";
import type { Layout, Loc } from "./layout";
import { getVaultSlot, pages, registerPage, ribbonActions, rightPanels, statusItems, useRegistry } from "./registry";
import { Ribbon } from "./Ribbon";
import { LeftSidebar, RightSidebar } from "./Sidebars";
import { APP, saver, shellStore } from "./storage";
import { flipTheme, useTheme } from "./theme";
import { Workspace } from "./Workspace";

/* ---------- the "new tab" page ---------- */
function NewTab() {
  const starts = useRegistry(pages).filter((def) => def.start).sort((a, b) => a.start!.order - b.start!.order);
  return <div className="content"><div className="state"><div className="state-in">
    <div className="art" style={{ color: "var(--accent)" }}><Mark size={72} /></div><h2>Where to?</h2>
    <p>Every tab can hold a page of its own.</p>
    <div style={{ display: "flex", flexDirection: "column", gap: 4, alignItems: "stretch", textAlign: "left" }}>
      {starts.map((def, i) => <button key={def.id} type="button" className="lrow" data-autofocus={i === 0 ? "" : undefined} onClick={() => shell.navigate(def.id)}>
        <Icon name={typeof def.icon === "function" ? def.icon(def.params ?? {}) : def.icon} /><span className="tt">{def.start!.label}</span>
        {def.ribbon?.keys && <Keys keys={def.ribbon.keys} />}</button>)}</div></div></div></div>;
}

/* ---------- the list of shortcuts ---------- */
function Shortcuts({ onClose }: { onClose: () => void }) {
  const commands = useSyncExternalStore(K.subscribeCommands, K.listCommands, K.listCommands).filter((command) => K.keysOf(command).length);
  const groups = [...new Set(commands.map((command) => command.group ?? "General"))];
  return <Dialog title="Keyboard shortcuts" icon="kbd" onClose={onClose} width={520} easy>
    <div className="keys-list">{groups.map((group) => [<h3 key={group}>{group}</h3>, ...commands.filter((command) => (command.group ?? "General") === group).map((command) =>
      [<span key={command.id}>{command.title}</span>, <span key={command.id + "k"} className="kk">{K.keysOf(command).map((keys, i) =>
        <span key={keys} className="row" style={{ gap: 3 }}>{i > 0 && <span className="muted">or</span>}<Keys keys={K.pretty(keys)} /></span>)}</span>])])}</div>
  </Dialog>;
}

/* ---------- what the frame itself registers ---------- */
let shortcutsOpen: (() => void) | null = null;
function registerBuiltIns() {
  registerPage({ id: NEW_TAB, title: "New tab", icon: "plus", component: NewTab, same: () => false, keep: true });
  const tabs = "Tabs and panes", win = "Window";
  const add = K.registerCommand;
  add({ id: "tabs.new", title: "New tab", group: tabs, keys: "Ctrl+T", run: () => shell.newTab() });
  add({ id: "tabs.close", title: "Close tab", group: tabs, keys: ["Ctrl+W", "Alt+W"], run: () => shell.closeTab() });
  add({ id: "tabs.next", title: "Next tab", group: tabs, keys: ["Ctrl+Tab", "Ctrl+PageDown"], run: () => shell.cycleTab(1) });
  add({ id: "tabs.previous", title: "Previous tab", group: tabs, keys: ["Ctrl+Shift+Tab", "Ctrl+PageUp"], run: () => shell.cycleTab(-1) });
  add({ id: "tabs.left", title: "Move tab left", group: tabs, keys: "Ctrl+Shift+PageUp", run: () => shell.nudgeTab(-1) });
  add({ id: "tabs.right", title: "Move tab right", group: tabs, keys: "Ctrl+Shift+PageDown", run: () => shell.nudgeTab(1) });
  add({ id: "tabs.pin", title: "Pin or unpin tab", group: tabs, run: () => shell.togglePin() });
  add({ id: "tabs.back", title: "Back", group: tabs, keys: "Alt+ArrowLeft", run: () => shell.back() });
  add({ id: "tabs.forward", title: "Forward", group: tabs, keys: "Alt+ArrowRight", run: () => shell.forward() });
  add({ id: "panes.split", title: "Split right, or move tab to the other pane", group: tabs, keys: "Ctrl+\\", run: () => shell.split("row") });
  add({ id: "panes.splitDown", title: "Split down", group: tabs, when: () => shell.layout().panes.length === 1, run: () => shell.split("col") });
  add({ id: "panes.other", title: "Go to the other pane", group: tabs, keys: "F6", when: () => shell.layout().panes.length > 1,
    run: () => { const next = 1 - shell.layout().cur; shell.focusPane(next); requestAnimationFrame(() => document.querySelector<HTMLElement>(`[data-pane="${next}"] .tab.active`)?.focus()); } });
  add({ id: "panes.close", title: "Close this pane", group: tabs, when: () => shell.layout().panes.length > 1, run: () => shell.closePane() });
  add({ id: "panes.stack", title: "Stack or unstack tabs", group: tabs, run: () => shell.toggleStack() });
  add({ id: "side.left", title: "Show or hide the left sidebar", group: win, keys: "Ctrl+B", run: () => shell.toggleSide("left") });
  add({ id: "side.right", title: "Show or hide the right sidebar", group: win, keys: "Ctrl+Alt+B", when: () => rightPanels.all().length > 0, run: () => shell.toggleSide("right") });
  add({ id: "side.close", title: "Close the side page", group: win, when: () => !!curLoc(shell.layout()).peek, run: () => shell.closePeek() });
  add({ id: "window.theme", title: "Switch between light and dark", group: win, run: flipTheme });
  add({ id: "window.shortcuts", title: "Show keyboard shortcuts", group: win, keys: "Ctrl+/", run: () => shortcutsOpen?.() });
  ribbonActions.add({ id: "shell.theme", place: "bottom", order: 80, icon: () => document.documentElement.dataset.theme === "dark" ? "today" : "moon",
    label: () => document.documentElement.dataset.theme === "dark" ? "Switch to light" : "Switch to dark", run: flipTheme });
  ribbonActions.add({ id: "shell.shortcuts", place: "bottom", order: 85, icon: "kbd", label: "Keyboard shortcuts", keys: "Ctrl+/", run: () => shortcutsOpen?.() });
}
let builtIn = false;
/** Registers the frame's own page and commands. Safe to call more than once. */
export function startShell() { if (!builtIn) { builtIn = true; registerBuiltIns(); } }

function onKeyDown(event: KeyboardEvent) {
  if (event.defaultPrevented || event.isComposing) return;
  // A dialog owns the keyboard while it is open; it closes itself on Escape.
  if (document.querySelector(".scrim, dialog[open]")) return;
  const typing = K.isTyping(event.target), keys = K.fromEvent(event);
  if (keys === "Escape") {
    if (typing) { (event.target as HTMLElement).blur(); return; }
    if (pageKey(keys, event)) { event.preventDefault(); return; }
    if (curLoc(shell.layout()).peek) { event.preventDefault(); shell.closePeek(); }
    return;
  }
  const command = K.commandFor(keys, typing);
  if (command) { event.preventDefault(); closeMenu(); command.run(); return; }
  if (!typing && keys && !K.hasModifier(keys) && pageKey(keys, event)) event.preventDefault();
}

function StatusBar({ slot }: { slot: (el: HTMLElement | null) => void }) {
  const items = useRegistry(statusItems);
  const vaultSlot = getVaultSlot(), vault = vaultSlot.useVault();
  const menu = vault ? vaultSlot.menu(vault) : [];
  const text = vault && <><Icon name="vault" size={14} /><b dir="auto">{vault.name}</b><span>{(vault.brief ?? vault.note).toLowerCase()}</span></>;
  return <footer id="status" className="status" aria-label="Status">
    {vault && (vaultSlot.status ? <vaultSlot.status /> : menu.length ? <button type="button" className="si" aria-haspopup="menu" data-tip={vault.path ? `Vault: ${vault.path}` : "Switch or manage vaults"}
      onClick={(event) => openMenu(event.currentTarget, getVaultSlot().menu(vault), { label: "Vaults" })}>{text}</button> : <span className="si" data-tip={vault.path}>{text}</span>)}
    {items.filter((item) => item.side === "left").map((item) => <item.component key={item.id} />)}
    <span className="sp" />
    <span className="slot" ref={slot} />
    {items.filter((item) => item.side === "right").map((item) => <item.component key={item.id} />)}
  </footer>;
}

function Frame({ home }: { home?: string }) {
  const [status, setStatus] = useState<HTMLElement | null>(null), [right, setRight] = useState<HTMLElement | null>(null);
  const [keys, setKeys] = useState(false);
  const panels = useRegistry(rightPanels);
  const wanted = useLayout((l) => l.right.panel), rightOpen = useLayout((l) => l.right.open);
  const rightPanel = rightOpen ? (panels.find((panel) => panel.id === wanted) ?? panels[0])?.id ?? "" : "";
  const lw = useLayout((l) => l.left.w), rw = useLayout((l) => l.right.w);
  const slots = useMemo(() => ({ status, right, rightPanel }), [status, right, rightPanel]);
  useTheme();
  useEffect(() => { shortcutsOpen = () => setKeys(true); return () => { shortcutsOpen = null; }; }, []);
  useEffect(() => { window.addEventListener("keydown", onKeyDown); return () => window.removeEventListener("keydown", onKeyDown); }, []);
  return <div id="app" className="app" style={{ ["--lw" as string]: lw + "px", ["--rw" as string]: rw + "px" }}>
    <a className="skip" href="#work" onClick={(event) => { event.preventDefault(); document.querySelector<HTMLElement>(".pane:not(.unfocused) .tab.active")?.focus(); }}>Skip to the page</a>
    <Ribbon home={home} /><LeftSidebar /><Workspace slots={slots} /><RightSidebar slot={setRight} /><StatusBar slot={setStatus} />
    {keys && <Shortcuts onClose={() => setKeys(false)} />}
  </div>;
}

/** The layout without what shows something of the protected folders that went (see `PageDef.after`). */
function sealedOut(layout: Layout, gone: Gone): Layout {
  const open = Object.fromEntries(Object.entries(layout.open).filter(([key]) => !key.startsWith("tree:clips:") || !gone.folder(key.slice("tree:clips:".length))));
  return without({ ...layout, open }, (where) => {
    const after = pages.get(where.view)?.after;
    if (!after) return where;
    const params = after(where.params, gone) as Record<string, unknown> | null;
    return !params ? null : params === where.params ? where : { view: where.view, params };
  });
}
/**
 * When only protected folders lock, the window is drawn again and the frame comes back as it was: the
 * layout of that moment, without the tabs and steps of what locked, is handed to the frame that follows.
 */
let carried: { scope: string; epoch: number; layout: Layout } | null = null;

/**
 * Only what may come back: pages marked keep:false are left out, as are tabs that end up empty. Tabs and
 * history steps of clips in a protected folder are never kept either: the store outlives the folder's key.
 */
function keepable(full: Layout): Layout {
  const layout = sealedOut(full, sealedNow());
  const ok = (where: Loc) => pages.get(where.view)?.keep !== false;
  return { ...layout, panes: layout.panes.map((pane) => ({ ...pane, tabs: pane.tabs.map((tab) => {
    const kept = tab.hist.filter(ok), at = kept.indexOf(locOf(tab));
    const hist = kept.map((where) => where.peek && !ok(where.peek) ? { view: where.view, params: where.params } : where);
    return { ...tab, hist, pos: at < 0 ? Math.max(0, hist.length - 1) : at };
  }).filter((tab) => tab.hist.length) })).filter((pane) => pane.tabs.length) };
}

/*
 * The store of a vault's layout may be slow to answer or, for the app's own layout, leaves captions out
 * (the web view's storage is plain). The running window remembers them per vault as well, so the tabs read
 * the same after unlocking or switching back.
 */
let flushNow: () => Promise<void> = () => Promise.resolve();
/**
 * Writes the layout of the vault in view to its store now and waits for it. Called before the vault is
 * locked or left: the store of a vault lives inside the vault and takes nothing once it is closed.
 */
export const flushLayout = (): Promise<void> => flushNow();
// Carried when only a protected folder locks; the frame then writes them again without the tabs that went.
const captions = sessionMap<string, Map<string, { view: string; title: string }>>(() => true);
function rememberCaptions(scope: string, layout: Layout) {
  const kept = new Map<string, { view: string; title: string }>();
  for (const pane of layout.panes) for (const tab of pane.tabs) if (tab.title) kept.set(tab.id, { view: locOf(tab).view, title: tab.title });
  captions.set(scope, kept);
}
function withCaptions(scope: string, layout: Layout): Layout {
  const kept = captions.get(scope);
  if (!kept?.size) return layout;
  return { ...layout, panes: layout.panes.map((pane) => ({ ...pane, tabs: pane.tabs.map((tab) => { const had = kept.get(tab.id); return !tab.title && had && had.view === locOf(tab).view ? { ...tab, title: had.title } : tab; }) })) };
}

/**
 * The window. `home` lists the pages a vault opens with the first time (the first one pinned).
 * Tabs, splits and sizes are kept per vault through the shell store and come back at the next start.
 */
export function Shell({ home = [] }: { home?: { view: string; params?: Record<string, unknown> }[] }) {
  startShell();
  const vault = getVaultSlot().useVault();
  const scope = vault?.id ?? APP;
  const [ready, setReady] = useState<string | null>(null);
  const first = home[0]?.view;
  useEffect(() => {
    let current = true;
    const store = shellStore();
    const save = saver((value) => store.write(scope, "layout", value));
    // A protected folder locked a moment ago: the frame goes on with what it had, not with what the store holds.
    const handed = carried && carried.scope === scope && carried.epoch === sessionEpoch() ? carried.layout : null;
    void Promise.all([handed ? Promise.resolve(null) : store.read(scope, "layout"), store.read(APP, "keys")]).then(([kept, keys]) => {
      if (!current) return;
      // Only the mount that actually restores the layout can consume it.
      if (carried?.layout === handed) carried = null;
      K.loadKeyOverrides(keys);
      const start = home.map((item) => ({ view: item.view, params: { ...pages.get(item.view)?.params as object, ...item.params } }));
      shell.reset(handed ?? withCaptions(scope, restore(kept, (view) => !!pages.get(view)) ?? defaultLayout(start.length ? start : undefined)));
      if (handed) save.save(keepable(handed));
      setReady(scope);
    });
    const stop = shell.subscribe(() => { if (!current) return; const now = keepable(shell.layout()); rememberCaptions(scope, now); save.save(now); });
    const detach = onReset((gone) => {
      if (gone) {
        // Only protected folders locked: every other tab, split and size stays. The tab that was in front
        // falls back to its neighbour when it showed a clip of the folder.
        const layout = sealedOut(shell.layout(), gone);
        carried = { scope, epoch: sessionEpoch(), layout };
        rememberCaptions(scope, layout);
        shell.put(layout);
        save.save(keepable(layout));
        return;
      }
      carried = null;
      current = false;
      stop();
      save.cancel();
      shell.reset(defaultLayout(home.length ? home.map(item => ({ view: item.view, params: { ...pages.get(item.view)?.params as object } })) : undefined));
    });
    const flush = () => { void save.flush(); };
    flushNow = () => save.flush();
    window.addEventListener("pagehide", flush);
    return () => { current = false; detach(); stop(); flush(); flushNow = () => Promise.resolve(); window.removeEventListener("pagehide", flush); };
    // `home` is read once per vault on purpose.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scope]);
  return <>{ready === scope ? <Frame home={first} /> : <div className="app" aria-busy="true" />}<Layer /></>;
}
