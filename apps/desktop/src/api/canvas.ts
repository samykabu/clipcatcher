// Canvases. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** Canvases with a small picture each; first is the whole library. */
export const canvasesList = (input: In<"canvases_list">) => call("canvases_list", input);
/** One canvas with the cards it points at. */
export const canvasGet = (input: In<"canvas_get">) => call("canvas_get", input);
/** New canvas, empty or from clips or a folder. */
export const canvasCreate = (input: In<"canvas_create">) => call("canvas_create", input);
/** Save nodes, groups, edges and the view. */
export const canvasSave = (input: In<"canvas_save">) => call("canvas_save", input);
/** Rename a canvas. */
export const canvasRename = (input: In<"canvas_rename">) => call("canvas_rename", input);
/** Delete a canvas. Clips stay. */
export const canvasDelete = (input: In<"canvas_delete">) => call("canvas_delete", input);
