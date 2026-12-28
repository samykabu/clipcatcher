// The command palette (every command of the app and of the plugins, from the shell's registry) and the
// quick switcher (go to a folder, clip, view, canvas, note, feed or article). One window, two modes; Tab
// goes from one to the other.
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { search as searchApi } from "../../api/index.ts";
import type { SwitcherItem, SwitcherKind } from "../../api/index.ts";
import { keysOf, listCommands, pages, pretty, shell, subscribeCommands } from "../../shell/index";
import type { Command } from "../../shell/index";
import { Dialog, Icon, Keys, cx, toast } from "../../ui/index";
import type { IconName } from "../../ui/index";
import { ARTICLE, CLIP, openScope } from "../feeds/actions";
import { openVaultId } from "../feeds/data.ts";
import { KIND_NAMES, KIND_ORDER, hitRange, score } from "./model.ts";

interface Entry { key: string; group: string; name: string; icon: IconName; hint: string; keys?: string; rtl?: boolean; run: (newTab: boolean) => void }

const GROUP_ICON: Record<string, IconName> = { Feeds: "feed", Clips: "clip", Canvas: "canvas", Window: "sideL", "Tabs and panes": "split", Settings: "settings", Vaults: "vault", "Go to": "arrow", Search: "search", General: "cmd" };
const KIND_ICON: Record<SwitcherKind, IconName> = { folder: "folder", clip: "clip", view: "cards", canvas: "canvas", note: "file", feed: "feed", article: "file" };
/** The page that shows each kind of thing. Parts that are not in this build are said so, not opened. */
const TARGET: Record<SwitcherKind, (id: string) => [string, Record<string, unknown>]> = {
  clip: (id) => [CLIP, { id }], article: (id) => [ARTICLE, { id }], folder: (id) => ["clips.library", { folder: id }], view: (id) => ["clips.library", { view: id }],
  canvas: (id) => ["canvas.canvas", { id }], note: (id) => ["clips.note", { id }], feed: (id) => ["", { id }] };
export function openThing(kind: SwitcherKind, id: string, newTab = false) {
  if (kind === "feed") { openScope({ kind: "feed", id }, { status: "all" }, { newTab }); return; }
  const [view, params] = TARGET[kind](id);
  if (!pages.get(view)) { toast(`${KIND_NAMES[kind]} cannot be opened in this build yet.`); return; }
  shell.open(view, params, { newTab });
}

/** Groups in the order of the design; plugins and anything new come after. */
const GROUP_ORDER = ["Clips", "Canvas", "Feeds", "Go to", "Window", "Tabs and panes", "Settings", "Vaults"];
const groupRank = (group: string) => { const at = GROUP_ORDER.indexOf(group); return at >= 0 ? at : group.endsWith(" plugin") ? 100 : 50; };
/** A command that a plugin offers: the plugins part registers it as "plugins.<plugin>.<command>" under the plugin's name. */
const groupOf = (command: Command) => { const group = command.group ?? "General"; return /^plugins\.[^.]+\..+/.test(command.id) && !group.endsWith(" plugin") ? group + " plugin" : group; };
function commandEntries(commands: Command[]): Entry[] {
  return [...commands].sort((a, b) => groupRank(groupOf(a)) - groupRank(groupOf(b))).filter((command) => !command.hidden && command.when?.() !== false).map((command) => {
    const group = groupOf(command), keys = keysOf(command)[0];
    return { key: command.id, group, name: command.title, icon: command.icon ?? GROUP_ICON[group] ?? (group.endsWith(" plugin") ? "plug" : "cmd"), hint: "", keys: keys ? pretty(keys) : undefined, run: () => command.run() };
  });
}
const thingEntry = (item: SwitcherItem, group?: string): Entry => ({ key: item.kind + ":" + item.id, group: group ?? KIND_NAMES[item.kind], name: item.title, icon: KIND_ICON[item.kind], hint: item.kind === "folder" || item.kind === "clip" ? item.detail.split("/").join(" / ") : item.detail, rtl: item.rtl,
  run: (newTab) => openThing(item.kind, item.id, newTab) });

