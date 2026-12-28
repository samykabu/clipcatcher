// The middle of the window: one or two panes, each with tabs, a top line and the page in front.
import { Fragment, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Boundary, Button, EmptyState, Icon, IconButton, bidi, currentDrag, cx, endDrag, openMenu, startDrag } from "../ui/index";
import type { MenuItem } from "../ui/index";
import { shell, useLayout } from "./api";
import { PageContext } from "./context";
import type { PageInfo, Slots } from "./context";
import { LIMITS, activeTab, canBack, canForward, locOf } from "./layout";
import type { Loc, Pane, Tab } from "./layout";
import { pageIcon, pageTitle, pages, rightPanels, useRegistry } from "./registry";

/** Drag a handle with the pointer, or move it with the arrow keys. */
export function useHandle(onMove: (x: number, y: number) => void, onKey: (step: number) => void, vertical = false) {
  return {
    onPointerDown(event: React.PointerEvent<HTMLElement>) {
      if (event.button !== 0) return;
      event.preventDefault();
      const el = event.currentTarget;
      el.classList.add("drag");
      el.setPointerCapture(event.pointerId);
      const move = (e: PointerEvent) => onMove(e.clientX, e.clientY);
      const up = () => { el.classList.remove("drag"); el.removeEventListener("pointermove", move); el.removeEventListener("pointerup", up); el.removeEventListener("pointercancel", up); };
      el.addEventListener("pointermove", move);
      el.addEventListener("pointerup", up);
      el.addEventListener("pointercancel", up);
    },
    onKeyDown(event: React.KeyboardEvent) {
      const [less, more] = vertical ? ["ArrowUp", "ArrowDown"] : ["ArrowLeft", "ArrowRight"];
      if (event.key !== less && event.key !== more) return;
      event.preventDefault();
      onKey(event.key === less ? -1 : 1);
    },
  };
}

const titleOf = (tab: Tab) => tab.title ?? pageTitle(locOf(tab));

export function tabMenu(pane: number, tab: Tab, count: number, twoPanes: boolean, stacked: boolean): MenuItem[] {
  return [
    { label: tab.pinned ? "Unpin" : "Pin", icon: "pin", run: () => shell.togglePin(tab.id) },
    { label: twoPanes ? "Move to other pane" : "Split right", icon: "split", keys: "Ctrl+\\", disabled: twoPanes && count < 2, run: () => { shell.focusTab(pane, tab.id); shell.split("row"); } },
    !twoPanes && { label: "Split down", icon: "splitD", run: () => { shell.focusTab(pane, tab.id); shell.split("col"); } },
    { label: stacked ? "Unstack tabs" : "Stack tabs", icon: "stack", run: () => shell.toggleStack(pane) },
    "-",
    { label: "Move left", icon: "chevL", keys: "Ctrl+Shift+PageUp", run: () => shell.nudgeTab(-1, tab.id) },
    { label: "Move right", icon: "chevR", keys: "Ctrl+Shift+PageDown", run: () => shell.nudgeTab(1, tab.id) },
    "-",
    { label: "Close", icon: "x", keys: "Ctrl+W", disabled: tab.pinned, run: () => shell.closeTab(tab.id) },
    { label: "Close others", disabled: count < 2, run: () => shell.closeOthers(tab.id) },
  ];
}

