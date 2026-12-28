// Putting clips on a canvas from elsewhere (the library's "Add to canvas").
import { canvas } from "../../api/index";
import type { Canvas, CanvasNode } from "../../api/index";
import { touch } from "../clips/vault";
import { freshId, placeBelow } from "./logic.ts";

/** What `canvas_save` takes: the canvas without what the hub fills in. */
export function savable(doc: Canvas) {
  return { id: doc.id, name: doc.name, view: doc.view, nodes: doc.nodes, groups: doc.groups, edges: doc.edges };
}

/**
 * Adds clips as cards in free space below what is on the canvas. Clips already on it are skipped.
 * Answers how many were added; rejects with the hub's error (for example for the whole library canvas).
 */
export async function addClipsToCanvas(vaultId: string, canvasId: string, clipIds: string[]): Promise<number> {
  const doc = await canvas.canvasGet({ vaultId, id: canvasId });
  if (doc.generated) throw { code: "unsupported", message: "The whole library canvas follows your folders. Pick another canvas." };
  const have = new Set(doc.nodes.filter((node) => node.type === "clip").map((node) => node.ref));
  const fresh = [...new Set(clipIds)].filter((id) => !have.has(id));
  if (!fresh.length) return 0;
  const spots = placeBelow([...doc.nodes, ...doc.groups], fresh.length);
  const nodes: CanvasNode[] = [...doc.nodes];
  fresh.forEach((id, i) => nodes.push({ id: freshId("n", nodes), type: "clip", ref: id, ...spots[i]!, text: null }));
  await canvas.canvasSave({ vaultId, canvas: { ...savable(doc), nodes }, expectedRevision: doc.revision });
  touch("canvases", "home");
  return fresh.length;
}
