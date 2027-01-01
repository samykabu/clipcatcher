// Notes that another program puts into a protected folder, while they are encrypted: the card, the rows in
// the folder's page, the mark in the sidebar, the entry of the status bar and the lock screen all read the
// last `folder-arrivals` event of each folder from here. Names are kept in memory only, and dropped whenever
// the session changes. `<Arrivals/>` is mounted once, while a vault is open.
import { useEffect, useLayoutEffect, useRef, useSyncExternalStore, type ReactNode } from "react";
import { clips, folders, type FolderArrivals } from "../../api/index";
import { Button, Icon, IconButton, dismissToast, say, toast, toastShown, type TreeNode } from "../../ui/index";
import { problem as failed, useEvent } from "../settings/shared";
import { openClip, openLibrary } from "./actions";
import { appSettingsNow, useVault } from "./vault";
import { arrivalWords, heldWhy, noteName } from "./arrivalWords";
import { leaf } from "./words";

const ONE = 5_000, MANY = 12_000;

let held = new Map<string, FolderArrivals>();
const listeners = new Set<() => void>();
const subscribe = (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn); }; };
const put = (path: string, next: FolderArrivals | null) => {
  held = new Map(held);
  if (next) held.set(path, next); else held.delete(path);
  listeners.forEach((fn) => fn());
};
const now = () => held;
export const useArrivals = () => useSyncExternalStore(subscribe, now, now);
export const arrivalsOf = (path: string) => held.get(path);

const cards = new Map<string, number>(), ends = new Map<string, ReturnType<typeof setTimeout>>();
/** The lock screens on show: they tell it themselves, so no card does. */
const gates = new Set<string>();

function drop() {
  ends.forEach(clearTimeout);
  ends.clear();
  cards.forEach(dismissToast);
  cards.clear();
  held = new Map();
  listeners.forEach((fn) => fn());
}

function take(event: FolderArrivals) {
  const { path, phase } = event, before = held.get(path), started = before?.phase !== "working";
  clearTimeout(ends.get(path));
  ends.delete(path);
  if (phase === "idle") { put(path, null); close(path); return; }
  put(path, event);
  const wanted = phase === "held" || appSettingsNow().arrivalNotices !== false;
  const card = cards.get(path), shown = card !== undefined && toastShown(card);
  // Closed by hand while it runs: nothing more is said of this work, unless a note could not be encrypted.
  const hidden = card !== undefined && !shown && !started && phase !== "held";
  if (!wanted) close(path);
  if (wanted && !shown && !hidden && !gates.has(path)) cards.set(path, toast(<Card path={path}/>, { sticky: true }));
  if (phase !== "working") {
    const words = arrivalWords(event);
    if (wanted) say(`${words.title}. ${words.text}`.trim());
  } else if (started && wanted) say(arrivalWords(event).title);
  if (phase === "done") {
    const at = setTimeout(() => { if (held.get(path) === event) put(path, null); close(path); }, event.total === 1 ? ONE : MANY);
    ends.set(path, at);
  }
}
function close(path: string) {
  const card = cards.get(path);
  if (card !== undefined) dismissToast(card);
  cards.delete(path);
}

/** Opens a note that was just encrypted, or its folder when it cannot be found. */
async function openNote(vaultId: string, path: string, name: string) {
  const file = `clips/${path}/${name}`.toLowerCase(), title = noteName(name);
  const { items } = await clips.clipsPage({ vaultId, query: { folder: path, sort: "new" }, limit: 200 });
  const clip = items.find((item) => item.relativePath.toLowerCase().replace(/\.age$/, "") === file) ?? items.find((item) => item.title === title);
  if (clip) openClip(clip.id); else openLibrary({ folder: path });
}

function Card({ path }: { path: string }) {
  const event = useArrivals().get(path), { vaultId } = useVault();
  const last = useRef(event);
  if (event) last.current = event;
  const live = last.current;
  if (!live) return null;
  const words = arrivalWords(live), working = live.phase === "working", one = live.total === 1 && live.phase !== "held" && !live.locked;
  const mark = working ? <span className="spin"/> : <span className={live.phase === "held" ? "arr-held" : "arr-ok"}><Icon name={live.phase === "held" ? "later" : "shield"}/></span>;
  const first = live.items[0], hide = <IconButton icon="x" label={working ? "Hide" : "Close"} onClick={() => { const card = cards.get(path); if (card !== undefined) dismissToast(card); }}/>;
  const status = () => void import("./Protection").then((part) => { if (vaultId) part.showProtection({ vaultId, path }); });
  if (one && first) return <div className="toast"><>{mark}<span className="msg"><b><bdi>{noteName(first.keptAs ?? first.path)}</bdi></b> {working ? "is being encrypted…" : <>is encrypted in <bdi>{leaf(path)}</bdi>.</>}</span>
    {!working && vaultId && <Button size="sm" kind="quiet" onClick={() => { close(path); void openNote(vaultId, path, first.keptAs ?? first.path).catch(failed); }}>Open</Button>}{hide}</></div>;
  return <section className="toast big" aria-label={words.title}><div className="row">{mark}<b className="grow">{words.title}</b>{hide}</div>
    {working && <progress className="arr-bar" value={live.done} max={Math.max(1, live.total)} aria-label="Encryption progress"/>}
    <div className="row arr-sub"><span className="grow"><Text event={live}/></span>
      {live.phase === "held" ? <Button size="sm" onClick={retry}>Try now</Button> : !working && !live.locked && <Button size="sm" onClick={status}>Details</Button>}</div></section>;
}
/** The words under the title, with the name of a note set apart. */
function Text({ event }: { event: FolderArrivals }): ReactNode {
  const first = event.phase === "held" ? event.items.find((item) => item.state === "held") : undefined;
  return first ? <><b><bdi>{noteName(first.path)}</bdi></b> {heldWhy(first.reason)}</> : arrivalWords(event).text;
}
export const retry = () => void folders.folderArrivalsRetry().catch(failed);