function TabStrip({ pane, index, twoPanes }: { pane: Pane; index: number; twoPanes: boolean }) {
  const strip = useRef<HTMLDivElement>(null);
  const [over, setOver] = useState(false);
  const [before, setBefore] = useState<string | null | undefined>(undefined);
  const count = pane.tabs.length, pinned = pane.tabs.filter((tab) => tab.pinned).length;
  useLayoutEffect(() => {
    const el = strip.current;
    if (!el) return;
    const measure = () => {
      let need = 0;
      for (const tab of el.children) need += tab.classList.contains("pinned") ? (tab as HTMLElement).offsetWidth + 1 : tab.classList.contains("active") ? 151 : 45;
      // Leave the comfortable shrinking alone until even 44 pixels each no longer fit.
      const plain = [...el.children].reduce((sum, tab) => sum + (tab.classList.contains("pinned") ? (tab as HTMLElement).offsetWidth + 1 : 45), 0);
      setOver((was) => was ? need > el.parentElement!.clientWidth - 150 : plain > el.clientWidth + 1);
    };
    measure();
    const watch = new ResizeObserver(measure);
    watch.observe(el.parentElement!);
    return () => watch.disconnect();
  }, [count, pinned]);
  useEffect(() => { strip.current?.querySelector(".tab.active")?.scrollIntoView({ block: "nearest", inline: "nearest" }); }, [pane.active, over]);

  // The tab elements exist already, so the focus can move at once and a quick second key lands on the right tab.
  const focusTab = (id: string | undefined) => { if (id) strip.current?.querySelector<HTMLElement>(`[data-id="${id}"]`)?.focus(); };
  const menu = (tab: Tab, at: Element | { x: number; y: number }) => { shell.focusTab(index, tab.id); openMenu(at, tabMenu(index, tab, count, twoPanes, pane.stacked), { label: "Tab" }); };
  return <>
    <div ref={strip} className={cx("tabs", over && "over", before === null && "dropend")} role="tablist" aria-label={twoPanes ? `Tabs, pane ${index + 1}` : "Tabs"}
      onDragOver={(event) => {
        if (currentDrag()?.kind !== "tab") return;
        event.preventDefault();
        event.dataTransfer.dropEffect = "move";
        const tab = (event.target as Element).closest<HTMLElement>(".tab");
        setBefore(tab ? tab.dataset.id! : null);
      }}
      onDragLeave={(event) => { if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setBefore(undefined); }}
      onDrop={(event) => {
        const drag = currentDrag();
        if (drag?.kind !== "tab") return;
        event.preventDefault();
        const tab = (event.target as Element).closest<HTMLElement>(".tab");
        endDrag();
        setBefore(undefined);
        shell.moveTab(drag.id, index, tab ? tab.dataset.id! : null);
      }}>
      {pane.tabs.map((tab, i) => {
        const title = titleOf(tab), active = tab.id === pane.active;
        return <div key={tab.id} className={cx("tab", active && "active", tab.pinned && "pinned", before === tab.id && "dropbefore")} role="tab" aria-selected={active}
          tabIndex={active ? 0 : -1} data-id={tab.id} data-tip={title} draggable
          onClick={() => shell.focusTab(index, tab.id)}
          onMouseDown={(event) => { if (event.button === 1) event.preventDefault(); }}
          onAuxClick={(event) => { if (event.button === 1) shell.closeTab(tab.id); }}
          onContextMenu={(event) => { event.preventDefault(); menu(tab, { x: event.clientX, y: event.clientY }); }}
          onDragStart={(event) => { startDrag(event, "tab:" + tab.id); event.currentTarget.classList.add("dragging"); }}
          onDragEnd={(event) => { event.currentTarget.classList.remove("dragging"); setBefore(undefined); }}
          onKeyDown={(event) => {
            if (event.target !== event.currentTarget) return;
            const side = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : 0;
            if (side && event.ctrlKey && event.shiftKey) { event.preventDefault(); shell.nudgeTab(side as 1 | -1, tab.id); focusTab(tab.id); }
            else if (side && !event.ctrlKey && !event.altKey) { const next = pane.tabs[i + side]; if (next) { event.preventDefault(); shell.focusTab(index, next.id); focusTab(next.id); } }
            else if (event.key === "Home" || event.key === "End") { const next = pane.tabs[event.key === "Home" ? 0 : count - 1]!; event.preventDefault(); shell.focusTab(index, next.id); focusTab(next.id); }
            else if (event.key === "Enter" || event.key === " ") { event.preventDefault(); shell.focusTab(index, tab.id); }
            else if (event.key === "Delete") { event.preventDefault(); const next = pane.tabs[i + 1] ?? pane.tabs[i - 1]; if (shell.closeTab(tab.id)) focusTab(next?.id); }
            else if (event.key === "ContextMenu" || event.key === "F10" && event.shiftKey) { event.preventDefault(); menu(tab, event.currentTarget); }
          }}>
          <Icon name={pageIcon(locOf(tab))} /><span className="t" {...bidi(title)}>{title}</span>
          {tab.pinned ? <button type="button" className="x" tabIndex={active ? 0 : -1} aria-label={`${title} is pinned. Tab options`} onClick={(event) => { event.stopPropagation(); menu(tab, event.currentTarget); }}><Icon name="pin" size={14} /></button>
            : <button type="button" className="x" tabIndex={active ? 0 : -1} aria-label={`Close ${title}`} onClick={(event) => { event.stopPropagation(); shell.closeTab(tab.id); }}><Icon name="x" size={14} /></button>}
        </div>;
      })}
    </div>
    <IconButton icon="plus" label="New tab" keys="Ctrl+T" onClick={() => { shell.focusPane(index); shell.newTab(); }} />
    {over && <IconButton icon="chevD" label={`All ${count} tabs`} aria-haspopup="menu" onClick={(event) => openMenu(event.currentTarget, [{ head: `${count} tabs` },
      ...pane.tabs.map((tab): MenuItem => ({ label: titleOf(tab), icon: pageIcon(locOf(tab)), checked: tab.id === pane.active || undefined, run: () => shell.focusTab(index, tab.id) }))], { label: "All tabs" })} />}
  </>;
}

