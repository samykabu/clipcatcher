// A small card that opens from a control and stays beside it: not a menu (it holds words and buttons) and
// not a window over the app (the page behind stays in use). It opens on a click, Enter or Space of its
// control, takes the focus, keeps Tab inside, and closes on Escape, a click elsewhere or a resize.
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { createPortal } from "react-dom";

const focusable = 'button:not([disabled]),[href],input:not([disabled]),select:not([disabled]),textarea:not([disabled]),[tabindex]:not([tabindex="-1"])';

/**
 * `anchor` is the control that opened it: the card sits above it (below when there is no room) and the
 * focus goes back to it on Escape. The control itself carries aria-expanded and aria-controls={id}.
 */
export function Popover({ anchor, id, label, onClose, children, className }: {
  anchor: HTMLElement | null; id?: string; label: string; onClose: () => void; children: ReactNode; className?: string;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  close.current = onClose;
  const [place, setPlace] = useState<{ left: number; top: number } | null>(null);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const position = () => {
      const r = anchor?.isConnected ? anchor.getBoundingClientRect() : { left: 8, top: window.innerHeight - 8, bottom: window.innerHeight - 8 };
      const w = el.offsetWidth, h = el.offsetHeight;
      let top = r.top - h - 6;
      if (top < 8) top = Math.min(window.innerHeight - h - 8, r.bottom + 6);
      setPlace({ left: Math.max(8, Math.min(r.left, window.innerWidth - w - 8)), top: Math.max(8, top) });
    };
    position();
    const observer = new ResizeObserver(position);
    observer.observe(el);
    if (anchor) observer.observe(anchor);
    return () => observer.disconnect();
  }, [anchor]);
  // Hidden until it has its place, and a hidden element cannot take the focus.
  const placed = !!place;
  useLayoutEffect(() => {
    const el = ref.current;
    if (placed && el && (document.activeElement === anchor || document.activeElement === document.body))
      (el.querySelector<HTMLElement>("[data-autofocus]") ?? el.querySelector<HTMLElement>(focusable) ?? el).focus({ preventScroll: true });
  }, [placed, anchor, children]);
  useEffect(() => {
    const away = (event: Event) => { const at = event.target as Node; if (!ref.current?.contains(at) && !anchor?.contains(at)) close.current(); };
    const gone = () => close.current();
    document.addEventListener("pointerdown", away, true);
    window.addEventListener("resize", gone);
    return () => { document.removeEventListener("pointerdown", away, true); window.removeEventListener("resize", gone); };
  }, [anchor]);
  return createPortal(<div ref={ref} id={id} className={"pop" + (className ? " " + className : "")} role="dialog" aria-label={label} tabIndex={-1}
    style={place ?? { left: 0, top: 0, visibility: "hidden" }}
    onKeyDown={(event) => {
      // Keys typed in the card belong to the card, not to the page behind it.
      event.stopPropagation();
      if (event.key === "Escape") { event.preventDefault(); close.current(); if (anchor?.isConnected) anchor.focus(); return; }
      if (event.key !== "Tab") return;
      const all = [...event.currentTarget.querySelectorAll<HTMLElement>(focusable)].filter((el) => el.offsetParent !== null);
      const first = all[0], last = all[all.length - 1];
      if (!first || !last) { event.preventDefault(); return; }
      if (event.shiftKey && (document.activeElement === first || document.activeElement === event.currentTarget)) { event.preventDefault(); last.focus(); }
      else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first.focus(); }
    }}>{children}</div>, document.getElementById("layer") ?? document.body);
}
