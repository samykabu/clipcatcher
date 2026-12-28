// Links between clips. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** Clips whose title fits the typed text, for the link dialog. */
export const clipTitles = (input: In<"clip_titles">) => call("clip_titles", input);
/** Links to and from a clip. */
export const clipLinks = (input: In<"clip_links">) => call("clip_links", input);
/** The clip a [[title]] names, or null. */
export const clipByTitle = (input: In<"clip_by_title">) => call("clip_by_title", input);
