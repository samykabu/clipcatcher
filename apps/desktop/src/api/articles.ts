// Articles of the followed feeds. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** One page of articles for a scope, with counts. */
export const articlesPage = (input: In<"articles_page">) => call("articles_page", input);
/** Groups by feed or by date, with counts. */
export const articlesGroups = (input: In<"articles_groups">) => call("articles_groups", input);
/** One article with its text and filing advice. */
export const articleGet = (input: In<"article_get">) => call("article_get", input);
/** Mark articles read or unread. */
export const articlesMark = (input: In<"articles_mark">) => call("articles_mark", input);
/** Mark a whole scope read, optionally only older ones. */
export const articlesMarkAll = (input: In<"articles_mark_all">) => call("articles_mark_all", input);
/** Undo a mark-all. */
export const articlesMarkUndo = (input: In<"articles_mark_undo">) => call("articles_mark_undo", input);
/** Read later or star. */
export const articleFlag = (input: In<"article_flag">) => call("article_flag", input);
/** File a copy of an article as a clip. */
export const articleClip = (input: In<"article_clip">) => call("article_clip", input);
/** Take that copy back. */
export const articleClipUndo = (input: In<"article_clip_undo">) => call("article_clip_undo", input);
