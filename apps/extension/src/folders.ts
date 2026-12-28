/** The folder tree as the popup shows it. Paths are clips-relative; "" is Clips itself. */
import { isValidDestinationPath } from "./bridge.js";

export interface Folder {
  path: string;
  clips?: number;
  protected?: true;
  /** Not on disk yet. Saving a clip to it creates it. */
  isNew?: boolean;
}

export interface TreeRow extends Folder {
  level: number;
  parent: boolean;
  open: boolean;
}

export const leaf = (path: string): string => path.split("/").at(-1) || "Clips";
export const parentOf = (path: string): string => path.split("/").slice(0, -1).join("/");
export const label = (path: string): string => ["Clips", ...path.split("/").filter(Boolean)].join(" / ");

const order = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

function comparePaths(a: string, b: string): number {
  const left = a.split("/"), right = b.split("/");
  for (let i = 0; i < Math.min(left.length, right.length); i++) {
    const result = order.compare(left[i]!, right[i]!) || (left[i]! < right[i]! ? -1 : left[i]! > right[i]! ? 1 : 0);
    if (result !== 0) return result;
  }
  return left.length - right.length;
}

/** Rows in display order. With a query, a flat list of every match. */
export function treeRows(folders: Folder[], clips: number | undefined, closed: ReadonlySet<string>, query: string): TreeRow[] {
  const all = [{ path: "", clips }, ...[...folders].sort((a, b) => comparePaths(a.path, b.path))];
  const needle = query.trim().toLocaleLowerCase();
  if (needle) {
    return all.filter(({ path }) => label(path).toLocaleLowerCase().includes(needle))
      .map((folder) => ({ ...folder, level: 1, parent: false, open: false }));
  }
  const parents = new Set(folders.map(({ path }) => parentOf(path)));
  const hidden = (path: string): boolean => {
    for (let at = path; at; at = parentOf(at)) if (closed.has(parentOf(at))) return true;
    return false;
  };
  return all.filter(({ path }) => !hidden(path)).map((folder) => ({
    ...folder,
    level: folder.path ? folder.path.split("/").length + 1 : 1,
    parent: folder.path ? parents.has(folder.path) : folders.length > 0,
    open: !closed.has(folder.path),
  }));
}

/** A big tree starts closed, apart from the way to the chosen folder. */
export function initiallyClosed(folders: Folder[], chosen: string): Set<string> {
  const closed = new Set<string>();
  if (folders.length <= 60) return closed;
  for (const { path } of folders) {
    const parent = parentOf(path);
    if (parent && !`${chosen}/`.startsWith(`${parent}/`)) closed.add(parent);
  }
  return closed;
}

const RESERVED = /^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)/i;

/** The path of a new folder, or why the name cannot be used. */
export function newFolderPath(parent: string, rawName: string, folders: Folder[]): { path: string } | { error: string } {
  const name = rawName.trim();
  if (!name) return { error: "Type a folder name." };
  if (/[<>:"/\\|?*]/.test(name)) return { error: "A folder name cannot contain < > : \" / \\ | ? *" };
  if (name.startsWith(".") || name.endsWith(".")) return { error: "A folder name cannot start or end with a dot." };
  const path = parent ? `${parent}/${name}` : name;
  if (RESERVED.test(name) || !isValidDestinationPath(path)) return { error: "Windows cannot use this folder name here." };
  const existing = folders.find((folder) => folder.path.toLowerCase() === path.toLowerCase());
  return { path: existing?.path ?? path };
}
