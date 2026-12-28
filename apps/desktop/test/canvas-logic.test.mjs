// The geometry of the canvas, without a browser.
import assert from "node:assert/strict";
import { test } from "node:test";
import { bounds, boxAround, edgePath, fitView, freshId, groupOf, grown, inGroup, neighbour, placeBelow, placeInGroup, placeNear, readingOrder, reveal, zoomAt,
  NODE_H, NODE_W, ZOOM_MAX, ZOOM_MIN, ZOOM_READABLE } from "../src/views/canvas/logic.ts";

const box = (x, y, w = NODE_W, h = NODE_H) => ({ x, y, w, h });
const overlap = (a, b) => a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y;

test("a card belongs to the group its centre is in, and to the smallest of several", () => {
  const big = { id: "big", ...box(0, 0, 1000, 800) }, small = { id: "small", ...box(100, 100, 400, 300) };
  assert.equal(inGroup(box(150, 150), small), true);
  assert.equal(inGroup(box(400, 150), small), false, "the centre is outside although the card overlaps");
  assert.equal(groupOf(box(150, 150), [big, small]).id, "small");
  assert.equal(groupOf(box(600, 500), [big, small]).id, "big");
  assert.equal(groupOf(box(2000, 0), [big, small]), null);
});

test("bounds hold everything, and an empty canvas has a made-up box", () => {
  assert.deepEqual(bounds([box(10, 20), box(300, 400, 50, 60)]), { x: 10, y: 20, w: 340, h: 440 });
  assert.deepEqual(bounds([]), { x: 0, y: 0, w: 600, h: 400 });
});

test("fitting shows everything, never zooms in past 100 %, and keeps the whole library readable", () => {
  const small = fitView(box(0, 0, 400, 300), 1200, 800);
  assert.equal(small.zoom, 1);
  assert.ok(small.x > 0 && small.y > 0, "centred");
  const large = fitView(box(0, 0, 4000, 3000), 1200, 800);
  assert.ok(large.zoom < 0.3 && large.zoom >= ZOOM_MIN);
  assert.ok(4000 * large.zoom <= 1200 - 60, "it all fits");
  const library = fitView(box(40, 40, 2240, 1620), 1100, 800, ZOOM_READABLE);
  assert.equal(library.zoom, ZOOM_READABLE, "not smaller than readable");
  assert.equal(Math.round(library.x + 40 * library.zoom), 32, "what does not fit starts at the left");
  assert.deepEqual(fitView(box(0, 0, 10, 10), 0, 0), { x: 20, y: 60, zoom: 0.6 });
});

test("zooming keeps the point under the pointer in place and stays inside the limits", () => {
  const view = { x: 100, y: 50, zoom: 1 }, next = zoomAt(view, 2, 400, 300);
  assert.equal((400 - next.x) / next.zoom, (400 - view.x) / view.zoom);
  assert.equal((300 - next.y) / next.zoom, (300 - view.y) / view.zoom);
  assert.equal(zoomAt(view, 99, 0, 0).zoom, ZOOM_MAX);
  assert.equal(zoomAt(view, 0.001, 0, 0).zoom, ZOOM_MIN);
});

test("revealing pans only when the card is outside the window", () => {
  const view = { x: 0, y: 0, zoom: 1 };
  assert.equal(reveal(view, box(100, 100), 1000, 700), view, "already visible: the same view");
  const right = reveal(view, box(1500, 100), 1000, 700);
  assert.ok(1500 + right.x + NODE_W <= 1000 - 48 + 0.001);
  const up = reveal(view, box(100, -400), 1000, 700);
  assert.equal(-400 + up.y, 48);
});

test("new cards go into free space below, four in a row, and never on top of each other", () => {
  const there = [box(40, 40), box(300, 40), { ...box(20, 20, 900, 400) }];
  const spots = placeBelow(there, 6);
  assert.equal(spots.length, 6);
  for (const spot of spots) for (const other of there) assert.equal(overlap(spot, other), false);
  for (let i = 0; i < spots.length; i++) for (let j = i + 1; j < spots.length; j++) assert.equal(overlap(spots[i], spots[j]), false);
  assert.equal(spots[4].y > spots[0].y, true, "the fifth starts a new row");
  assert.deepEqual(placeBelow([], 1)[0], { x: 40, y: 40, w: NODE_W, h: NODE_H });
});

test("a place in a group is free and inside it; a full group gives none", () => {
  const group = box(0, 0, 560, 500), first = placeInGroup(group, []);
  assert.ok(inGroup(first, group));
  const second = placeInGroup(group, [first]);
  assert.equal(overlap(first, second), false);
  const tiny = box(0, 0, 260, 180);
  assert.equal(placeInGroup(tiny, [placeInGroup(tiny, [])]), null);
  const bigger = grown(tiny, box(400, 300));
  assert.ok(inGroup(box(400, 300), bigger) && bigger.x <= tiny.x && bigger.y <= tiny.y);
});

test("a place near a point steps away from what is there", () => {
  const taken = [box(100, 100)], spot = placeNear(100, 100, taken);
  assert.equal(overlap(spot, taken[0]), false);
  assert.deepEqual(placeNear(900, 900, taken), box(900, 900));
});

test("a new group surrounds its cards with room for the name", () => {
  const around = boxAround([box(100, 100), box(400, 300)]);
  assert.deepEqual(around, { x: 80, y: 76, w: 570, h: 364 });
  assert.ok(inGroup(box(100, 100), around) && inGroup(box(400, 300), around));
});

test("an arrow leaves the near side and stops short of the other card", () => {
  const across = edgePath(box(0, 0), box(600, 20));
  assert.match(across.d, /^M230 60C/);
  assert.match(across.d, / 594 80$/);
  const down = edgePath(box(0, 0), box(20, 500));
  assert.match(down.d, /^M115 120C/);
  assert.match(down.d, / 135 494$/);
  assert.ok(across.mx > 230 && across.mx < 600);
});

test("reading order goes by rows, and the arrow keys find the nearest card that way", () => {
  const a = { id: "a", ...box(0, 0) }, b = { id: "b", ...box(260, 10) }, c = { id: "c", ...box(0, 150) }, d = { id: "d", ...box(260, 150) };
  assert.deepEqual(readingOrder([d, c, b, a]).map((item) => item.id), ["a", "b", "c", "d"]);
  const rest = (item) => [a, b, c, d].filter((other) => other !== item);
  assert.equal(neighbour(a, rest(a), "right").id, "b");
  assert.equal(neighbour(a, rest(a), "down").id, "c");
  assert.equal(neighbour(d, rest(d), "left").id, "c");
  assert.equal(neighbour(d, rest(d), "up").id, "b");
  assert.equal(neighbour(a, rest(a), "left"), null);
  assert.equal(neighbour(a, rest(a), "up"), null);
});

test("fresh ids are not taken", () => {
  assert.equal(freshId("n", []), "n1");
  assert.equal(freshId("n", [{ id: "n1" }, { id: "n3" }]), "n4");
  assert.equal(freshId("n", [{ id: "n2" }, { id: "n3" }]), "n4");
  assert.equal(freshId("g", [{ id: "n1" }]), "g2");
});
