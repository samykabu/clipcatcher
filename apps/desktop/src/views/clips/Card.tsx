// One clip as a card, and the menu every clip has wherever it is listed. Home and the library share both.
// A list may hold thousands of rows, so the tools are one stable object and a row draws again only when
// something about that row changed.
import { UnreadTab } from "../../ui/UnreadTab";
import { memo, useMemo, useRef } from "react";
import type { KeyboardEvent, MouseEvent } from "react";
import { clips } from "../../api/index";
import type { ClipCard } from "../../api/index";
import { shell } from "../../shell/index";
import { Checkbox, Icon, IconButton, cx, openMenu, startDrag, toast } from "../../ui/index";
import type { MenuItem } from "../../ui/index";
import { addClipsToCanvas } from "../canvas/add";
import { PAGES, copyMarkdown, failed, markClips, moveMenu, newCanvas, openClip, openOriginal, removeClips, setCategory, showInFolder } from "./actions";
import { useExports } from "./plugins";
import { touch, useCanvases, useCategories, useTree, useVault } from "./vault";
import type { Categories } from "./vault";
import { folderLabel, nowSeconds, savedOn } from "./words";

export type At = Element | { x: number; y: number };

export interface ClipTools {
  vaultId: string | null; readOnly: boolean; cats: Categories;
  /** Open in the side page of the list, or as a tab where there is no list. */ open: (card: ClipCard, how?: { newTab?: boolean }) => void;
  toggleRead: (card: ClipCard) => void;
  move: (card: ClipCard, at: At, ids?: string[]) => void;
  accept: (card: ClipCard) => void;
  menu: (card: ClipCard, at: At) => void;
  remove: (cards: ClipCard[]) => void;
  /** The ids that are ticked now, for a drag or a move of several. */ picked: () => string[];
}
export interface ToolOptions {
  /** Opens a clip beside the list; without it a clip opens as a tab. */ peek?: (card: ClipCard) => void;
  /** Lets a list show a change before the hub has answered. */ changed?: (ids: string[], change: Partial<ClipCard>) => void;
  keep?: (ids: string[]) => void; forget?: (ids: string[], gone?: boolean) => void;
  picked?: () => string[];
}

