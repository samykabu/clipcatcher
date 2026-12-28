// Pages with opaque cursors. A cursor only fits the query it came from.
import type { Page, PageRequest } from "../../api/contract/common";
import { clamp, fail, hash32, hex8 } from "./util.ts";

const PREFIX = "cf1.";

/**
 * One page of `all`. `key` names the query (vault, filters, sort): a cursor made
 * for another key gives `stale_cursor`. Default 30 a page, at most 200.
 */
export function pageOf<T>(all: readonly T[], request: PageRequest, key: unknown, defaultLimit = 30, start = 0): Page<T> {
  const limit = clamp(Math.floor(typeof request.limit === "number" && request.limit > 0 ? request.limit : defaultLimit), 1, 200);
  const tag = hex8(hash32(JSON.stringify(key)));
  let offset = start;
  if (request.cursor !== undefined && request.cursor !== null) {
    let text = "";
    try {
      text = request.cursor.startsWith(PREFIX) ? atob(request.cursor.slice(PREFIX.length)) : "";
    } catch {
      text = "";
    }
    const [cursorTag, at] = text.split(":");
    offset = Number(at);
    if (cursorTag !== tag || !Number.isInteger(offset) || offset < 0 || offset > all.length) {
      fail("stale_cursor", "This list changed. Start again from the top.");
    }
  }
  const items = all.slice(offset, offset + limit);
  const end = offset + items.length;
  return { items, nextCursor: end < all.length ? PREFIX + btoa(`${tag}:${end}`) : null, total: all.length };
}
