// The right sidebar of a clip, the same while it is read and while it is edited: "Properties" and
// "Outline and links" as in the design, and one panel for each plugin that shows something beside a clip.
import type { ReactNode } from "react";
import type { ClipDocument, Contribution, RunInput } from "../../api/index";
import { RightPanel } from "../../shell/index";
import { PluginPanels } from "../plugins/places/index";
import { openLibrary } from "./actions";
import { runContribution } from "./plugins";
import { dateOf, folderLabel } from "./words";
import "./side.css";
import { formatSize } from "../../format";

export interface SideHeading { key: string; text: string; level: number; go: () => void }
export interface SideValues { title: string; source: string | null; saved: string | null; category: string; tags: string[] }

/** The id of the right panel a plugin's side panel is shown in. The window registers one per contribution. */
export const pluginPanelId = (item: Contribution) => `plugin.${item.pluginId}.${item.key ?? item.command}`;

/** A file path, read left to right whatever script its parts are in. */
export function FilePath({ path }: { path: string }) {
  const parts = path.split("/");
  return <span className="mono" dir="ltr">{parts.map((part, i) => <span key={i}>{i > 0 && "/"}<bdi>{part}</bdi></span>)}</span>;
}

export function ClipSide({ vaultId, doc, values, outline, onTop, onOpen, rtl, panels, text, extra }: {
  vaultId: string; doc: ClipDocument; values: SideValues; outline: SideHeading[]; onTop: () => void; onOpen: (id: string, newTab: boolean) => void; rtl?: boolean;
  /** What plugins show beside a clip. */ panels: Contribution[]; /** The clip's text as it is now, for a panel that looks at the document. */ text: string; extra?: ReactNode;
}) {
  const inputOf = (item: Contribution): RunInput | null => item.input === "clip" ? { kind: "clip", id: doc.id } : item.input === "none" ? { kind: "none" }
    : item.input === "document" ? { kind: "document", text, block: "", direction: rtl ? "rtl" : "ltr" } : null;
  const rows: [string, ReactNode][] = [["Folder", folderLabel(doc.folder)], ["Source", values.source ? values.source.replace(/^https?:\/\//, "").replace(/\/$/, "") : "None"],
    ["Saved", values.saved ? dateOf(Date.parse(values.saved) / 1000 || null) || values.saved : "Unknown"], ["Category", values.category || "None yet"],
    ["Tags", values.tags.length ? values.tags.map((tag) => "#" + tag).join(" ") : "None"], ["File", <FilePath key="f" path={doc.relativePath} />],
    ["Reading", `${doc.minutes} min, ${doc.words.toLocaleString("en")} words`], ["On disk", doc.encrypted ? "Encrypted" : "Plain Markdown"]];
  const row = (ref: { id: string; title: string; folder: string }) => <button key={ref.id} type="button" className="linkrow" onClick={(event) => onOpen(ref.id, event.ctrlKey || event.metaKey)}>
    <span className="trunc" dir="auto">{ref.title}</span><small dir="auto">{folderLabel(ref.folder)}</small></button>;
  return <>
    <RightPanel id="props"><h3>Properties</h3>
      {rows.map(([k, v]) => <div className="rprop" key={k}><span className="k">{k}</span>{typeof v === "string" ? <span className="v" dir="auto">{v}</span> : <span className="v">{v}</span>}</div>)}{extra}</RightPanel>
    <RightPanel id="outline"><h3>Outline</h3>
      <div className="ol" {...(rtl ? { dir: "rtl", lang: "ar" } : {})}><button type="button" dir="auto" onClick={onTop}><b>{values.title || "Untitled"}</b></button>
        {outline.map((heading) => <button key={heading.key} type="button" className={heading.level > 1 ? "l2" : undefined} dir="auto" onClick={heading.go}>{heading.text}</button>)}</div>
      {!outline.length && <div className="empty-s">No headings yet.</div>}
      <h3>Links to this clip</h3>{doc.links.to.length ? doc.links.to.map(row) : <div className="empty-s">Nothing links here yet.</div>}
      <h3>Links from this clip</h3>{doc.links.from.length ? doc.links.from.map(row) : <div className="empty-s">Type [[ while editing to add one.</div>}
      {doc.links.unresolved.length > 0 && <div className="empty-s" dir="auto">No clip yet for: {doc.links.unresolved.map((name) => `[[${name}]]`).join(", ")}</div>}
      <h3>Tags</h3>{values.tags.length ? <div className="side-tags">{values.tags.map((tag) => <button key={tag} type="button" className="tag" dir="auto" onClick={() => openLibrary({ tag })}>#{tag}</button>)}</div>
        : <div className="empty-s">No tags.</div>}
      <h3>Attachments</h3>
      {doc.attachments.length ? doc.attachments.map((item) => <div className="rprop" key={item.target}><span className="v mono" dir="ltr">{item.remote ? <>{item.target.replace(/^https?:\/\//, "")} · on the web</>
        : <>{item.target} · {formatSize(item.sizeBytes)}</>}</span></div>) : <div className="empty-s">This clip keeps no pictures.</div>}
    </RightPanel>
    {!doc.sealed && panels.map((item) => { const input = inputOf(item); return input && <RightPanel key={pluginPanelId(item)} id={pluginPanelId(item)}>
      <h3 dir="auto">{item.title}</h3><div className="plug-side"><div className="plug-side-h">Drawn by the <bdi>{item.pluginName}</bdi> plugin</div>
        <PluginPanels vaultId={vaultId} items={[item]} input={input} run={(command, what) => void runContribution(vaultId, command, what)} /></div></RightPanel>; })}
  </>;
}
