// The "Canvases" part of the left sidebar, between Clips and Feeds: the whole library canvas and the ones
// the person made. A clip dragged onto a canvas is put on it.
import { canvas as canvasApi, errorText } from "../../api/index";
import { curLoc, shell, useLayout } from "../../shell/index";
import { IconButton, Tree, ask, confirm, openMenu, toast } from "../../ui/index";
import type { TreeNode } from "../../ui/index";
import { newCanvas } from "../clips/actions";
import { touch, useCanvases, useVault } from "../clips/vault";
import { addClipsToCanvas } from "./add";

const PAGE = "canvas.canvas";
export function CanvasesSection() {
  const { vaultId, locked, readOnly } = useVault();
  const list = useCanvases();
  const at = useLayout((l) => { const now = curLoc(l); return now.view === PAGE ? String(now.params.id ?? "") : null; });
  if (locked) return <div className="empty-s">Locked. Unlock the vault to see its canvases.</div>;
  if (!vaultId) return <div className="empty-s">No vault is open.</div>;
  const whole = list.find((item) => item.generated)?.id;
  const nodes = list.map((item): TreeNode => ({ id: item.id, label: item.name, icon: "canvas", accepts: item.generated || readOnly ? [] : ["clip"] }));
  const open = (id: string, how: { newTab: boolean }) => { shell.open(PAGE, id === whole ? {} : { id }, how); };
  const failed = (error: unknown) => toast(errorText(error), { bad: true });
  const rename = async (id: string, name: string) => {
    const next = await ask({ title: "Rename canvas", label: "Name", initial: name, action: "Rename" });
    if (!next || next === name) return;
    try { const doc = await canvasApi.canvasGet({ vaultId, id }); await canvasApi.canvasSave({ vaultId, canvas: { id: doc.id, name: next, view: doc.view, nodes: doc.nodes, groups: doc.groups, edges: doc.edges }, expectedRevision: doc.revision }); touch("canvases", "home"); }
    catch (error) { failed(error); }
  };
  const remove = async (id: string, name: string) => {
    if (!await confirm({ title: `Delete the canvas ${name}?`, body: "Only the canvas goes. The clips on it stay in their folders.", action: "Delete canvas", danger: true })) return;
    canvasApi.canvasDelete({ vaultId, id }).then(() => { touch("canvases", "home"); toast(<>Deleted the canvas <b dir="auto">{name}</b>.</>); }, failed);
  };
  return <Tree label="Canvases" nodes={nodes} open={{}} onToggle={() => {}} selected={at === null ? null : at || whole || null} onOpen={(node, how) => open(node.id, how)}
    onDrop={(what, onto) => { if (what.kind !== "clip") return; addClipsToCanvas(vaultId, onto.id, what.ids).then((added) =>
      toast(added ? <>Added {added === 1 ? "the clip" : `${added} clips`} to <b dir="auto">{onto.label}</b>.</> : <>Already on <b dir="auto">{onto.label}</b>.</>, { action: ["Open canvas", () => open(onto.id, { newTab: false })] }), failed); }}
    onMenu={(node, where) => openMenu(where, [{ label: "Open", icon: "canvas", run: () => open(node.id, { newTab: false }) }, { label: "Open in new tab", icon: "plus", run: () => open(node.id, { newTab: true }) },
      ...(node.id === whole || readOnly ? [] : ["-" as const, { label: "Rename", icon: "edit" as const, run: () => void rename(node.id, node.label) },
        { label: "Delete canvas", icon: "trash" as const, danger: true, run: () => void remove(node.id, node.label) }])], { label: node.label })}
    empty={<div className="empty-s">No canvases yet.</div>} />;
}
export function CanvasesActions() {
  const { vaultId, readOnly } = useVault();
  if (!vaultId || readOnly) return null;
  return <IconButton small icon="plus" label="New canvas" onClick={() => void newCanvas(vaultId, {})} />;
}
