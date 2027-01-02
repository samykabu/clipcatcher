// What can be done to clips and folders, from wherever it is asked: a card, the tree, a menu, the keyboard.
// Each action says what happened in a short message and, where the hub can take it back, offers Undo.
import { isLocked, unlockFirst } from "./Protection";
import { folderHeld } from "../obsidian/store";
import { onReset, sealedRoot, locationOf } from "../../api/session";
import { app, canvas, clips, errorText, folders, toCommandError } from "../../api/index";
import type { ClipCard, FolderTree } from "../../api/index";
import { curLoc, shell } from "../../shell/index";
import { ask, confirm, openMenu, toast } from "../../ui/index";
import type { MenuItem } from "../../ui/index";
import { refreshSession, touch } from "./vault";
import { cleanFolderName, count, folderLabel, isWebAddress, leaf, parentOf } from "./words";

export const PAGES = { home: "home.home", library: "clips.library", clip: "clips.clip", note: "clips.note", canvas: "canvas.canvas" } as const;

/** Shows why something failed. A locked or switched vault is not an error to shout about: the window follows the session. */
export function failed(error: unknown) {
  const known = toCommandError(error);
  if (known.code === "vault_locked" || known.code === "vault_changed") { void refreshSession(); return; }
  toast(errorText(known), { bad: true });
}
const bold = (text: string) => <b dir="auto">{text}</b>;

/* ---------- opening ---------- */
export function openClip(id: string, how: { newTab?: boolean; edit?: boolean } = {}) {
  shell.open(PAGES.clip, how.edit ? { id, edit: true } : { id }, { newTab: how.newTab });
}
export function openLibrary(params: { folder?: string | null; view?: string; tag?: string } = {}, how: { newTab?: boolean } = {}) {
  const draft = params.tag ? { tag: params.tag } : {};
  shell.open(PAGES.library, { folder: params.folder ?? null, ...(params.view ? { view: params.view } : {}), draft, q: "", sel: [], other: false }, how);
}
export function openOriginal(address: string | null) {
  if (!address || !isWebAddress(address)) { toast("This clip has no web address."); return; }
  app.appOpenAddress({ url: address }).catch(failed);
}

/* ---------- clips ---------- */
export async function moveClips(vaultId: string, ids: string[], to: string, from?: string | null) {
  if (!ids.length) return;
  try {
    if (ids.length === 1 && from === to) return;
    const tree = await folders.foldersTree({ vaultId });
    if (isLocked(tree.folders.find(f => f.path === to))) {
      return unlockFirst({ vaultId, path: to }, () => void moveClips(vaultId, ids, to, from));
    }
    const destination = sealedRoot(to);
    const open = tree.folders.some(f => f.protection === "open" || f.protection === "converting");
    const leaving = new Map<string, string>();
    for (const id of open ? ids : []) {
      const source = locationOf(id) ?? (await clips.clipGet({ vaultId, id })).folder;
      const root = sealedRoot(source);
      if (source && root && root !== destination) leaving.set(id, source);
    }
    if (leaving.size && !await confirm({ title: "Move out of the protected folder?", action: "Move",
      body: (ids.length === 1 ? "This clip will no longer be protected" : "These clips will no longer be protected") + " by the original folder’s password." })) return;
    const done = await clips.clipsMoveTo({ vaultId, ids, folder: to,
      ...(leaving.size && !destination ? { confirmedFrom: Object.fromEntries(leaving) } : {}),
    });
    touch("clips", "folders", "home");
    const guidance = done.failed.some(f => f.code === "draft_needs_save") ? " Save the draft first so its pictures move with the clip." : "";
    const problem = done.failed.length ? `${count(done.failed.length, "clip")} could not be moved.${guidance}` : "";
    if (!done.moved.length) { toast(problem || "Nothing to move.", { bad: !!problem }); return; }
    const token = done.undo?.token;
    const undo = token ? () => { clips.clipsRemoveUndo({ vaultId, token }).then(() => touch("clips", "folders", "home"), failed); } : undefined;
    toast(<>Moved {done.moved.length === 1 ? "1 clip" : `${done.moved.length} clips`} to {bold(folderLabel(to))}.
      {problem && ` ${problem}`}</>, { undo, bad: done.failed.length > 0 });
  } catch (error) { failed(error); }
}
export async function removeClips(vaultId: string, ids: string[], title?: string): Promise<boolean> {
  if (!ids.length) return false;
  try {
    const done = await clips.clipsRemove({ vaultId, ids });
    touch("clips", "folders", "home", "tags");
    const token = done.undo?.token;
    toast(<>Deleted {done.deleted === 1 && title ? bold(title) : count(done.deleted, "clip")}. Deleted clips are kept for 30 days.
      {done.failed.length ? ` ${count(done.failed.length, "clip")} could not be deleted.` : ""}</>, {
      bad: done.failed.length > 0,
      undo: token ? () => { clips.clipsRemoveUndo({ vaultId, token }).then(() => touch("clips", "folders", "home", "tags"), failed); } : undefined,
    });
    return done.deleted > 0;
  } catch (error) { failed(error); return false; }
}
/** Marks clips read or unread. Resolves to false when it failed (it has said why). */
export async function markClips(vaultId: string, ids: string[], read: boolean, quiet = false): Promise<boolean> {
  if (!ids.length) return true;
  try {
    const done = await clips.clipsMark({ vaultId, ids, read });
    touch("clips", "folders", "home");
    if (!quiet && ids.length > 1) toast(`Marked ${count(done.changed.length, "clip")} as ${read ? "read" : "unread"}.`,
      { undo: done.changed.length ? () => { clips.clipsMark({ vaultId, ids: done.changed, read: !read }).then(() => touch("clips", "folders", "home"), failed); } : undefined });
    return true;
  } catch (error) { failed(error); return false; }
}
export async function setCategory(vaultId: string, ids: string[], categoryId: string | null, name: string, before?: string | null) {
  if (!ids.length) return;
  try {
    await clips.clipsSetCategory({ vaultId, ids, categoryId });
    touch("clips", "categories", "home");
    toast(categoryId ? <>Category set to {bold(name)}.</> : "Category cleared.", {
      undo: before === undefined ? undefined : () => { clips.clipsSetCategory({ vaultId, ids, categoryId: before }).then(() => touch("clips", "categories", "home"), failed); } });
  } catch (error) { failed(error); }
}
export async function copyMarkdown(vaultId: string, id: string) {
  try {
    const doc = await clips.clipGet({ vaultId, id });
    await navigator.clipboard.writeText(`# ${doc.properties.title}\n\n${doc.markdown}`);
    toast("Copied the clip as Markdown.");
  } catch (error) { if (error instanceof Error) toast("The clipboard is not available here.", { bad: true }); else failed(error); }
}
export function showInFolder(vaultId: string, id: string) {
  clips.clipShowInFolder({ vaultId, id }).then(() => toast("Opened the folder with the file selected."), failed);
}

