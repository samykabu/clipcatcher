// The "Clips" part of the left sidebar: the saved views, then the folders with their files under them,
// "Show all N" for a big folder, and what can be done to a folder or a file from here.
import { isLocked, protectionItems } from "./Protection";
import { sealedRoot } from "../../api/session";
import { useEffect, useMemo, useState } from "react";
import { clips, folders as foldersApi, views as viewsApi } from "../../api/index";
import type { ClipCard, Folder } from "../../api/index";
import { curLoc, shell, useLayout } from "../../shell/index";
import { IconButton, LoadingRows, Tree, openMenu } from "../../ui/index";
import type { IconName, MenuItem, TreeNode } from "../../ui/index";
import { arrivalMark, useArrivals } from "./arrivals";
import { PAGES, failed, newClipView, moveClips, moveFolder, newCanvas, newFolder, newNote, openClip, openLibrary, removeClips, removeFolder, renameFolder, setDefaultFolder } from "./actions";
import { pluginItems, useContributions } from "./plugins";
import { useLoad, useTree, useVault, useVaultSettings, useVersion } from "./vault";
import { ALL_CLIPS, lookOf } from "./view";
import { folderLabel, leaf, parentOf } from "./words";

const FILES = 6;
const ICON: Record<string, IconName> = { cards: "cards", board: "board", table: "table", timeline: "timeline" };
const openKey = (path: string) => "tree:clips:" + path;

export function HomeRow() {
  const here = useLayout((l) => curLoc(l).view === PAGES.home);
  return <Tree label="Start" nodes={[{ id: "home", label: "Home", icon: "today" }]} open={{}} onToggle={() => {}} selected={here ? "home" : null}
    onOpen={(_, how) => shell.open(PAGES.home, {}, how)} />;
}

