// No React, no backend: tested in test/library-words.test.mjs.
import type { ClipCard } from "../../api/index";

/** Old rows the answer no longer has stay where they were when they are in `kept`. */
export function mergeKept(before: ClipCard[], now: ClipCard[], kept: ReadonlySet<string>): ClipCard[] {
  if (!kept.size) return now;
  const have = new Set(now.map((item) => item.id));
  const out = [...now];
  before.forEach((item, index) => {
    if (have.has(item.id) || !kept.has(item.id)) return;
    // After the nearest earlier neighbour that is still there, else at the same place.
    let at = -1;
    for (let i = index - 1; i >= 0 && at < 0; i--) at = out.findIndex((other) => other.id === before[i]!.id);
    out.splice(at < 0 ? Math.min(index, out.length) : at + 1, 0, item);
    have.add(item.id);
  });
  return out;
}
