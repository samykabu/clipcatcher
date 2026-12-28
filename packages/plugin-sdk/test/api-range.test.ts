/**
 * apiRange compatibility self-tests (F11, review R15).
 *
 * Verifies the SDK's `checkApiRange` gives the same compatibility answer the
 * hub gives, for the range forms the manifest schema allows (including the
 * space-separated `>=1.0.0 < 2.0.0` form). Run via
 * `npm test -w @clipperfeed/plugin-sdk`.
 */

import { test } from "node:test";
import assert from "node:assert/strict";

import { checkApiRange, HOST_API_VERSION } from "../src/index.ts";

test("HOST_API_VERSION is 1.x", () => {
  assert.ok(HOST_API_VERSION.startsWith("1."), `expected 1.x, got ${HOST_API_VERSION}`);
});

import { readFileSync } from "node:fs";

test("bare API versions are exact in both host and SDK", () => {
  const cases = JSON.parse(readFileSync(new URL("../../contracts/api-versions.json", import.meta.url), "utf8"));
  for (const [apiRange, expected] of Object.entries(cases)) {
    assert.equal(checkApiRange({ apiRange }).compatible, expected, apiRange);
  }
});

test("compatible range accepted", () => {
  // Hub is 1.3.0; >=1.0.0 <2.0.0 is compatible.
  const r = checkApiRange({ apiRange: ">=1.0.0 <2.0.0" });
  assert.equal(r.compatible, true, `expected compatible, got ${JSON.stringify(r)}`);
});

test("space after < is handled (>=1.0.0 < 2.0.0)", () => {
  // Review R15: the space-separated form with a space after `<` must work.
  const r = checkApiRange({ apiRange: ">=1.0.0 < 2.0.0" });
  assert.equal(r.compatible, true, `expected compatible, got ${JSON.stringify(r)}`);
});

test("incompatible major refused", () => {
  // Hub is 1.3.0; >=2.0.0 <3.0.0 excludes it.
  const r = checkApiRange({ apiRange: ">=2.0.0 <3.0.0" });
  assert.equal(r.compatible, false);
  assert.ok(r.reason, "expected a reason");
});

test("incompatible major with space-after-< refused", () => {
  const r = checkApiRange({ apiRange: ">=2.0.0 < 3.0.0" });
  assert.equal(r.compatible, false);
});

test("caret range compatible", () => {
  // ^1.0.0 allows 1.x; hub 1.3.0 is compatible.
  const r = checkApiRange({ apiRange: "^1.0.0" });
  assert.equal(r.compatible, true);
});

test("tilde range compatible", () => {
  // ~1.3.0 allows 1.2.x; hub 1.3.0 is compatible.
  const r = checkApiRange({ apiRange: "~1.3.0" });
  assert.equal(r.compatible, true);
});

test("exact version compatible", () => {
  const r = checkApiRange({ apiRange: HOST_API_VERSION });
  assert.equal(r.compatible, true);
});

test("exact version incompatible", () => {
  const r = checkApiRange({ apiRange: "1.0.1" });
  // Not the hub's version exactly.
  assert.equal(r.compatible, false);
});

test("empty or missing range incompatible", () => {
  assert.equal(checkApiRange({}).compatible, false);
  assert.equal(checkApiRange({ apiRange: "" }).compatible, false);
  assert.equal(checkApiRange({ apiRange: "   " }).compatible, false);
});

test("alternative ranges: compatible if any matches", () => {
  // Hub 1.3.0: >=2.0.0 || >=1.0.0 <2.0.0 -> the second alternative matches.
  const r = checkApiRange({ apiRange: ">=2.0.0 || >=1.0.0 <2.0.0" });
  assert.equal(r.compatible, true);
});

test("custom host version respected", () => {
  // Against a 2.0.0 host, >=1.0.0 <2.0.0 is NOT compatible.
  const r = checkApiRange({ apiRange: ">=1.0.0 <2.0.0" }, "2.0.0");
  assert.equal(r.compatible, false);
});