/** Listens while a vault is open. */
export function Arrivals() {
  const { vaultId } = useVault();
  useEvent("folder-arrivals", (event) => { if (event.vaultId === vaultId) take(event); });
  // Names of notes do not outlive the key of their folder.
  useEvent("session-changed", drop);
  useEffect(() => drop, [vaultId]);
  return null;
}

const STATE = { done: "Encrypted", working: "Encrypting", next: "Next", held: "Waiting" } as const;
/** What happens to each new note of this folder, above its clips. */
export function ArrivalRows({ path }: { path: string }) {
  const all = useArrivals();
  const event = [...all.values()].find((item) => !item.locked && (path === item.path || path.startsWith(item.path + "/")));
  const below = event && (path === event.path ? "" : path.slice(event.path.length + 1) + "/");
  const items = event?.items.filter((item) => item.path.startsWith(below!)) ?? [];
  if (!event || !items.length) return null;
  const more = path === event.path ? event.total - items.length : 0;
  return <div className="arr-list" role="list" aria-label="New notes in this folder">{items.map((item) => <div key={item.path} role="listitem" className={"arr-row " + item.state}>
    <span className="arr-ic">{item.state === "working" ? <span className="spin"/> : <Icon name={item.state === "done" ? "shield" : item.state === "held" ? "later" : "file"}/>}</span>
    <b><bdi>{noteName(item.keptAs ?? item.path)}</bdi></b>
    <span className="arr-st">{item.state === "done" && item.keptAs ? "Encrypted, name was taken" : item.state === "held" && item.reason === "in_use" ? "In use. Trying again" : STATE[item.state]}</span></div>)}
    {more > 0 && <div className="arr-row next" role="listitem"><span className="arr-ic"/><span>and {more.toLocaleString("en")} more</span></div>}</div>;
}

/** What the folder's row in the sidebar says instead of its number. */
export function arrivalMark(event: FolderArrivals | undefined): Pick<TreeNode, "count" | "extra"> | null {
  if (!event) return null;
  if (event.phase === "working") return { count: arrivalWords(event).percent + "%" };
  return { extra: <span className={event.phase === "held" ? "arr-held" : "arr-ok"} data-tip={arrivalWords(event).title}><Icon name={event.phase === "held" ? "later" : "check"} size={13}/></span> };
}

export function ArrivalsStatus() {
  const all = useArrivals(), { vaultId } = useVault();
  const event = [...all.values()].find((item) => item.phase === "working") ?? [...all.values()].find((item) => item.phase === "held");
  if (!event || !vaultId) return null;
  const words = arrivalWords(event);
  return <button type="button" className={"si arr-si" + (event.phase === "held" ? " arr-held" : "")} data-tip="Show protection status"
    onClick={() => event.locked ? openLibrary({ folder: event.path }) : void import("./Protection").then((part) => part.showProtection({ vaultId, path: event.path }))}>
    {event.phase === "working" ? <span className="spin"/> : <Icon name="later" size={14}/>}<span>{words.brief}</span></button>;
}

/** On the lock screen of a folder: numbers, never a name. `waiting`: notes that were encrypted before. */
export function GateArrivals({ path, waiting }: { path: string; waiting: number }) {
  const event = useArrivals().get(path);
  useLayoutEffect(() => { gates.add(path); close(path); return () => { gates.delete(path); }; }, [path]);
  if (event?.locked && event.phase === "working") return <div className="arr-live" role="status"><div className="row"><span className="spin"/><b>{arrivalWords(event).title}</b></div>
    <progress className="arr-bar" value={event.done} max={Math.max(1, event.total)} aria-label="Encryption progress"/></div>;
  const ready = Math.max(waiting, event?.locked ? event.done : 0), stuck = event?.locked ? event.held : 0;
  return <>{ready > 0 && <div className="pref-note ok" role="status"><Icon name="shield"/><span><b>{ready.toLocaleString("en")} new {ready === 1 ? "note is" : "notes are"} encrypted.</b> Unlock to read {ready === 1 ? "it" : "them"}.</span></div>}
    {stuck > 0 && <div className="pref-note warn" role="status"><Icon name="warn"/><span><b>{stuck.toLocaleString("en")} {stuck === 1 ? "note is" : "notes are"} still readable.</b> ClipCatcher keeps trying. Unlocking the folder can help.</span></div>}</>;
}
