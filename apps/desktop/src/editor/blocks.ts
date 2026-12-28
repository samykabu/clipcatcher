// The note as a list of top-level blocks, parsed by the app's own parser. After an edit
// only the blocks around it are parsed again; the rest keep their nodes and only move.
import { parseMarkdown } from "../views/markdownSource.ts";
import type { MarkdownNode } from "../views/markdownSource.ts";

/** A block's node keeps the offsets of the piece of text it was parsed from; `base` is where that piece starts now. */
export interface Block { base: number; node: MarkdownNode; front?: boolean; }

export const blockFrom = (block: Block) => block.base + block.node.start;
export const blockTo = (block: Block) => block.base + block.node.end;

const frontMatter = /^---[ \t]*\n(?:[\s\S]*?\n)?(?:---|\.\.\.)[ \t]*(?=\n|$)/;

/** Where the properties at the top of the file end, or 0. */
export function frontMatterEnd(text: string): number {
  return frontMatter.exec(text)?.[0].length ?? 0;
}

function parsePiece(text: string, base: number): Block[] {
  let skip = 0;
  const blocks: Block[] = [];
  if (base === 0) {
    skip = frontMatterEnd(text);
    if (skip) blocks.push({ base: 0, front: true, node: { kind: "opaque", start: 0, end: skip, text: "" } });
  }
  const body = skip ? text.slice(skip) : text;
  if (body.trim()) for (const node of parseMarkdown(body)) blocks.push({ base: base + skip, node });
  return blocks;
}

export function parseBlocks(text: string): Block[] {
  return parsePiece(text, 0);
}

const isList = (block?: Block) => block?.node.kind === "ul" || block?.node.kind === "ol";

/** A block that could still take in the text after it: a list, or code, a comment or maths left open. */
function open(block: Block | undefined, slice: (from: number, to: number) => string): boolean {
  if (!block) return false;
  const { node } = block;
  if (isList(block)) return true;
  if (node.kind === "pre") return node.children?.length === 1 && node.children[0]!.kind === "opaque";
  if (node.kind === "p" && node.children?.length === 1 && node.children[0]!.kind === "opaque") {
    const text = slice(blockFrom(block), blockTo(block));
    if (text.startsWith("<!--")) return !text.slice(4).includes("-->");
    if (text.startsWith("$$")) return !text.slice(2).includes("$$");
  }
  return false;
}

export interface Reparse {
  blocks: Block[];
  /** The part parsed again, in the new text. Everything outside it kept its nodes. */
  from: number;
  to: number;
  /** How many blocks at the start and at the end were kept. */
  kept: [number, number];
}

/**
 * The blocks after one edit that replaced [from, oldTo) with text ending at newTo.
 * `slice` reads the new text; `length` is its length.
 */
export function updateBlocks(blocks: readonly Block[], slice: (from: number, to: number) => string, length: number,
  from: number, oldTo: number, newTo: number): Reparse {
  const delta = newTo - oldTo;
  const whole = (): Reparse => ({ blocks: parsePiece(slice(0, length), 0), from: 0, to: length, kept: [0, 0] });
  // Properties at the top depend on a closing line that may be anywhere: parse all of it when they could change.
  if (blocks[0]?.front ? from <= blockTo(blocks[0]) + 1 : slice(0, 3) === "---" || from < 3) return whole();

  // Start one block before the edit, further back while a list or a missing blank line could reach into it.
  let a = -1;
  for (let low = 0, high = blocks.length - 1; low <= high;) {
    const middle = (low + high) >> 1;
    if (blockFrom(blocks[middle]!) <= from) { a = middle; low = middle + 1; } else high = middle - 1;
  }
  a = Math.max(0, a - 1);
  const apart = (index: number) => {
    const gap = slice(blockTo(blocks[index - 1]!), blockFrom(blocks[index]!));
    return gap.indexOf("\n") !== gap.lastIndexOf("\n");
  };
  while (a > 0 && (blocks[a - 1]!.front ? false : isList(blocks[a - 1]) || !apart(a))) a--;
  if (a === 0 && blocks[0]?.front) a = 1;
  const start = a === 0 ? 0 : a >= blocks.length ? blockTo(blocks[a - 1]!) : blockFrom(blocks[a]!);
  if (a === 1 && blocks[0]?.front && start < blockTo(blocks[0]) + 1) return whole();

  // End at a later block that starts after a blank line, as long as what was parsed is closed there.
  let b = a;
  while (b < blocks.length && blockFrom(blocks[b]!) < oldTo) b++;
  if (b < blocks.length && blockFrom(blocks[b]!) === oldTo) b++;
  for (let tries = 0; b < blocks.length && tries < 4; tries++, b += tries) {
    const end = blockFrom(blocks[b]!) + delta;
    if (end <= newTo || end - 2 < start || slice(end - 2, end) !== "\n\n") continue;
    const parsed = parsePiece(slice(start, end), start);
    if (start === 0 && parsed[0]?.front !== blocks[0]?.front) return whole();
    if (open(parsed.at(-1), slice)) continue;
    const tail = blocks.slice(b).map((block) => ({ ...block, base: block.base + delta }));
    return { blocks: [...blocks.slice(0, a), ...parsed, ...tail], from: start, to: end, kept: [a, tail.length] };
  }
  const parsed = start === 0 ? parsePiece(slice(0, length), 0) : parsePiece(slice(start, length), start);
  return { blocks: start === 0 ? parsed : [...blocks.slice(0, a), ...parsed], from: start, to: length, kept: [start === 0 ? 0 : a, 0] };
}

/** The index of the block that holds `at`, or the one before it when `at` is between blocks; -1 before the first. */
export function blockIndexAt(blocks: readonly Block[], at: number): number {
  let found = -1;
  for (let low = 0, high = blocks.length - 1; low <= high;) {
    const middle = (low + high) >> 1;
    if (blockFrom(blocks[middle]!) <= at) { found = middle; low = middle + 1; } else high = middle - 1;
  }
  return found;
}

/** The nodes around `at`, outermost first, with the base to add to their offsets. */
export function pathAt(blocks: readonly Block[], at: number): { base: number; path: MarkdownNode[] } {
  const block = blocks[blockIndexAt(blocks, at)];
  if (!block || at > blockTo(block)) return { base: 0, path: [] };
  const path: MarkdownNode[] = [];
  const local = at - block.base;
  let node: MarkdownNode | undefined = block.node;
  while (node) {
    path.push(node);
    node = node.children?.find((child) => child.start <= local && local <= child.end && child.end > child.start);
  }
  return { base: block.base, path };
}
