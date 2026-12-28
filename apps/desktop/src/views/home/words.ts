// Small sums and words of Home. No React, no backend: tested in test/home-words.test.mjs.
export const MINUTES = [10, 20, 40] as const;
export type Minutes = typeof MINUTES[number];

const day = new Intl.DateTimeFormat("en-GB", { weekday: "long", day: "numeric", month: "long" });
/** "Thursday 24 December". */
export const todayLine = (date: Date): string => day.format(date).replace(",", "");

/** "5 min ago", "3 h ago", "yesterday", "4 days ago", for the age of an article. */
export function ago(then: number, now: number): string {
  const seconds = Math.max(0, now - then);
  if (seconds < 3600) return `${Math.max(1, Math.round(seconds / 60))} min ago`;
  if (seconds < 86_400) return `${Math.floor(seconds / 3600)} h ago`;
  const days = Math.floor(seconds / 86_400);
  return days === 1 ? "yesterday" : `${days} days ago`;
}

export interface Box { x: number; y: number; w: number; h: number }
/** The smallest box around all shapes; a fixed one when there are none. */
export function bounds(shapes: readonly Box[]): Box {
  if (!shapes.length) return { x: 0, y: 0, w: 600, h: 400 };
  const x = Math.min(...shapes.map((s) => s.x)), y = Math.min(...shapes.map((s) => s.y));
  const right = Math.max(...shapes.map((s) => s.x + s.w)), bottom = Math.max(...shapes.map((s) => s.y + s.h));
  return { x, y, w: Math.max(1, right - x), h: Math.max(1, bottom - y) };
}