/* ---------- new things ---------- */
export async function newNote(vaultId: string, folder?: string | null) {
  try {
    const tree = await folders.foldersTree({ vaultId });
    const path = folder ?? tree.defaultFolder;
    if (isLocked(tree.folders.find(f => f.path === path))) return unlockFirst({ vaultId, path }, () => void newNote(vaultId, path));
    const doc = await clips.clipCreate({ vaultId, title: "Untitled note", markdown: "", ...(folder ? { folder } : {}) });
    touch("clips", "folders", "home");
    openClip(doc.id, { edit: true });
  } catch (error) { failed(error); }
}
export async function newFolder(vaultId: string, parent: string): Promise<string | null> {
  const typed = await ask({ title: "New folder", label: parent ? `Name, inside ${leaf(parent)}` : "Name", action: "Create folder",
    hint: "Use a slash to make a folder inside another.", check: (value) => cleanFolderName(value) ? null : "Give the folder a name." });
  const name = typed && cleanFolderName(typed);
  if (!name) return null;
  const path = parent ? `${parent}/${name}` : name;
  try {
    await folders.folderAdd({ vaultId, path });
    touch("folders");
    // Every folder above it opens, so the new one is in sight although it holds no clip.
    for (let above = parentOf(path); above; above = parentOf(above)) shell.setOpen("tree:clips:" + above, true);
    toast(<>Made the folder {bold(folderLabel(path))}.</>);
    return path;
  } catch (error) { failed(error); return null; }
}
export async function renameFolder(vaultId: string, path: string, name: string) {
  const clean = name.trim();
  if (!clean || clean === leaf(path)) return;
  if (/[\\/]/.test(clean)) { toast("A folder name cannot hold a slash.", { bad: true }); return; }
  if (folderHeld(vaultId, path)) return;
  try {
    await folders.folderRename({ vaultId, path, name: clean });
    touch("folders", "clips", "home");
    toast(<>Renamed to {bold(clean)}.</>, { undo: () => { folders.folderRename({ vaultId, path: [parentOf(path), clean].filter(Boolean).join("/"), name: leaf(path) }).then(() => touch("folders", "clips", "home"), failed); } });
  } catch (error) { failed(error); }
}
export async function moveFolder(vaultId: string, path: string, parent: string) {
  if (parentOf(path) === parent) return;
  if (sealedRoot(parentOf(path)) !== sealedRoot(parent)) { toast("Move the clips instead.", { bad: true }); return; }
  if (parent === path || parent.startsWith(path + "/")) { toast("A folder cannot move into itself."); return; }
  if (folderHeld(vaultId, path)) return;
  try {
    await folders.folderMove({ vaultId, path, parent });
    touch("folders", "clips", "home");
    const moved = [parent, leaf(path)].filter(Boolean).join("/");
    toast(<>Moved {bold(leaf(path))} to {bold(folderLabel(parent))}.</>, { undo: () => { folders.folderMove({ vaultId, path: moved, parent: parentOf(path) }).then(() => touch("folders", "clips", "home"), failed); } });
  } catch (error) { failed(error); }
}
export async function removeFolder(vaultId: string, path: string, clipsInside: number) {
  if (folderHeld(vaultId, path)) return;
  const yes = await confirm({ title: `Remove the folder ${leaf(path)}?`, action: "Remove folder", danger: true,
    body: clipsInside ? `Its ${count(clipsInside, "clip")} move to Inbox. No file is deleted.` : "The folder is empty. No file is deleted." });
  if (!yes) return;
  try { await folders.folderDelete({ vaultId, path }); touch("folders", "clips", "home"); toast(<>Removed {bold(leaf(path))}.{clipsInside ? " Its clips are in Inbox." : ""}</>); }
  catch (error) { failed(error); }
}
export async function setDefaultFolder(vaultId: string, path: string) {
  try { await folders.folderSetDefault({ vaultId, path }); touch("folders", "settings"); toast(<>The next clip goes to {bold(folderLabel(path))}.</>); }
  catch (error) { failed(error); }
}
export async function newCanvas(vaultId: string, from: { clipIds?: string[]; folder?: string; name?: string }) {
  const typed = await ask({ title: "New canvas", label: "Name", action: "Create canvas", initial: from.name ?? (from.folder ? leaf(from.folder) : "Reading map") });
  const name = typed?.trim();
  if (!name) return;
  try {
    const made = await canvas.canvasCreate({ vaultId, name, ...(from.clipIds ? { clipIds: from.clipIds } : {}), ...(from.folder !== undefined ? { folder: from.folder } : {}) });
    touch("canvases", "home");
    shell.open(PAGES.canvas, { id: made.id });
  } catch (error) { failed(error); }
}

