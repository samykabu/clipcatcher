// The small sums of Home.
import assert from "node:assert/strict";
import { test } from "node:test";
import { ago, bounds, todayLine } from "../src/views/home/words.ts";

test("the date line names the day", () => {
  assert.equal(todayLine(new Date(2026, 11, 24)), "Thursday 24 December");
});
test("ages read as people say them", () => {
  const now = 1_800_000_000;
  assert.equal(ago(now - 20, now), "1 min ago");
  assert.equal(ago(now - 59 * 60, now), "59 min ago");
  assert.equal(ago(now - 3 * 3600 - 5, now), "3 h ago");
  assert.equal(ago(now - 86_400 - 5, now), "yesterday");
  assert.equal(ago(now - 4 * 86_400, now), "4 days ago");
  assert.equal(ago(now + 50, now), "1 min ago");
});
test("bounds surround every shape and never collapse", () => {
  assert.deepEqual(bounds([]), { x: 0, y: 0, w: 600, h: 400 });
  assert.deepEqual(bounds([{ x: 10, y: 20, w: 30, h: 40 }, { x: -5, y: 50, w: 10, h: 100 }]), { x: -5, y: 20, w: 45, h: 130 });
  assert.deepEqual(bounds([{ x: 3, y: 3, w: 0, h: 0 }]), { x: 3, y: 3, w: 1, h: 1 });
});
