// The tree of the sidebars: folders, files under folders, "Show all N", drag and drop, rename in place.
// Rows are the design's `.tr`. The keyboard follows the usual tree pattern: arrows, Home, End, Enter, F2,
// the menu key, and letters to jump.
import { useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { cx } from "./controls";
import { Icon } from "./Icon";
import type { IconName } from "./Icon";

export interface TreeNode {
  id: string; label: string;
  icon?: IconName; /** Instead of an icon: a category colour, or any small element. */ swatch?: string; lead?: ReactNode;
  count?: number | string; children?: TreeNode[]; /** Has children that are not loaded yet. */ lazy?: boolean;
  /** Under an open folder that holds more than its children show: adds a "Show all N" row. */ showAll?: number;
  className?: string; extra?: ReactNode; strong?: boolean;
  /** What a drag of this row carries, as "kind:id". */ drag?: string; /** The kinds this row takes when something is dropped on it. */ accepts?: string[];
  canRename?: boolean; /** Keeps a place for the arrow so siblings line up. */ pad?: boolean;
  /** Read out after the label and not shown: what the icon alone says, such as "protected folder, locked". */ note?: string;
}
export interface Dragged { kind: string; id: string; ids: string[] }

/* One drag at a time in the window. Cards and other parts use the same helpers to drag onto the tree. */
let dragged: Dragged | null = null;
export const currentDrag = () => dragged;
export function startDrag(event: React.DragEvent, data: string, ids?: string[]) {
  const at = data.indexOf(":"), kind = data.slice(0, at), id = data.slice(at + 1);
  dragged = { kind, id, ids: ids?.length ? ids : [id] };
  event.dataTransfer.effectAllowed = "move";
  event.dataTransfer.setData("text/plain", kind);
}
export function endDrag() { dragged = null; }
if (typeof document !== "undefined") document.addEventListener("dragend", endDrag);

interface Row { node: TreeNode; depth: number; parent: string | null; showAll?: boolean }
function rows(nodes: TreeNode[], open: Record<string, boolean | undefined>, depth = 0, parent: string | null = null, out: Row[] = []): Row[] {
  for (const node of nodes) {
    out.push({ node, depth, parent });
    if ((node.children || node.lazy) && open[node.id]) {
      rows(node.children ?? [], open, depth + 1, node.id, out);
      if (node.showAll) out.push({ node, depth: depth + 1, parent: node.id, showAll: true });
    }
  }
  return out;
}

export function Tree({ nodes, label, open, onToggle, selected, onOpen, onMenu, onRename, onDrop, renaming, onRenaming, empty }: {
  nodes: TreeNode[]; label: string;
  open: Record<string, boolean | undefined>; onToggle: (id: string, open: boolean) => void;
  selected?: string | null; onOpen: (node: TreeNode, how: { newTab: boolean; showAll?: boolean }) => void;
  onMenu?: (node: TreeNode, at: Element | { x: number; y: number }) => void;
  onRename?: (node: TreeNode, name: string) => void; onDrop?: (what: Dragged, onto: TreeNode) => void;
  /** The id of the row being renamed. The parent holds it, so a menu can start a rename too. */
  renaming?: string | null; onRenaming?: (id: string | null) => void; empty?: ReactNode;
}) {
  const host = useRef<HTMLDivElement>(null);
  const all = rows(nodes, open);
  const key = (row: Row) => row.showAll ? row.node.id + "\u0000all" : row.node.id;
  const [focusKey, setFocusKey] = useState<string | null>(null);
  const tabStop = all.some((row) => key(row) === focusKey) ? focusKey : all.some((row) => row.node.id === selected) ? selected : all[0] ? key(all[0]) : null;
  const [over, setOver] = useState<string | null>(null);
  const typed = useRef({ text: "", at: 0 });
  const focusRow = (k: string | undefined) => { if (k !== undefined) host.current?.querySelector<HTMLElement>(`[data-row="${CSS.escape(k)}"]`)?.focus(); };
  // After a rename the row gets the focus back, so the keyboard goes on from there.
  const was = useRef(renaming);
  useEffect(() => { if (was.current && !renaming) focusRow(was.current); was.current = renaming; }, [renaming]);

  const takes = (node: TreeNode) => !!dragged && !!node.accepts?.includes(dragged.kind) && !(dragged.kind + ":" + dragged.id === node.drag);

  if (!all.length) return <div role="tree" aria-label={label}>{empty}</div>;
  return <div ref={host} role="tree" aria-label={label}>{all.map((row, index) => {
    const { node, depth } = row, k = key(row);
    if (row.showAll) return <div key={k} className="tr showall" role="treeitem" aria-level={depth + 1} tabIndex={tabStop === k ? 0 : -1} data-row={k}
      style={{ ["--d" as string]: depth }} onFocus={() => setFocusKey(k)} onClick={() => onOpen(node, { newTab: false, showAll: true })}
      onKeyDown={(event) => keys(event, row, index)}><span className="tw" /><span className="lbl">Show all {node.showAll!.toLocaleString("en")}</span></div>;
    const parentish = !!node.children || !!node.lazy, isOpen = parentish && !!open[node.id], editing = renaming === node.id;
    return <div key={k} className={cx("tr", node.className, selected === node.id && "sel", node.strong && "strong", over === node.id && "drop")}
      role="treeitem" aria-level={depth + 1} aria-expanded={parentish ? isOpen : undefined} aria-selected={selected === node.id}
      tabIndex={tabStop === k ? 0 : -1} data-row={k} style={{ ["--d" as string]: depth }} draggable={!!node.drag && !editing}
      onFocus={(event) => { if (event.target === event.currentTarget) setFocusKey(k); }}
      onClick={(event) => { if (!editing) onOpen(node, { newTab: event.ctrlKey || event.metaKey }); }}
      onAuxClick={(event) => { if (event.button === 1) { event.preventDefault(); onOpen(node, { newTab: true }); } }}
      onContextMenu={(event) => { if (onMenu && !editing) { event.preventDefault(); setFocusKey(k); onMenu(node, { x: event.clientX, y: event.clientY }); } }}
      onKeyDown={(event) => keys(event, row, index)}
      onDragStart={(event) => { if (node.drag) { startDrag(event, node.drag); event.currentTarget.classList.add("dragging"); } }}
      onDragEnd={(event) => { event.currentTarget.classList.remove("dragging"); setOver(null); }}
      onDragOver={(event) => { if (takes(node)) { event.preventDefault(); event.stopPropagation(); event.dataTransfer.dropEffect = "move"; if (over !== node.id) setOver(node.id); } }}
      onDragLeave={(event) => { if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setOver((now) => now === node.id ? null : now); }}
      onDrop={(event) => { if (takes(node) && dragged) { event.preventDefault(); event.stopPropagation(); const what = dragged; dragged = null; setOver(null); onDrop?.(what, node); } }}>
      {parentish ? <span className={cx("tw", isOpen && "open")} onClick={(event) => { event.stopPropagation(); onToggle(node.id, !isOpen); }}><Icon name="chevR" size={12} /></span>
        : node.pad || depth > 0 ? <span className="tw" /> : null}
      {node.lead}{node.icon ? <Icon name={node.icon} /> : node.swatch !== undefined ? <span className={"swatch cat-" + node.swatch} /> : null}
      {editing ? <Rename initial={node.label} onDone={(name) => { onRenaming?.(null); if (name && name !== node.label) onRename?.(node, name); }} />
        : <span className="lbl" dir="auto">{node.label}{node.note && <span className="sr">, {node.note}</span>}</span>}
      {node.extra}{node.count !== undefined && node.count !== "" && node.count !== 0 && <span className="n">{typeof node.count === "number" ? node.count.toLocaleString("en") : node.count}</span>}
    </div>;
  })}</div>;

  function keys(event: React.KeyboardEvent, row: Row, index: number) {
    if (event.target !== event.currentTarget) return;
    const { node } = row, parentish = !row.showAll && (!!node.children || !!node.lazy), isOpen = parentish && !!open[node.id];
    const to = (i: number) => { event.preventDefault(); const next = all[Math.max(0, Math.min(all.length - 1, i))]; if (next) focusRow(key(next)); };
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    switch (event.key) {
      case "ArrowDown": return to(index + 1);
      case "ArrowUp": return to(index - 1);
      case "Home": return to(0);
      case "End": return to(all.length - 1);
      case "ArrowRight": event.preventDefault(); if (parentish && !isOpen) onToggle(node.id, true); else if (parentish) to(index + 1); return;
      case "ArrowLeft": event.preventDefault(); if (isOpen) onToggle(node.id, false); else if (row.parent !== null) focusRow(row.parent); return;
      case "Enter": case " ": event.preventDefault(); return onOpen(node, { newTab: false, showAll: row.showAll });
      case "F2": if (node.canRename && !row.showAll) { event.preventDefault(); onRenaming?.(node.id); } return;
      case "ContextMenu": case "F10":
        if ((event.key === "ContextMenu" || event.shiftKey) && onMenu && !row.showAll) { event.preventDefault(); onMenu(node, event.currentTarget); }
        return;
    }
    if (event.key.length === 1 && /\S/.test(event.key)) {
      const now = Date.now(), t = typed.current;
      t.text = now - t.at > 700 ? event.key : t.text + event.key;
      t.at = now;
      const want = t.text.toLowerCase(), order = [...all.slice(index + (t.text.length === 1 ? 1 : 0)), ...all.slice(0, index)];
      const hit = order.find((other) => !other.showAll && other.node.label.toLowerCase().startsWith(want));
      if (hit) focusRow(key(hit));
    }
  }
}

function Rename({ initial, onDone }: { initial: string; onDone: (name: string | null) => void }) {
  const done = useRef(false);
  const finish = (name: string | null) => { if (!done.current) { done.current = true; onDone(name); } };
  return <input className="rename" aria-label="Name" dir="auto" defaultValue={initial} maxLength={200} autoFocus
    onFocus={(event) => event.target.select()} onClick={(event) => event.stopPropagation()}
    onBlur={(event) => finish(event.target.value.trim() || null)}
    onKeyDown={(event) => {
      event.stopPropagation();
      if (event.key === "Enter") finish(event.currentTarget.value.trim() || null);
      else if (event.key === "Escape") finish(null);
    }} />;
}
