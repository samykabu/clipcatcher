/**
 * Makes every icon of the extension and of the desktop app from the drawings in icons/source,
 * with the installed Edge. Run it after a drawing changes: `npm run icons -w @clipperfeed/extension`.
 *
 *   apps/extension/icons   icon-16/32/48/128.png, off-16/32.png (grey: the app is not running),
 *                          locked-16/32.png (with a lock: the vault is locked),
 *                          mark.svg (the full drawing), mark-small.svg (the head, beside the name in the pages)
 *   apps/desktop           src-tauri/icons/icon.ico and icon.png, src/ui/mark.ts, the favicon in index.html,
 *                          src-tauri/icons/installer-sidebar.bmp (164x314) and installer-header.bmp (150x57),
 *                          the two pictures of the setup and uninstall windows
 *
 * `npm run icons -w @clipperfeed/extension -- check` only compares the full drawing with
 * icons/source/reference.png, the picture that the owner chose, and makes nothing.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { deflateSync } from "node:zlib";
import { chromium } from "@playwright/test";
import { BOX, COLORS, drawingFor, plain, tile } from "./mark.mjs";

const extension = new URL("../icons/", import.meta.url);
const desktop = new URL("../../desktop/", import.meta.url);
const write = (url, data) => writeFileSync(fileURLToPath(url), data);

const browser = await chromium.launch({ channel: "msedge", headless: true });
const page = await browser.newPage();

/** The pixels of an SVG drawn `size` wide in the middle of a clear square of `size + 2 * margin`, as RGBA. */
async function pixels(svg, size, margin = 0) {
  const data = await page.evaluate(async ({ svg, size, margin }) => {
    const image = new Image();
    image.src = "data:image/svg+xml," + encodeURIComponent(svg);
    await image.decode();
    const canvas = new OffscreenCanvas(size + 2 * margin, size + 2 * margin);
    const context = canvas.getContext("2d");
    context.drawImage(image, margin, margin, size, size);
    const bytes = context.getImageData(0, 0, canvas.width, canvas.height).data;
    let text = "";
    for (let at = 0; at < bytes.length; at += 32768) text += String.fromCharCode(...bytes.subarray(at, at + 32768));
    return btoa(text);
  }, { svg: svg.replace("<svg ", `<svg width="${size}" height="${size}" `), size, margin });
  return Buffer.from(data, "base64");
}

const TABLE = Array.from({ length: 256 }, (_, n) => { for (let k = 0; k < 8; k++) n = n & 1 ? 0xedb88320 ^ (n >>> 1) : n >>> 1; return n >>> 0; });
function chunk(type, data) {
  const body = Buffer.concat([Buffer.from(type), data]);
  let crc = 0xffffffff;
  for (const byte of body) crc = TABLE[(crc ^ byte) & 255] ^ (crc >>> 8);
  const out = Buffer.alloc(body.length + 8);
  out.writeUInt32BE(data.length, 0); body.copy(out, 4); out.writeUInt32BE((crc ^ 0xffffffff) >>> 0, body.length + 4);
  return out;
}
/** A PNG of RGBA pixels, packed as tightly as zlib can: each row takes the filter that leaves the least. */
function png(rgba, size) {
  const row = size * 4, raw = Buffer.alloc((row + 1) * size), tries = [0, 1, 2, 3, 4].map(() => Buffer.alloc(row));
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < row; x++) {
      const at = y * row + x, left = x >= 4 ? rgba[at - 4] : 0, up = y ? rgba[at - row] : 0, corner = x >= 4 && y ? rgba[at - row - 4] : 0;
      const p = left + up - corner, a = Math.abs(p - left), b = Math.abs(p - up), c = Math.abs(p - corner);
      const paeth = a <= b && a <= c ? left : b <= c ? up : corner;
      [0, left, up, (left + up) >> 1, paeth].forEach((guess, filter) => { tries[filter][x] = rgba[at] - guess; });
    }
    const cost = tries.map((line) => line.reduce((sum, value) => sum + (value < 128 ? value : 256 - value), 0));
    const best = cost.indexOf(Math.min(...cost));
    raw[y * (row + 1)] = best;
    tries[best].copy(raw, y * (row + 1) + 1);
  }
  const header = Buffer.alloc(13);
  header.writeUInt32BE(size, 0); header.writeUInt32BE(size, 4); header.set([8, 6, 0, 0, 0], 8);
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", header), chunk("IDAT", deflateSync(raw, { level: 9 })), chunk("IEND", Buffer.alloc(0))]);
}

