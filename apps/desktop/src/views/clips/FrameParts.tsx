// What the library adds to the frame besides its sidebar section: the "Tags" panel of the left sidebar and
// the status bar's "Clips go to <folder>".
import { isLocked } from "./Protection";
import { curLoc, useLayout } from "../../shell/index";
import { Icon, LoadingRows, Tree } from "../../ui/index";
import type { TreeNode } from "../../ui/index";
import { PAGES, defaultFolderMenu, openLibrary } from "./actions";
import { useTags, useTree, useVault } from "./vault";
import { folderLabel } from "./words";

/** Every tag of the vault's clips with how many carry it. A click shows those clips. */
export function TagsPanel() {
  const { vaultId, locked } = useVault();
  const tags = useTags(), tree = useTree();
  const at = useLayout((l) => { const now = curLoc(l); const draft = now.view === PAGES.library ? now.params.draft as { tag?: string } | undefined : undefined; return draft?.tag ?? null; });
  if (!vaultId) return <div className="empty-s">{locked ? "Locked. Unlock the vault to see its tags." : "Shows when a vault is open."}</div>;
  if (!tree.data && !tags.length) return <LoadingRows count={5} label="Reading your tags" />;
  const nodes = tags.map((item): TreeNode => ({ id: item.tag, label: item.tag, icon: "tag", count: item.clips }));
  return <><div className="sec"><span className="sec-t">Tags in your clips</span></div>
    <Tree label="Tags" nodes={nodes} open={{}} onToggle={() => {}} selected={at} onOpen={(node, how) => openLibrary({ tag: node.id }, how)}
      empty={<div className="empty-s">No tags yet. Add one in a clip's properties.</div>} /></>;
}

export function NextFolderStatus() {
  const { vaultId, readOnly } = useVault();
  const tree = useTree().data;
  if (!vaultId || !tree) return null;
  const target = tree.folders.find(f => f.path === tree.defaultFolder);
  const text = <><Icon name={isLocked(target) ? "lock" : target?.protection ? "unlock" : "clip"} size={14} /><span className="trunc">Clips go to <bdi>{tree.defaultFolder ? folderLabel(tree.defaultFolder) : "the top of the vault"}</bdi></span></>;
  if (readOnly) return <span className="si nextclip" data-tip="Where the next clip goes">{text}</span>;
  return <button type="button" id="status-nextclip" className="si nextclip" aria-haspopup="menu" data-tip="Where the next clip goes" onClick={(event) => defaultFolderMenu(event.currentTarget, vaultId, tree)}>{text}</button>;
}