/** Draws one registered page and gives it its context. An unknown page gets a plain explanation. */
function PageHost({ where, info }: { where: Loc; info: PageInfo }) {
  useRegistry(pages);
  const def = pages.get(where.view);
  if (!def) return <div className="content"><EmptyState icon="info" title="This page is not available">It belongs to a part of ClipCatcher that is not loaded, for example a plugin that was turned off.</EmptyState></div>;
  const View = def.component;
  return <PageContext.Provider value={info}><Boundary key={where.view}>
    <View params={where.params} place={info.place} active={info.active} /></Boundary></PageContext.Provider>;
}

/** The places of one pane that the page in front draws into. */
interface PaneParts { crumb: HTMLElement | null; acts: HTMLElement | null; host: HTMLElement | null }

function PaneView({ pane, index, count, last, focused, onParts }: { pane: Pane; index: number; count: number; last: boolean; focused: boolean; onParts: (index: number, parts: PaneParts | null) => void }) {
  const tab = activeTab(pane), twoPanes = count > 1;
  const [left, right, ratio] = [useLayout((l) => l.left.open), useLayout((l) => l.right.open), useLayout((l) => l.ratio)];
  const panels = useRegistry(rightPanels);
  const [crumb, setCrumb] = useState<HTMLElement | null>(null), [acts, setActs] = useState<HTMLElement | null>(null), [host, setHost] = useState<HTMLElement | null>(null);
  useLayoutEffect(() => { onParts(index, { crumb, acts, host }); }, [index, crumb, acts, host, onParts]);
  useLayoutEffect(() => () => onParts(index, null), [index, onParts]);
  const title = titleOf(tab), at = pane.tabs.indexOf(tab);
  const spine = (item: Tab) => { const name = titleOf(item); return <button key={item.id} type="button" className="spine" aria-label={name} data-tip={name}
    onClick={() => shell.focusTab(index, item.id)}><Icon name={pageIcon(locOf(item))} /><span className="t" {...bidi(name)}>{name}</span></button>; };

  return <section className={cx("pane", !focused && twoPanes && "unfocused", pane.stacked && "stacked")} data-pane={index} aria-label={twoPanes ? `Pane ${index + 1}` : "Pages"}
    style={{ flex: `${twoPanes ? (index === 0 ? ratio : 1 - ratio) : 1} 1 0` }}
    onPointerDownCapture={() => shell.focusPane(index)} onFocusCapture={() => shell.focusPane(index)}>
    <div className="tabbar">
      {index === 0 && <IconButton icon="sideL" label={left ? "Hide left sidebar" : "Show left sidebar"} pressed={left} on={false} onClick={() => shell.toggleSide("left")} />}
      <TabStrip pane={pane} index={index} twoPanes={twoPanes} />
      <div className="end">{pane.stacked && <span className="muted" style={{ whiteSpace: "nowrap", marginRight: 4 }}>{pane.tabs.length} stacked</span>}
        <IconButton icon="more" label="Pane options: split, stack" aria-haspopup="menu" onClick={(event) => openMenu(event.currentTarget, [
          { label: twoPanes ? "Move tab to other pane" : "Split right", icon: "split", keys: "Ctrl+\\", disabled: twoPanes && pane.tabs.length < 2, run: () => shell.split("row") },
          !twoPanes && { label: "Split down", icon: "splitD", run: () => shell.split("col") },
          twoPanes && { label: "Close this pane", icon: "x", run: () => shell.closePane() },
          { label: pane.stacked ? "Unstack tabs" : "Stack tabs", icon: "stack", run: () => shell.toggleStack(index) },
        ], { right: true, label: "Pane options" })} />
        {last && panels.length > 0 && <IconButton icon="sideR" label={right ? "Hide right sidebar" : "Show right sidebar"} pressed={right} on={false} onClick={() => shell.toggleSide("right")} />}</div>
    </div>
    {/* One shape whether the tabs are stacked or not: stacking must not move the page to another parent. */}
    <div className={cx("stack", !pane.stacked && "flat")}>{pane.stacked && pane.tabs.slice(0, at).map(spine)}<div className="stack-main">
      <div className="vh"><IconButton icon="back" label="Back" keys="Alt+←" disabled={!canBack(tab)} onClick={() => shell.back(tab.id)} />
        <IconButton icon="fwd" label="Forward" keys="Alt+→" disabled={!canForward(tab)} onClick={() => shell.forward(tab.id)} />
        {/* The page fills the first; until it does, the tab's title stands in. */}
        <div className="crumb" ref={setCrumb} /><div className="crumb crumb-fb"><b {...bidi(title)}>{title}</b></div>
        <div className="acts" ref={setActs} /></div>
      <div className="pane-host" ref={setHost} />
    </div>{pane.stacked && pane.tabs.slice(at + 1).map(spine)}</div>
  </section>;
}

