import { onReset, sessionMap } from "../../api/session.ts";
// The canvas: the whole library laid out by folder, and free reading maps with cards, notes, arrows and
// groups. Panning and zooming is one transform on the "world" element; while something is dragged only
// the dragged elements are touched, and the change reaches React when the pointer lets go.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import type { KeyboardEvent as ReactKeyboardEvent, PointerEvent as ReactPointerEvent } from "react";
import { canvas as api, errorText, folders, toCommandError } from "../../api/index";
import type { Canvas, CanvasEdge, CanvasGroup, CanvasNode, CommandError } from "../../api/index";
import { Crumb, PageActions, PeekNav, StatusItem, addPending, shell, useKeys, useLayout, usePage, usePageTitle } from "../../shell/index";
import type { PageProps } from "../../shell/index";
import { Banner, Button, EmptyState, ErrorState, Icon, IconButton, Spinner, ask, confirm, currentDrag, cx, endDrag, isRtl, openMenu, say, toast } from "../../ui/index";
import type { IconName, MenuItem } from "../../ui/index";
import { failed, folderItems, moveClips, moveMenu, newCanvas, openClip, openLibrary } from "../clips/actions";
import { OTHER, has, useExports } from "../clips/plugins";
import { refreshSession, touch, useCanvases, useCategories, useTree, useVault, useVersion } from "../clips/vault";
import { cleanFolderName, count, folderLabel } from "../clips/words";
import { savable } from "./add";
import { recoveryCopy } from "./copy.ts";
import { saveQueue } from "./saveQueue.ts";
import type { QueueSource, SaveQueue } from "./saveQueue.ts";
import { AddCard } from "./AddCard";
import { ZOOM_MAX, ZOOM_MIN, ZOOM_READABLE, bounds, boxAround, clamp, edgePath, fitView, groupOf, grown, inGroup, neighbour, placeInGroup, placeNear, readingOrder, reveal, zoomAt } from "./logic.ts";
import type { Box, View } from "./logic.ts";

function restoreEdges(nodes: CanvasNode[], edges: CanvasEdge[], removed: CanvasEdge[]) {
  const live = new Set(nodes.map(n => n.id));
  return [...edges, ...removed.filter(e => live.has(e.from) && live.has(e.to) &&
    !edges.some(other => other.from === e.from && other.to === e.to || other.from === e.to && other.to === e.from))];
}

type Params = { id?: string | null };
const CLIP_PAGE = "clips.clip";
/** Where each canvas was left, so a tab switch does not lose the place. Positions only, no content. */
const kept = sessionMap<string, { view: View; touched: boolean }>(() => true);

/* ---------- what each canvas still has to write ---------- */
type Saved = ReturnType<typeof savable>;
/**
 * One queue per canvas, kept here and not in the page: it goes on writing after the page was left or its
 * tab was closed, and stays registered with the window's pending work until its last write is through.
 */
const queues = new Map<string, SaveQueue<Saved>>();
onReset(() => { for (const queue of queues.values()) queue.forget(); queues.clear(); });
function queueOf(vaultId: string, id: string): SaveQueue<Saved> {
  const key = vaultId + "\n" + id;
  const known = queues.get(key);
  if (known) return known;
  const name = (canvas: Saved) => <b dir="auto">{canvas.name}</b>;
  // One per canvas, as long as its queue: it remembers a copy that was begun and could not be finished.
  const copy = recoveryCopy<Saved>({
    create: (title) => api.canvasCreate({ vaultId, name: title }),
    save: (canvas, expectedRevision) => api.canvasSave({ vaultId, canvas, expectedRevision }),
    read: async (canvasId) => { const now = await api.canvasGet({ vaultId, id: canvasId }); return { name: now.name, revision: now.revision, empty: !now.nodes.length && !now.groups.length && !now.edges.length }; },
    remove: (canvasId, expectedRevision) => api.canvasDelete({ vaultId, id: canvasId, expectedRevision }),
    code: (reason) => toCommandError(reason).code,
  });
  const made = saveQueue<Saved>({
    write: (canvas, expectedRevision) => api.canvasSave({ vaultId, canvas, expectedRevision }),
    // Also after a copy that failed: the canvas made for it may still be in the library until the next try.
    copy: (canvas) => copy(canvas).finally(() => touch("canvases", "home")),
    code: (reason) => toCommandError(reason).code,
    hold: addPending,
    tell(what, canvas, shown, detail) {
      // A page that shows the canvas says most of it itself, with its banner and the status bar.
      if (what === "failed") toast(shown ? errorText(toCommandError(detail)) : <>A change to the canvas {name(canvas)} could not be saved. Trying again.</>, { bad: true });
      else if (what === "saved" && !shown) toast(<>The canvas {name(canvas)} is saved now.</>);
      else if (what === "conflict" && !shown) toast(<>The canvas {name(canvas)} changed somewhere else. Your last changes are not saved; they are kept until you choose.</>,
        { bad: true, action: ["Open the canvas", () => { shell.open("canvas.canvas", { id }); }] });
      else if (what === "copied") toast(<>Your changes were kept as the canvas <b dir="auto">{String(detail)}</b>.</>);
      else if (what === "gone" && shown) toast(errorText(toCommandError(detail)), { bad: true });
    },
    closed: () => { void refreshSession(); },
    done: () => { if (queues.get(key) === made) queues.delete(key); },
  });
  queues.set(key, made);
  return made;
}

export function CanvasPage({ params }: PageProps<Params>) {
  const { vaultId, locked, session } = useVault();
  const list = useCanvases();
  if (!vaultId) {
    return <div className="content">{locked ? <EmptyState icon="lock" title="This vault is locked">Unlock it to see your canvases.</EmptyState>
      : session ? <EmptyState icon="canvas" title="No vault is open">Open a vault to see its canvases.</EmptyState> : <div className="state" aria-busy="true" />}</div>;
  }
  const id = params.id || list.find((item) => item.generated)?.id || null;
  if (!id) return <div className="content"><Crumb><Icon name="canvas" size={14} /><b>Canvases</b></Crumb><div className="state" aria-busy="true"><Spinner label="Reading your canvases" /></div></div>;
  return <Board key={vaultId + "\n" + id} vaultId={vaultId} id={id} />;
}

const DIRS = { ArrowLeft: "left", ArrowRight: "right", ArrowUp: "up", ArrowDown: "down" } as const;
const STEPS = { left: [-1, 0], right: [1, 0], up: [0, -1], down: [0, 1] } as const;