/** An .ico file. Windows wants bitmaps for every size but 256, which is a PNG. */
function ico(pictures) {
  const images = pictures.map(({ size, rgba }) => {
    if (size >= 256) return png(rgba, size);
    const mask = Math.ceil(size / 32) * 4, out = Buffer.alloc(40 + size * size * 4 + mask * size);
    out.writeUInt32LE(40, 0); out.writeInt32LE(size, 4); out.writeInt32LE(size * 2, 8); out.writeUInt16LE(1, 12); out.writeUInt16LE(32, 14);
    out.writeUInt32LE(size * size * 4 + mask * size, 20);
    for (let y = 0; y < size; y++) for (let x = 0; x < size; x++) {
      const from = ((size - 1 - y) * size + x) * 4, to = 40 + (y * size + x) * 4;
      out[to] = rgba[from + 2]; out[to + 1] = rgba[from + 1]; out[to + 2] = rgba[from]; out[to + 3] = rgba[from + 3];
      if (rgba[from + 3] === 0) out[40 + size * size * 4 + y * mask + (x >> 3)] |= 128 >> (x & 7);
    }
    return out;
  });
  const head = Buffer.alloc(6 + 16 * images.length);
  head.writeUInt16LE(1, 2); head.writeUInt16LE(images.length, 4);
  let offset = head.length;
  images.forEach((image, index) => {
    const at = 6 + 16 * index, { size } = pictures[index];
    head[at] = size & 255; head[at + 1] = size & 255; head.writeUInt16LE(1, at + 4); head.writeUInt16LE(32, at + 6);
    head.writeUInt32LE(image.length, at + 8); head.writeUInt32LE(offset, at + 12);
    offset += image.length;
  });
  return Buffer.concat([head, ...images]);
}

/** The pixels of a whole SVG document drawn at exactly `width` by `height`, as RGBA. */
async function picture(svg, width, height) {
  const data = await page.evaluate(async ({ svg, width, height }) => {
    const image = new Image();
    image.src = "data:image/svg+xml," + encodeURIComponent(svg);
    await image.decode();
    const canvas = new OffscreenCanvas(width, height), context = canvas.getContext("2d");
    context.drawImage(image, 0, 0, width, height);
    return btoa(Array.from(context.getImageData(0, 0, width, height).data, (byte) => String.fromCharCode(byte)).join(""));
  }, { svg, width, height });
  return Buffer.from(data, "base64");
}
/** A 24-bit .bmp file, the only kind the installer shows. The pictures have no clear pixels. */
function bmp(rgba, width, height) {
  const row = Math.ceil(width * 3 / 4) * 4, out = Buffer.alloc(54 + row * height);
  out.write("BM"); out.writeUInt32LE(out.length, 2); out.writeUInt32LE(54, 10);
  out.writeUInt32LE(40, 14); out.writeInt32LE(width, 18); out.writeInt32LE(height, 22); out.writeUInt16LE(1, 26); out.writeUInt16LE(24, 28);
  out.writeUInt32LE(row * height, 34); out.writeInt32LE(2835, 38); out.writeInt32LE(2835, 42);
  for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) {
    const from = ((height - 1 - y) * width + x) * 4, to = 54 + y * row + x * 3;
    out[to] = rgba[from + 2]; out[to + 1] = rgba[from + 1]; out[to + 2] = rgba[from];
  }
  return out;
}
/**
 * The pictures of the setup window, in whole pixels so that edges are sharp at 100 %. No lettering:
 * Windows stretches these pictures at 125 % and 150 %, which shapes take better than letters.
 */
async function installerPictures() {
  const inner = (name, options) => tile(name, options).replace(/^<svg[^>]*>|<\/svg>$/g, "");
  const mark = (name, x, y, size, options) => `<svg x="${x}" y="${y}" width="${size}" height="${size}" viewBox="0 0 ${BOX} ${BOX}">${inner(name, options)}</svg>`;
  const doc = (width, height, body) => `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">${body}</svg>`;
  // Beside the welcome and finish pages: the mark on its ground, standing on a green foot with an apricot line.
  const sidebar = doc(164, 314, `<rect width="164" height="314" fill="${COLORS.ground}"/>${mark("full", 12, 58, 140, { round: 0 })}`
    + `<rect y="236" width="164" height="78" fill="${COLORS.animal}"/><rect y="230" width="164" height="6" fill="${COLORS.note}"/>`);
  // In the white head of the other pages: the app icon as a tile, with room around it.
  const header = doc(150, 57, `<rect width="150" height="57" fill="#ffffff"/>${mark("small", 8, 6, 45)}`);
  write(new URL("src-tauri/icons/installer-sidebar.bmp", desktop), bmp(await picture(sidebar, 164, 314), 164, 314));
  write(new URL("src-tauri/icons/installer-header.bmp", desktop), bmp(await picture(header, 150, 57), 150, 57));
}