/** Bodies whose tab has left the front. The next body in the same pane takes them out of the window. */
const left = new WeakSet<Element>();

/** What has the keyboard and how far things are scrolled inside `el`, to put back after the element moved. */
function holdOver(el: HTMLElement): () => void {
  const active = document.activeElement instanceof HTMLElement && el.contains(document.activeElement) ? document.activeElement : null;
  const scrolled: [Element, number, number][] = [];
  if (el.isConnected) for (const node of el.querySelectorAll("*")) if (node.scrollTop || node.scrollLeft) scrolled.push([node, node.scrollTop, node.scrollLeft]);
  return () => {
    for (const [node, top, left] of scrolled) { node.scrollTop = top; node.scrollLeft = left; }
    if (active && document.activeElement !== active) active.focus({ preventScroll: true });
  };
}

/**
 * The tab in front of a pane: its page and its side page. It belongs to the tab, not to the pane, and
 * draws into an element of its own that is put into whichever pane shows the tab. So a tab that moves
 * to the other pane keeps its page as it is, with an unsaved edit, the caret and the place it was
 * scrolled to. Only a tab that leaves the front is taken down.
 */
function TabBody({ pane, index, focused, parts, slots }: { pane: Pane; index: number; focused: boolean; parts: PaneParts | null; slots: Pick<Slots, "status" | "right" | "rightPanel"> }) {
  const tab = activeTab(pane), where = locOf(tab);
  const peekW = useLayout((l) => l.peekW);
  const [el] = useState(() => document.createElement("div"));
  const [placed, setPlaced] = useState(false);
  const [peekNav, setPeekNav] = useState<HTMLElement | null>(null), [peekActs, setPeekActs] = useState<HTMLElement | null>(null);
  const peek = where.peek ?? null, title = titleOf(tab);
  const crumb = parts?.crumb ?? null, acts = parts?.acts ?? null, host = parts?.host ?? null;
  useLayoutEffect(() => {
    el.className = cx("pane-body", peek && "has-peek");
    el.dataset.view = where.view;
    el.setAttribute("role", "tabpanel");
    el.setAttribute("aria-label", title);
  }, [el, !peek, where.view, title]);
  useLayoutEffect(() => {
    if (!host) return;
    if (el.parentElement !== host) {
      const back = holdOver(el);
      host.appendChild(el);
      back();
      setPlaced(true);
    }
    // The body of the tab that was here before goes now, not earlier: its page noted where it was
    // scrolled to while it was taken down, and needed its element in the window for that.
    for (const child of [...host.children]) if (child !== el && left.has(child)) child.remove();
  }, [el, host]);
  useLayoutEffect(() => { left.delete(el); return () => { left.add(el); }; }, [el]);
  // The page is not a child of the pane in React's tree, so the pane hears of the pointer and the focus here.
  const pane_ = useRef(index);
  pane_.current = index;
  useEffect(() => {
    const focus = () => { shell.focusPane(pane_.current); };
    el.addEventListener("pointerdown", focus, true);
    el.addEventListener("focusin", focus, true);
    return () => { el.removeEventListener("pointerdown", focus, true); el.removeEventListener("focusin", focus, true); };
  }, [el]);
  const base = useMemo<PageInfo>(() => ({ tabId: tab.id, view: where.view, place: "tab", pane: index, active: focused, lead: focused && !peek,
    slots: { crumb, acts, peekNav, ...slots } }), [tab.id, where.view, index, focused, !peek, crumb, acts, peekNav, slots.status, slots.right, slots.rightPanel]);
  const side = useMemo<PageInfo | null>(() => peek && { tabId: tab.id, view: peek.view, place: "peek", pane: index, active: focused, lead: focused,
    slots: { crumb: null, acts: peekActs, peekNav: null, ...slots } }, [tab.id, peek?.view, index, focused, peekActs, slots.status, slots.right, slots.rightPanel]);
  const handle = useHandle((x) => { const r = el.getBoundingClientRect(); shell.setPeekWidth((r.right - x) / r.width * 100); }, (step) => shell.setPeekWidth(peekW - step * 2));
  // A page starts once its element is in the window: what it measures when it starts must be real.
  if (!placed) return null;
  return createPortal(<>
    <PageHost key={where.view} where={where} info={base} />
    {peek && side && <aside className="peek" aria-label="Side page" style={{ ["--pw" as string]: peekW + "%" }}>
      <div className="peek-h"><div className="acts" ref={setPeekNav} /><span className="sp" /><div className="acts" ref={setPeekActs} /><span className="vr" />
        <IconButton icon="fit" label="Open as a full tab" onClick={() => shell.peekToTab(tab.id)} />
        <IconButton icon="x" label="Close side page" keys="Esc" onClick={() => shell.closePeek(tab.id)} /></div>
      <div className="peek-body"><PageHost key={"peek/" + peek.view} where={peek} info={side} /></div>
      <div className="rz" tabIndex={0} role="separator" aria-orientation="vertical" aria-label="Resize side page" aria-valuenow={Math.round(peekW)}
        aria-valuemin={LIMITS.peek[0]} aria-valuemax={LIMITS.peek[1]} {...handle} /></aside>}
  </>, el);
}