export function ClipsSection() {
  const { vaultId, locked, readOnly } = useVault();
  const tree = useTree();
  const version = useVersion("clips", "folders");
  const saved = useLoad((id) => viewsApi.viewsList({ vaultId: id, kind: "clips" }), [useVersion("views")]).data;
  const settings = useVaultSettings();
  const offered = useContributions().folderMenu;
  const open = useLayout((l) => l.open);
  const at = useLayout((l) => { const now = curLoc(l); return now.view === PAGES.library || now.view === PAGES.clip || now.view === PAGES.note ? now : null; });
  const [renaming, setRenaming] = useState<string | null>(null);
  const [files, setFiles] = useState<Record<string, { version: number; cards: ClipCard[]; total: number }>>({});
  const data = tree.data, arriving = useArrivals();
  const isOpen = (path: string) => open[openKey(path)] ?? false;
  const openPaths = (data?.folders ?? []).filter((folder) => isOpen(folder.path) && folder.direct > 0).map((folder) => folder.path).join("\n");

  // The files of each open folder, read once per change of the vault. Titles are dropped with the vault.
  useEffect(() => { if (!vaultId) setFiles({}); }, [vaultId]);
  useEffect(() => {
    if (!vaultId || !openPaths) return;
    let current = true;
    for (const path of openPaths.split("\n")) {
      if (files[path]?.version === version) continue;
      clips.clipsPage({ vaultId, query: { folder: path, subfolders: false, sort: "new" }, limit: FILES }).then((page) => {
        if (current) setFiles((prior) => ({ ...prior, [path]: { version, cards: page.items, total: page.total } }));
      }, () => { if (current) setFiles((prior) => ({ ...prior, [path]: { version, cards: [], total: 0 } })); });
    }
    return () => { current = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [vaultId, openPaths, version]);

  const nodes = useMemo(() => {
    if (!data) return [];
    const kids = new Map<string, Folder[]>();
    data.folders.forEach((folder) => { const list = kids.get(folder.parent) ?? []; list.push(folder); kids.set(folder.parent, list); });
    const build = (parent: string): TreeNode[] => (kids.get(parent) ?? []).map((folder) => {
      const closed = isLocked(folder);
      const below = closed ? [] : build(folder.path), mine = closed ? undefined : files[folder.path];
      const rows = (mine?.cards ?? []).map((card): TreeNode => ({ id: "clip:" + card.id, label: card.title || "Untitled", icon: card.sealed ? "lock" : card.own ? "note" : "file", className: "filerow" + (card.read ? "" : " unread"), drag: "clip:" + card.id }));
      return { id: folder.path, label: folder.name, icon: closed ? "lock" : folder.protection ? "unlock" : "folder", count: closed ? "Locked" : folder.protection ? folder.clips + (folder.protection === "converting" ? ", working" : ", open") : folder.clips, pad: true, lazy: folder.direct > 0 || below.length > 0, children: below.length || rows.length ? [...below, ...rows] : undefined,
        showAll: mine && mine.total > mine.cards.length ? mine.total : undefined, accepts: readOnly ? [] : ["clip", "folder"], drag: readOnly ? undefined : "folder:" + folder.path, canRename: !readOnly,
        extra: folder.path === data.defaultFolder ? <span className="def" data-tip="The next clip goes here">next clip</span> : undefined, ...arrivalMark(arriving.get(folder.path)) };
    });
    return build("");
  }, [data, files, readOnly, arriving]);

  if (locked) return <div className="empty-s">Locked. Unlock the vault to see its folders.</div>;
  if (!vaultId) return <div className="empty-s">No vault is open.</div>;
  if (tree.error && !data) return <div className="empty-s" role="alert">{tree.error.message} <button type="button" className="link" onClick={tree.reload}>Try again</button></div>;
  if (!data) return <LoadingRows count={5} label="Reading your folders" />;

  const params = at?.params ?? {};
  const selected = !at ? null : at.view === PAGES.clip ? "clip:" + String(params.id) : at.view === PAGES.note || params.other ? "\u0000other"
    : params.folder ? String(params.folder) : "view:" + String(params.view ?? saved?.[0]?.id ?? "");
  const folderOf = (clipId: string) => Object.entries(files).find(([, entry]) => entry.cards.some((card) => card.id === clipId))?.[0] ?? null;

  const viewNodes: TreeNode[] = (saved ?? []).map((view) => ({ id: "view:" + view.id, label: view.name, icon: ICON[lookOf(view).layout] ?? "cards",
    count: view.id === ALL_CLIPS ? data.clips : view.flag === "to_file" ? data.toFile : undefined, accepts: [] }));
  if (settings?.showOtherNotes !== false && data.otherNotes > 0) viewNodes.push({ id: "\u0000other", label: "Other notes", icon: "file", count: data.otherNotes });

  const go = (node: TreeNode, how: { newTab: boolean; showAll?: boolean }) => {
    if (node.id.startsWith("view:")) openLibrary({ view: node.id.slice(5) }, how);
    else if (node.id === "\u0000other") shell.open(PAGES.library, { folder: null, draft: {}, q: "", sel: [], other: true }, how);
    else if (node.id.startsWith("clip:")) openClip(node.id.slice(5), how);
    else { openLibrary({ folder: node.id }, how); if (!how.showAll && !isOpen(node.id)) shell.setOpen(openKey(node.id), true); }
  };
  const folderMenu = (node: TreeNode, where: Element | { x: number; y: number }) => {
    const path = node.id, info = data.folders.find((folder) => folder.path === path);
    const targets: MenuItem[] = [{ label: "Top of the vault", icon: "vault", disabled: parentOf(path) === "", run: () => void moveFolder(vaultId, path, "") },
      ...data.folders.filter((folder) => folder.path !== path && !folder.path.startsWith(path + "/")).map((folder): MenuItem => ({
        label: "\u2003".repeat(folder.path.split("/").length - 1) + folder.name, icon: "folder", disabled: folder.path === parentOf(path), run: () => void moveFolder(vaultId, path, folder.path) }))];
    openMenu(where, [
      { label: "Open", icon: "folder", run: () => go(node, { newTab: false }) }, { label: "Open in new tab", icon: "plus", run: () => go(node, { newTab: true }) },
      ...protectionItems({ vaultId, path }, info, readOnly, () => go(node, { newTab: false })),
      ...(readOnly ? [] : ["-", { label: "New note here", icon: "edit", run: () => void newNote(vaultId, path) }, { label: "New folder inside", icon: "folderPlus", disabled: isLocked(info), run: () => void newFolder(vaultId, path) },
        { label: "Rename", icon: "edit", keys: "F2", run: () => setRenaming(path) },
        { label: "Move to…", icon: "arrow", run: () => openMenu(where, [{ head: `Move ${leaf(path)} into` }, ...targets], { label: "Move the folder" }) },
        { label: "Use for the next clip", icon: "clip", checked: data.defaultFolder === path, run: () => void setDefaultFolder(vaultId, path) },
        { label: "Make a canvas of this folder", icon: "canvas", disabled: isLocked(info), run: () => void newCanvas(vaultId, { folder: path }) }] as MenuItem[]),
      ...(!info?.protection && !sealedRoot(path) && offered.length ? ["-" as const, ...pluginItems(vaultId, offered, { kind: "folder", path })] : []),
      "-", { label: "Show in Explorer", icon: "ext", run: () => { foldersApi.folderReveal({ vaultId, path }).catch(failed); } },
      ...(readOnly ? [] : ["-", { label: "Remove folder", icon: "trash", danger: true, disabled: (!!sealedRoot(path) && !!info?.clips) || isLocked(info), run: () => void removeFolder(vaultId, path, info?.clips ?? 0) }] as MenuItem[]),
    ], { label: folderLabel(path) });
  };
  const clipMenu = (node: TreeNode, where: Element | { x: number; y: number }) => {
    const id = node.id.slice(5), from = folderOf(id);
    openMenu(where, [{ label: "Open", icon: "file", run: () => go(node, { newTab: false }) }, { label: "Open in new tab", icon: "plus", run: () => go(node, { newTab: true }) },
      ...(readOnly ? [] : [{ label: "Edit", icon: "edit", run: () => openClip(id, { edit: true }) }, "-", { head: "Move to" },
        ...data.folders.filter((folder) => folder.path !== from).slice(0, 14).map((folder): MenuItem => ({ label: folderLabel(folder.path), icon: isLocked(folder) ? "lock" : "folder", run: () => void moveClips(vaultId, [id], folder.path, from) })),
        "-", { label: "Delete", icon: "trash", danger: true, run: () => void removeClips(vaultId, [id], node.label) }] as MenuItem[])], { label: node.label });
  };
  return <><Tree label="Clip views" nodes={viewNodes} open={{}} onToggle={() => {}} selected={selected} onOpen={go} />
    <div style={{ height: 6 }} />
    <Tree label="Clip folders" nodes={nodes} open={Object.fromEntries(data.folders.map((folder) => [folder.path, isOpen(folder.path)]))} selected={selected}
      onToggle={(path, on) => shell.setOpen(openKey(path), on)} onOpen={go} renaming={renaming} onRenaming={setRenaming}
      onRename={(node, name) => void renameFolder(vaultId, node.id, name)}
      onDrop={(what, onto) => { if (what.kind === "folder") void moveFolder(vaultId, what.id, onto.id); else { const from = folderOf(what.id); if (from !== onto.id) void moveClips(vaultId, what.ids, onto.id, what.ids.length === 1 ? from : null); } }}
      onMenu={(node, where) => node.id.startsWith("clip:") ? clipMenu(node, where) : folderMenu(node, where)}
      empty={<div className="empty-s">No folders yet. Use the folder button above to make one.</div>} /></>;
}

export function ClipsActions() {
  const { vaultId, readOnly } = useVault();
  if (!vaultId || readOnly) return null;
  return <><IconButton small icon="folderPlus" label="New folder" onClick={() => void newFolder(vaultId, "").then((path) => { if (path) openLibrary({ folder: path }); })} />
    <IconButton small icon="cards" label="New view of clips" onClick={() => newClipView()} /></>;
}
