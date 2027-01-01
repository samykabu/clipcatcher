// Menus, tooltips, toasts and dialogs. One <Layer /> near the root draws them all; anything may call
// openMenu(), toast(), confirm() and ask() from anywhere, also outside React.
import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import type { ReactNode } from "react";
import { createPortal } from "react-dom";
import { Button, IconButton, Keys, Labeled, cx } from "./controls";
import { Icon } from "./Icon";
import type { IconName } from "./Icon";
import { fixedControls, placeToasts } from "./toastPlace";

/* ---------- a small store ---------- */
export type MenuItem = "-" | false | null | undefined | { head: string } | {
  label: string; run: () => void; icon?: IconName; swatch?: string; checked?: boolean; keys?: string;
  danger?: boolean; disabled?: boolean; /** Stay open after the click. */ keep?: boolean;
};
type At = Element | { x: number; y: number };
interface MenuState { at: At; items: Exclude<MenuItem, false | null | undefined>[]; right?: boolean; side?: boolean; back: Element | null; label?: string }
export interface ToastOptions { undo?: () => void; action?: [string, () => void]; ms?: number; bad?: boolean;
  /** Stays until dismissToast(), and draws its own frame (`.toast`) and close button. */ sticky?: boolean }
interface ToastState extends ToastOptions { id: number; message: ReactNode }
interface AskState {
  id: number; title: string; body?: ReactNode; action: string; danger?: boolean; icon?: IconName;
  input?: { label: string; initial: string; hint?: string; check?: (value: string) => string | null };
  done: (value: string | boolean | null) => void;
}
interface ShownState { id: number; render: (close: () => void) => ReactNode }
interface State { menu: MenuState | null; toasts: ToastState[]; asks: AskState[]; shown: ShownState[]; said: string }

let state: State = { menu: null, toasts: [], asks: [], shown: [], said: "" };
const listeners = new Set<() => void>();
const set = (patch: Partial<State>) => { state = { ...state, ...patch }; listeners.forEach((fn) => fn()); };
const subscribe = (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn); }; };
let nextId = 0;
const timers = new Map<number, ReturnType<typeof setTimeout>>();

/** Open a menu under an element, or at a point for a context menu. */
export function openMenu(at: At, items: MenuItem[], options: { right?: boolean; side?: boolean; label?: string } = {}) {
  const shown = items.filter((item): item is Exclude<MenuItem, false | null | undefined> => !!item);
  set({ menu: { at, items: shown, ...options, back: typeof document === "undefined" ? null : document.activeElement } });
}
export function closeMenu(refocus = false) {
  const menu = state.menu;
  if (!menu) return;
  set({ menu: null });
  if (refocus && menu.back instanceof HTMLElement && menu.back.isConnected) menu.back.focus();
}
/** Read a line to screen readers without showing it. */
export const say = (text: string) => set({ said: text });

/** A short message at the bottom right. `undo` adds an Undo button; at most three show at once. */
export function toast(message: ReactNode, options: ToastOptions = {}) {
  const id = ++nextId;
  // What stays is not pushed out by three short messages.
  const short = [...state.toasts.filter((item) => !item.sticky), ...(options.sticky ? [] : [{ id, message, ...options }])].slice(-3);
  set({ toasts: [...state.toasts, { id, message, ...options }].filter((item) => item.sticky || short.some((kept) => kept.id === item.id)) });
  if (!options.sticky) timers.set(id, setTimeout(() => dismissToast(id), options.ms ?? (options.undo || options.action ? 10_000 : options.bad ? 8_000 : 5_000)));
  return id;
}
export const toastShown = (id: number) => state.toasts.some((item) => item.id === id);
export function dismissToast(id: number) {
  clearTimeout(timers.get(id));
  timers.delete(id);
  set({ toasts: state.toasts.filter((item) => item.id !== id) });
}

/** Ask yes or no. Resolves to true only when the action button is pressed. */
export const confirm = (options: { title: string; body?: ReactNode; action: string; danger?: boolean; icon?: IconName }) =>
  new Promise<boolean>((resolve) => set({ asks: [...state.asks, { ...options, id: ++nextId, done: (value) => resolve(value === true) }] }));
/** Ask for one line of text. Resolves to null when cancelled. */
export const ask = (options: { title: string; label: string; action: string; initial?: string; hint?: string; body?: ReactNode;
  check?: (value: string) => string | null }) =>
  new Promise<string | null>((resolve) => set({ asks: [...state.asks, { id: ++nextId, title: options.title, body: options.body, action: options.action,
    input: { label: options.label, initial: options.initial ?? "", hint: options.hint, check: options.check },
    done: (value) => resolve(typeof value === "string" ? value : null) }] }));

/**
 * Show a window of your own (a <Dialog>) over the app, from anywhere. `render` gets the function that
 * closes it; the answer closes it too. It goes with everything else at a lock or a vault switch.
 */
