// "Copy into the open vault": the folder it goes into, the name of the new one, and a picture of the result.
import type { ReactNode } from "react";
import type { FolderTree, ObsidianScan, VaultSummary } from "../../api/index";
import { Button, Icon, Labeled, openMenu, type IconName, type MenuItem } from "../../ui/index";
import { isLocked } from "../clips/Protection";
import { newFolder } from "../clips/actions";
import { freeName, leafOf, many, nameProblem, num, parentsOf, sealedBy, takenBy } from "./words";

function Level({ depth, icon, name, hint, fresh }: { depth: number; icon: IconName; name: ReactNode; hint?: string; fresh?: boolean }) {
  return <div className="obs-level" data-new={fresh || undefined} style={{ paddingInlineStart: depth * 20 }}><Icon name={icon} size={14}/><bdi>{name}</bdi>{hint && <span>{hint}</span>}</div>;
}
export function IntoForm({ vault, tree, scan, parent, name, change, reload }: {
  vault: VaultSummary; tree: FolderTree; scan: ObsidianScan; parent: string; name: string;
  change: (next: { parent?: string; name?: string }) => void; reload: () => void;
}) {
  const choose = (at: Element) => {
    const items: MenuItem[] = tree.folders.map((folder) => ({ label: "\u2003".repeat(folder.path.split("/").length - 1) + folder.name,
      icon: isLocked(folder) ? "lock" : folder.protection ? "shield" : "folder", checked: folder.path === parent, disabled: isLocked(folder),
      keys: isLocked(folder) ? "Unlock first" : folder.protection ? "Own passphrase" : undefined, run: () => change({ parent: folder.path }) }));
    openMenu(at, [{ label: `Top of ${vault.name}`, icon: "vault", checked: !parent, run: () => change({ parent: "" }) }, ...items,
      "-", { label: "New folder…", icon: "folderPlus", run: () => { void newFolder(vault.id, "").then((path) => { if (path) { change({ parent: path }); reload(); } }); } }], { label: "Put it in" });
  };
  const wrong = nameProblem(name), taken = !wrong && takenBy(tree, parent, name), other = taken && freeName(tree, parent, name);
  const above = parentsOf(parent), depth = above.length, clips = tree.folders.find((folder) => folder.path === parent)?.clips ?? 0;
  const own = sealedBy(tree, parent), more = scan.folders - scan.topFolders.length;
  return <div className="obs-form"><div className="obs-two">
    <div className="lab">Put it in<button type="button" className="input obs-folder" aria-haspopup="menu" aria-label={`Put it in: ${parent || `Top of ${vault.name}`}`} onClick={(event) => choose(event.currentTarget)}>
      <Icon name={parent ? "folder" : "vault"}/><bdi className="grow">{parent ? parent.split("/").join(" / ") : `Top of ${vault.name}`}</bdi><Icon name="chevD" size={12}/></button></div>
    <Labeled label="Name of the new folder"><input className="input" dir="auto" maxLength={100} value={name} aria-invalid={!!wrong || taken || undefined} onChange={(event) => change({ name: event.target.value })}/></Labeled></div>
    {wrong ? name.trim() && <div className="obs-wrong" role="alert"><Icon name="warn" size={14}/><span className="grow">{wrong}</span></div>
      : taken ? <div className="obs-wrong" role="alert"><Icon name="warn" size={14}/><span className="grow"><bdi>{leafOf(parent) || vault.name}</bdi> already has a folder “<bdi>{name.trim()}</bdi>” with files in it. Nothing is mixed into it, so choose another name.</span>
        <Button size="sm" onClick={() => change({ name: other as string })}><span>Use “<bdi>{other}</bdi>”</span></Button></div>
        : <div className="obs-map" role="group" aria-label="Where it goes">
          <Level depth={0} icon="vault" name={vault.name} hint={vault.encryption === "full" ? "Encrypted, so the copies are too. No new passphrase." : own ? undefined : "Not encrypted"}/>
          {above.map((path, i) => <Level key={path} depth={i + 1} icon={path === own ? "shield" : "folder"} name={leafOf(path)}
            hint={path === own ? "Own passphrase, so the copies are encrypted too" : path === parent ? `${many(clips, "clip", "clips")}, unchanged` : undefined}/>)}
          <Level depth={depth + 1} icon="folder" name={name.trim()} hint="New folder" fresh/>
          {scan.topFolders.map((folder) => <Level key={folder} depth={depth + 2} icon="folder" name={folder}/>)}
          {more > 0 && <div className="obs-level muted" style={{ paddingInlineStart: (depth + 2) * 20 }}>and {num(more)} more {more === 1 ? "folder" : "folders"}, as {more === 1 ? "it is" : "they are"} in Obsidian</div>}</div>}
  </div>;
}
