// Categories shared by clips and feeds. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** Categories with their clips, feeds and unread. */
export const categoriesList = (input: In<"categories_list">) => call("categories_list", input);
/** New category. */
export const categoryAdd = (input: In<"category_add">) => call("category_add", input);
/** Rename a category. */
export const categoryRename = (input: In<"category_rename">) => call("category_rename", input);
/** Delete a category; its feeds move; the last one stays. */
export const categoryDelete = (input: In<"category_delete">) => call("category_delete", input);