export function showDialog(render: (close: () => void) => ReactNode): () => void {
  const id = ++nextId;
  const close = () => { if (state.shown.some((item) => item.id === id)) set({ shown: state.shown.filter((item) => item.id !== id) }); };
  set({ shown: [...state.shown, { id, render: () => render(close) }] });
  return close;
}

/**
 * Drop everything that is open, for a lock, a vault switch and tests. A question that goes this way is
 * answered as cancelled: whoever asked is waiting for the answer, and would wait for ever otherwise.
 */
export function resetOverlays() {
  timers.forEach(clearTimeout);
  timers.clear();
  const open = state.asks;
  set({ menu: null, toasts: [], asks: [], shown: [], said: "" });
  for (const item of open) item.done(null);
}

/* ---------- menu ---------- */
const clamp = (value: number, low: number, high: number) => Math.max(low, Math.min(high, value));

function Menu({ menu }: { menu: MenuState }) {
  const ref = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<{ left: number; top: number } | null>(null);
  useLayoutEffect(() => {
    const el = ref.current!;
    const at = menu.at;
    const r = at instanceof Element ? at.getBoundingClientRect() : { left: at.x, right: at.x, top: at.y, bottom: at.y };
    const w = el.offsetWidth, h = el.offsetHeight;
    let x = menu.right ? r.right - w : r.left, y = r.bottom + 4;
    if (menu.side) { x = r.right + 4; y = r.top; }
    x = clamp(x, 8, window.innerWidth - w - 8);
    if (y + h > window.innerHeight - 8) y = Math.max(8, (at instanceof Element ? r.top - 4 : r.top) - h);
    setPlace({ left: x, top: y });
  }, [menu]);
  // The menu is hidden until it has its place, and a hidden element cannot take the focus.
  const placed = !!place;
  useLayoutEffect(() => { if (placed) ref.current?.querySelector<HTMLElement>(".mi:not([disabled])")?.focus({ preventScroll: true }); }, [placed, menu]);
  useEffect(() => {
    const away = (event: Event) => { if (!ref.current?.contains(event.target as Node)) closeMenu(); };
    const gone = () => closeMenu();
    document.addEventListener("pointerdown", away, true);
    window.addEventListener("resize", gone);
    window.addEventListener("blur", gone);
    return () => { document.removeEventListener("pointerdown", away, true); window.removeEventListener("resize", gone); window.removeEventListener("blur", gone); };
  }, []);
  return <div ref={ref} className="menu" role="menu" aria-label={menu.label ?? "Menu"} style={place ?? { left: 0, top: 0, visibility: "hidden" }}
    onContextMenu={(event) => event.preventDefault()}
    onKeyDown={(event) => {
      // Keys typed in a menu belong to the menu, not to the page behind it.
      event.stopPropagation();
      const items = [...event.currentTarget.querySelectorAll<HTMLElement>(".mi:not([disabled])")];
      const at = items.indexOf(document.activeElement as HTMLElement);
      const go = (index: number) => { event.preventDefault(); items[(index + items.length) % items.length]?.focus(); };
      if (event.key === "ArrowDown") go(at + 1);
      else if (event.key === "ArrowUp") go(at - 1);
      else if (event.key === "Home") go(0);
      else if (event.key === "End") go(items.length - 1);
      else if (event.key === "Escape" || event.key === "Tab") { event.preventDefault(); event.stopPropagation(); closeMenu(true); }
      else if (event.key.length === 1) {
        const hit = items.find((item, i) => i > at && item.textContent?.trim().toLowerCase().startsWith(event.key.toLowerCase()))
          ?? items.find((item) => item.textContent?.trim().toLowerCase().startsWith(event.key.toLowerCase()));
        hit?.focus();
      }
    }}>
    {menu.items.map((item, i) => item === "-" ? <hr key={i} /> : "head" in item ? <div key={i} className="mh">{item.head}</div>
      : <button key={i} type="button" className={cx("mi", item.danger && "danger")} role={item.checked === undefined ? "menuitem" : "menuitemradio"}
        aria-checked={item.checked} disabled={item.disabled} tabIndex={-1}
        onClick={() => { if (!item.keep) closeMenu(true); item.run(); }}>
        {item.icon ? <Icon name={item.icon} /> : item.swatch !== undefined ? <span className={"swatch cat-" + item.swatch} />
          : item.checked !== undefined ? <span className="ck">{item.checked && <Icon name="check" />}</span> : null}
        <span className="ml" dir="auto">{item.label}</span>{item.keys && <span className="k">{item.keys}</span>}</button>)}
  </div>;
}

