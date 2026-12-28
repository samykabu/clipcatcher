// The geometry of a canvas: what is inside what, where a new card goes, how an arrow runs.
// No React and no backend, so it is tested on its own in test/canvas-logic.test.mjs.

export interface Box { x: number; y: number; w: number; h: number }
export interface View { x: number; y: number; zoom: number }

export const NODE_W = 230, NODE_H = 120, GAP = 20;
export const ZOOM_MIN = 0.2, ZOOM_MAX = 2;
/** The whole library never zooms out further than this by itself, so titles stay readable. */
export const ZOOM_READABLE = 0.52;

export const clamp = (value: number, low: number, high: number): number => Math.min(high, Math.max(low, value));

/** A card belongs to a group when its centre is inside it (the contract's rule). */
export const inGroup = (node: Box, group: Box): boolean => {
  const cx = node.x + node.w / 2, cy = node.y + node.h / 2;
  return cx > group.x && cx < group.x + group.w && cy > group.y && cy < group.y + group.h;
};
/** The group a card is in. With groups inside groups, the smallest wins. */
export function groupOf<G extends Box>(node: Box, groups: readonly G[]): G | null {
  let best: G | null = null;
  for (const group of groups) if (inGroup(node, group) && (!best || group.w * group.h < best.w * best.h)) best = group;
  return best;
}

/** The smallest box around everything. A made-up one for an empty canvas. */
export function bounds(boxes: readonly Box[]): Box {
  if (!boxes.length) return { x: 0, y: 0, w: 600, h: 400 };
  const x = Math.min(...boxes.map((b) => b.x)), y = Math.min(...boxes.map((b) => b.y));
  return { x, y, w: Math.max(...boxes.map((b) => b.x + b.w)) - x, h: Math.max(...boxes.map((b) => b.y + b.h)) - y };
}

/**
 * The view that shows everything in a window of `width` by `height`. It never zooms in past 100 %,
 * and not out past `least`: what does not fit then starts at the top left and is reached by panning.
 */
export function fitView(all: Box, width: number, height: number, least = ZOOM_MIN): View {
  if (!width || !height) return { x: 20, y: 60, zoom: Math.max(least, 0.6) };
  const zoom = clamp(Math.min((width - 64) / all.w, (height - 120) / all.h), least, 1);
  const wide = all.w * zoom > width - 60, tall = all.h * zoom > height - 116;
  return { x: wide ? 32 - all.x * zoom : (width - all.w * zoom) / 2 - all.x * zoom,
    y: tall ? 84 - all.y * zoom : (height - 40 - all.h * zoom) / 2 - all.y * zoom + 14, zoom };
}
/** Zoom to `zoom` keeping the point (px, py) of the window where it is. */
export function zoomAt(view: View, zoom: number, px: number, py: number): View {
  const next = clamp(zoom, ZOOM_MIN, ZOOM_MAX);
  return { x: px - (px - view.x) * next / view.zoom, y: py - (py - view.y) * next / view.zoom, zoom: next };
}
/** Pan just enough that `box` (in canvas units) is inside the window with a margin. The same view when it already is. */
export function reveal(view: View, box: Box, width: number, height: number, margin = 48): View {
  const left = box.x * view.zoom + view.x, top = box.y * view.zoom + view.y, right = left + box.w * view.zoom, bottom = top + box.h * view.zoom;
  let { x, y } = view;
  if (left < margin) x += margin - left; else if (right > width - margin) x -= Math.min(right - (width - margin), left - margin);
  if (top < margin) y += margin - top; else if (bottom > height - margin - 40) y -= Math.min(bottom - (height - margin - 40), top - margin);
  return x === view.x && y === view.y ? view : { x, y, zoom: view.zoom };
}

const overlaps = (a: Box, b: Box, pad = 0) => a.x < b.x + b.w + pad && a.x + a.w + pad > b.x && a.y < b.y + b.h + pad && a.y + a.h + pad > b.y;

