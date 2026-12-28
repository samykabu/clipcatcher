// Saved views. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** Saved views of clips or of articles, in tab order. */
export const viewsList = (input: In<"views_list">) => call("views_list", input);
/** Make or change a saved view. */
export const viewSave = (input: In<"view_save">) => call("view_save", input);
/** Delete a view; the last one of a kind stays. */
export const viewDelete = (input: In<"view_delete">) => call("view_delete", input);
/** Order of the view tabs. */
export const viewsOrder = (input: In<"views_order">) => call("views_order", input);
/** The window's tabs, splits and sizes for this vault, or null. */
export const layoutGet = (input: In<"layout_get">) => call("layout_get", input);
/** Keep the window's tabs for this vault in its database; null forgets them. */
export const layoutSet = (input: In<"layout_set">) => call("layout_set", input);
