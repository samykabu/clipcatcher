// Pure-helper tests for the desktop UI (node --test, mirrors apps/extension).
import test from "node:test";
import assert from "node:assert/strict";

import {
  errorMessage,
  formatSize,
  formatFeedUrl,
  isHttpUrl,
  titleFromSubscription,
} from "../src/format.ts";

test("isHttpUrl accepts http/https only", () => {
  assert.equal(isHttpUrl("https://example.com/feed.xml"), true);
  assert.equal(isHttpUrl("http://example.com"), true);
  assert.equal(isHttpUrl("ftp://example.com"), false);
  assert.equal(isHttpUrl("javascript:alert(1)"), false);
  assert.equal(isHttpUrl("not a url"), false);
  assert.equal(isHttpUrl(""), false);
});

test("formatFeedUrl keeps a readable host, strips www and trailing slashes", () => {
  assert.equal(formatFeedUrl("https://www.example.com/feed.xml"), "example.com/feed.xml");
  assert.equal(formatFeedUrl("https://example.com/"), "example.com");
  assert.equal(formatFeedUrl("https://example.com/feed"), "example.com/feed");
});

test("formatFeedUrl falls back to the raw string when it is not a URL", () => {
  assert.equal(formatFeedUrl("garbage"), "garbage");
});

test("titleFromSubscription prefers title, then host, then the URL", () => {
  assert.equal(
    titleFromSubscription({ title: "Engineering Blog", feed_url: "https://example.com/feed.xml" }),
    "Engineering Blog",
  );
  assert.equal(
    titleFromSubscription({ title: null, feed_url: "https://example.com/feed.xml" }),
    "example.com",
  );
  assert.equal(titleFromSubscription({ title: "", feed_url: "not-a-url" }), "not-a-url");
});

test("errorMessage strips the Tauri invoke prefix, keeps plain messages", () => {
  assert.equal(
    errorMessage("error invoking command tauri://services: feed polling is not wired yet"),
    "feed polling is not wired yet",
  );
  assert.equal(errorMessage("plain failure"), "plain failure");
  assert.equal(errorMessage(new Error("from an Error object")), "from an Error object");
  assert.equal(errorMessage(""), "unknown error");
});
test("formatSize writes every size the same way", () => {
  assert.equal(formatSize(0), "0 bytes");
  assert.equal(formatSize(1), "1 byte");
  assert.equal(formatSize(640), "640 bytes");
  assert.equal(formatSize(1000), "1 kB");
  assert.equal(formatSize(12_400), "12 kB");
  assert.equal(formatSize(999_600), "1 MB");
  assert.equal(formatSize(3_440_000), "3.4 MB");
  assert.equal(formatSize(340_000_000), "340 MB");
  assert.equal(formatSize(1_000_000_000), "1 GB");
  // What is needed is rounded up, what is free is rounded down.
  assert.equal(formatSize(1_000_000, "up"), "1 MB");
  assert.equal(formatSize(300_000, "up"), "300 kB");
  assert.equal(formatSize(1_000_001, "up"), "1.1 MB");
  assert.equal(formatSize(2_596_777 * 1e6, "down"), "2.5 TB");
  assert.equal(formatSize(2_596_777 * 1e6), "2.6 TB");
  assert.equal(formatSize(999_999_999_999, "down"), "999 GB");
  assert.equal(formatSize(2.5e18), "2,500 PB");
  assert.equal(formatSize(-1), "unknown size");
  assert.equal(formatSize(Number.NaN), "unknown size");
});
