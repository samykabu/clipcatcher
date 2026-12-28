import { sessionMap, sessionEpoch } from "../api/session.ts";
// A list that loads more while scrolling. It tells how much is shown, offers a button for people who
// do not scroll, says when the end is reached, brings the reader back to the top, and remembers the
// place when the reader goes away and comes back.
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { Button, cx } from "./controls";
import { Icon } from "./Icon";

// Numbers only. They stay when a protected folder locks, except those of its own lists.
const places = sessionMap<string, number>((key, _top, gone) => !gone.names(key));
/** Forget kept places, all or those that start with a prefix (for example when the vault changes). */
export function forgetPlaces(prefix = "") { for (const key of [...places.keys()]) if (key.startsWith(prefix)) places.delete(key); }

export const plural = (count: number, noun: string) => `${count.toLocaleString("en")} ${count === 1 ? noun.replace(/s$/, "") : noun}`;
/** "30 of 412 clips", for a count beside a list's tools. */
export const listCount = (shown: number, total: number, noun: string) =>
  shown < total ? `${shown.toLocaleString("en")} of ${plural(total, noun)}` : plural(total, noun);

/** How many items to show: starts at `step`, grows by `step`, and starts again when `resetKey` changes. */
export function usePaging(total: number, step: number, resetKey: string) {
  const [state, setState] = useState({ key: resetKey, count: step });
  const count = state.key === resetKey ? state.count : step;
  const more = useCallback(() => setState((prior) => ({ key: resetKey, count: (prior.key === resetKey ? prior.count : step) + step })), [resetKey, step]);
  return { shown: Math.min(count, total), more, hasMore: count < total };
}

export function InfiniteList({ keepKey, shown, total, noun, onMore, busy, children, className, label, problem }: {
  /** Names this list's scroll place. Give each list, per tab and scope, its own. */ keepKey: string;
  shown: number; total: number; /** Plural, lower case: "clips", "results". */ noun: string;
  /** Load or reveal the next step. May return a promise; the list waits for it. */ onMore: () => void | Promise<void>;
  busy?: boolean; children: ReactNode; className?: string; label?: string; /** Loading more failed: shown with the button to try again. */ problem?: string | null;
}) {
  const scroller = useRef<HTMLDivElement>(null);
  const sentinel = useRef<HTMLDivElement>(null);
  const waiting = useRef(false);
  const [far, setFar] = useState(false);
  const hasMore = shown < total;
  const more = useRef(onMore);
  more.current = onMore;
  const count = useRef(shown);
  count.current = shown;

  // The button may be pressed while a load that scrolling began is still on its way; that load then moves the focus.
  const focusWanted = useRef(false);
  const load = useCallback(async (focusNew: boolean) => {
    if (focusNew) focusWanted.current = true;
    if (waiting.current) return;
    waiting.current = true;
    // The first new item has the number of items shown so far, also when a long list draws only what is near the screen.
    const from = count.current;
    try { await more.current(); } finally { waiting.current = false; }
    // After the button, the keyboard goes on from the first new item.
    if (focusWanted.current) {
      focusWanted.current = false;
      // The new items may be drawn a frame or two later; wait for the first of them, but not for long.
      let tries = 0;
      const step = () => {
        const item = scroller.current?.querySelector<HTMLElement>(`[data-idx="${from}"]`);
        if (!item) { if (++tries < 30) requestAnimationFrame(step); return; }
        item.focus();
        // An item that is only a wrapper cannot take the focus; its first control can.
        if (document.activeElement !== item) item.querySelector<HTMLElement>("[tabindex], a[href], button")?.focus();
      };
      requestAnimationFrame(step);
    }
  }, []);

  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const epoch = sessionEpoch();
    el.scrollTop = places.get(keepKey) ?? 0;
    setFar(el.scrollTop > 500);
    return () => { if (epoch === sessionEpoch()) places.set(keepKey, el.scrollTop); };
  }, [keepKey]);
  useEffect(() => {
    const el = scroller.current, mark = sentinel.current;
    if (!el || !mark || !hasMore || busy || problem) return;
    const watch = new IntersectionObserver((entries) => { if (entries.some((entry) => entry.isIntersecting)) void load(false); }, { root: el, rootMargin: "0px 0px 240px 0px" });
    watch.observe(mark);
    return () => watch.disconnect();
  }, [hasMore, busy, problem, shown, load]);

  const toTop = () => {
    const el = scroller.current;
    if (!el) return;
    el.scrollTop = 0;
    (el.querySelector<HTMLElement>('[data-idx="0"]') ?? el).focus({ preventScroll: true });
  };
  return <div className="listwrap">
    <div ref={scroller} className={cx("scroll", className)} data-list tabIndex={-1} aria-label={label}
      onScroll={(event) => { const top = event.currentTarget.scrollTop; places.set(keepKey, top); if (top > 500 !== far) setFar(top > 500); }}>
      {children}
      {total > 0 && (hasMore
        ? <div className="more" ref={sentinel}>{problem ? <span role="alert">{problem}</span>
          : <><span className="spin" /><span role="status">Showing {listCount(shown, total, noun)}. More load as you scroll.</span></>}
          <Button size="sm" disabled={busy} onClick={() => void load(true)}>{problem ? "Try again" : "Load more"}</Button></div>
        // One row needs no word about its end.
        : total > 1 && <div className="more end"><span>End of the list. All {plural(total, noun)} are shown.</span>
          {total > 12 && <Button size="sm" kind="quiet" icon="chevD" onClick={toTop}>Back to top</Button>}</div>)}
    </div>
    {far && <button type="button" className="totop" aria-label="Back to top" data-tip="Back to top" onClick={toTop}><Icon name="chevD" size={14} /></button>}
  </div>;
}
