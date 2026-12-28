// Where toasts go: never over a control that cannot be moved out from under them (src/ui/toastPlace.ts).
import assert from "node:assert/strict";
import test from "node:test";
import { placeToasts } from "../src/ui/toastPlace.ts";

const win = { w: 1280, h: 800 }, size = { w: 300, h: 44 };
const box = (left, top, w, h) => ({ left, top, right: left + w, bottom: top + h });
const over = (at, b) => at.left < b.right && at.left + size.w > b.left && at.top < b.bottom && at.top + size.h > b.top;

test("with nothing in the way the toasts sit in the lower right corner, above the status bar", () => {
  assert.deepEqual(placeToasts(size, win, []), { left: 1280 - 16 - 300, top: 800 - 38 - 44, free: true });
  assert.deepEqual(placeToasts(size, win, [box(40, 100, 90, 28)]), { left: 964, top: 718, free: true }, "a button elsewhere changes nothing");
});

test("the buttons of a dialog's footer push the toasts up, not aside", () => {
  const create = box(1100, 720, 120, 32), cancel = box(1010, 720, 80, 32);
  const at = placeToasts(size, win, [create, cancel]);
  assert.equal(at.left, 964);
  assert.equal(at.top, 720 - 8 - 44);
  assert.ok(!over(at, create) && !over(at, cancel));
});

test("a column of controls is climbed one by one; a full lane sends the toasts to the middle or the left", () => {
  const column = [0, 1, 2, 3].map((n) => box(1000, 700 - n * 40, 240, 32));
  const at = placeToasts(size, win, column);
  assert.equal(at.left, 964);
  assert.ok(column.every((b) => !over(at, b)) && at.top < 580);
  const wall = box(900, 0, 380, 800);
  const aside = placeToasts(size, win, [wall]);
  assert.equal(aside.left, 490, "the middle lane");
  assert.equal(aside.top, 718);
  const both = placeToasts(size, win, [wall, box(400, 0, 500, 800)]);
  assert.deepEqual(both, { left: 16, top: 718, free: true }, "the left lane");
});

test("a tool bar in the middle of the bottom edge is kept clear by a wide toast", () => {
  const bar = box(340, 750, 600, 36), wide = { w: 440, h: 44 };
  const at = placeToasts(wide, { w: 1000, h: 800 }, [bar]);
  assert.ok(at.top + wide.h + 8 <= bar.top, "above the bar");
});

test("with no free place anywhere the usual corner is the answer, and it says so", () => {
  assert.deepEqual(placeToasts(size, win, [box(0, 0, 1280, 800)]), { left: 964, top: 718, free: false });
  // A stack too tall for the gap fits once it is shorter: the window shows the newest toast alone then.
  const foot = box(900, 700, 360, 40), top = box(900, 0, 360, 560), wall = box(0, 0, 880, 800);
  assert.equal(placeToasts({ w: 300, h: 150 }, win, [foot, top, wall]).free, false);
  assert.deepEqual(placeToasts({ w: 300, h: 44 }, win, [foot, top, wall]), { left: 964, top: 648, free: true });
});
