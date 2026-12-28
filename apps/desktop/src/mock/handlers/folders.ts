// The folder tree.
import type { Folder, FolderTree } from "../../api/contract/clips";
import type { SomeHandlers } from "../engine/ctx";
import { needUnlocked, protectedAt, protectedBelow, stateOf } from "../engine/protect.ts";
import { inFolder } from "../engine/query.ts";
import type { VaultData, World } from "../engine/types";
import { fail, isText, lastPart } from "../engine/util.ts";
import { changed, keepUndo, open, touchFolder } from "../engine/world.ts";

const parentOf = (path: string): string => (path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "");

/** Parents before children, each level by name. */
export function ordered(paths: string[]): string[] {
  const out: string[] = [];
  const walk = (parent: string): void => {
    const kids = paths.filter((p) => parentOf(p) === parent).sort((a, b) => lastPart(a).localeCompare(lastPart(b)));
    for (const kid of kids) {
      out.push(kid);
      walk(kid);
    }
  };
  walk("");
  return out;
}

/**
 * A locked or damaged protected folder is listed once, with its state: its clips and the folders below it
 * are not in `d.clips` and `d.folders` then (engine/protect.ts), so its numbers are 0 and the totals leave it out.
 */
export function treeOf(d: VaultData, w: World): FolderTree {
  const folders = ordered(d.folders).map((path): Folder => {
    const below = d.clips.filter((c) => inFolder(c.folder, path, true));
    const own = d.protected.find((p) => !p.gone && p.path === path);
    return {
      ...(own ? { protection: stateOf(w, own), folderId: own.folderId } : {}),
      categoryId: below.filter(c => c.folder === path && c.categoryId)
        .sort((a,b) => (b.savedAt ?? 0) - (a.savedAt ?? 0))[0]?.categoryId ?? null,
      path, name: lastPart(path), parent: parentOf(path), direct: below.filter((c) => c.folder === path).length,
      clips: below.length, unread: below.filter((c) => !c.read).length,
    };
  });
  return {
    folders, clips: d.clips.length, rootDirect: d.clips.filter((c) => c.folder === "").length, defaultFolder: d.defaultFolder,
    recentFolders: d.recentFolders.filter((f) => d.folders.includes(f)).slice(0, 8), otherNotes: d.notes.length,
    toFile: d.clips.filter((c) => c.suggestedCategoryId !== null).length,
  };
}