/* ---------- a new saved view ---------- */
let viewAsked = false;
onReset(() => { viewAsked = false; });
const viewWaiting = new Set<() => void>();
/** Opens the clip library (or stays on the one in front) and asks for the name of a new saved view of what it shows. */
export function newClipView() {
  viewAsked = true;
  const at = curLoc(shell.layout());
  if (at.view !== PAGES.library || at.params.other) openLibrary();
  viewWaiting.forEach((run) => run());
}
/** For the library page: true once after newClipView() was called. */
export function takeNewView(): boolean { const was = viewAsked; viewAsked = false; return was; }
export function onNewView(run: () => void): () => void { viewWaiting.add(run); return () => { viewWaiting.delete(run); }; }

/* ---------- menus ---------- */
/** "Next clip goes to": the folders used lately, then every folder. The one in use is ticked. */
export function defaultFolderMenu(at: Element | { x: number; y: number }, vaultId: string, tree: FolderTree | null) {
  const now = tree?.defaultFolder ?? null, known = new Set(tree?.folders.map((folder) => folder.path));
  const recent = (tree?.recentFolders ?? []).filter((path) => known.has(path)).slice(0, 5);
  const all: MenuItem[] = !tree ? [{ label: "Reading your folders", run: () => {}, disabled: true }] : tree.folders.length
    ? tree.folders.map((folder): MenuItem => ({ label: "\u2003".repeat(folder.path.split("/").length - 1) + folder.name, icon: isLocked(folder) ? "lock" : "folder", checked: folder.path === now, run: () => { if (folder.path !== now) void setDefaultFolder(vaultId, folder.path); } }))
    : [{ label: "No folders yet", run: () => {}, disabled: true }];
  openMenu(at, [{ head: "Next clip goes to" }, ...recent.map((path): MenuItem => ({ label: folderLabel(path), icon: "later", checked: path === now, run: () => { if (path !== now) void setDefaultFolder(vaultId, path); } })),
    ...(recent.length ? ["-" as const, { head: "All folders" }] : []), ...all,
    "-", { label: "New folder…", icon: "folderPlus", run: () => { void newFolder(vaultId, "").then((path) => { if (path) void setDefaultFolder(vaultId, path); }); } }], { label: "Folder for the next clip" });
}
/** Every folder as menu rows, indented by depth, without the one the clips are in. */
export function folderItems(tree: FolderTree | null, run: (path: string) => void, current?: string | null): MenuItem[] {
  if (!tree) return [{ label: "Reading your folders", run: () => {}, disabled: true }];
  const rows: MenuItem[] = tree.folders.map((folder) => ({ label: "\u2003".repeat(folder.path.split("/").length - 1) + folder.name, icon: isLocked(folder) ? "lock" : "folder",
    disabled: folder.path === current, run: () => run(folder.path) }));
  return rows.length ? rows : [{ label: "No folders yet", run: () => {}, disabled: true }];
}
export function moveMenu(at: Element | { x: number; y: number }, vaultId: string, tree: FolderTree | null, ids: string[], from: string | null) {
  openMenu(at, [{ head: ids.length === 1 ? "Move to" : `Move ${ids.length} clips to` }, ...folderItems(tree, (to) => void moveClips(vaultId, ids, to, from), ids.length === 1 ? from : null),
    "-", { label: "New folder…", icon: "folderPlus", run: () => { void newFolder(vaultId, "").then((path) => { if (path) void moveClips(vaultId, ids, path, from); }); } }], { label: "Move to a folder" });
}
export type Card = Pick<ClipCard, "id" | "title" | "folder" | "read" | "own" | "site">;