/** The actions of a clip in a list. The object stays the same between draws unless the vault's data changed. */
export function useClipTools(options: ToolOptions = {}): ClipTools {
  const { vaultId, readOnly } = useVault();
  const tree = useTree().data;
  const cats = useCategories();
  const canvases = useCanvases();
  const exports = useExports();
  // What changes from draw to draw is read at the moment of use, so the tools themselves need not change.
  const live = useRef({ options, tree, canvases, exports });
  live.current = { options, tree, canvases, exports };
  const hasPeek = !!options.peek;

  return useMemo((): ClipTools => {
    const now = () => live.current;
    const open: ClipTools["open"] = (card, how = {}) => { const { peek } = now().options; if (how.newTab || !peek) openClip(card.id, how); else peek(card); };
    const toggleRead: ClipTools["toggleRead"] = (card) => {
      if (!vaultId) return;
      const { keep, changed } = now().options;
      keep?.([card.id]); changed?.([card.id], { read: !card.read });
      // What was shown ahead of the answer is taken back when the hub says no.
      void markClips(vaultId, [card.id], !card.read, true).then((ok) => { if (!ok) changed?.([card.id], { read: card.read }); });
    };
    const move: ClipTools["move"] = (card, at, ids) => { if (!vaultId) return; now().options.forget?.(ids ?? [card.id]); moveMenu(at, vaultId, now().tree, ids ?? [card.id], card.folder); };
    const accept: ClipTools["accept"] = (card) => {
      if (vaultId && card.suggestedCategoryId) void setCategory(vaultId, [card.id], card.suggestedCategoryId, cats.name(card.suggestedCategoryId), card.categoryId);
    };
    const remove: ClipTools["remove"] = (cards) => {
      if (!vaultId || !cards.length) return;
      const ids = cards.map((card) => card.id);
      void removeClips(vaultId, ids, cards[0]!.title).then((gone) => { if (gone) now().options.forget?.(ids, true); });
    };
    const menu: ClipTools["menu"] = (card, at) => {
      if (!vaultId) return;
      const { peek } = now().options;
      const toCanvas = (id: string, name: string) => { addClipsToCanvas(vaultId, id, [card.id]).then((added) => { touch("canvases", "home");
        toast(added ? <>Added to <b dir="auto">{name}</b>.</> : <>Already on <b dir="auto">{name}</b>.</>, { action: ["Open canvas", () => shell.open(PAGES.canvas, { id })] }); }, failed); };
      const free = now().canvases.filter((item) => !item.generated);
      const items: MenuItem[] = [
        peek && { label: "Open in side page", icon: "sideR", keys: "Enter", run: () => peek(card) },
        { label: "Open in new tab", icon: "plus", keys: "Ctrl+Enter", run: () => openClip(card.id, { newTab: true }) },
        { label: "Open to the right", icon: "split", run: () => { openClip(card.id, { newTab: true }); if (shell.layout().panes.length < 2) shell.split("row"); } },
        "-",
        { label: card.read ? "Mark as unread" : "Mark as read", icon: "check", keys: "M", run: () => toggleRead(card) },
        !readOnly && { label: "Move to…", icon: "arrow", run: () => move(card, at) },
        !readOnly && { label: "Edit", icon: "edit", keys: "E", run: () => openClip(card.id, { edit: true }) },
        { label: "Copy as Markdown", icon: "copy", run: () => void copyMarkdown(vaultId, card.id) },
        ...now().exports(vaultId, [card.id]),
        { label: "Show in folder", icon: "folder", run: () => showInFolder(vaultId, card.id) },
        !card.own && { label: "Open original", icon: "ext", keys: "O", run: () => { clips.clipGet({ vaultId, id: card.id }).then((doc) => openOriginal(doc.properties.source), failed); } },
        "-", { head: "Add to canvas" },
        ...free.slice(0, 6).map((item): MenuItem => ({ label: item.name, icon: "canvas", run: () => toCanvas(item.id, item.name) })),
        !readOnly && { label: "New canvas with this clip…", icon: "plus", run: () => void newCanvas(vaultId, { clipIds: [card.id], name: card.title.slice(0, 60) }) },
        !readOnly && "-", !readOnly && { label: "Delete", icon: "trash", danger: true, keys: "Del", run: () => remove([card]) },
      ];
      openMenu(at, items, { label: card.title });
    };
    return { vaultId, readOnly, cats, open, toggleRead, move, accept, menu, remove, picked: () => now().options.picked?.() ?? [] };
    // `hasPeek` is here so that a list which gains or loses its side page gets tools that say so.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [vaultId, readOnly, cats, hasPeek]);
}

export interface ItemState { index: number; open?: boolean; picked?: boolean; /** Ticking is going on: a click ticks instead of opening. */ selecting?: boolean }
/** What every row of a clip list carries, whatever its shape: focus, keys, drag, menu. */
export function itemProps(card: ClipCard, tools: ClipTools, state: ItemState, onPick?: (card: ClipCard) => void) {
  return {
    "data-idx": state.index, "data-id": card.id, tabIndex: 0,
    draggable: !tools.readOnly,
    onDragStart: (event: React.DragEvent) => startDrag(event, "clip:" + card.id, state.picked ? tools.picked() : undefined),
    onClick: (event: MouseEvent) => {
      if ((event.target as Element).closest("button, a, input")) return;
      if (event.ctrlKey || event.metaKey) tools.open(card, { newTab: true });
      else if (state.selecting && onPick) onPick(card);
      else tools.open(card);
    },
    onAuxClick: (event: MouseEvent) => { if (event.button === 1) { event.preventDefault(); tools.open(card, { newTab: true }); } },
    onContextMenu: (event: MouseEvent) => { event.preventDefault(); tools.menu(card, { x: event.clientX, y: event.clientY }); },
    onKeyDown: (event: KeyboardEvent) => {
      if (event.target !== event.currentTarget) return;
      if (event.key === "Enter") { event.preventDefault(); if (event.ctrlKey) tools.open(card, { newTab: true }); else if (state.selecting && onPick) onPick(card); else tools.open(card); }
      else if (event.key === " " && onPick) { event.preventDefault(); onPick(card); }
      else if (event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey)) { event.preventDefault(); tools.menu(card, event.currentTarget); }
    },
  };
}
export const stateClass = (card: ClipCard, state: ItemState) => cx(card.read && "read", state.open && "open", state.picked && "picked");

/** The dashed chip of a suggested category. A click accepts it. */
export function Suggestion({ card, tools }: { card: ClipCard; tools: ClipTools }) {
  if (!card.suggestedCategoryId) return null;
  return <button type="button" className={"chip dash cat cat-" + tools.cats.tone(card.suggestedCategoryId)} data-tip="Suggested category. Click to accept"
    aria-label={`Accept the suggested category ${tools.cats.name(card.suggestedCategoryId)}`} onClick={(event) => { event.stopPropagation(); tools.accept(card); }} dir="auto">
    {tools.cats.name(card.suggestedCategoryId)}?</button>;
}
export function Thumb({ card }: { card: ClipCard }) {
  return card.picture ? <img src={card.picture} alt="" loading="lazy" decoding="async" draggable={false} onError={(event) => { event.currentTarget.hidden = true; }} /> : null;
}

export interface RowProps {
  card: ClipCard; tools: ClipTools; index: number; open?: boolean; picked?: boolean; selecting?: boolean;
  pictures?: boolean; onPick?: (card: ClipCard) => void; now?: number;
}
export const ClipCardView = memo(function ClipCardView({ card, tools, index, open, picked, selecting, pictures = true, onPick, now = nowSeconds() }: RowProps) {
  const pic = pictures && !!card.picture;
  const state: ItemState = { index, open, picked, selecting };
  return <article className={cx("card clip", !pic && "text", stateClass(card, state))} {...itemProps(card, tools, state, onPick)} aria-label={card.title}
    dir={card.rtl ? "rtl" : undefined} lang={card.rtl ? "ar" : undefined}>
    {!card.read && <UnreadTab />}
    {pic && <div className="pic"><Thumb card={card} /></div>}
    <div className="cb"><h3 dir="auto"><ProtectedMark card={card}/>{card.title}</h3>{card.excerpt && <p dir="auto">{card.excerpt}</p>}
      <div className="src" dir="ltr"><Icon name={card.own ? "note" : "folder"} size={13} /><span dir="auto">{folderLabel(card.folder)}</span><Suggestion card={card} tools={tools} /></div></div>
    <div className="cf" dir="ltr"><span className="age">{card.own ? "written " : "saved "}{savedOn(card.savedAt, now)}</span><span className="sp" />
      <IconButton icon="check" label={card.read ? "Mark as unread" : "Mark as read"} onClick={() => tools.toggleRead(card)} />
      {!tools.readOnly && <IconButton icon="arrow" label="Move to another folder" aria-haspopup="menu" onClick={(event) => tools.move(card, event.currentTarget, picked ? tools.picked() : undefined)} />}
      <IconButton icon="more" label="More" aria-haspopup="menu" onClick={(event) => tools.menu(card, event.currentTarget)} /></div>
    {onPick && <span className="pick"><Checkbox label={`Select ${card.title}`} on={!!picked} onChange={() => onPick(card)} /></span>}
  </article>;
});

export function ProtectedMark({ card }: { card: ClipCard }) {
  return card.sealed ? <span role="img" aria-label="Protected folder" data-tip="Protected folder"><Icon name="lock" size={13}/> </span> : null;
}
