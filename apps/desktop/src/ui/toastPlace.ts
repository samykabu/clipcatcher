// Where the stack of toasts goes. A toast never lies over a control that cannot be moved out from under it:
// the foot of a dialog, a tool bar at the bottom of a page, the status bar. Controls inside
// something that scrolls or pans (a list of cards, a canvas) do not count: they move, the toast leaves.
export interface Box { left: number; top: number; right: number; bottom: number }

const EDGE = 16, STATUS = 38, GAP = 8;
/** Further from the usual corner costs this much, in pixels of height, so the stack rather climbs than jumps aside. */
const LANES = [["right", 0], ["centre", 200], ["left", 260]] as const;

/**
 * The top left corner for a stack of the given size: the lowest free place at the right edge, else in
 * the middle, else at the left. With no free place at all it is the usual corner.
 */
export function placeToasts(size: { w: number; h: number }, win: { w: number; h: number }, blocked: Box[]): { left: number; top: number; /** False when nothing was free and the usual corner is the answer. */ free: boolean } {
  const usual = { left: Math.max(EDGE, win.w - EDGE - size.w), top: Math.max(GAP, win.h - STATUS - size.h) };
  let best: { left: number; top: number; cost: number } | null = null;
  for (const [lane, penalty] of LANES) {
    const left = lane === "right" ? usual.left : lane === "centre" ? Math.max(EDGE, Math.round((win.w - size.w) / 2)) : EDGE;
    let top = usual.top, free = false;
    for (let tries = 0; tries <= blocked.length && top >= GAP; tries++) {
      const hits = blocked.filter((box) => box.left < left + size.w + GAP && box.right > left - GAP && box.top < top + size.h + GAP && box.bottom > top - GAP);
      if (!hits.length) { free = true; break; }
      top = Math.min(...hits.map((box) => box.top)) - GAP - size.h;
    }
    if (!free || top < GAP) continue;
    const cost = usual.top - top + penalty;
    if (!best || cost < best.cost) best = { left, top, cost };
  }
  return best ? { left: best.left, top: best.top, free: true } : { ...usual, free: false };
}

const CONTROLS = ["button", "a[href]", "input", "select", "summary", "button", "tab", "switch", "checkbox", "radio", "menuitem", "menuitemcheckbox", "menuitemradio", "option", "link", "slider", "treeitem"]
  .map((name, index) => index < 5 ? name : `[role="${name}"]`).join(",");

/** The controls on screen that can be clicked now and cannot be scrolled or panned away. */
export function fixedControls(stack: Element, root: Document = document): Box[] {
  const win = { w: root.documentElement.clientWidth, h: root.documentElement.clientHeight };
  const moves = new Map<Element, boolean>();
  const canMove = (el: Element | null): boolean => {
    if (!el || el === root.body || el === root.documentElement) return false;
    const known = moves.get(el);
    if (known !== undefined) return known;
    let own = el.hasAttribute("data-pans");
    if (!own && (el.scrollHeight > el.clientHeight + 1 || el.scrollWidth > el.clientWidth + 1)) {
      const style = getComputedStyle(el);
      own = (el.scrollHeight > el.clientHeight + 1 && /auto|scroll/.test(style.overflowY)) || (el.scrollWidth > el.clientWidth + 1 && /auto|scroll/.test(style.overflowX));
    }
    const answer = own || canMove(el.parentElement);
    moves.set(el, answer);
    return answer;
  };
  const out: Box[] = [];
  // A tool bar and the foot of a dialog are kept clear as a whole, their words included.
  for (const el of root.querySelectorAll(`[role="toolbar"],[data-clear],${CONTROLS}`)) {
    if (stack.contains(el)) continue;
    const box = el.getBoundingClientRect();
    if (box.width < 1 || box.height < 1 || box.right <= 0 || box.bottom <= 0 || box.left >= win.w || box.top >= win.h) continue;
    if (canMove(el.parentElement)) continue;
    // Only what a click can reach: not a control behind a dialog, and not one that is hidden.
    const x = Math.min(win.w - 1, Math.max(0, (box.left + box.right) / 2)), y = Math.min(win.h - 1, Math.max(0, (box.top + box.bottom) / 2));
    const hit = root.elementsFromPoint(x, y).find((other) => !stack.contains(other));
    if (!hit || !(el.contains(hit) || hit.closest(CONTROLS) === el)) {
      // The middle of a bar may lie under something else while its ends can still be clicked.
      if (!el.matches('[role="toolbar"],[data-clear]') || !el.contains(root.elementsFromPoint(Math.min(win.w - 1, Math.max(0, box.left + 4)), y).find((other) => !stack.contains(other)) ?? null)) continue;
    }
    out.push({ left: box.left, top: box.top, right: box.right, bottom: box.bottom });
  }
  return out;
}
