// The note editor: visual editing and Markdown source of the same text, with its toolbar and menus.
// Text and Markdown in, text and Markdown out. See README.md for the interface.
import { forwardRef, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { EditorView } from "@codemirror/view";
import { applyLink, describe, insertBlock, insertRule, insertTable, linkAt, nodeAt, removeLink, setHeading, toggleCodeBlock,
  toggleInline, toggleList, toggleQuote } from "./commands";
import type { Described } from "./commands";
import { createCore } from "./core";
import type { Core } from "./core";
import { Icon } from "./icons";
import { LinkWindow, PictureWindow } from "./LinkWindow";
import type { LinkStart } from "./LinkWindow";
import { runPluginCommand } from "./plugins";
import { Layer, Menu, place, useTips } from "./popups";
import type { MenuItem } from "./popups";
import type { ClipChoice, CodeBlockPreview, EditorHost, EditorMode, PictureService, PluginCommand } from "./types";
import "./editor.css";

export interface NoteEditorProps {
  /** The file's text as it is stored: properties, then Markdown. A new value replaces the text and its undo history. */
  value: string;
  /** Start in this mode. Visual when left out. */
  defaultMode?: EditorMode;
  onModeChange?(mode: EditorMode): void;
  /** The text now differs, or no longer differs, from what was opened or last marked as saved. */
  onDirtyChange?(dirty: boolean): void;
  /** Any change to the text. Read it with the handle's getValue() when it is needed. */
  onDocChange?(): void;
  /** Ctrl+S. */
  onSave?(): void;
  readOnly?: boolean;
  /** Show the properties at the top of the file as text in Visual. Off: Visual hides them and the app shows its own properties above. */
  showProperties?: boolean;
  /** Drawn above the text and scrolling with it: the title and properties. */
  header?: ReactNode;
  /** Drawn at the end of the first bar: Save, Cancel and the like. */
  actions?: ReactNode;
  /** In place of "No changes yet" and "Edited, not saved". */
  status?: ReactNode;
  placeholder?: string;
  pictures?: PictureService;
  findClips?(query: string, signal: AbortSignal): Promise<ClipChoice[]>;
  openLink?(target: string): void;
  /** Commands from plugins that the owner has allowed. */
  commands?: readonly PluginCommand[];
  /** Ids of plugins whose commands sit on the toolbar itself. */
  pinnedPlugins?: readonly string[];
  onPinnedPluginsChange?(ids: string[]): void;
  onManagePlugins?(): void;
  codeBlockPreviews?: readonly CodeBlockPreview[];
  /** False: typing "/" opens no menu (the owner turned it off in Settings). The toolbar keeps every command. */
  slashMenu?: boolean;
}

export interface NoteEditorHandle {
  /** The text to save. Without an edit it is the given value, byte for byte. */
  getValue(): string;
  isDirty(): boolean;
  /**
   * The text has been saved. Give the text that was sent (from getValue() before the save): what was typed
   * while the save was under way then still counts as unsaved. Without it, the text as it is now.
   */
  markSaved(saved?: string): void;
  getMode(): EditorMode;
  setMode(mode: EditorMode): void;
  focus(): void;
  find(): void;
  /** Run a tool by its id, such as "bold" or "table", or a plugin command by its id. */
  run(id: string): void;
  /** Put the cursor on a line of the text (the first is 1) and bring it to the top of the view. */
  goToLine(line: number): void;
  /** The properties at the top of the text ("---" to "---"), "" when there are none. */
  getProperties(): string;
  /** Replace the properties in one undo step, for a header that edits them outside the text. */
  setProperties(properties: string): void;
}

interface Tool {
  id: string;
  label: string;
  icon: string;
  key?: string;
  /** More words the slash menu finds it by, English and Arabic. */
  words?: string;
  active?: keyof Described;
  run(anchor?: HTMLElement): void;
}

const MAIN = ["bold", "italic", "strike", "highlight", "code", "link", "picture", "|", "ul", "ol", "task", "|",
  "quote", "callout", "codeblock", "table", "hr", "|", "undo", "redo", "find"];
const SLASH = ["para", "h1", "h2", "h3", "ul", "ol", "task", "quote", "callout", "codeblock", "table", "hr", "picture", "link", "clip"];
const BUBBLE = ["bold", "italic", "strike", "highlight", "code", "link"];
const SIZES: [number, number][] = [[3, 2], [3, 3], [4, 4], [6, 5]];

interface Slash { from: number; query: string; index: number; at: { left: number; top: number; bottom: number }; }
interface Message { text: string; actions?: { label: string; run(): void }[]; }

function TableSize({ onPick }: { onPick(rows: number, columns: number): void }) {
  const [size, setSize] = useState<[number, number]>([0, 0]);
  return <><div className="cfe-tgrid" role="group" aria-label="Table size" onMouseLeave={() => setSize([0, 0])}>
    {Array.from({ length: 30 }, (_, index) => {
      const rows = Math.floor(index / 6) + 1, columns = index % 6 + 1;
      return <button type="button" key={index} tabIndex={-1} aria-label={`${rows} rows, ${columns} columns`}
        className={rows <= size[0] && columns <= size[1] ? "cfe-on" : undefined}
        onMouseEnter={() => setSize([rows, columns])} onClick={() => onPick(rows, columns)} />;
    })}</div>
    <div className="cfe-muted">{size[0] ? `${size[0]} rows, ${size[1]} columns` : "Pick a size"}</div></>;
}

export const NoteEditor = forwardRef<NoteEditorHandle, NoteEditorProps>(function NoteEditor(props, ref) {
  const root = useRef<HTMLDivElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const parent = useRef<HTMLDivElement>(null);
  const toolbar = useRef<HTMLDivElement>(null);
  const core = useRef<Core | null>(null);
  const host = useRef<{ current: EditorHost }>({ current: {} });
  const latest = useRef(props);
  latest.current = props;
  const given = useRef(props.value);

  const [mode, setModeState] = useState<EditorMode>(props.defaultMode ?? "visual");
  const [info, setInfo] = useState<Described | null>(null);
  const [dirty, setDirty] = useState(false);
  const dirtyRef = useRef(false);
  const [history, setHistory] = useState({ undo: false, redo: false });
  const [slash, setSlashState] = useState<Slash | null>(null);
  const slashRef = useRef<Slash | null>(null);
  const setSlash = (next: Slash | null) => { slashRef.current = next; setSlashState(next); };
  const [bubble, setBubble] = useState<{ left: number; top: number } | null>(null);
  const [menu, setMenu] = useState<{ anchor: HTMLElement; items: MenuItem[]; label: string; right?: boolean } | null>(null);
  const [linkWindow, setLinkWindow] = useState<{ range: { from: number; to: number }; start: LinkStart; picture: boolean } | null>(null);
  const [message, setMessage] = useState<Message | null>(null);
  const [busy, setBusy] = useState<{ name: string; cancel(): void } | null>(null);
  const [more, setMore] = useState<string[]>([]);
  const [ownPins, setOwnPins] = useState<string[]>([]);
  const pins = props.pinnedPlugins ?? ownPins;
  const modeRef = useRef(mode);
  modeRef.current = mode;

  const say = useCallback((text: string, actions?: Message["actions"]) => setMessage({ text, actions }), []);
  useEffect(() => {
    if (!message || message.actions) return;
    const timer = setTimeout(() => setMessage(null), 5000);
    return () => clearTimeout(timer);
  }, [message]);

  const view = () => core.current!.view;
  const coords = (at: number) => {
    const found = view().coordsAtPos(at) ?? view().dom.getBoundingClientRect();
    return { left: found.left, top: found.top, bottom: found.bottom };
  };
  const openLink = (clip = false) => {
    const found = linkAt(view().state);
    setLinkWindow({ range: { from: found.from, to: found.to }, picture: false,
      start: { text: found.text, target: found.target, existing: found.existing, clip: clip || found.clip, at: coords(found.from) } });
  };
  const openPicture = (range?: { from: number; to: number }) => {
    if (range) view().dispatch({ selection: { anchor: range.from, head: range.to } });
    const found = linkAt(view().state, true);
    setLinkWindow({ range: { from: found.from, to: found.to }, picture: true,
      start: { text: found.text, target: found.target, existing: found.existing, clip: false, at: coords(found.from) } });
  };

  // The app's callbacks, always the newest, without rebuilding the editor.
  host.current.current = {
    pictures: props.pictures, findClips: props.findClips, openLink: props.openLink, commands: props.commands,
    codeBlockPreviews: props.codeBlockPreviews,
    ui: { editLink: (range) => { view().dispatch({ selection: { anchor: range.from } }); openLink(); }, editPicture: openPicture, say },
  };

  const runPlugin = (command: PluginCommand) => {
    void runPluginCommand(view(), command, { busy: setBusy, say, offer: say });
  };

  const tableMenu = (anchor: HTMLElement) => setMenu({ anchor, label: "Insert a table", items: [
    { head: "Insert a table" },
    { custom: <TableSize onPick={(rows, columns) => { setMenu(null); insertTable(view(), rows, columns); }} /> },
    ...SIZES.map(([rows, columns]) => ({ label: `${rows} rows, ${columns} columns`, icon: "table", run: () => { insertTable(view(), rows, columns); } })),
  ] });

  const tools: Record<string, Tool> = {};
  const add = (tool: Tool) => { tools[tool.id] = tool; };
  const focusAfter = (run: (view: EditorView) => unknown) => () => { run(view()); view().focus(); };
  add({ id: "para", label: "Paragraph", icon: "para", key: "Ctrl+Alt+0", words: "text فقرة نص", run: focusAfter((v) => setHeading(v, 0)) });
  for (const level of [1, 2, 3, 4]) add({ id: "h" + level, label: "Heading " + level, icon: "h" + level, key: "Ctrl+Alt+" + level,
    words: "title subtitle عنوان h" + level, run: focusAfter((v) => setHeading(v, level)) });
  add({ id: "bold", label: "Bold", icon: "bold", key: "Ctrl+B", words: "strong عريض غامق", active: "strong", run: focusAfter((v) => toggleInline(v, "strong")) });
  add({ id: "italic", label: "Italic", icon: "italic", key: "Ctrl+I", words: "emphasis مائل", active: "em", run: focusAfter((v) => toggleInline(v, "em")) });
  add({ id: "strike", label: "Strikethrough", icon: "strike", key: "Ctrl+Shift+X", words: "delete مشطوب", active: "strike", run: focusAfter((v) => toggleInline(v, "strike")) });
  add({ id: "highlight", label: "Highlight", icon: "hilite", key: "Ctrl+Shift+H", words: "mark تمييز تظليل", active: "mark", run: focusAfter((v) => toggleInline(v, "mark")) });
  add({ id: "code", label: "Inline code", icon: "code", key: "Ctrl+E", words: "monospace رمز", active: "code", run: focusAfter((v) => toggleInline(v, "code")) });
  add({ id: "link", label: "Link", icon: "link", key: "Ctrl+K", words: "url address رابط", active: "link", run: () => openLink() });
  if (props.findClips) add({ id: "clip", label: "Link to a clip", icon: "clip", words: "note wiki قصاصة ملاحظة رابط", run: () => openLink(true) });
  add({ id: "picture", label: "Picture", icon: "image", words: "image photo صورة", run: () => openPicture() });
  add({ id: "ul", label: "Bullet list", icon: "ul", words: "unordered قائمة نقطية", active: "ul", run: focusAfter((v) => toggleList(v, "ul")) });
  add({ id: "ol", label: "Numbered list", icon: "ol", words: "ordered قائمة مرقمة", active: "ol", run: focusAfter((v) => toggleList(v, "ol")) });
  add({ id: "task", label: "Task list", icon: "task", words: "todo checkbox مهام مهمة", active: "task", run: focusAfter((v) => toggleList(v, "task")) });
  add({ id: "quote", label: "Quote", icon: "quote", words: "blockquote اقتباس", active: "quote", run: focusAfter((v) => toggleQuote(v)) });
  add({ id: "callout", label: "Callout", icon: "callout", words: "note tip warning box تنبيه ملاحظة", active: "callout", run: focusAfter((v) => toggleQuote(v, true)) });
  add({ id: "codeblock", label: "Code block", icon: "codeblock", words: "snippet pre كود شيفرة", active: "pre", run: focusAfter(toggleCodeBlock) });
  add({ id: "table", label: "Table", icon: "table", words: "grid جدول", active: "table",
    run: (anchor) => anchor ? tableMenu(anchor) : void insertTable(view(), 3, 3) });
  add({ id: "hr", label: "Divider", icon: "hr", words: "line rule separator فاصل خط", run: focusAfter(insertRule) });
  add({ id: "undo", label: "Undo", icon: "undo", key: "Ctrl+Z", run: () => core.current!.undo() });
  add({ id: "redo", label: "Redo", icon: "redo", key: "Ctrl+Y", run: () => core.current!.redo() });
  add({ id: "find", label: "Find in this note", icon: "search", key: "Ctrl+F", words: "search بحث", run: () => core.current!.find() });

  const commands = props.commands ?? [];
  const onToolbar = commands.filter((command) => command.places.includes("toolbar"));
  const inSlash = commands.filter((command) => command.places.includes("slash"));
  const pinned = onToolbar.filter((command) => pins.includes(command.plugin.id));

  const run = (id: string, anchor?: HTMLElement) => {
    const command = commands.find((one) => one.id === id);
    if (command) return runPlugin(command);
    tools[id]?.run(anchor);
  };
  const runRef = useRef(run);
  runRef.current = run;

  const slashItems = (query: string) => {
    const hit = (text: string) => text.toLowerCase().includes(query);
    const base = SLASH.filter((id) => tools[id] && hit(tools[id]!.label + " " + (tools[id]!.words ?? "")));
    const groups: { head: string; ids: string[] }[] = base.length ? [{ head: "Insert", ids: base }] : [];
    for (const command of inSlash) {
      if (!hit(command.label + " " + (command.keywords ?? "") + " " + command.plugin.name)) continue;
      const head = command.plugin.name + " plugin";
      const group = groups.find((one) => one.head === head) ?? groups[groups.push({ head, ids: [] }) - 1]!;
      group.ids.push(command.id);
    }
    return groups;
  };
  const slashRefItems = useRef(slashItems);
  slashRefItems.current = slashItems;
  const pickSlash = (index: number) => {
    const open = slashRef.current;
    if (!open) return;
    const id = slashRefItems.current(open.query).flatMap((group) => group.ids)[index];
    setSlash(null);
    if (!id) return;
    const v = view();
    v.dispatch({ changes: { from: open.from, to: v.state.selection.main.head }, userEvent: "delete.slash" });
    runRef.current(id);
  };
  const pickRef = useRef(pickSlash);
  pickRef.current = pickSlash;

  const refresh = useRef<(change: { doc: boolean; selection: boolean; focus: boolean; typed: boolean }) => void>(() => {});
  refresh.current = (change) => {
    const v = view();
    const { state } = v;
    const { main } = state.selection;
    setInfo(describe(state));
    setHistory((old) => {
      const next = { undo: core.current!.canUndo(), redo: core.current!.canRedo() };
      return old.undo === next.undo && old.redo === next.redo ? old : next;
    });
    if (change.doc) {
      const now = core.current!.isDirty();
      if (now !== dirtyRef.current) { dirtyRef.current = now; setDirty(now); latest.current.onDirtyChange?.(now); }
      latest.current.onDocChange?.();
    }
    const visual = modeRef.current === "visual";
    // The slash menu opens on typing "/" at the start of a line or after a space, and follows what is typed after it.
    let next: Slash | null = null;
    if (visual && latest.current.slashMenu !== false && main.empty && v.hasFocus && (change.typed || slashRef.current)) {
      const line = state.doc.lineAt(main.head);
      const match = /(?:^|\s)\/([^\s/]{0,24})$/.exec(line.text.slice(0, main.head - line.from));
      if (match && !nodeAt(state, main.head, ["pre", "code"])) {
        const from = main.head - match[1]!.length - 1;
        const old = slashRef.current;
        if (change.typed || old?.from === from) {
          const query = match[1]!.toLowerCase();
          next = { from, query, index: old && old.query === query ? old.index : 0, at: coords(from) };
        }
      }
    }
    if (next || slashRef.current) setSlash(next);
    if (visual && !main.empty && v.hasFocus && !nodeAt(state, main.head, ["pre"]) && state.sliceDoc(main.from, main.to).trim()) {
      const a = v.coordsAtPos(main.from), b = v.coordsAtPos(main.to);
      setBubble(a && b ? { left: a.top === b.top ? (a.left + b.left) / 2 : a.left + 60, top: Math.min(a.top, b.top) } : null);
    } else setBubble(null);
  };

  useLayoutEffect(() => {
    const made = createCore({
      parent: parent.current!, value: given.current, mode: modeRef.current, host: host.current,
      showProperties: latest.current.showProperties, readOnly: latest.current.readOnly, placeholder: latest.current.placeholder,
      onUpdate: (change) => refresh.current(change),
      onSave: () => latest.current.onSave?.(),
      onLink: () => openLinkRef.current(),
      onKey(key) {
        const open = slashRef.current;
        if (!open) return false;
        const count = slashRefItems.current(open.query).reduce((sum, group) => sum + group.ids.length, 0);
        if (key === "Escape") { setSlash(null); return true; }
        if (!count) return false;
        if (key === "ArrowDown" || key === "ArrowUp") {
          setSlash({ ...open, index: (open.index + (key === "ArrowDown" ? 1 : count - 1)) % count });
          return true;
        }
        pickRef.current(Math.min(open.index, count - 1));
        return true;
      },
    });
    core.current = made;
    setInfo(describe(made.view.state));
    const dom = made.view.dom;
    const click = (event: MouseEvent) => {
      const link = (event.target as HTMLElement).closest?.<HTMLElement>(".cfe-link");
      if (!link || modeRef.current !== "visual" || !dom.contains(link)) return;
      if (event.ctrlKey || event.metaKey) { latest.current.openLink?.(link.dataset.target ?? ""); return; }
      if (!made.view.state.selection.main.empty) return;
      made.view.dispatch({ selection: { anchor: made.view.posAtDOM(link) + 1 } });
      openLinkRef.current();
    };
    const files = (event: ClipboardEvent | DragEvent) => {
      const store = latest.current.pictures?.store;
      const list = "clipboardData" in event ? event.clipboardData?.files : (event as DragEvent).dataTransfer?.files;
      const pictures = [...(list ?? [])].filter((file) => file.type.startsWith("image/"));
      if (!store || !pictures.length) return;
      event.preventDefault();
      for (const file of pictures) {
        store(file).then((chosen) => {
          if (!chosen || !dom.isConnected) return;
          const { from, to } = made.view.state.selection.main;
          applyLink(made.view, { from, to }, chosen.alt ?? "", chosen.target, true);
        }, () => say("The picture could not be added."));
      }
    };
    dom.addEventListener("click", click);
    dom.addEventListener("paste", files, true);
    dom.addEventListener("drop", files, true);
    return () => { made.destroy(); core.current = null; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const openLinkRef = useRef(openLink);
  openLinkRef.current = openLink;

  useEffect(() => {
    if (props.value === given.current) return;
    given.current = props.value;
    if (core.current && core.current.getValue() !== props.value) {
      core.current.setValue(props.value);
      dirtyRef.current = false;
      setDirty(false);
      setInfo(describe(core.current.view.state));
    }
  }, [props.value]);
  useEffect(() => { core.current?.setReadOnly(!!props.readOnly); }, [props.readOnly]);
  useEffect(() => { core.current?.redraw(); }, [props.codeBlockPreviews, props.pictures]);

  const setMode = (next: EditorMode) => {
    if (next === modeRef.current) return;
    modeRef.current = next;
    setModeState(next);
    setSlash(null);
    setBubble(null);
    setMenu(null);
    core.current!.setMode(next);
    latest.current.onModeChange?.(next);
  };

  useImperativeHandle(ref, () => ({
    getValue: () => core.current!.getValue(),
    isDirty: () => core.current!.isDirty(),
    markSaved(saved) { core.current!.markSaved(saved); const now = core.current!.isDirty(); dirtyRef.current = now; setDirty(now); latest.current.onDirtyChange?.(now); },
    getMode: () => modeRef.current,
    setMode,
    focus: () => core.current!.view.focus(),
    find: () => core.current!.find(),
    run: (id) => runRef.current(id),
    goToLine(line) {
      const view = core.current!.view, at = view.state.doc.line(Math.max(1, Math.min(view.state.doc.lines, Math.round(line)))).from;
      view.dispatch({ selection: { anchor: at }, effects: EditorView.scrollIntoView(at, { y: "start", yMargin: 12 }) });
      view.focus();
    },
    getProperties: () => core.current!.getProperties(),
    setProperties: (properties) => core.current!.setProperties(properties),
  }));

  // One line of tools: whatever does not fit goes under More, never lost.
  const fit = useCallback(() => {
    const bar = toolbar.current;
    if (!bar) return;
    const moreButton = bar.querySelector<HTMLElement>("[data-more]")!;
    const items = [...bar.querySelectorAll<HTMLElement>("[data-tool], [data-sep], [data-plugins]")];
    for (const item of items) item.hidden = false;
    moreButton.hidden = true;
    const hiddenIds: string[] = [];
    if (bar.scrollWidth > bar.clientWidth + 1) {
      moreButton.hidden = false;
      for (let i = items.length - 1; i >= 0 && bar.scrollWidth > bar.clientWidth + 1; i--) {
        items[i]!.hidden = true;
        const id = items[i]!.dataset.tool ?? (items[i]!.dataset.plugins !== undefined ? "plugins" : "");
        if (id) hiddenIds.unshift(id);
      }
    }
    setMore((old) => old.join() === hiddenIds.join() ? old : hiddenIds);
  }, []);
  useLayoutEffect(() => {
    if (mode !== "visual" || !toolbar.current) return;
    fit();
    const observer = new ResizeObserver(fit);
    observer.observe(toolbar.current);
    return () => observer.disconnect();
  }, [mode, fit, pinned.length, onToolbar.length]);

  useEffect(() => {
    const area = scroller.current!;
    const moved = () => { setBubble(null); if (slashRef.current) setSlash(null); };
    area.addEventListener("scroll", moved, { passive: true });
    return () => area.removeEventListener("scroll", moved);
  }, []);
  useTips(root);

  const slashBox = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (!slash || !slashBox.current) return;
    place(slashBox.current, slash.at);
    slashBox.current.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" });
  }, [slash]);
  const bubbleBox = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const box = bubbleBox.current;
    if (!bubble || !box) return;
    box.style.left = Math.max(8, Math.min(bubble.left - box.offsetWidth / 2, innerWidth - box.offsetWidth - 8)) + "px";
    box.style.top = Math.max(8, bubble.top - box.offsetHeight - 8) + "px";
  }, [bubble]);

  const button = (id: string, extra = "") => {
    const tool = tools[id]!;
    const disabled = (id === "undo" && !history.undo) || (id === "redo" && !history.redo);
    return <button type="button" key={id} className={"cfe-ib " + extra} data-tool={id} aria-label={tool.label} data-tip={tool.label} data-key={tool.key}
      aria-pressed={tool.active ? !!info?.[tool.active] : undefined} disabled={disabled}
      onMouseDown={(event) => event.preventDefault()} onClick={(event) => run(id, event.currentTarget)}><Icon name={tool.icon} /></button>;
  };
  const pluginLabel = (command: PluginCommand) => command.label + "  ·  " + command.plugin.name;
  const pluginItems = (): MenuItem[] => onToolbar.map((command) => ({ label: pluginLabel(command), icon: command.icon ?? "puzzle", run: () => runPlugin(command) }));
  const togglePin = (id: string) => {
    const next = pins.includes(id) ? pins.filter((one) => one !== id) : [...pins, id];
    if (props.onPinnedPluginsChange) props.onPinnedPluginsChange(next); else setOwnPins(next);
  };
  const pluginMenu = (anchor: HTMLElement) => setMenu({ anchor, right: true, label: "Commands added by plugins", items: [
    { head: "Added by plugins" }, ...pluginItems(), "-", { head: "Pin to the toolbar" },
    ...[...new Map(onToolbar.map((command) => [command.plugin.id, command.plugin.name]))].map(([id, name]) =>
      ({ label: name, checked: pins.includes(id), run: () => togglePin(id) })),
    ...(props.onManagePlugins ? ["-" as const, { label: "Manage plugins", icon: "puzzle", run: props.onManagePlugins }] : []),
  ] });
  const moreMenu = (anchor: HTMLElement) => setMenu({ anchor, right: true, label: "More formatting", items: [
    { head: "More formatting" },
    ...more.filter((id) => tools[id]).map((id) => ({ label: tools[id]!.label, icon: tools[id]!.icon, shortcut: tools[id]!.key,
      checked: tools[id]!.active && info?.[tools[id]!.active!] ? true : undefined,
      run: () => id === "table" ? insertTable(view(), 3, 3) : run(id) })),
    ...more.filter((id) => commands.some((command) => command.id === id)).map((id) => {
      const command = commands.find((one) => one.id === id)!;
      return { label: pluginLabel(command), icon: command.icon ?? "puzzle", run: () => runPlugin(command) };
    }),
    ...(more.includes("plugins") ? ["-" as const, { head: "From plugins" }, ...pluginItems()] : []),
  ] });
  const blockMenu = (anchor: HTMLElement) => setMenu({ anchor, label: "Paragraph or heading", items:
    ["para", "h1", "h2", "h3", "h4"].map((id, level) => ({ label: tools[id]!.label, shortcut: tools[id]!.key,
      checked: (info?.level ?? 0) === level && (level > 0 || info?.block === "Paragraph"), run: () => run(id) })) });

  const groups = slash ? slashItems(slash.query) : [];
  let row = -1;
  const visual = mode === "visual";
  return <div className="cfe" ref={root} data-mode={mode}>
    <div className="cfe-editbar">
      <div className="cfe-seg" role="group" aria-label="How to edit">
        <button type="button" aria-pressed={visual} data-tip="Edit as it will read" onClick={() => setMode("visual")}><Icon name="eye" size={14} />Visual</button>
        <button type="button" aria-pressed={!visual} data-tip="Edit the Markdown file itself" onClick={() => setMode("source")}><Icon name="source" size={14} />Markdown source</button>
      </div>
      <span className="cfe-muted cfe-state">{props.status ?? (dirty ? "Edited, not saved" : "No changes yet")}</span>
      <span className="cfe-grow" />
      {props.actions}
    </div>
    {visual ? <div className="cfe-toolbar" role="toolbar" aria-label="Formatting" ref={toolbar}>
      <button type="button" className="cfe-tool cfe-block" aria-haspopup="menu" data-tip="Paragraph or heading" aria-label={"Paragraph or heading, now " + (info?.block ?? "Paragraph")}
        onMouseDown={(event) => event.preventDefault()} onClick={(event) => blockMenu(event.currentTarget)}>
        <span>{info?.block ?? "Paragraph"}</span><Icon name="down" size={12} /></button>
      <span className="cfe-vr" data-sep="" />
      {MAIN.map((id, index) => id === "|" ? <span className="cfe-vr" data-sep="" key={index} /> : button(id))}
      {onToolbar.length > 0 && <>
        <span className="cfe-vr" data-sep="" />
        {pinned.map((command) => <button type="button" key={command.id} className="cfe-ib cfe-plugin" data-tool={command.id}
          aria-label={`${command.label}, from the ${command.plugin.name} plugin`} data-tip={`${command.label} (${command.plugin.name} plugin)`}
          onMouseDown={(event) => event.preventDefault()} onClick={() => runPlugin(command)}><Icon name={command.icon ?? "puzzle"} /></button>)}
        <button type="button" className="cfe-tool" data-plugins="" aria-haspopup="menu" data-tip="Commands added by plugins"
          onMouseDown={(event) => event.preventDefault()} onClick={(event) => pluginMenu(event.currentTarget)}>
          <Icon name="puzzle" /><span>Plugins</span><Icon name="down" size={12} /></button>
      </>}
      <span className="cfe-grow" />
      <button type="button" className="cfe-tool" data-more="" aria-haspopup="menu" hidden data-tip="More formatting"
        onMouseDown={(event) => event.preventDefault()} onClick={(event) => moreMenu(event.currentTarget)}><Icon name="more" /><span>More</span></button>
    </div> : <div className="cfe-toolbar cfe-note" role="note">
      <span className="cfe-muted cfe-source-note"><Icon name="info" size={14} /> This is the file as it is stored: properties between the two --- lines, then the text. Switch to Visual for the toolbar.</span>
      <span className="cfe-grow" />
      <button type="button" className="cfe-ib" aria-label="Find in this note" data-tip="Find in this note" data-key="Ctrl+F" onClick={() => core.current!.find()}><Icon name="search" /></button>
    </div>}
    <div className="cfe-doc" ref={scroller}>
      <div className="cfe-page">
        {visual && props.header}
        <div className="cfe-text" ref={parent} />
      </div>
    </div>
    <div className="cfe-status" role="status" aria-live="polite">
      {busy ? <><span>{busy.name} is working…</span><button type="button" className="cfe-btn cfe-sm" onClick={busy.cancel}>Cancel</button></>
        : message && <><span dir="auto">{message.text}</span>
          {message.actions?.map((action) => <button type="button" className="cfe-btn cfe-sm" key={action.label}
            onClick={() => { setMessage(null); action.run(); }}>{action.label}</button>)}
          {message.actions && <button type="button" className="cfe-btn cfe-sm cfe-quiet" onClick={() => setMessage(null)}>Dismiss</button>}</>}
    </div>
    {menu && <Menu anchor={menu.anchor} items={menu.items} label={menu.label} alignRight={menu.right} onClose={() => setMenu(null)} />}
    {slash && <Layer><div className="cfe-slash" ref={slashBox} role="listbox" aria-label="Insert" id="cfe-slash"
      onMouseDown={(event) => event.preventDefault()}>
      {groups.length ? groups.map((group) => <div key={group.head} role="group" aria-label={group.head}>
        <div className="cfe-mh">{group.head}</div>
        {group.ids.map((id) => {
          const index = ++row;
          const command = commands.find((one) => one.id === id);
          return <button type="button" key={id} className="cfe-mi" role="option" tabIndex={-1} aria-selected={index === Math.min(slash.index, 999)}
            data-slash={id} onClick={() => pickSlash(index)}>
            <Icon name={command ? command.icon ?? "puzzle" : tools[id]!.icon} /><span dir="auto">{command ? command.label : tools[id]!.label}</span></button>;
        })}</div>) : <div className="cfe-empty">Nothing to insert with that name. Esc closes.</div>}
      {groups.length > 0 && <div className="cfe-slash-foot"><kbd>↑</kbd><kbd>↓</kbd> move <kbd>Enter</kbd> insert <kbd>Esc</kbd> close</div>}
    </div></Layer>}
    {bubble && !linkWindow && <Layer><div className="cfe-bubble" role="toolbar" aria-label="Format the selected text" ref={bubbleBox}>
      {BUBBLE.map((id) => button(id))}</div></Layer>}
    {linkWindow && (linkWindow.picture
      ? <PictureWindow start={linkWindow.start} pick={props.pictures?.pick}
          onApply={(text, target) => { applyLink(view(), linkWindow.range, text, target, true); setLinkWindow(null); }}
          onRemove={() => { removeLink(view(), linkWindow.range, ""); setLinkWindow(null); }}
          onCancel={() => { setLinkWindow(null); view().focus(); }} />
      : <LinkWindow start={linkWindow.start} findClips={props.findClips}
          onApply={(text, target) => { applyLink(view(), linkWindow.range, text, target); setLinkWindow(null); }}
          onRemove={() => { removeLink(view(), linkWindow.range, linkWindow.start.text); setLinkWindow(null); }}
          onCancel={() => { setLinkWindow(null); view().focus(); }} />)}
  </div>;
});