export function Palette({ overlay, onClose }: { overlay: { type: "palette"; mode: "cmd" | "go" }; onClose: () => void }) {
  const [mode, setMode] = useState(overlay.mode);
  useEffect(() => { setMode(overlay.mode); }, [overlay]);
  const [text, setText] = useState(""), [at, setAt] = useState(0);
  const commands = useSyncExternalStore(subscribeCommands, listCommands, listCommands);
  const [things, setThings] = useState<{ text: string; items: SwitcherItem[] } | null>(null), [problem, setProblem] = useState<string | null>(null);
  const list = useRef<HTMLDivElement>(null), input = useRef<HTMLInputElement>(null);
  const typed = text.trim();

  useEffect(() => {
    if (mode !== "go") return;
    const vaultId = openVaultId();
    if (!vaultId) { setThings({ text: typed, items: [] }); setProblem("Open a vault to go to its clips and feeds."); return; }
    let current = true;
    const timer = setTimeout(() => void searchApi.switcherFind({ vaultId, text: typed, limit: 40 }).then((items) => { if (current) { setThings({ text: typed, items }); setProblem(null); } },
      () => { if (current) { setThings({ text: typed, items: [] }); setProblem("The list could not be read. Try again."); } }), typed ? 90 : 0);
    return () => { current = false; clearTimeout(timer); };
  }, [mode, typed]);

  const entries = useMemo<Entry[]>(() => {
    if (mode === "cmd") {
      const all = commandEntries(commands);
      if (!typed) return all;
      return all.map((entry) => [entry, Math.max(score(entry.name, typed), score(entry.group + " " + entry.name, typed) - 30)] as const).filter(([, points]) => points >= 0).sort((a, b) => b[1] - a[1]).slice(0, 60).map(([entry]) => entry);
    }
    const items = things?.text === typed ? things.items : [];
    if (!typed) return items.map((item) => thingEntry(item, "Recent"));
    return [...items].sort((a, b) => KIND_ORDER.indexOf(a.kind) - KIND_ORDER.indexOf(b.kind)).map((item) => thingEntry(item));
  }, [mode, commands, typed, things]);
  const index = Math.max(0, Math.min(at, entries.length - 1));
  useEffect(() => { setAt(0); }, [mode, typed]);
  useEffect(() => { list.current?.querySelector(`#pal-${index}`)?.scrollIntoView({ block: "nearest" }); }, [index, entries]);

  const run = (entry: Entry | undefined, newTab = false) => { if (!entry) return; onClose(); entry.run(newTab); };
  const flip = () => { setMode(mode === "cmd" ? "go" : "cmd"); input.current?.focus(); };
  const waiting = mode === "go" && (!things || things.text !== typed) && !entries.length;
  const grouped = mode === "go" || !typed;
  let group = "";
  return <Dialog title={mode === "cmd" ? "Command palette" : "Quick switcher"} onClose={onClose} top easy hideTitle className="palette" width={640}>
    <div className="pal-in"><Icon name={mode === "cmd" ? "cmd" : "search"} size={18} />
      <input ref={input} data-autofocus="" role="combobox" aria-expanded="true" aria-controls="pallist" aria-autocomplete="list" aria-activedescendant={entries.length ? `pal-${index}` : undefined} value={text} dir="auto" autoComplete="off" spellCheck={false}
        placeholder={mode === "cmd" ? "Type a command" : "Go to a clip, folder, canvas, feed or article"} aria-label={mode === "cmd" ? "Command" : "Go to"} onChange={(event) => setText(event.target.value)}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing) return;
          const move = (to: number) => { event.preventDefault(); setAt((to + entries.length) % Math.max(1, entries.length)); };
          if (event.key === "ArrowDown") move(index + 1); else if (event.key === "ArrowUp") move(index - 1);
          else if (event.key === "Home" && !text) move(0); else if (event.key === "End" && !text) move(entries.length - 1);
          else if (event.key === "PageDown") move(Math.min(entries.length - 1, index + 8)); else if (event.key === "PageUp") move(Math.max(0, index - 8));
          else if (event.key === "Enter") { event.preventDefault(); run(entries[index], event.ctrlKey || event.metaKey); }
          else if (event.key === "Tab" && !event.shiftKey) { event.preventDefault(); flip(); }
          else if ((event.ctrlKey || event.metaKey) && (event.key.toLowerCase() === "p" || event.key.toLowerCase() === "o")) {
            event.preventDefault(); event.stopPropagation();
            const want = event.key.toLowerCase() === "p" ? "cmd" : "go";
            if (want === mode) onClose(); else setMode(want);
          }
        }} />
      <div className="seg" role="group" aria-label="Mode"><button type="button" aria-pressed={mode === "cmd"} tabIndex={-1} onClick={() => { setMode("cmd"); input.current?.focus(); }}>Commands</button>
        <button type="button" aria-pressed={mode === "go"} tabIndex={-1} onClick={() => { setMode("go"); input.current?.focus(); }}>Go to</button></div></div>
    <div className="pal-list" id="pallist" ref={list} role="listbox" aria-label={mode === "cmd" ? "Commands" : "Places"}>
      {entries.length ? entries.map((entry, i) => {
        const head = grouped && entry.group !== group ? (group = entry.group) : null, range = hitRange(entry.name, typed);
        return <div key={entry.key} role="presentation">{head && <div className="pal-g" role="presentation">{head}</div>}
          <div className="pal-i" role="option" id={`pal-${i}`} aria-selected={i === index} onMouseMove={() => { if (i !== index) setAt(i); }} onClick={(event) => run(entry, event.ctrlKey || event.metaKey)}>
            <Icon name={entry.icon} /><span className="pn" dir="auto">{range ? <>{entry.name.slice(0, range[0])}<b>{entry.name.slice(range[0], range[1])}</b>{entry.name.slice(range[1])}</> : entry.name}</span>
            {!grouped && mode === "cmd" && <span className="ph">{entry.group}</span>}
            <span className={cx("ph", entry.keys && "keys")} dir="auto">{entry.keys ? <Keys keys={entry.keys} /> : entry.hint}</span></div></div>;
      }) : <div className="empty-s pal-none" role="status">{waiting ? "Looking…" : problem ?? (mode === "cmd" ? "Nothing matches. Try another word, or press Tab to look for a clip instead." : typed ? "Nothing matches. Press Tab to look for a command instead."
        : "Nothing opened yet. Type a name to go to it.")}</div>}</div>
    <div className="pal-f"><span><kbd>↑</kbd> <kbd>↓</kbd> move</span><span><kbd>Enter</kbd> {mode === "cmd" ? "run" : "open"}</span><span><kbd>Tab</kbd> {mode === "cmd" ? "go to a clip or folder" : "commands"}</span><span><kbd>Esc</kbd> close</span>
      <span className="grow end"><kbd>Ctrl+P</kbd> commands <kbd>Ctrl+O</kbd> go to</span></div>
  </Dialog>;
}