/* ---------- tooltips: any element with data-tip, after a short wait or on keyboard focus ---------- */
function Tooltips() {
  const [tip, setTip] = useState<{ text: string; keys?: string; rect: DOMRect; side: boolean } | null>(null);
  const ref = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<{ left: number; top: number } | null>(null);
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const target = (event: Event) => event.target instanceof Element ? event.target.closest<HTMLElement>("[data-tip]") : null;
    const show = (el: HTMLElement) => { if (el.isConnected && el.dataset.tip) setTip({ text: el.dataset.tip, keys: el.dataset.key, rect: el.getBoundingClientRect(), side: !!el.closest(".ribbon") }); };
    const hide = () => { clearTimeout(timer); setTip(null); };
    const over = (event: Event) => { const el = target(event); if (!el) return; clearTimeout(timer); timer = setTimeout(() => show(el), 420); };
    const out = (event: Event) => { if (target(event)) hide(); };
    const focus = (event: Event) => { const el = target(event); if (el?.matches(":focus-visible")) show(el); };
    document.addEventListener("mouseover", over);
    document.addEventListener("mouseout", out);
    document.addEventListener("focusin", focus);
    document.addEventListener("focusout", hide);
    document.addEventListener("pointerdown", hide, true);
    document.addEventListener("keydown", hide, true);
    return () => { hide(); document.removeEventListener("mouseover", over); document.removeEventListener("mouseout", out); document.removeEventListener("focusin", focus);
      document.removeEventListener("focusout", hide); document.removeEventListener("pointerdown", hide, true); document.removeEventListener("keydown", hide, true); };
  }, []);
  useLayoutEffect(() => {
    if (!tip || !ref.current) { setPlace(null); return; }
    const w = ref.current.offsetWidth, h = ref.current.offsetHeight, r = tip.rect;
    let x = r.left + r.width / 2 - w / 2, y = r.bottom + 6;
    if (tip.side) { x = r.right + 8; y = r.top + r.height / 2 - h / 2; }
    if (y + h > window.innerHeight - 4) y = r.top - h - 6;
    setPlace({ left: clamp(x, 4, window.innerWidth - w - 4), top: y });
  }, [tip]);
  // The control already has the text as its name, so the tooltip is only for the eye.
  return tip && <div ref={ref} className="tip" aria-hidden="true" style={place ?? { left: 0, top: 0, visibility: "hidden" }}>
    {tip.text}{tip.keys && <kbd>{tip.keys}</kbd>}</div>;
}

/* ---------- dialog ---------- */
const focusable = 'button:not([disabled]),[href],input:not([disabled]),select:not([disabled]),textarea:not([disabled]),[tabindex]:not([tabindex="-1"])';
const layer = () => document.getElementById("layer") ?? document.body;

/**
 * A window over the app. Focus stays inside, Escape and the X close it, and focus returns to where it was.
 * `easy` also closes on a click outside; leave it off when the dialog holds typed text.
 */
export function Dialog({ title, icon, children, footer, onClose, width, top, easy, className, hideTitle, bare }: {
  title: string; icon?: IconName; children: ReactNode; footer?: ReactNode; onClose: () => void; width?: number;
  /** Near the top of the window, as a palette. */ top?: boolean; easy?: boolean; className?: string; hideTitle?: boolean; bare?: boolean;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    const back = document.activeElement;
    const el = ref.current!;
    (el.querySelector<HTMLElement>("[data-autofocus]") ?? el.querySelector<HTMLElement>(".db " + focusable.split(",").join(",.db "))
      ?? el.querySelector<HTMLElement>(".df .pri") ?? el.querySelector<HTMLElement>(focusable))?.focus();
    return () => { if (back instanceof HTMLElement && back.isConnected) back.focus(); };
  }, []);
  // A step change can remove the focused field. Keep Tab and Escape in the front dialog.
  useEffect(() => {
    const el = ref.current;
    if (el && document.activeElement === document.body && [...document.querySelectorAll(".dialog")].at(-1) === el) {
      el.querySelector<HTMLElement>(focusable)?.focus();
    }
  });
  return createPortal(<div className={cx("scrim", top && "top")} onMouseDown={(event) => { if (easy && event.target === event.currentTarget) onClose(); }}>
    <div ref={ref} className={cx("dialog", className)} role="dialog" aria-modal="true" aria-label={title} style={width ? { ["--dw" as string]: width + "px" } : undefined}
      onKeyDown={(event) => {
        // The page behind a dialog gets no keys, also not through listeners on the window.
        event.stopPropagation();
        if (event.key === "Escape") { close.current(); return; }
        if (event.key !== "Tab") return;
        const all = [...event.currentTarget.querySelectorAll<HTMLElement>(focusable)].filter((el) => el.offsetParent !== null);
        const first = all[0], last = all[all.length - 1];
        if (!first || !last) { event.preventDefault(); return; }
        if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last.focus(); }
        else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first.focus(); }
      }}>
      {!hideTitle && <div className="dh">{icon && <span className="pi"><Icon name={icon} /></span>}<h2>{title}</h2>
        <IconButton icon="x" label="Close" onClick={onClose} /></div>}
      {bare ? children : <div className="db">{children}</div>}
      {footer && <div className="df" data-clear="">{footer}</div>}
    </div></div>, layer());
}