async function check() {
  const reference = readFileSync(new URL("source/reference.png", extension)).toString("base64");
  const size = 512, drawn = await pixels(tile("full", { round: 0 }).replace(/ transform="[^"]*"/, ""), size);
  const chosen = Buffer.from(await page.evaluate(async ({ reference, size }) => {
    const bitmap = await createImageBitmap(await (await fetch("data:image/png;base64," + reference)).blob());
    const canvas = new OffscreenCanvas(size, size), context = canvas.getContext("2d");
    context.drawImage(bitmap, 0, 0, size, size);
    return btoa(Array.from(context.getImageData(0, 0, size, size).data, (byte) => String.fromCharCode(byte)).join(""));
  }, { reference, size }), "base64");
  let far = 0;
  for (let at = 0; at < drawn.length; at += 4) if ([0, 1, 2].some((part) => Math.abs(drawn[at + part] - chosen[at + part]) > 96)) far++;
  // Two outlines that lie a pixel apart all the way round differ in about 1 pixel in 100.
  const share = far / (size * size);
  console.log(`${far} of ${size * size} pixels differ clearly from the reference (${(share * 100).toFixed(2)} %)`);
  if (share > 0.004) { console.error("The full drawing has moved away from the reference."); process.exitCode = 1; }
}

async function render() {
  // The browser's toolbar is one place at two densities, so 16 and 32 show the same drawing there.
  const lock = `<g transform="translate(${BOX * 0.42} ${BOX * 0.42}) scale(${BOX * 0.58 / 16})"><circle cx="8" cy="8" r="8" fill="#fff"/><path d="M5.2 7.4V5.6a2.8 2.8 0 0 1 5.6 0v1.8" fill="none" stroke="${COLORS.animal}" stroke-width="1.7"/><rect x="3.8" y="7.2" width="8.4" height="6" rx="1.2" fill="${COLORS.animal}"/></g>`;
  const grey = { ground: "#d4d4d4", colors: { animal: "#6f6f6f", note: "#9c9c9c" } };
  // The store asks for 96 px artwork with 16 px of clear space in the 128 px icon.
  for (const [size, name, margin] of [[16, "tiny", 0], [32, "tiny", 0], [48, "small", 0], [128, "full", 16]]) {
    write(new URL(`icon-${size}.png`, extension), png(await pixels(tile(name), size - 2 * margin, margin), size));
  }
  for (const size of [16, 32]) {
    write(new URL(`off-${size}.png`, extension), png(await pixels(tile("tiny", grey), size), size));
    write(new URL(`locked-${size}.png`, extension), png(await pixels(tile("tiny", { extra: lock }), size), size));
  }
  write(new URL("mark.svg", extension), tile("full") + "\n");
  write(new URL("mark-small.svg", extension), tile("tiny") + "\n");

  const sizes = [16, 20, 24, 32, 40, 48, 64, 256];
  const pictures = [];
  for (const size of sizes) pictures.push({ size, rgba: await pixels(tile(drawingFor(size)), size) });
  write(new URL("src-tauri/icons/icon.ico", desktop), ico(pictures));
  write(new URL("src-tauri/icons/icon.png", desktop), png(await pixels(tile("full"), 512), 512));

  await installerPictures();

  const { box, art } = plain("small");
  write(new URL("src/ui/mark.ts", desktop), `// Written by apps/extension/scripts/render-icons.mjs from apps/extension/icons/source. Do not edit.
/** The box of the drawings that have no tile. */
export const MARK_BOX = ${JSON.stringify(box)};
/** The mark in the colour of the text, without the cuts around the paws: for less than 48 pixels. */
export const MARK_SMALL = ${JSON.stringify(art)};
/** The mark in the colour of the text, in full. */
export const MARK_FULL = ${JSON.stringify(plain("full").art)};
/** The app icon in its own colours on its tile, in a box of ${BOX}. */
export const MARK_TILE = ${JSON.stringify(tile("small").replace(/^<svg[^>]*>|<\/svg>$/g, ""))};
`);
  const index = new URL("index.html", desktop), html = readFileSync(index, "utf8");
  const favicon = `<link rel="icon" href="data:image/svg+xml,${tile("tiny").replace(/[%#<>"]/g, (sign) => (sign === '"' ? "'" : encodeURIComponent(sign)))}" />`;
  const changed = html.replace(/<link rel="icon" href="data:image\/svg\+xml,[^"]*" \/>/, () => favicon);
  if (!changed.includes(favicon)) throw new Error("apps/desktop/index.html has no favicon line to replace");
  write(index, changed);
  console.log(`Made the icons: ${sizes.join(", ")} px in icon.ico, and the two pictures of the setup window`);
}

try { await (process.argv[2] === "check" ? check() : render()); } finally { await browser.close(); }