/** Places for `count` new cards in a row of up to four, in free space below everything that is there. */
export function placeBelow(existing: readonly Box[], count: number, w = NODE_W, h = NODE_H): Box[] {
  const all = bounds(existing), startY = existing.length ? all.y + all.h + 30 : 40, startX = existing.length ? all.x + GAP : 40;
  return Array.from({ length: count }, (_, i) => ({ x: startX + (i % 4) * (w + GAP), y: startY + Math.floor(i / 4) * (h + GAP), w, h }));
}
/** A free place for one card inside a group: the first cell of a grid that no card covers. null when the group is full. */
export function placeInGroup(group: Box, nodes: readonly Box[], w = NODE_W, h = NODE_H, top = 30): Box | null {
  for (let y = group.y + top; y + h <= group.y + group.h - 10; y += h + GAP) {
    for (let x = group.x + GAP; x + w <= group.x + group.w - 10; x += w + GAP) {
      const spot = { x, y, w, h };
      if (!nodes.some((node) => overlaps(spot, node, 4))) return spot;
    }
  }
  return null;
}
/** A free place near (x, y): steps right and down until nothing is covered. */
export function placeNear(x: number, y: number, nodes: readonly Box[], w = NODE_W, h = NODE_H): Box {
  let spot = { x: Math.round(x), y: Math.round(y), w, h };
  for (let tries = 0; tries < 40 && nodes.some((node) => overlaps(spot, node)); tries++) spot = { ...spot, x: spot.x + 24, y: spot.y + 24 };
  return spot;
}
/** A box around some cards, with room for the name, for a new group. */
export function boxAround(nodes: readonly Box[]): Box {
  const b = bounds(nodes);
  return { x: b.x - 20, y: b.y - 24, w: b.w + 40, h: b.h + 44 };
}
/** The group grown so that it holds `box` with a margin. */
export function grown(group: Box, box: Box): Box {
  const x = Math.min(group.x, box.x - GAP), y = Math.min(group.y, box.y - 30);
  return { x, y, w: Math.max(group.x + group.w, box.x + box.w + GAP) - x, h: Math.max(group.y + group.h, box.y + box.h + GAP) - y };
}

/** An arrow from the edge of `a` to just before the edge of `b`: the path and where its label sits. */
export function edgePath(a: Box, b: Box): { d: string; mx: number; my: number } {
  const ax = a.x + a.w / 2, ay = a.y + a.h / 2, bx = b.x + b.w / 2, by = b.y + b.h / 2, across = Math.abs(bx - ax) > Math.abs(by - ay);
  const p1 = across ? [bx > ax ? a.x + a.w : a.x, ay] as const : [ax, by > ay ? a.y + a.h : a.y] as const;
  const p2 = across ? [bx > ax ? b.x - 6 : b.x + b.w + 6, by] as const : [bx, by > ay ? b.y - 6 : b.y + b.h + 6] as const;
  const mx = (p1[0] + p2[0]) / 2, my = (p1[1] + p2[1]) / 2;
  return { d: across ? `M${p1[0]} ${p1[1]}C${mx} ${p1[1]} ${mx} ${p2[1]} ${p2[0]} ${p2[1]}` : `M${p1[0]} ${p1[1]}C${p1[0]} ${my} ${p2[0]} ${my} ${p2[0]} ${p2[1]}`, mx, my };
}

/** Top to bottom, then left to right, as a person reads the canvas. Things on about the same line count as one row. */
export function readingOrder<T extends Box>(items: readonly T[], row = 60): T[] {
  return [...items].sort((a, b) => Math.abs(a.y - b.y) > row ? a.y - b.y : a.x - b.x || a.y - b.y);
}
/** The nearest thing from `from` in a direction, for the arrow keys. null when there is none that way. */
export function neighbour<T extends Box>(from: Box, items: readonly T[], direction: "left" | "right" | "up" | "down"): T | null {
  const fx = from.x + from.w / 2, fy = from.y + from.h / 2;
  let best: T | null = null, bestCost = Infinity;
  for (const item of items) {
    const dx = item.x + item.w / 2 - fx, dy = item.y + item.h / 2 - fy;
    const along = direction === "left" ? -dx : direction === "right" ? dx : direction === "up" ? -dy : dy;
    const off = direction === "left" || direction === "right" ? Math.abs(dy) : Math.abs(dx);
    if (along <= 1) continue;
    const cost = along + off * 2.5;
    if (cost < bestCost) { best = item; bestCost = cost; }
  }
  return best;
}

/** An id no other thing in the list has: prefix and the next free number. */
export function freshId(prefix: string, taken: readonly { id: string }[]): string {
  const have = new Set(taken.map((item) => item.id));
  let n = taken.length + 1;
  while (have.has(prefix + n)) n += 1;
  return prefix + n;
}
