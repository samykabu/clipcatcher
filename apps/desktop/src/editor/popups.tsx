// Menus and tooltips for the editor. They are drawn in a layer on the page, above everything in the editor.
import { useEffect, useLayoutEffect, useRef } from "react";
import type { ReactNode } from "react";
import { createPortal } from "react-dom";
import { Icon } from "./icons";

export function Layer({ children }: { children: ReactNode }) {
  return createPortal(<div className="cfe-layer">{children}</div>, document.body);
}

export type MenuItem = "-" | { head: string } | { custom: ReactNode }
  | { label: string; icon?: string; shortcut?: string; checked?: boolean; detail?: string; run(): void };

/** Keep a floating box on the screen, below (or above) the place it belongs to. */
export function place(box: HTMLElement, at: { left: number; top: number; bottom: number; right?: number }, alignRight = false) {
  const width = box.offsetWidth, height = box.offsetHeight;
  const left = alignRight && at.right !== undefined ? at.right - width : at.left;
  box.style.left = Math.max(8, Math.min(left, innerWidth - width - 8)) + "px";
  box.style.top = (at.bottom + height + 12 > innerHeight ? Math.max(8, at.top - height - 6) : at.bottom + 6) + "px";
}

export function Menu({ anchor, items, onClose, alignRight, label }: {
  anchor: HTMLElement; items: MenuItem[]; onClose(): void; alignRight?: boolean; label: string;
}) {
  const box = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    place(box.current!, anchor.getBoundingClientRect(), alignRight);
    box.current!.querySelector<HTMLElement>(".cfe-mi")?.focus();
  }, [anchor, alignRight]);
  useEffect(() => {
    const outside = (event: MouseEvent) => {
      if (!box.current?.contains(event.target as Node) && !anchor.contains(event.target as Node)) onClose();
    };
    document.addEventListener("mousedown", outside, true);
    return () => document.removeEventListener("mousedown", outside, true);
  }, [anchor, onClose]);
  const keys = (event: React.KeyboardEvent) => {
    const all = [...box.current!.querySelectorAll<HTMLElement>(".cfe-mi")];
    const index = all.indexOf(document.activeElement as HTMLElement);
    const go = (to: number) => { event.preventDefault(); all[(to + all.length) % all.length]?.focus(); };
    if (event.key === "ArrowDown") go(index + 1);
    else if (event.key === "ArrowUp") go(index - 1);
    else if (event.key === "Home") go(0);
    else if (event.key === "End") go(all.length - 1);
    else if (event.key === "Escape" || event.key === "Tab") { event.preventDefault(); event.stopPropagation(); onClose(); anchor.focus(); }
  };
  return <Layer><div className="cfe-menu" role="menu" aria-label={label} ref={box} onKeyDown={keys}>
    {items.map((item, index) => item === "-" ? <hr key={index} />
      : "head" in item ? <div className="cfe-mh" key={index}>{item.head}</div>
      : "custom" in item ? <div className="cfe-mpad" key={index}>{item.custom}</div>
      : <button type="button" key={index} className="cfe-mi" role={item.checked === undefined ? "menuitem" : "menuitemcheckbox"}
          aria-checked={item.checked} tabIndex={-1} onClick={() => { onClose(); item.run(); }}>
          {item.icon ? <Icon name={item.checked ? "check" : item.icon} /> : item.checked !== undefined ? <Icon name={item.checked ? "check" : "none"} /> : null}
          <span className="cfe-grow" dir="auto">{item.label}</span>
          {item.detail && <span className="cfe-k">{item.detail}</span>}
          {item.shortcut && <span className="cfe-k">{item.shortcut}</span>}
        </button>)}
  </div></Layer>;
}

/** Tooltips for everything under `root` that has data-tip, with its shortcut from data-key. Shown on hover and on keyboard focus. */
export function useTips(root: React.RefObject<HTMLElement | null>) {
  useEffect(() => {
    const host = root.current;
    if (!host) return;
    let tip: HTMLElement | null = null;
    let timer = 0;
    const hide = () => { clearTimeout(timer); tip?.remove(); tip = null; };
    const show = (target: HTMLElement) => {
      hide();
      timer = window.setTimeout(() => {
        if (!target.isConnected) return;
        tip = document.createElement("div");
        tip.className = "cfe-layer cfe-tip";
        tip.setAttribute("role", "tooltip");
        tip.textContent = target.dataset.tip ?? "";
        if (target.dataset.key) {
          const key = document.createElement("kbd");
          key.textContent = target.dataset.key;
          tip.append(key);
        }
        document.body.append(tip);
        const at = target.getBoundingClientRect();
        tip.style.left = Math.max(8, Math.min(at.left + at.width / 2 - tip.offsetWidth / 2, innerWidth - tip.offsetWidth - 8)) + "px";
        tip.style.top = (at.bottom + tip.offsetHeight + 8 > innerHeight ? at.top - tip.offsetHeight - 6 : at.bottom + 6) + "px";
      }, 350);
    };
    const over = (event: Event) => {
      const target = (event.target as HTMLElement).closest?.<HTMLElement>("[data-tip]");
      if (target && host.contains(target)) show(target);
    };
    const focus = (event: Event) => { if ((event.target as HTMLElement).matches?.(":focus-visible")) over(event); };
    host.addEventListener("mouseover", over);
    host.addEventListener("mouseout", hide);
    host.addEventListener("mousedown", hide);
    host.addEventListener("focusin", focus);
    host.addEventListener("focusout", hide);
    host.addEventListener("keydown", hide);
    return () => {
      hide();
      host.removeEventListener("mouseover", over);
      host.removeEventListener("mouseout", hide);
      host.removeEventListener("mousedown", hide);
      host.removeEventListener("focusin", focus);
      host.removeEventListener("focusout", hide);
      host.removeEventListener("keydown", hide);
    };
  }, [root]);
}
