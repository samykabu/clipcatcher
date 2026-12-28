import { sessionMap } from "../../api/session.ts";
// The reader's place in a long list, kept as "this row, this far from the top" instead of a number of
// pixels. Rows far from the window are not laid out and only have a guessed height, so pixels drift;
// the row at the top of the window does not.
export interface Anchor { id: string; offset: number }

// Kept when a protected folder locks, unless the list or the row at its top went with the folder.
const kept = sessionMap<string, Anchor>((key, anchor, gone) => !gone.names(key) && !gone.clip(anchor.id));
export const placeOf = (key: string): Anchor | undefined => kept.get(key);
export function keepPlace(key: string, anchor: Anchor | null) {
  kept.delete(key);
  if (anchor) kept.set(key, anchor);
  if (kept.size > 80) kept.delete(kept.keys().next().value!);
}

/** The row at the top of a list's window. Asks the browser what is at a few points instead of measuring every row. */
export function capture(list: HTMLElement): Anchor | null {
  const box = list.getBoundingClientRect();
  if (!box.width || !box.height) return null;
  for (const y of [8, 40, 90, 160]) for (const x of [24, box.width / 2]) {
    const row = document.elementFromPoint(box.left + Math.min(x, box.width - 2), box.top + Math.min(y, box.height - 2))?.closest<HTMLElement>("[data-id]");
    if (row && list.contains(row)) return { id: row.dataset.id!, offset: row.getBoundingClientRect().top - box.top };
  }
  return null;
}
function put(list: HTMLElement, anchor: Anchor): boolean {
  const row = list.querySelector<HTMLElement>(`[data-id="${CSS.escape(anchor.id)}"]`);
  if (!row) return false;
  const off = row.getBoundingClientRect().top - list.getBoundingClientRect().top - anchor.offset;
  if (Math.abs(off) > 0.5) list.scrollTop += off;
  return true;
}
/**
 * Brings the row back to its place and holds it there while the list settles (rows get their real
 * heights, the pane changes its width). Lets go at once when the reader scrolls or types.
 */
export function hold(list: HTMLElement, anchor: Anchor, ms = 800): () => void {
  let done = false, frame = 0;
  const watch = new ResizeObserver(() => { if (!done) put(list, anchor); });
  const stop = () => { if (done) return; done = true; watch.disconnect(); cancelAnimationFrame(frame); clearTimeout(timer); for (const name of events) list.removeEventListener(name, stop); };
  const events = ["wheel", "pointerdown", "keydown", "touchstart"] as const;
  for (const name of events) list.addEventListener(name, stop, { passive: true });
  watch.observe(list);
  if (list.firstElementChild) watch.observe(list.firstElementChild);
  let frames = 0;
  const again = () => { if (done) return; put(list, anchor); if (++frames < 6) frame = requestAnimationFrame(again); };
  again();
  const timer = setTimeout(stop, ms);
  return stop;
}
