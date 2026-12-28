import { sessionMap, sessionEpoch } from "../../api/session.ts";
// Small pieces the reader's pages share.
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import type { Session } from "../../api/index.ts";
import { EmptyState } from "../../ui/index";

/** The small square in front of a feed's name: its first letter on its category's colour. */
export function Fav({ name, swatch }: { name: string; swatch: string }) {
  return <span className={"fav cat-" + swatch} aria-hidden="true">{[...name.trim()][0]?.toUpperCase() ?? ""}</span>;
}

/** Shown instead of a page while its vault is not open. Nothing of the vault is on screen then. */
export function Locked({ session, what }: { session: Session; what: string }) {
  if (session.state === "locked") return <EmptyState icon="lock" title="This vault is locked">{what} show again when you unlock it. Feeds are not checked while it is locked.</EmptyState>;
  if (session.state === "opening" || session.state === "switching") return <EmptyState icon="vault" title="Opening the vault">One moment.</EmptyState>;
  if (session.state === "unavailable") return <EmptyState icon="warn" title="The vault could not be opened">{session.problem?.message ?? "Its folder cannot be reached."}</EmptyState>;
  return <EmptyState icon="vault" title="No vault is open">Choose or make a vault first.</EmptyState>;
}

/* ---------- long lists: only the blocks near the screen are drawn ---------- */

/** A run of rows that is drawn or left out as one. `from` and `to` are places in the whole list. */
export interface Piece { key: string; from: number; to: number }
// Sizes and block numbers: they stay when only a protected folder locks, so a long list is drawn where it was.
const heights = sessionMap<string, number>((key, _height, gone) => !gone.names(key));
const seen = sessionMap<string, Set<string>>((key, _blocks, gone) => !gone.names(key));

/**
 * Draws a long list block by block. Blocks far from what is on screen become empty space of the height
 * they had, so thousands of rows cost as little as a few screens of them, and the scroll bar stays true.
 * It lives inside the scrolling element of an InfiniteList. `pin` is a row that must stay drawn (the
 * one the keyboard is on).
 */
export function Windowed({ pieces, keepKey, pin, estimate, render }: {
  pieces: Piece[]; keepKey: string; pin: number; estimate: (piece: Piece) => number; render: (piece: Piece) => ReactNode;
}) {
  const root = useRef<HTMLDivElement>(null);
  const [near, setNear] = useState<ReadonlySet<string>>(() => seen.get(keepKey) ?? new Set(pieces.slice(0, 2).map((piece) => piece.key)));
  const nearRef = useRef(near);
  nearRef.current = near;
  const watcher = useRef<IntersectionObserver | null>(null), sizes = useRef<ResizeObserver | null>(null);
  useEffect(() => {
    const scroller = root.current?.closest("[data-list]");
    if (!scroller) return;
    const epoch = sessionEpoch();
    watcher.current = new IntersectionObserver((entries) => {
      if (epoch !== sessionEpoch()) return;
      const next = new Set(nearRef.current);
      for (const entry of entries) { const key = (entry.target as HTMLElement).dataset.piece!; if (entry.isIntersecting) next.add(key); else next.delete(key); }
      if (next.size !== nearRef.current.size || [...next].some((key) => !nearRef.current.has(key))) { seen.set(keepKey, next); setNear(next); }
    }, { root: scroller, rootMargin: "1200px 0px 1200px 0px" });
    sizes.current = new ResizeObserver((entries) => {
      if (epoch !== sessionEpoch()) return;
      for (const entry of entries) { const el = entry.target as HTMLElement; if (el.dataset.drawn === "1" && el.offsetHeight > 0) heights.set(keepKey + "\u0000" + el.dataset.piece, el.offsetHeight); }
    });
    for (const el of root.current!.children) { watcher.current.observe(el); sizes.current.observe(el); }
    return () => { watcher.current?.disconnect(); sizes.current?.disconnect(); watcher.current = null; sizes.current = null; };
  }, [keepKey]);
  // New blocks are watched as they come.
  useLayoutEffect(() => { if (root.current) for (const el of root.current.children) { watcher.current?.observe(el); sizes.current?.observe(el); } }, [pieces.length, keepKey]);
  return <div ref={root} className="win" role="presentation">{pieces.map((piece, i) => {
    const drawn = near.has(piece.key) || (piece.from <= pin && pin < piece.to) || (pieces.length - i <= 1 && near.size === 0);
    return <div key={piece.key} className="win-piece" role="presentation" data-piece={piece.key} data-from={piece.from} data-to={piece.to} data-drawn={drawn ? "1" : "0"}
      style={drawn ? undefined : { height: heights.get(keepKey + "\u0000" + piece.key) ?? estimate(piece) }}>{drawn ? render(piece) : null}</div>;
  })}</div>;
}
/** Splits `count` rows into blocks of `size`; `breakAt` says where a new run must start (a new group or section). */
export function piecesOf(count: number, size: number, runKey: (index: number) => string): (Piece & { first: boolean })[] {
  const out: (Piece & { first: boolean })[] = [];
  let start = 0;
  for (let i = 1; i <= count; i++) {
    if (i < count && runKey(i) === runKey(start)) continue;
    for (let from = start; from < i; from += size) out.push({ key: `${runKey(start)}\u0001${from - start}`, from, to: Math.min(i, from + size), first: from === start });
    start = i;
  }
  return out;
}
/** Brings a row on screen and gives it the keyboard, also when its block is not drawn yet. */
export function focusRow(host: HTMLElement | null, index: number, focus = true) {
  if (!host) return;
  const find = () => host.querySelector<HTMLElement>(`[data-idx="${index}"]`);
  const land = (el: HTMLElement) => { if (focus) el.focus({ preventScroll: true }); el.scrollIntoView({ block: "nearest" }); };
  const now = find();
  if (now) { land(now); return; }
  [...host.querySelectorAll<HTMLElement>("[data-from]")].find((piece) => Number(piece.dataset.from) <= index && index < Number(piece.dataset.to))?.scrollIntoView({ block: "start" });
  let tries = 0;
  const again = () => { const el = find(); if (el) land(el); else if (++tries < 30) requestAnimationFrame(again); };
  requestAnimationFrame(again);
}