function Ask({ item }: { item: AskState }) {
  const [value, setValue] = useState(item.input?.initial ?? "");
  const [problem, setProblem] = useState<string | null>(null);
  const finish = (result: string | boolean | null) => { set({ asks: state.asks.filter((other) => other.id !== item.id) }); item.done(result); };
  const submit = () => {
    if (!item.input) return finish(true);
    const text = value.trim();
    const wrong = text ? item.input.check?.(text) ?? null : "Type a name first.";
    if (wrong) setProblem(wrong); else finish(text);
  };
  return <Dialog title={item.title} icon={item.icon} onClose={() => finish(null)} easy={!item.input}
    footer={<><span className="sp" /><Button data-autofocus={item.danger ? "" : undefined} onClick={() => finish(null)}>Cancel</Button>
      <Button kind={item.danger ? "danger" : "primary"} onClick={submit} data-autofocus={item.input || item.danger ? undefined : ""}>{item.action}</Button></>}>
    {typeof item.body === "string" ? <p>{item.body}</p> : item.body}
    {item.input && <form onSubmit={(event) => { event.preventDefault(); submit(); }}><Labeled label={item.input.label} hint={item.input.hint} problem={problem}>
      <input className="input" data-autofocus="" dir="auto" value={value} maxLength={400} onFocus={(event) => event.target.select()}
        onChange={(event) => { setValue(event.target.value); setProblem(null); }} /></Labeled></form>}
  </Dialog>;
}

const Shown = ({ item }: { item: ShownState }) => <>{item.render(() => {})}</>;

/* ---------- the layer ---------- */
/** Draws every open menu, toast, tooltip and question. Put exactly one in the window. */
export function Layer() {
  const now = useSyncExternalStore(subscribe, () => state, () => state);
  const [host, setHost] = useState<HTMLElement | null>(null);
  useEffect(() => {
    let el = document.getElementById("layer");
    const made = !el;
    if (!el) { el = document.createElement("div"); el.id = "layer"; document.body.appendChild(el); }
    setHost(el);
    return () => { if (made) el?.remove(); };
  }, []);
  // The toasts keep off every control that cannot be moved from under them. Looked at again while they
  // show, because a dialog or a tool bar may come up after the toast did.
  const stack = useRef<HTMLDivElement>(null);
  const shown = now.toasts.length;
  useLayoutEffect(() => {
    const el = stack.current;
    if (!el || !shown) return;
    const place = () => {
      const blocked = fixedControls(el), win = { w: document.documentElement.clientWidth, h: document.documentElement.clientHeight };
      const items = [...el.children] as HTMLElement[];
      items.forEach((item) => { item.style.display = ""; });
      // When the whole stack finds no free place, the older toasts wait unseen and the newest is placed alone.
      for (let hidden = 0; ; hidden++) {
        const box = el.getBoundingClientRect();
        const at = placeToasts({ w: box.width, h: box.height }, win, blocked);
        el.style.left = at.left + "px"; el.style.top = at.top + "px"; el.style.right = "auto"; el.style.bottom = "auto";
        if (at.free || hidden >= items.length - 1) break;
        items[hidden]!.style.display = "none";
      }
    };
    place();
    const timer = setInterval(place, 250);
    window.addEventListener("resize", place);
    return () => { clearInterval(timer); window.removeEventListener("resize", place); };
  }, [shown, now.toasts, host]);
  if (!host) return null;
  return <>{createPortal(<>
    {now.menu && <Menu menu={now.menu} />}
    <div className="toasts" ref={stack}>{now.toasts.map((item) => item.sticky ? <div key={item.id} className="stay">{item.message}</div> : <div key={item.id} className={cx("toast", item.bad && "bad")} role={item.bad ? "alert" : "status"}>
      {item.bad && <Icon name="warn" />}<span className="msg">{item.message}</span>
      {item.undo && <Button size="sm" onClick={() => { dismissToast(item.id); item.undo!(); }}>Undo</Button>}
      {item.action && <Button size="sm" onClick={() => { dismissToast(item.id); item.action![1](); }}>{item.action[0]}</Button>}
      <IconButton icon="x" label="Dismiss" onClick={() => dismissToast(item.id)} /></div>)}</div>
    <Tooltips />
    <div className="sr" aria-live="polite">{now.said}</div>
  </>, host)}{now.shown.map((item) => <Shown key={item.id} item={item} />)}{now.asks.slice(-1).map((item) => <Ask key={item.id} item={item} />)}</>;
}

export { Keys };