export function Workspace({ slots }: { slots: Pick<Slots, "status" | "right" | "rightPanel"> }) {
  const panes = useLayout((l) => l.panes), cur = useLayout((l) => l.cur), dir = useLayout((l) => l.splitDir), ratio = useLayout((l) => l.ratio);
  const work = useRef<HTMLElement>(null);
  const col = dir === "col" && panes.length > 1;
  const handle = useHandle((x, y) => { const r = work.current!.getBoundingClientRect(); shell.setRatio(col ? (y - r.top) / r.height : (x - r.left) / r.width); },
    (step) => shell.setRatio(ratio + step * 0.04), col);
  const [parts, setParts] = useState<(PaneParts | null)[]>([]);
  const onParts = useCallback((index: number, next: PaneParts | null) => setParts((was) => {
    const old = was[index] ?? null;
    if (old === next || old && next && old.crumb === next.crumb && old.acts === next.acts && old.host === next.host) return was;
    const out = [...was];
    out[index] = next;
    return out;
  }), []);
  const focusedPane = Math.min(cur, panes.length - 1);
  return <main id="work" ref={work} className={cx("work", col && "col")}>
    {panes.map((pane, i) => <Fragment key={i}>
      {i > 0 && <div className="split-rz" tabIndex={0} role="separator" aria-orientation={col ? "horizontal" : "vertical"} aria-label="Resize panes"
        aria-valuenow={Math.round(ratio * 100)} aria-valuemin={25} aria-valuemax={75} {...handle} />}
      <PaneView pane={pane} index={i} count={panes.length} last={i === panes.length - 1} focused={i === focusedPane} onParts={onParts} /></Fragment>)}
    {/* Pages are keyed by their tab, beside the panes: a tab that changes its pane is the same page. */}
    {panes.map((pane, i) => <TabBody key={activeTab(pane).id} pane={pane} index={i} focused={i === focusedPane} parts={parts[i] ?? null} slots={slots} />)}
  </main>;
}
