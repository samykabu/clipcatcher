// Followed feeds and OPML. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** Followed feeds with state and unread. */
export const feedsList = (input: In<"feeds_list">) => call("feeds_list", input);
/** Unread, read later, starred, failing, last check. */
export const feedsCounts = (input: In<"feeds_counts">) => call("feeds_counts", input);
/** Find the feeds of a site or address. */
export const feedFind = (input: In<"feed_find">) => call("feed_find", input);
/** Check that exact address, then follow it. */
export const feedFollow = (input: In<"feed_follow">) => call("feed_follow", input);
/** Rename, move, change interval or address. */
export const feedChange = (input: In<"feed_change">) => call("feed_change", input);
/** Unfollow; its articles go, clips stay. */
export const feedUnfollow = (input: In<"feed_unfollow">) => call("feed_unfollow", input);
/** Follow again with the old articles. */
export const feedUnfollowUndo = (input: In<"feed_unfollow_undo">) => call("feed_unfollow_undo", input);
/** Check some or all feeds now. */
export const feedsCheck = (input: In<"feeds_check">) => call("feeds_check", input);
/** Read an OPML file and say what is new. */
export const opmlPreview = (input: In<"opml_preview">) => call("opml_preview", input);
/** Follow the new feeds of an OPML file. */
export const opmlImport = (input: In<"opml_import">) => call("opml_import", input);
/** Write the feed list as OPML. That file is plain. */
export const opmlExport = (input: In<"opml_export">) => call("opml_export", input);