function Board({ vaultId, id }: { vaultId: string; id: string }) {
  const page = usePage();
  const { readOnly } = useVault();
  const list = useCanvases();
  const tree = useTree().data;
  const cats = useCategories();
  const exportsFor = useExports();
  const version = useVersion("canvases", "clips", "folders");

  const [doc, setDocState] = useState<Canvas | null>(null);
  const [error, setError] = useState<CommandError | null>(null);
  const [sel, setSel] = useState<string[]>([]);
  const [gsel, setGsel] = useState<string | null>(null);
  const [esel, setEsel] = useState<string | null>(null);
  const [editing, setEditing] = useState<string | null>(null);
  const [focusKey, setFocusKey] = useState<string | null>(null);
  const queue = useMemo(() => queueOf(vaultId, id), [vaultId, id]);
  const saveState = useSyncExternalStore(queue.subscribe, queue.state, queue.state);
  // One page edits a canvas. The same canvas in the other pane is shown read-only and follows what is saved.
  const [owns, setOwns] = useState(false), [ready, setReady] = useState(false), [resolving, setResolving] = useState(false);
  const ownsRef = useRef(false);
  ownsRef.current = owns;
  const [picker, setPicker] = useState(false);
  const [again, setAgain] = useState(0);

  const host = useRef<HTMLDivElement>(null), world = useRef<HTMLDivElement>(null), zoomText = useRef<HTMLDivElement>(null);
  const docRef = useRef<Canvas | null>(null);
  const view = useRef<View>({ x: 20, y: 60, zoom: 0.6 });
  const touched = useRef(false);
  const dragging = useRef(false), stale = useRef(false), fitted = useRef(false);
  // `gone`: the canvas was deleted here. `left`: the page is off the screen; what still waits is written
  // all the same by the canvas's queue, only the screen is no longer touched.
  const gone = useRef(false), left = useRef(false);
  /** The text of the note that is being typed right now. It is not in the canvas until the box is left. */
  const typing = useRef<{ id: string; text: string } | null>(null);
  const keepTyping = useRef<() => void>(() => {});
  const keepKey = vaultId + "\n" + id;
  const setDoc = (next: Canvas | null) => { docRef.current = next; setDocState(next); };

  const generated = !!doc?.generated;
  const canEdit = !!doc && !generated && !readOnly && owns && ready && !resolving && saveState !== "copying";
  /** Another pane edits this canvas; this one only shows it. */
  const watching = !!doc && !generated && !readOnly && !owns;
  const canMoveFiles = !readOnly;
  usePageTitle(doc?.name);

  /* ---------- the view ---------- */
  const apply = useCallback(() => {
    const el = host.current, w = world.current, v = view.current;
    if (!el || !w) return;
    w.style.transform = `translate(${v.x}px,${v.y}px) scale(${v.zoom})`;
    el.style.setProperty("--z", String(v.zoom));
    el.style.setProperty("--px", v.x + "px");
    el.style.setProperty("--py", v.y + "px");
    el.style.setProperty("--zc", String(clamp(v.zoom, 0.2, 1)));
    el.style.setProperty("--zt", String(Math.min(1, v.zoom)));
    el.dataset.zoom = v.zoom < 0.5 ? "far" : v.zoom < 0.8 ? "mid" : "near";
    if (zoomText.current) zoomText.current.textContent = Math.round(v.zoom * 100) + "%";
    kept.set(keepKey, { view: v, touched: touched.current });
  }, [keepKey]);
  const setView = useCallback((next: View, byHand = true) => {
    view.current = next;
    if (byHand) { touched.current = true; if (ownsRef.current) queue.touch("view"); }
    apply();
  }, [apply, queue]);
  const fit = useCallback(() => {
    const el = host.current, now = docRef.current;
    if (!el || !now) return;
    touched.current = false;
    view.current = fitView(bounds([...now.groups, ...now.nodes]), el.clientWidth, el.clientHeight, now.generated ? ZOOM_READABLE : ZOOM_MIN);
    apply();
  }, [apply]);
  const zoomBy = useCallback((factor: number) => {
    const el = host.current;
    if (el) setView(zoomAt(view.current, view.current.zoom * factor, el.clientWidth / 2, el.clientHeight / 2));
  }, [setView]);
  const toWorld = (clientX: number, clientY: number): [number, number] => {
    const r = host.current!.getBoundingClientRect(), v = view.current;
    return [(clientX - r.left - v.x) / v.zoom, (clientY - r.top - v.y) / v.zoom];
  };

  /* ---------- reading ---------- */
  const read = useCallback(async (first: boolean) => {
    try {
      // A page that only shows the canvas follows the vault: what the editing pane saved.
      if (!ownsRef.current) {
        const got = await api.canvasGet({ vaultId, id });
        if (gone.current || left.current || ownsRef.current) return;
        setDoc(got);
        setSel((ids) => ids.filter((one) => got.nodes.some((node) => node.id === one)));
        setError(null);
        return;
      }
      // Coming back to a canvas that is still being written, or taking it over from the other pane: the
      // writes end first, so the vault's answer is not older than what this window sent.
      if (first) await queue.flush();
      const got = await api.canvasGet({ vaultId, id });
      if (gone.current || left.current || !ownsRef.current) return;
      const now = docRef.current, mine = first ? queue.unwritten() : null;
      // Changes of an earlier visit that are not in the vault (a write failed, or the canvas changed
      // elsewhere) are shown again as they were left; the queue still holds them and their revision.
      if (mine && !got.generated) setDoc({ ...got, ...mine, cards: got.cards });
      // Our own save comes back as "changed": the same revision means only titles and pictures may be newer.
      else if (!first && now && !got.generated && got.revision === queue.revision()) setDoc({ ...now, name: got.name, cards: { ...now.cards, ...got.cards } });
      else if (first || !queue.busy()) { queue.setRevision(got.revision); setDoc(got); if (!first) setSel((ids) => ids.filter((one) => got.nodes.some((node) => node.id === one))); }
      // From here on the queue reads the canvas from this page, and the page may be edited.
      if (first) { queue.sync(); setReady(true); }
      setError(null);
    } catch (reason) {
      const problem = toCommandError(reason);
      if (problem.code === "vault_locked" || problem.code === "vault_changed") { void refreshSession(); return; }
      if (first || problem.code === "not_found") { setDoc(null); setError(problem); }
    }
  }, [vaultId, id, queue]);
  useEffect(() => { fitted.current = false; void read(true); }, [read, again]);
  // Editing came to this page (the other pane gave it up or closed), or went to the other pane: the canvas
  // is read again, with what the pane that had it left unwritten on top.
  const ownedBefore = useRef<boolean | null>(null);
  useEffect(() => {
    if (ownedBefore.current !== null && ownedBefore.current !== owns) { setReady(false); void read(true); }
    ownedBefore.current = owns;
  }, [owns, read]);
  const seen = useRef(version);
  useEffect(() => {
    if (seen.current === version) return;
    seen.current = version;
    if (ownsRef.current && (dragging.current || queue.busy())) { stale.current = true; return; }
    void read(false);
  }, [version, read, queue]);
  // A change from elsewhere that arrived while this canvas was busy is read once it is not.
  useEffect(() => {
    if (!stale.current || dragging.current || queue.busy() || left.current || !ownsRef.current) return;
    stale.current = false;
    void read(false);
  }, [saveState, read, queue]);

  // The first view of a canvas: where it was left, else what was saved with it, else everything.
  useLayoutEffect(() => {
    if (!doc || fitted.current || !host.current) return;
    fitted.current = true;
    const was = kept.get(keepKey);
    if (was) { view.current = was.view; touched.current = was.touched; apply(); }
    else if (!doc.generated && !(doc.view.x === 0 && doc.view.y === 0 && doc.view.zoom === 1)) { view.current = { ...doc.view, zoom: clamp(doc.view.zoom, ZOOM_MIN, ZOOM_MAX) }; touched.current = true; apply(); }
    else fit();
  }, [doc, keepKey, apply, fit]);
  useEffect(() => {
    const el = host.current;
    if (!el || !doc) return;
    let width = el.clientWidth;
    const watch = new ResizeObserver(() => { if (el.clientWidth && el.clientWidth !== width) { width = el.clientWidth; if (!touched.current) fit(); } });
    watch.observe(el);
    const wheel = (event: WheelEvent) => {
      if ((event.target as HTMLElement).closest(".cv-bar,.cv-zoom,textarea")) return;
      event.preventDefault();
      const v = view.current;
      if (event.ctrlKey || event.metaKey) { const r = el.getBoundingClientRect(); setView(zoomAt(v, v.zoom * Math.exp(-event.deltaY * 0.0016), event.clientX - r.left, event.clientY - r.top)); }
      else setView({ x: v.x - event.deltaX, y: v.y - event.deltaY, zoom: v.zoom });
    };
    el.addEventListener("wheel", wheel, { passive: false });
    return () => { watch.disconnect(); el.removeEventListener("wheel", wheel); };
  }, [!!doc, fit, setView]);

  /* ---------- saving ---------- */
  // The canvas's queue (saveQueue.ts) owns what is unwritten. While this page is on the screen the queue
  // reads the canvas from here; when the page goes it takes the last state along and goes on writing.
  const save = queue.save;
  const me = useMemo<QueueSource<Saved>>(() => ({
    read: () => { const now = docRef.current; return now && !now.generated ? { ...savable(now), view: touched.current ? view.current : now.view } : null; },
    before: () => keepTyping.current(),
    released: () => { ownsRef.current = false; setOwns(false); setEditing(null); },
  }), []);
  useEffect(() => {
    left.current = false;
    const claim = () => { const mine = queue.attach(me); ownsRef.current = mine; setOwns(mine); };
    claim();
    // The pane that edited has closed or moved on: this one takes the editing.
    const off = queue.subscribe(() => { if (!left.current && !queue.owner()) claim(); });
    // The queue first asks this page for what is still being typed; only then the page stops being the editor.
    return () => { off(); left.current = true; queue.detach(me); ownsRef.current = false; };
  }, [queue, me]);
  /** "Edit here": the other pane's unwritten changes go into the queue first, then this pane edits. */
  const takeOver = () => { queue.take(me); ownsRef.current = true; setOwns(true); };

  const change = useCallback((fn: (now: Canvas) => Canvas) => {
    const now = docRef.current;
    // Only the pane that edits changes the canvas, and not while its changes are being copied away:
    // what could not be written afterwards must not be accepted first.
    if (!now || now.generated || !ownsRef.current || queue.state() === "copying") return;
    const next = fn(now);
    if (next === now) return;
    setDoc(next);
    queue.touch("doc"); // not while a conflict waits: nothing is sent until the person has chosen
  }, [queue]);
  // A note whose box is still open when the page goes or the vault closes: what was typed so far counts.
  keepTyping.current = () => {
    const typed = typing.current, text = typed?.text.trim();
    if (!typed || !text) return;
    change((d) => d.nodes.some((one) => one.id === typed.id && (one.text ?? "") !== text) ? { ...d, nodes: d.nodes.map((one) => one.id === typed.id ? { ...one, text } : one) } : d);
  };

  /* ---------- what is on it ---------- */
  const nodes = doc?.nodes ?? [], groups = doc?.groups ?? [], edges = doc?.edges ?? [];
  const nodeOf = (nodeId: string) => docRef.current?.nodes.find((node) => node.id === nodeId);
  const cardOf = (node: CanvasNode) => node.ref ? doc?.cards[node.ref] : undefined;
  const titleOf = (node: CanvasNode) => node.type === "note" ? (node.text || "Note") : cardOf(node)?.missing ? (node.type === "clip" ? "Not available" : "This article is gone") : cardOf(node)?.title || "Loading";
  const folderOfNode = (node: CanvasNode): string | null => groupOf(node, docRef.current?.groups ?? [])?.folder ?? null;
  const clipIdsOf = (list: CanvasNode[]) => [...new Set(list.filter((node) => node.type === "clip" && node.ref && !doc?.cards[node.ref]?.missing).map((node) => node.ref!))];
  const selected = sel.map((one) => nodes.find((node) => node.id === one)).filter((node): node is CanvasNode => !!node);
  const group = groups.find((item) => item.id === gsel) ?? null;
  const edge = edges.find((item) => item.id === esel) ?? null;
  const order = useMemo(() => readingOrder<Box & { key: string }>([
    ...groups.map((item) => ({ key: "g:" + item.id, x: item.x, y: item.y - 30, w: Math.min(item.w, 220), h: 26 })),
    ...nodes.map((node) => ({ key: "n:" + node.id, x: node.x, y: node.y, w: node.w, h: node.h }))]), [nodes, groups]);
  const tabStop = order.some((item) => item.key === focusKey) ? focusKey : order[0]?.key ?? null;
  const direct = (path: string | null) => path === null ? null : path === "" ? tree?.rootDirect ?? null : tree?.folders.find((folder) => folder.path === path)?.direct ?? null;

  const focusItem = (key: string) => host.current?.querySelector<HTMLElement>(`[data-key="${CSS.escape(key)}"]`)?.focus({ preventScroll: true });
  const clear = () => { setSel([]); setGsel(null); setEsel(null); };
  const open = (node: CanvasNode, newTab = false) => {
    if (!node.ref) return;
    if (cardOf(node)?.missing) { toast(node.type === "clip" ? "Not available. If the folder is locked, unlock it to see the clip." : "This article is gone."); return; }
    if (node.type === "clip") { if (newTab) openClip(node.ref, { newTab: true }); else page.openPeek(CLIP_PAGE, { id: node.ref }); }
    else if (has(OTHER.article)) shell.open(OTHER.article, { id: node.ref }, { newTab });
  };

  /* ---------- changes ---------- */
  const removeNodes = (ids: string[]) => {
    const now = docRef.current;
    if (!now || !canEdit || !ids.length) return;
    const removed = now.nodes.filter(node => ids.includes(node.id));
    const connections = now.edges.filter(edge => ids.includes(edge.from) || ids.includes(edge.to));
    change((d) => ({ ...d, nodes: d.nodes.filter((node) => !ids.includes(node.id)), edges: d.edges.filter((item) => !ids.includes(item.from) && !ids.includes(item.to)) }));
    clear();
    toast(`Took ${count(ids.length, "card")} off the canvas. The files are untouched.`, { undo: () => change(d => {
      const nodes = [...d.nodes, ...removed.filter(n => !n.ref || !d.nodes.some(other => other.type === n.type && other.ref === n.ref))];
      return { ...d, nodes, edges: restoreEdges(nodes, d.edges, connections) };
    }) });
  };
  const addNote = () => {
    const el = host.current, now = docRef.current;
    if (!el || !now || !canEdit) return;
    const [cx0, cy0] = [(el.clientWidth / 2 - view.current.x) / view.current.zoom, (el.clientHeight / 2 - view.current.y) / view.current.zoom];
    const node: CanvasNode = { id: crypto.randomUUID(), type: "note", ref: null, ...placeNear(cx0 - 100, cy0 - 45, now.nodes, 200, 90), text: "" };
    change((d) => ({ ...d, nodes: [...d.nodes, node] }));
    setSel([node.id]); setGsel(null); setEsel(null); setEditing(node.id); setFocusKey("n:" + node.id);
  };
  const addRefs = (type: "clip" | "article", refs: { id: string; title: string }[], at?: [number, number]) => {
    const el = host.current, now = docRef.current;
    if (!el || !now || !canEdit) return 0;
    const have = new Set(now.nodes.filter((node) => node.type === type).map((node) => node.ref));
    const fresh = refs.filter((item) => !have.has(item.id));
    if (!fresh.length) { toast("That card is already on this canvas."); return 0; }
    const start = at ?? [(el.clientWidth / 2 - view.current.x) / view.current.zoom - 115, (el.clientHeight / 2 - view.current.y) / view.current.zoom - 60];
    const added: CanvasNode[] = [], cards = { ...now.cards };
    for (const item of fresh) {
      const spot = placeNear(start[0], start[1], [...now.nodes, ...added]);
      added.push({ id: crypto.randomUUID(), type, ref: item.id, ...spot, text: null });
      cards[item.id] ??= { title: item.title, picture: null, rtl: isRtl(item.title), missing: false };
    }
    change((d) => ({ ...d, nodes: [...d.nodes, ...added], cards }));
    setSel(added.map((node) => node.id)); setGsel(null); setEsel(null); setFocusKey("n:" + added[0]!.id);
    say(`Added ${count(added.length, "card")}.`);
    return added.length;
  };
  const makeGroup = () => {
    if (!canEdit || !selected.length) return;
    const made: CanvasGroup = { id: crypto.randomUUID(), name: "New group", categoryId: null, folder: null, ...boxAround(selected) };
    change((d) => ({ ...d, groups: [...d.groups, made] }));
    setSel([]); setEsel(null); setGsel(made.id);
    requestAnimationFrame(() => { const input = host.current?.querySelector<HTMLInputElement>("[data-groupname]"); input?.focus(); input?.select(); });
  };
  const patchGroup = (groupId: string, patch: Partial<CanvasGroup>) => change((d) => ({ ...d, groups: d.groups.map((item) => item.id === groupId ? { ...item, ...patch } : item) }));
  const ungroup = (item: CanvasGroup) => {
    change((d) => ({ ...d, groups: d.groups.filter((other) => other.id !== item.id) }));
    setGsel(null);
    toast(<>Removed the group <b dir="auto">{item.name}</b>. Its cards stay.</>, { undo: () => change((d) => ({ ...d, groups: [...d.groups, item] })) });
  };
  const connect = (from: string, to: string) => {
    const now = docRef.current;
    if (!now || !canEdit || from === to) return;
    const there = now.edges.find((item) => (item.from === from && item.to === to) || (item.from === to && item.to === from));
    if (there) { setEsel(there.id); setSel([]); toast("These two cards are connected already."); return; }
    const made: CanvasEdge = { id: crypto.randomUUID(), from, to, label: null };
    change((d) => ({ ...d, edges: [...d.edges, made] }));
    setSel([]); setGsel(null); setEsel(made.id);
    say("Arrow added. Type a label, or press Escape.");
    requestAnimationFrame(() => host.current?.querySelector<HTMLInputElement>("[data-edgelabel]")?.focus());
  };
  const removeEdge = (item: CanvasEdge) => {
    change((d) => ({ ...d, edges: d.edges.filter((other) => other.id !== item.id) }));
    setEsel(null);
    toast("Removed the arrow.", { undo: () => change((d) => ({ ...d, edges: restoreEdges(d.nodes, d.edges, [item]) })) });
  };
  const intoGroup = (ids: string[], target: CanvasGroup) => {
    const now = docRef.current;
    if (!now || !canEdit) return;
    let box: Box = target;
    const placed: CanvasNode[] = [];
    const rest = now.nodes.filter((node) => !ids.includes(node.id));
    for (const one of ids) {
      const node = now.nodes.find((other) => other.id === one);
      if (!node) continue;
      let spot = placeInGroup(box, [...rest, ...placed], node.w, node.h);
      if (!spot) { box = { ...box, h: box.h + node.h + 20 }; spot = placeInGroup(box, [...rest, ...placed], node.w, node.h) ?? { x: box.x + 20, y: box.y + box.h - node.h - 20, w: node.w, h: node.h }; }
      placed.push({ ...node, x: spot.x, y: spot.y });
    }
    change((d) => ({ ...d, nodes: d.nodes.map((node) => placed.find((other) => other.id === node.id) ?? node),
      groups: d.groups.map((item) => item.id === target.id ? { ...item, ...grown(box, bounds(placed)) } : item) }));
    say(`Moved to the group ${target.name}.`);
    const ids2 = clipIdsOf(placed);
    if (target.folder !== null && ids2.length && canMoveFiles) void moveClips(vaultId, ids2, target.folder);
  };
  const groupToFolder = async (item: CanvasGroup) => {
    const inside = clipIdsOf(nodes.filter((node) => inGroup(node, item)));
    if (!inside.length) { toast("This group has no clips yet."); return; }
    const typed = await ask({ title: "Make this group a folder", label: "Folder name", action: "Make folder", initial: item.name,
      body: `${count(inside.length, "clip")} will move into the new folder.`, check: (value) => cleanFolderName(value) ? null : "Give the folder a name." });
    const path = typed && cleanFolderName(typed);
    if (!path) return;
    try { await folders.folderAdd({ vaultId, path }); touch("folders"); } catch (reason) { failed(reason); return; }
    patchGroup(item.id, { folder: path, name: item.name });
    await moveClips(vaultId, inside, path);
  };

  /* ---------- menus ---------- */
  const exportsOf = (ids: string[]): MenuItem[] => ids.length ? exportsFor(vaultId, ids) : [];
  const otherCanvases = list.filter((item) => !item.generated && item.id !== id);
  const addToCanvas = (target: string, name: string, ids: string[]) => {
    void import("./add").then(({ addClipsToCanvas }) => addClipsToCanvas(vaultId, target, ids)).then((added) =>
      toast(added ? <>Added {count(added, "clip")} to <b dir="auto">{name}</b>.</> : <>Already on <b dir="auto">{name}</b>.</>,
        { action: ["Open canvas", () => { shell.open("canvas.canvas", { id: target }); }] }), failed);
  };
  const nodeMenu = (node: CanvasNode, at: Element | { x: number; y: number }) => {
    const ids = sel.includes(node.id) ? sel : [node.id];
    const set = ids.map(nodeOf).filter((one): one is CanvasNode => !!one), clipIds = clipIdsOf(set), missing = !!cardOf(node)?.missing;
    const from = folderOfNode(node);
    const touching = edges.filter((item) => item.from === node.id || item.to === node.id);
    const others = nodes.filter((other) => other.id !== node.id);
    openMenu(at, [
      !!node.ref && !missing && node.type === "clip" && { label: "Open in side page", icon: "sideR", keys: "Enter", run: () => open(node) },
      !!node.ref && !missing && (node.type === "clip" || has(OTHER.article)) && { label: "Open in new tab", icon: "plus", run: () => open(node, true) },
      node.type === "note" && canEdit && { label: "Edit note", icon: "edit", keys: "Enter", run: () => setEditing(node.id) },
      clipIds.length > 0 && canMoveFiles && { label: clipIds.length === 1 ? "Move to folder…" : `Move ${clipIds.length} clips to folder…`, icon: "arrow", keys: "M",
        run: () => moveMenu(at, vaultId, tree, clipIds, from) },
      canEdit && groups.length > 0 && { label: "Add to group…", icon: "group", run: () => openMenu(at, [{ head: "Add to group" },
        ...groups.map((item): MenuItem => ({ label: item.name, swatch: cats.tone(item.categoryId), run: () => intoGroup(ids, item) }))], { label: "Groups" }) },
      canEdit && ids.length > 0 && { label: ids.length > 1 ? `Group these ${ids.length}` : "Make a group of this", icon: "group", run: () => { setSel(ids); requestAnimationFrame(makeGroupLatest.current); } },
      canEdit && others.length > 0 && { label: "Connect to…", icon: "arrow", run: () => openMenu(at, [{ head: "Draw an arrow to" },
        ...readingOrder(others).slice(0, 40).map((other): MenuItem => ({ label: titleOf(other).slice(0, 60), icon: other.type === "note" ? "note" : other.type === "clip" ? "clip" : "feed", run: () => connect(node.id, other.id) }))], { label: "Cards" }) },
      ...touching.map((item): MenuItem => { const other = nodeOf(item.from === node.id ? item.to : item.from);
        return { label: `Arrow ${item.from === node.id ? "to" : "from"} ${other ? titleOf(other).slice(0, 40) : "a card"}`, icon: "edit", run: () => { setSel([]); setGsel(null); setEsel(item.id);
          requestAnimationFrame(() => host.current?.querySelector<HTMLInputElement>("[data-edgelabel]")?.focus()); } }; }),
      generated && clipIds.length > 0 && otherCanvases.length > 0 && { head: "Add to canvas" },
      ...(generated && clipIds.length ? otherCanvases.slice(0, 8).map((item): MenuItem => ({ label: item.name, icon: "canvas", run: () => addToCanvas(item.id, item.name, clipIds) })) : []),
      ...exportsOf(clipIds),
      canEdit && "-", canEdit && { label: ids.length > 1 ? `Remove ${ids.length} cards from canvas` : "Remove from canvas", icon: "x", keys: "Delete", danger: true, run: () => removeNodes(ids) },
    ], { label: titleOf(node).slice(0, 60) });
  };
  const makeGroupLatest = useRef(makeGroup);
  makeGroupLatest.current = makeGroup;
  const groupMenu = (item: CanvasGroup, at: Element | { x: number; y: number }) => {
    const inside = clipIdsOf(nodes.filter((node) => inGroup(node, item)));
    openMenu(at, [
      item.folder !== null && { label: "Open folder", icon: "folder", run: () => openLibrary({ folder: item.folder }) },
      canEdit && item.folder === null && canMoveFiles && { label: "Make this group a folder", icon: "folderPlus", run: () => void groupToFolder(item) },
      canEdit && { label: "Colour…", icon: "tag", run: () => colourMenu(item, at) },
      canEdit && { label: item.folder === null ? "Tie to a folder…" : "Tie to another folder…", icon: "link", run: () => tieMenu(item, at) },
      ...exportsOf(inside),
      canEdit && "-", canEdit && { label: "Ungroup", icon: "x", danger: true, run: () => ungroup(item) },
    ], { label: item.name });
  };
  const colourMenu = (item: CanvasGroup, at: Element | { x: number; y: number }) => openMenu(at, [{ head: "Colour by category" },
    ...cats.list.map((cat): MenuItem => ({ label: cat.name, swatch: cats.tone(cat.id), checked: item.categoryId === cat.id, run: () => patchGroup(item.id, { categoryId: cat.id }) })),
    "-", { label: "No colour", checked: item.categoryId === null, run: () => patchGroup(item.id, { categoryId: null }) }], { label: "Colour" });
  const tieMenu = (item: CanvasGroup, at: Element | { x: number; y: number }) => openMenu(at, [{ head: "Cards dropped in this group move to" },
    ...folderItems(tree, (path) => { patchGroup(item.id, { folder: path }); toast(<>Clips dropped into <b dir="auto">{item.name}</b> now move to <b dir="auto">{folderLabel(path)}</b>.</>); }, item.folder),
    item.folder !== null && "-", item.folder !== null && { label: "Not tied to a folder", run: () => patchGroup(item.id, { folder: null }) }], { label: "Folders" });
  const canvasesMenu = (at: Element) => openMenu(at, [{ head: "Canvases" },
    ...list.map((item): MenuItem => ({ label: item.name, icon: "canvas", checked: item.id === id, run: () => { shell.open("canvas.canvas", item.generated ? {} : { id: item.id }); } })),
    !readOnly && "-", !readOnly && { label: "New canvas…", icon: "plus", run: () => void newCanvas(vaultId, {}) }], { label: "Canvases", right: true });
  const rename = async () => {
    const now = docRef.current;
    if (!now) return;
    const typed = (await ask({ title: "Rename canvas", label: "Name", action: "Rename", initial: now.name }))?.trim();
    if (!typed || typed === now.name) return;
    try { await save(); const done = await api.canvasRename({ vaultId, id, name: typed }); setDoc({ ...docRef.current!, name: done.name }); touch("canvases", "home"); toast(<>Renamed to <b dir="auto">{done.name}</b>.</>); }
    catch (reason) { failed(reason); }
  };
  const remove = async () => {
    const now = docRef.current;
    if (!now || !(await confirm({ title: `Delete the canvas ${now.name}?`, body: "Only the canvas goes. Every clip on it stays in its folder.", action: "Delete canvas", danger: true }))) return;
    gone.current = true;
    try { await queue.drop(); await api.canvasDelete({ vaultId, id }); kept.delete(keepKey); touch("canvases", "home"); toast(<>Deleted the canvas <b dir="auto">{now.name}</b>. Its clips stay.</>); page.setParams({ id: null }); }
    catch (reason) { gone.current = false; queue.undrop(); failed(reason); }
  };

  /* ---------- pointer ---------- */
  const elOf = (nodeId: string) => host.current?.querySelector<HTMLElement>(`[data-n="${CSS.escape(nodeId)}"]`) ?? null;
  const redrawEdges = () => {
    const now = docRef.current, el = host.current;
    if (!now || !el || !now.edges.length) return;
    const at = (nodeId: string): Box | null => { const node = now.nodes.find((one) => one.id === nodeId), dom = elOf(nodeId);
      return node ? { x: dom ? parseFloat(dom.style.left) : node.x, y: dom ? parseFloat(dom.style.top) : node.y, w: node.w, h: node.h } : null; };
    for (const item of now.edges) {
      const a = at(item.from), b = at(item.to);
      if (!a || !b) continue;
      const path = edgePath(a, b);
      el.querySelectorAll(`[data-e="${CSS.escape(item.id)}"]`).forEach((line) => line.setAttribute("d", path.d));
      const label = el.querySelector(`[data-el="${CSS.escape(item.id)}"]`);
      if (label) { label.setAttribute("x", String(path.mx)); label.setAttribute("y", String(path.my - 6)); }
    }
  };
  const lastClick = useRef({ id: "", at: 0 });
  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    const target = event.target as HTMLElement, el = host.current, now = docRef.current;
    if (event.button !== 0 || !el || !now || target.closest(".cv-bar,.cv-zoom,textarea,input,.cg-more")) return;
    const nodeEl = target.closest<HTMLElement>("[data-n]"), titleEl = target.closest<HTMLElement>("[data-gt]"), edgeEl = target.closest<SVGElement>("[data-hit]");
    const sx = event.clientX, sy = event.clientY, zoom = view.current.zoom, shift = event.shiftKey, ctrl = event.ctrlKey || event.metaKey;
    let moved = false, move: (e: PointerEvent) => void, up: (e: PointerEvent) => void;
    if (edgeEl) { setEsel(edgeEl.dataset.hit!); setSel([]); setGsel(null); event.preventDefault(); return; }
    if (nodeEl) {
      const node = now.nodes.find((one) => one.id === nodeEl.dataset.n)!;
      const ids = shift ? (sel.includes(node.id) ? sel.filter((one) => one !== node.id) : [...sel, node.id]) : sel.includes(node.id) ? sel : [node.id];
      setSel(ids); setGsel(null); setEsel(null); setFocusKey("n:" + node.id);
      nodeEl.focus({ preventScroll: true });
      const moving = (ids.includes(node.id) ? ids : [node.id]).map((one) => now.nodes.find((other) => other.id === one)!).filter(Boolean)
        .filter((one) => now.generated ? one.type === "clip" : true).map((one) => ({ node: one, el: elOf(one.id), x: one.x, y: one.y }));
      const may = now.generated ? canMoveFiles : canEdit;
      const home = now.generated ? groupOf(node, now.groups) : null;
      let over: CanvasGroup | null = null;
      move = (e) => {
        if (!may) return;
        const dx = (e.clientX - sx) / zoom, dy = (e.clientY - sy) / zoom;
        if (!moved && Math.hypot(dx, dy) * zoom < 4) return;
        moved = true; dragging.current = true;
        for (const item of moving) { if (!item.el) continue; item.el.style.left = item.x + dx + "px"; item.el.style.top = item.y + dy + "px"; item.el.classList.add("dragging"); }
        redrawEdges();
        const here = groupOf({ x: node.x + dx, y: node.y + dy, w: node.w, h: node.h }, now.groups);
        const takes = here && (now.generated ? here.id !== home?.id : here.folder !== null) ? here : null;
        if (takes?.id !== over?.id) {
          el.querySelectorAll(".cg.drop").forEach((one) => one.classList.remove("drop"));
          if (takes) el.querySelector(`[data-g="${CSS.escape(takes.id)}"]`)?.classList.add("drop");
          over = takes;
        }
      };
      up = (e) => {
        el.querySelectorAll(".cg.drop").forEach((one) => one.classList.remove("drop"));
        if (!moved) {
          const at = Date.now();
          if (ctrl) { open(node, true); return; }
          if (!shift && lastClick.current.id === node.id && at - lastClick.current.at < 420) { lastClick.current = { id: "", at: 0 }; if (node.type === "note") { if (canEdit) setEditing(node.id); } else open(node); return; }
          lastClick.current = { id: node.id, at };
          if (!shift && sel.length > 1) setSel([node.id]);
          return;
        }
        dragging.current = false;
        const dx = (e.clientX - sx) / zoom, dy = (e.clientY - sy) / zoom;
        moving.forEach((item) => item.el?.classList.remove("dragging"));
        if (now.generated) {
          // The cards go back; the hub lays the folder out again once the files have moved.
          for (const item of moving) { if (item.el) { item.el.style.left = item.x + "px"; item.el.style.top = item.y + "px"; } }
          const to = groupOf({ x: node.x + dx, y: node.y + dy, w: node.w, h: node.h }, now.groups);
          if (to && to.folder !== null) {
            const ids = clipIdsOf(moving.map(item => item.node).filter(n => groupOf(n, now.groups)?.folder !== to.folder));
            if (ids.length) { setSel([]); void moveClips(vaultId, ids, to.folder); }
          }
          if (stale.current) { stale.current = false; void read(false); }
          return;
        }
        const before = new Map(moving.map((item) => [item.node.id, groupOf(item.node, now.groups)?.id ?? null]));
        change((d) => ({ ...d, nodes: d.nodes.map((one) => { const hit = moving.find((item) => item.node.id === one.id); return hit ? { ...one, x: Math.round(hit.x + dx), y: Math.round(hit.y + dy) } : one; }) }));
        // Into a group that is tied to a folder: the files follow.
        const after = docRef.current!;
        const byFolder = new Map<string, string[]>();
        for (const item of moving) {
          const placed = after.nodes.find((one) => one.id === item.node.id)!, to = groupOf(placed, after.groups);
          if (to && to.folder !== null && to.id !== before.get(item.node.id) && placed.type === "clip" && placed.ref && !after.cards[placed.ref]?.missing) byFolder.set(to.folder, [...(byFolder.get(to.folder) ?? []), placed.ref]);
        }
        if (canMoveFiles) for (const [to, some] of byFolder) void moveClips(vaultId, some, to);
      };
    } else if (titleEl) {
      const item = now.groups.find((one) => one.id === titleEl.dataset.gt)!;
      const box = titleEl.parentElement!, inside = now.nodes.filter((one) => inGroup(one, item)).map((one) => ({ node: one, el: elOf(one.id) }));
      setGsel(item.id); setSel([]); setEsel(null); setFocusKey("g:" + item.id);
      titleEl.focus({ preventScroll: true });
      move = (e) => {
        if (!canEdit) return;
        const dx = (e.clientX - sx) / zoom, dy = (e.clientY - sy) / zoom;
        if (!moved && Math.hypot(dx, dy) * zoom < 4) return;
        moved = true; dragging.current = true;
        box.style.left = item.x + dx + "px"; box.style.top = item.y + dy + "px";
        for (const one of inside) if (one.el) { one.el.style.left = one.node.x + dx + "px"; one.el.style.top = one.node.y + dy + "px"; }
        redrawEdges();
      };
      up = (e) => {
        if (!moved) return;
        dragging.current = false;
        const dx = Math.round((e.clientX - sx) / zoom), dy = Math.round((e.clientY - sy) / zoom), ids = inside.map((one) => one.node.id);
        change((d) => ({ ...d, groups: d.groups.map((one) => one.id === item.id ? { ...one, x: one.x + dx, y: one.y + dy } : one),
          nodes: d.nodes.map((one) => ids.includes(one.id) ? { ...one, x: one.x + dx, y: one.y + dy } : one) }));
      };
    } else if (shift) {
      const r = el.getBoundingClientRect(), box = document.createElement("div"), [wx, wy] = toWorld(sx, sy);
      box.className = "marquee";
      el.appendChild(box);
      move = (e) => { moved = true; box.style.cssText = `left:${Math.min(sx, e.clientX) - r.left}px;top:${Math.min(sy, e.clientY) - r.top}px;width:${Math.abs(e.clientX - sx)}px;height:${Math.abs(e.clientY - sy)}px`; };
      up = (e) => {
        box.remove();
        const [ex, ey] = toWorld(e.clientX, e.clientY), x0 = Math.min(wx, ex), x1 = Math.max(wx, ex), y0 = Math.min(wy, ey), y1 = Math.max(wy, ey);
        const hit = now.nodes.filter((one) => one.x < x1 && one.x + one.w > x0 && one.y < y1 && one.y + one.h > y0).map((one) => one.id);
        setSel(hit); setGsel(null); setEsel(null);
        if (hit.length) say(`${count(hit.length, "card")} selected.`);
      };
    } else {
      const vx = view.current.x, vy = view.current.y;
      move = (e) => {
        if (!moved && Math.hypot(e.clientX - sx, e.clientY - sy) < 4) return;
        if (!moved) el.classList.add("panning");
        moved = true;
        setView({ x: vx + e.clientX - sx, y: vy + e.clientY - sy, zoom: view.current.zoom });
      };
      up = () => { el.classList.remove("panning"); if (!moved) clear(); };
    }
    const stop = () => {
      off();
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
      dragging.current = false;
    };
    const off = onReset(stop);
    const finish = (e: PointerEvent) => { stop(); up(e); };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", finish);
    window.addEventListener("pointercancel", finish);
    if (nodeEl || titleEl) event.preventDefault();
  };

  /* ---------- keyboard ---------- */
  const pan = (dx: number, dy: number) => setView({ x: view.current.x + dx, y: view.current.y + dy, zoom: view.current.zoom });
  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const target = event.target as HTMLElement, now = docRef.current;
    if (!now || target.matches("input,textarea") || target.closest(".cv-bar,.cv-zoom")) return;
    const dir = DIRS[event.key as keyof typeof DIRS];
    const stop = () => { event.preventDefault(); event.stopPropagation(); };
    if (dir && event.shiftKey && !event.altKey) { stop(); pan(-STEPS[dir][0] * 80, -STEPS[dir][1] * 80); return; }
    const nodeEl = target.closest<HTMLElement>("[data-n]"), titleEl = target.closest<HTMLElement>("[data-gt]");
    if (!nodeEl && !titleEl) { if (dir && !event.altKey && !event.ctrlKey) { stop(); pan(-STEPS[dir][0] * 80, -STEPS[dir][1] * 80); } return; }
    if (event.ctrlKey || event.metaKey) return;
    const key = nodeEl ? "n:" + nodeEl.dataset.n : "g:" + titleEl!.dataset.gt;
    const box = order.find((item) => item.key === key);
    if (dir && !event.altKey) {
      stop();
      const next = box && neighbour(box, order.filter((item) => item.key !== key), dir);
      if (next) focusItem(next.key);
      return;
    }
    if (titleEl) {
      const item = now.groups.find((one) => one.id === titleEl.dataset.gt)!;
      if (event.key === "Enter" || event.key === " ") { stop(); setGsel(item.id); setSel([]); setEsel(null); say(`Group ${item.name} selected. Its tools are in the bar below.`); }
      else if (event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey)) { stop(); groupMenu(item, titleEl); }
      else if (dir && event.altKey && canEdit) {
        stop();
        const by = event.shiftKey ? 48 : 12, dx = STEPS[dir][0] * by, dy = STEPS[dir][1] * by, ids = now.nodes.filter((one) => inGroup(one, item)).map((one) => one.id);
        change((d) => ({ ...d, groups: d.groups.map((one) => one.id === item.id ? { ...one, x: one.x + dx, y: one.y + dy } : one), nodes: d.nodes.map((one) => ids.includes(one.id) ? { ...one, x: one.x + dx, y: one.y + dy } : one) }));
      }
      return;
    }
    const node = now.nodes.find((one) => one.id === nodeEl!.dataset.n);
    if (!node) return;
    if (dir && event.altKey) {
      stop();
      if (!canEdit) { say(now.generated ? "This canvas follows your folders. Press M to move the clip to another folder." : readOnly ? "This vault is read-only." : watching ? "The other pane edits this canvas. Choose Edit here to change it in this pane." : "The canvas cannot be changed at this moment."); return; }
      const by = event.shiftKey ? 48 : 12, ids = sel.includes(node.id) ? sel : [node.id];
      change((d) => ({ ...d, nodes: d.nodes.map((one) => ids.includes(one.id) ? { ...one, x: one.x + STEPS[dir][0] * by, y: one.y + STEPS[dir][1] * by } : one) }));
      const moved = docRef.current!.nodes.find((one) => one.id === node.id)!;
      if (host.current) { const next = reveal(view.current, moved, host.current.clientWidth, host.current.clientHeight); if (next !== view.current) setView(next); }
      return;
    }
    if (event.key === "Enter") { stop(); if (node.type === "note") { if (canEdit) setEditing(node.id); } else open(node); }
    else if (event.key === "F2" && node.type === "note" && canEdit) { stop(); setEditing(node.id); }
    else if (event.key === " ") { stop(); const on = sel.includes(node.id); setSel(on ? sel.filter((one) => one !== node.id) : [...sel, node.id]); setGsel(null); setEsel(null); say(on ? "Not selected." : `Selected, ${sel.length + 1} in all.`); }
    else if ((event.key === "Delete" || event.key === "Backspace") && canEdit) { stop(); removeNodes(sel.includes(node.id) ? sel : [node.id]); }
    else if (event.key.toLowerCase() === "m" && !event.altKey && node.type === "clip" && node.ref && canMoveFiles && !cardOf(node)?.missing) { stop(); moveMenu(nodeEl!, vaultId, tree, clipIdsOf(sel.includes(node.id) ? selected : [node]), folderOfNode(node)); }
    else if (event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey)) { stop(); nodeMenu(node, nodeEl!); }
  };
  const peekId = useLayout((l) => { const tab = l.panes.flatMap((pane) => pane.tabs).find((one) => one.id === page.tabId); const at = tab?.hist[tab.pos]?.peek; return at?.view === CLIP_PAGE ? at.params.id as string : null; });
  const walk = useMemo(() => readingOrder(nodes.filter((node) => node.type === "clip" && node.ref && !doc?.cards[node.ref]?.missing)).map((node) => node.ref!), [nodes, doc?.cards]);
  const peekAt = peekId ? walk.indexOf(peekId) : -1;
  const step = (by: 1 | -1) => { const next = walk[peekAt + by]; if (next) page.openPeek(CLIP_PAGE, { id: next }); };
  useKeys({ "+": () => zoomBy(1.25), "=": () => zoomBy(1.25), "-": () => zoomBy(0.8), "0": fit,
    J: () => peekAt >= 0 ? step(1) : false, K: () => peekAt >= 0 ? step(-1) : false,
    Escape: () => { if (editing) { setEditing(null); return; } if (sel.length || gsel || esel) { clear(); return; } return false; } });

  const onFocusItem = (key: string, box: Box) => {
    setFocusKey(key);
    const el = host.current;
    if (!el || dragging.current) return;
    const next = reveal(view.current, box, el.clientWidth, el.clientHeight);
    if (next !== view.current) setView(next);
  };
  const onDrop = (event: React.DragEvent) => {
    const what = currentDrag(), now = docRef.current;
    if (!what || what.kind !== "clip" || !now) return;
    event.preventDefault();
    endDrag();
    const [x, y] = toWorld(event.clientX, event.clientY);
    const under = groupOf({ x, y, w: 0, h: 0 }, now.groups);
    if (now.generated) { if (under && under.folder !== null && canMoveFiles) void moveClips(vaultId, what.ids, under.folder); return; }
    if (!canEdit) return;
    addRefs("clip", what.ids.map((one) => ({ id: one, title: "" })), [x - 115, y - 60]);
    if (under && under.folder !== null && canMoveFiles) void moveClips(vaultId, what.ids, under.folder);
  };

  /* ---------- drawing ---------- */
  const crumb = <Crumb><Icon name="canvas" size={14} /><button type="button" onClick={(event) => canvasesMenu(event.currentTarget)}>Canvases</button><Icon name="chevR" size={12} />
    <b dir="auto">{doc?.name ?? "Canvas"}</b>{doc && <span className="cv-tag">{generated ? "follows your folders" : count(nodes.length, "item")}</span>}</Crumb>;
  const actions = <PageActions>
    <Button size="sm" kind="quiet" icon="canvas" aria-haspopup="menu" onClick={(event) => canvasesMenu(event.currentTarget)}>{otherCanvases.length === 1 && generated ? otherCanvases[0]!.name : "Canvases"}</Button>
    {doc && !generated && !readOnly && <IconButton icon="more" label="Rename or delete this canvas" aria-haspopup="menu" onClick={(event) => openMenu(event.currentTarget, [
      { label: "Rename canvas", icon: "edit", run: () => void rename() }, "-", { label: "Delete canvas", icon: "trash", danger: true, run: () => void remove() }], { right: true, label: "This canvas" })} />}
  </PageActions>;

  if (error && !doc) {
    return <div className="content">{crumb}{actions}{error.code === "not_found"
      ? <EmptyState icon="canvas" title="This canvas is not here any more" actions={<Button kind="primary" onClick={() => page.setParams({ id: null })}>Open the whole library</Button>}>It may have been deleted. Your clips are untouched.</EmptyState>
      : <ErrorState title="The canvas could not be shown" message={errorText(error)} detail={error.code} onRetry={() => { setError(null); setAgain((n) => n + 1); }} />}</div>;
  }
  if (!doc) return <div className="content">{crumb}{actions}<div className="cv cv-wait" aria-busy="true"><div className="cv-bar"><Spinner label="Laying out the canvas" /></div></div></div>;

  const bar = () => {
    const btn = (icon: IconName, label: string, run: (el: HTMLButtonElement) => void, on = false, menu = false) =>
      <Button size="sm" kind="quiet" icon={icon} on={on} aria-haspopup={menu ? "menu" : undefined} onClick={(event) => run(event.currentTarget)}>{label}</Button>;
    if (edge) {
      return <><span className="cv-what"><b>Arrow</b></span><span className="vr" />
        <input className="input cv-in" data-edgelabel aria-label="Label of the arrow" placeholder="Label" dir="auto" maxLength={80} disabled={!canEdit} value={edge.label ?? ""}
          onChange={(event) => { const label = event.target.value; change((d) => ({ ...d, edges: d.edges.map((item) => item.id === edge.id ? { ...item, label: label || null } : item) })); }}
          onKeyDown={(event) => { if (event.key === "Enter" || event.key === "Escape") { event.stopPropagation(); event.currentTarget.blur(); focusItem("n:" + edge.from); } }} />
        {canEdit && btn("x", "Remove arrow", () => removeEdge(edge))}</>;
    }
    if (group) {
      const inside = nodes.filter((node) => inGroup(node, group)), ids = clipIdsOf(inside), exportsNow = exportsOf(ids);
      return <><span className="cv-what">{canEdit ? <b>Group</b> : <b dir="auto">{generated ? folderLabel(group.folder ?? "") : group.name}</b>} <span className="muted">{count(direct(generated ? group.folder : null) ?? inside.length, "item")}</span></span><span className="vr" />
        {canEdit && <input className="input cv-in" data-groupname aria-label="Group name" dir="auto" maxLength={80} value={group.name}
          onChange={(event) => patchGroup(group.id, { name: event.target.value })}
          onBlur={(event) => { if (!event.target.value.trim()) patchGroup(group.id, { name: "Group" }); }}
          onKeyDown={(event) => { if (event.key === "Enter" || event.key === "Escape") { event.stopPropagation(); event.currentTarget.blur(); focusItem("g:" + group.id); } }} />}
        {group.folder !== null ? btn("folder", "Open folder", () => openLibrary({ folder: group.folder })) : canEdit && canMoveFiles && btn("folder", "Turn into folder", () => void groupToFolder(group), true)}
        {canEdit && btn("tag", "Colour", (el) => colourMenu(group, el), false, true)}
        {canEdit && btn("link", group.folder === null ? "Tie to folder" : "Folder", (el) => tieMenu(group, el), false, true)}
        {exportsNow.length > 0 && btn("pdf", "Save as", (el) => openMenu(el, exportsNow, { label: "Save as" }), false, true)}
        {canEdit && btn("x", "Ungroup", () => ungroup(group))}</>;
    }
    if (selected.length) {
      const ids = clipIdsOf(selected), exportsNow = exportsOf(ids), one = selected.length === 1 ? selected[0]! : null;
      return <><span className="cv-what"><b>{selected.length} selected</b></span><span className="vr" />
        {one?.ref && !cardOf(one)?.missing && (one.type === "clip" || has(OTHER.article)) && btn("sideR", "Open", () => open(one))}
        {one?.type === "note" && canEdit && btn("edit", "Edit note", () => setEditing(one.id))}
        {canEdit && btn("group", "Group", makeGroup, true)}
        {canEdit && selected.length === 2 && btn("arrow", "Connect", () => connect(selected[0]!.id, selected[1]!.id))}
        {ids.length > 0 && canMoveFiles && btn("folder", "Move to folder", (el) => moveMenu(el, vaultId, tree, ids, folderOfNode(selected[0]!)), false, true)}
        {generated && ids.length > 0 && !readOnly && btn("canvas", "Add to canvas", (el) => openMenu(el, [{ head: "Add to canvas" },
          ...otherCanvases.map((item): MenuItem => ({ label: item.name, icon: "canvas", run: () => { addToCanvas(item.id, item.name, ids); setSel([]); } })),
          otherCanvases.length > 0 && "-", { label: "New canvas from these…", icon: "plus", run: () => void newCanvas(vaultId, { clipIds: ids }) }], { label: "Canvases" }), false, true)}
        {exportsNow.length > 0 && btn("pdf", "Save as", (el) => openMenu(el, exportsNow, { label: "Save as" }), false, true)}
        {canEdit && btn("trash", "Remove from canvas", () => removeNodes(sel))}</>;
    }
    if (generated) return <span className="cv-hintline">{readOnly ? "This vault is read-only: the canvas can be looked at, files cannot be moved." : "Drag a clip onto another folder to move its file. Hold Shift and drag to select several."}</span>;
    if (!canEdit) return <span className="cv-hintline">{readOnly ? "This vault is read-only: the canvas can be looked at, not changed."
      : watching ? "The other pane edits this canvas. Choose Edit here to change it in this pane."
        : saveState === "copying" || resolving ? "Your changes are being saved as a canvas of their own."
          : "The canvas is being read."}</span>;
    return <>{btn("note", "Add note", addNote)}{btn("plus", "Add card", () => setPicker(true))}<span className="vr" /><span className="cv-hintline">Select cards, then Group. A group can become a folder or a PDF.</span></>;
  };

  return <div className="content">{crumb}{actions}
    {watching && <Banner icon="edit" title="This canvas is being edited in the other pane" actions={<Button size="sm" kind="primary" onClick={takeOver}>Edit here</Button>}>
      Here it is shown as it was last saved, and follows along. Edit here moves the editing to this pane; nothing of the other pane's changes is lost.</Banner>}
    {owns && (saveState === "conflict" || saveState === "copying") && <Banner title="This canvas changed somewhere else" actions={<><Button size="sm" kind="primary" disabled={resolving || saveState === "copying"} onClick={() => {
        // Until the copy is made and the newer canvas is shown, nothing here can be changed.
        setResolving(true);
        queue.keepBoth().then(() => { stale.current = false; return read(true); }).catch(failed).finally(() => setResolving(false)); }}>Keep both</Button>
      <Button size="sm" disabled={resolving || saveState === "copying"} onClick={() => { queue.dropMine(); stale.current = false; void read(true); }}>Load the newer one</Button></>}>
      Your last changes here were not saved. Keep both saves them as a canvas of their own; loading the newer canvas drops them.</Banner>}
    {owns && saveState === "failed" && <Banner kind="bad" title="The canvas could not be saved" actions={<Button size="sm" onClick={() => void save()}>Try again</Button>}>Your changes are still here. ClipCatcher keeps trying by itself.</Banner>}
    <div ref={host} className="cv" role="application" tabIndex={-1} data-canvas={doc.id}
      aria-label={`Canvas ${doc.name}. Arrow keys move between cards, Enter opens one, Space selects${canEdit ? ", Alt and the arrow keys move a card" : ""}, the menu key shows what can be done.`}
      onPointerDown={onPointerDown} onKeyDown={onKeyDown} onDragOver={(event) => { if (currentDrag()?.kind === "clip" && (generated ? canMoveFiles : canEdit)) { event.preventDefault(); event.dataTransfer.dropEffect = "move"; } }} onDrop={onDrop}
      onContextMenu={(event) => {
        const target = event.target as HTMLElement, nodeEl = target.closest<HTMLElement>("[data-n]"), titleEl = target.closest<HTMLElement>("[data-gt]");
        const node = nodeEl && nodes.find((one) => one.id === nodeEl.dataset.n), item = titleEl && groups.find((one) => one.id === titleEl.dataset.gt);
        if (node) { event.preventDefault(); nodeMenu(node, { x: event.clientX, y: event.clientY }); } else if (item) { event.preventDefault(); groupMenu(item, { x: event.clientX, y: event.clientY }); }
      }}>
      <div ref={world} className="cv-world" data-pans="">
        <svg className="edges" width="10" height="10" aria-hidden="true"><defs><marker id={"arr-" + page.tabId} viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
          <path d="M1 1 9 5 1 9" className="arrowhead" /></marker></defs>
          {edges.map((item) => { const a = nodes.find((node) => node.id === item.from), b = nodes.find((node) => node.id === item.to);
            if (!a || !b) return null;
            const path = edgePath(a, b);
            return <g key={item.id} className={esel === item.id ? "sel" : undefined}><path d={path.d} data-e={item.id} markerEnd={`url(#arr-${page.tabId})`} /><path d={path.d} data-e={item.id} data-hit={item.id} className="hit" />
              {item.label && <text x={path.mx} y={path.my - 6} textAnchor="middle" data-el={item.id}>{item.label}</text>}</g>; })}</svg>
        {groups.map((item) => {
          const inside = nodes.filter((node) => inGroup(node, item)).length, total = generated ? direct(item.folder) ?? inside : inside, more = generated ? total - inside : 0;
          const name = generated ? folderLabel(item.folder ?? "") : item.name, key = "g:" + item.id;
          return <div key={item.id} className={cx("cg", "cat-" + cats.tone(item.categoryId), item.folder === null && "free", gsel === item.id && "sel")} data-g={item.id}
            style={{ left: item.x, top: item.y, width: item.w, height: item.h }}>
            <div className="cg-t" data-gt={item.id} data-key={key} role="button" tabIndex={tabStop === key ? 0 : -1} aria-pressed={gsel === item.id}
              aria-label={`Group ${name}, ${count(total, "item")}${item.folder !== null && !generated ? `, tied to the folder ${folderLabel(item.folder)}` : ""}`}
              onFocus={() => onFocusItem(key, { x: item.x, y: item.y - 30, w: Math.min(item.w, 220), h: 26 })}>
              {item.folder !== null && !generated && <Icon name="folder" size={13} />}<span dir="auto">{name}</span><span className="n">{total.toLocaleString("en")}</span></div>
            {more > 0 && <button type="button" className="cg-more" tabIndex={-1} aria-label={`${count(more, "more clip")}. Open the folder to see all ${total.toLocaleString("en")}.`}
              data-tip={`Open the folder to see all ${total.toLocaleString("en")}`} onClick={() => openLibrary({ folder: item.folder })}>{count(more, "more clip")}. Open the folder.</button>}
          </div>;
        })}
        {nodes.map((node) => {
          const key = "n:" + node.id, picked = sel.includes(node.id), style = { left: node.x, top: node.y, width: node.w, height: node.h };
          const common = { "data-n": node.id, "data-key": key, tabIndex: tabStop === key ? 0 : -1, style, onFocus: () => onFocusItem(key, node) };
          if (node.type === "note") {
            return <div key={node.id} className={cx("cn", "note", picked && "sel")} role="button" aria-label={"Note: " + (node.text || "empty")} aria-pressed={picked} dir="auto" {...common}>
              {editing === node.id ? <NoteText initial={node.text ?? ""} onType={(text) => { typing.current = { id: node.id, text }; }} onDone={(text) => { typing.current = null; focusItem(key); setEditing(null); if (text !== null && text !== (node.text ?? "")) change((d) => ({ ...d, nodes: d.nodes.map((one) => one.id === node.id ? { ...one, text } : one) }));
                requestAnimationFrame(() => focusItem(key)); }} /> : node.text || <span className="muted">Empty note</span>}</div>;
          }
          const card = cardOf(node), missing = !!card?.missing, title = titleOf(node), rtl = !!card?.rtl || isRtl(title);
          return <div key={node.id} className={cx("cn", node.type === "clip" && "clip", picked && "sel", missing && "gone", !card?.picture && "text")} role="button" aria-pressed={picked}
            aria-label={(node.type === "clip" ? "Clip: " : "Article: ") + title} {...common}>
            {card?.picture && !missing && <div className="pic"><img src={card.picture} alt="" draggable={false} onError={(event) => { event.currentTarget.hidden = true; }} /></div>}
            <div className="ct" dir={rtl ? "rtl" : "auto"} lang={rtl ? "ar" : undefined}>{node.type === "article" && <Icon name="feed" size={12} />}{title}</div></div>;
        })}
      </div>
      {!nodes.length && !groups.length && <div className="cv-empty"><EmptyState icon="canvas" title={generated ? "No clips yet" : "Nothing on this canvas yet"}
        actions={canEdit ? <><Button kind="primary" icon="plus" onClick={() => setPicker(true)}>Add a clip</Button><Button icon="note" onClick={addNote}>Add a note</Button></> : undefined}>
        {generated ? "Once you clip a page, its folder shows here as a group." : "Add clips and notes, then group them. You can also drag a clip here from the folder tree."}</EmptyState></div>}
      <div className="cv-zoom"><IconButton icon="plus" label="Zoom in" keys="+" onClick={() => zoomBy(1.25)} /><div className="zv" ref={zoomText} aria-hidden="true">100%</div>
        <IconButton icon="minus" label="Zoom out" keys="-" onClick={() => zoomBy(0.8)} /><IconButton icon="fit" label="Fit everything" keys="0" onClick={fit} /></div>
      <div className="cv-bar" role="toolbar" aria-label="Canvas tools">{bar()}</div>
    </div>
    {picker && <AddCard vaultId={vaultId} have={new Set(nodes.filter((node) => node.type === "clip").map((node) => node.ref!))} onClose={() => setPicker(false)}
      onPick={(ref) => { addRefs("clip", [ref]); }} />}
    {peekAt >= 0 && <PeekNav index={peekAt} total={walk.length} onStep={step} />}
    <StatusItem>{generated ? `${count(groups.length, "folder")} on the canvas` : saveState === "saving" ? "Saving the canvas" : saveState === "conflict" || saveState === "failed" ? "Canvas not saved" : saveState === "saved" ? "Canvas saved" : count(nodes.length, "card")}</StatusItem>
  </div>;
}

/** The text of a note while it is edited. Enter with Ctrl, or leaving the box, keeps it; Escape does not. */
function NoteText({ initial, onType, onDone }: { initial: string; /** Every change, so the page can keep the text if it goes before the box is left. */ onType: (text: string) => void; onDone: (text: string | null) => void }) {
  const done = useRef(false);
  const finish = (text: string | null) => { if (!done.current) { done.current = true; onDone(text); } };
  return <textarea className="cn-edit" aria-label="Note text" dir="auto" defaultValue={initial} maxLength={2000} autoFocus placeholder="Write a note"
    onFocus={(event) => event.target.select()} onPointerDown={(event) => event.stopPropagation()}
    onChange={(event) => onType(event.target.value)}
    onBlur={(event) => finish(event.target.value.trim())}
    onKeyDown={(event) => {
      event.stopPropagation();
      if (event.key === "Escape") finish(null);
      else if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) finish(event.currentTarget.value.trim());
    }} />;
}
