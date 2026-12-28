/**
 * The ClipCatcher mark, Snap Note, as SVG text. The drawings are in icons/source:
 *   snap-note.svg        the full drawing, for 64 pixels and more
 *   snap-note-small.svg  without the cuts around the paws, for 32 to 48 pixels
 *   snap-note-tiny.svg   head, tongue and note, for 16 to 24 pixels and the browser's toolbar
 */
import { readFileSync } from "node:fs";

export const COLORS = { animal: "#1f4d30", note: "#ee9a66", deepNote: "#e5824a", ground: "#fde5cf" };
/** The side of the box that every drawing is made in. */
export const BOX = 1024;

const read = (name) => readFileSync(new URL(`../icons/source/${name}.svg`, import.meta.url), "utf8")
  .replace(/<!--[\s\S]*?-->/g, "").replace(/<\/?svg[^>]*>/g, "").replace(/\s*\n\s*/g, " ").replace(/ d="\s+/g, ' d="').replace(/> </g, "><").trim();

/** Each drawing with the point of it that sits in the middle of the tile and how much it is enlarged there. */
export const DRAWINGS = {
  full: { art: read("snap-note"), x: 514, y: 501.5, scale: 1.12 },
  small: { art: read("snap-note-small"), x: 514, y: 501.5, scale: 1.16 },
  tiny: { art: read("snap-note-tiny"), x: 515.5, y: 481.5, scale: 1.4 },
};

/** The drawing for a picture of this many pixels. Below 32 the whole animal is a blur, so the head stands for it. */
export const drawingFor = (size) => (size <= 24 ? "tiny" : size <= 48 ? "small" : "full");

/** A drawing in other colours. The small ones get a deeper apricot, which the pale tile needs below 64 pixels. */
function paint(name, { animal = COLORS.animal, note = name === "full" ? COLORS.note : COLORS.deepNote } = {}) {
  return DRAWINGS[name].art.replaceAll(COLORS.animal, animal).replaceAll(COLORS.note, note);
}

/**
 * The app icon: the drawing on a rounded tile, as a complete SVG document.
 * `round` 0 gives a square that is filled to its edges, `extra` is drawn over the tile.
 */
export function tile(name, { ground = COLORS.ground, round = 224, colors, extra = "", attributes = "" } = {}) {
  const { x, y, scale } = DRAWINGS[name];
  const shape = `width="${BOX}" height="${BOX}"${round ? ` rx="${round}"` : ""}`;
  // Only the tiny drawing runs past the tile.
  const clip = name === "tiny";
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${BOX} ${BOX}"${attributes}>${clip ? `<clipPath id="tile"><rect ${shape}/></clipPath>` : ""}<rect ${shape} fill="${ground}"/>`
    + `<g${clip ? ' clip-path="url(#tile)"' : ""}><g transform="translate(${BOX / 2} ${BOX / 2}) scale(${scale}) translate(${-x} ${-y})">${paint(name, colors)}</g></g>${extra}</svg>`;
}

/** The drawing alone in one colour, with the box that fits it closely. It takes the colour of the text around it. */
export function plain(name) {
  return { box: "124 111.5 780 780", art: paint(name, { animal: "currentColor", note: "currentColor" }) };
}