function checkName(name: unknown): string {
  if (!isText(name) || /[\\/:*?"<>|]/.test(name) || name.trim() === "." || name.trim() === "..") {
    return fail("invalid_input", "A folder name cannot hold \\ / : * ? \" < > or |.", { kind: "field", field: "name" });
  }
  if (name.trim().length > 100) fail("name_too_long", "That name is too long for Windows.");
  return name.trim();
}

function existing(d: VaultData, path: string): string {
  return d.folders.includes(path) ? path : fail("not_found", "That folder is gone.");
}

/** Moves a folder and everything below it to a new path. */
function repath(d: VaultData, from: string, to: string): void {
  const swap = (p: string): string => (p === from ? to : p.startsWith(`${from}/`) ? `${to}${p.slice(from.length)}` : p);
  d.folders = d.folders.map(swap);
  for (const c of d.clips) c.folder = swap(c.folder);
  d.defaultFolder = swap(d.defaultFolder);
  d.settings.defaultFolder = d.defaultFolder;
  d.recentFolders = d.recentFolders.map(swap);
  // The marker travels with the folder: nothing is sealed again.
  for (const p of d.protected) p.path = swap(p.path);
  for (const s of d.protectSetups) s.path = swap(s.path);
  for (const canvas of d.canvases) for (const g of canvas.groups) if (g.folder !== null) g.folder = swap(g.folder);
}

function snapshot(w: World, d: VaultData, vaultId: string) {
  const folders = [...d.folders], recent = [...d.recentFolders], previous = d.defaultFolder;
  const clips = d.clips.map(c => [c, c.folder] as const);
  const groups = d.canvases.flatMap(c => c.groups.map(g => [g, g.folder] as const));
  const kept = [...d.protected], keptPaths = kept.map(p => p.path);
  return () => {
    const added = d.folders.filter(path => !folders.includes(path));
    const removed = folders.filter(path => !d.folders.includes(path));
    const moved = clips.filter(([c, path]) => c.folder !== path).map(([c, path]) => [c, path, c.folder] as const);
    const changedGroups = groups.filter(([g, path]) => g.folder !== path).map(([g, path]) => [g, path, g.folder] as const);
    const selected = d.defaultFolder;
    return keepUndo(w, "clips", vaultId, () => {
      if (moved.some(([c, , after]) => !d.clips.includes(c) || c.folder !== after) ||
          added.some(path => !d.folders.includes(path) ||
            d.clips.some(c => c.folder === path && !moved.some(([item]) => c === item)) ||
            d.folders.some(f => f.startsWith(path + "/") && !added.includes(f))) ||
          removed.some(path => d.folders.includes(path))) fail("conflict", "The folder changed.");
      d.folders = [...d.folders.filter(path => !added.includes(path)), ...removed];
      d.recentFolders = [...new Set([...d.recentFolders.filter(p => !added.includes(p)), ...recent.filter(p => removed.includes(p))])];
      if (selected !== previous && d.defaultFolder === selected) d.settings.defaultFolder = d.defaultFolder = previous;
      for (const [c, path] of moved) c.folder = path;
      d.protected = [...kept, ...d.protected.filter(p => !kept.includes(p))];
      kept.forEach((p, i) => { p.path = keptPaths[i] as string; });
      for (const [g, path, after] of changedGroups) if (g.folder === after) g.folder = path;
      changed(w, ["clips", "folders", "settings"]);
      return moved.length;
    });
  };
}

function done(w: World, d: VaultData, undo: ReturnType<typeof snapshot>, folder?: string): FolderTree {
  changed(w, ["folders", "clips"], folder === undefined ? {} : { folder });
  return { ...treeOf(d, w), undo: undo() };
}

export const folders = {
  folders_tree: (_i, w) => treeOf(open(w).d, w),
  folder_add(input, w) {
    const { d } = open(w);
    const undo = snapshot(w, d, input.vaultId);
    const parts = String(input.path ?? "").split("/").map((p) => checkName(p));
    const path = parts.join("/");
    if (path.length > 180) fail("name_too_long", "That path is too long for Windows.");
    needUnlocked(d, path);
    if (d.folders.some((f) => f.toLowerCase() === path.toLowerCase())) fail("already_exists", "A folder with that name is already there.");
    for (let i = 1; i <= parts.length; i++) {
      const p = parts.slice(0, i).join("/");
      if (!d.folders.includes(p)) d.folders.push(p);
    }
    touchFolder(d, path);
    return done(w, d, undo, path);
  },
  folder_rename(input, w) {
    const { d } = open(w);
    const undo = snapshot(w, d, input.vaultId);
    const from = existing(d, input.path);
    const name = checkName(input.name);
    const parent = parentOf(from);
    const to = parent ? `${parent}/${name}` : name;
    if (to === from) return treeOf(d, w);
    if (d.folders.some((f) => f !== from && f.toLowerCase() === to.toLowerCase())) fail("already_exists", "A folder with that name is already there.");
    repath(d, from, to);
    return done(w, d, undo, to);
  },
  folder_move(input, w) {
    const { d } = open(w);
    const undo = snapshot(w, d, input.vaultId);
    const from = existing(d, input.path);
    const parent = input.parent ?? "";
    if (parent !== "") existing(d, parent);
    if (parent === from || parent.startsWith(`${from}/`)) fail("conflict", "A folder cannot move into itself.");
    // A protected folder moves as a whole. Nothing crosses its border as a folder: that would need a job per move.
    const source = protectedAt(d, from), target = parent === "" ? undefined : protectedAt(d, parent);
    if (target && (target !== source || source.path === from)) fail("conflict", target.locked ? "That folder is locked." : "A folder cannot move into a protected folder. Move the clips instead.");
    if (source && source.path !== from && target !== source) fail("conflict", "A folder cannot move out of a protected folder. Move the clips instead.");
    const to = parent ? `${parent}/${lastPart(from)}` : lastPart(from);
    if (to === from) return treeOf(d, w);
    if (d.folders.some((f) => f.toLowerCase() === to.toLowerCase())) fail("already_exists", "A folder with that name is already there.");
    repath(d, from, to);
    return done(w, d, undo, to);
  },
  folder_delete(input, w) {
    const { d } = open(w);
    const undo = snapshot(w, d, input.vaultId);
    const path = existing(d, input.path);
    if (path === "Inbox") fail("invalid_input", "Inbox cannot be removed.");
    // Its clips would move to Inbox and lose their protection without a word.
    const guarded = protectedBelow(d, path);
    if (guarded.some((p) => p.locked ? (p.hidden?.clips.length ?? 0) > 0 || p.waiting : d.clips.some((c) => inFolder(c.folder, p.path, true)))) {
      fail("conflict", "This protected folder still holds clips. Remove its protection first, or delete its clips.");
    }
    d.protected = d.protected.filter((p) => !guarded.includes(p));
    if (!d.folders.includes("Inbox")) d.folders.unshift("Inbox");
    for (const c of d.clips) if (inFolder(c.folder, path, true)) c.folder = "Inbox";
    d.folders = d.folders.filter((f) => !inFolder(f, path, true));
    if (inFolder(d.defaultFolder, path, true)) d.defaultFolder = d.settings.defaultFolder = "Inbox";
    d.recentFolders = d.recentFolders.filter((f) => d.folders.includes(f));
    for (const canvas of d.canvases) for (const g of canvas.groups) if (g.folder !== null && !d.folders.includes(g.folder)) g.folder = null;
    return done(w, d, undo, "Inbox");
  },
  folder_set_default(input, w) {
    const { d } = open(w);
    const undo = snapshot(w, d, input.vaultId);
    d.defaultFolder = d.settings.defaultFolder = existing(d, input.path);
    changed(w, ["folders", "settings"]);
    return done(w, d, undo);
  },
  folder_reveal(input, w) {
    const { d } = open(w);
    if (input.path !== "") existing(d, input.path);
    return null;
  },
} satisfies SomeHandlers;
