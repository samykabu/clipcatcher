// Search and the quick switcher. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** Search clips and articles, 20 at a time. */
export const searchPage = (input: In<"search_page">) => call("search_page", input);
/** The search words with examples from this vault. */
export const searchWords = (input: In<"search_words">) => call("search_words", input);
/** Quick switcher: folders, clips, views, canvases, notes, feeds, articles. */
/** Saved searches of this vault, newest first. */
export const searchesList = (input: In<"searches_list">) => call("searches_list", input);
/** Keep a search; answers the list. */
export const searchSave = (input: In<"search_save">) => call("search_save", input);
/** Forget a saved search; answers the list. */
export const searchDelete = (input: In<"search_delete">) => call("search_delete", input);
export const switcherFind = (input: In<"switcher_find">) => call("switcher_find", input);
