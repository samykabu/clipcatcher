// Windows of the reader that can open from anywhere (a button, a menu, the palette): "Follow a feed",
// the command palette and the quick switcher. They live in one small root of their own, so no page has
// to be on screen for them.
import { useEffect, useState, useSyncExternalStore } from "react";
import type { ComponentType } from "react";
import { createRoot } from "react-dom/client";
import { feeds as feedsApi, isCommandError, toCommandError } from "../../api/index.ts";
import type { FeedCandidate } from "../../api/index.ts";
import { Button, Dialog, Field, Icon, Spinner, Switch, cx, toast } from "../../ui/index";
import { EVERY, fail, openScope, unfollowQuiet } from "./actions";
import { onReset, openVaultId, useLib } from "./data.ts";

export type Overlay = { type: "addfeed"; url?: string } | { type: "palette"; mode: "cmd" | "go" } | null;
let overlay: Overlay = null;
const listeners = new Set<() => void>();
const extra: Record<string, ComponentType<{ overlay: never; onClose: () => void }>> = {};
/** Another part of the reader adds a window of its own kind. */
export function registerOverlay(type: string, component: ComponentType<{ overlay: never; onClose: () => void }>) { extra[type] = component; }
const always: ComponentType[] = [];
/** Something of the reader that must live as long as the window, whatever page is in front. */
export function mountAlways(component: ComponentType) { always.push(component); mount(); listeners.forEach((fn) => fn()); }
let mounted = false;
function mount() {
  if (mounted || typeof document === "undefined") return;
  mounted = true;
  const host = document.createElement("div");
  host.id = "reader-overlays";
  document.body.appendChild(host);
  createRoot(host).render(<Overlays />);
}
export function setOverlay(next: Overlay) { mount(); overlay = next; listeners.forEach((fn) => fn()); }
onReset(() => { if (overlay) setOverlay(null); });
export const currentOverlay = () => overlay;
export const openAddFeed = (url?: string) => { if (openVaultId()) setOverlay({ type: "addfeed", url }); else toast("Open a vault first."); };

function Overlays() {
  const now = useSyncExternalStore((fn) => { listeners.add(fn); return () => { listeners.delete(fn); }; }, () => overlay, () => overlay);
  const close = () => setOverlay(null);
  const Other = now && now.type !== "addfeed" ? extra[now.type] : undefined;
  return <>{always.map((Part, i) => <Part key={i} />)}
    {now?.type === "addfeed" ? <AddFeed url={now.url} onClose={close} /> : now && Other ? <Other overlay={now as never} onClose={close} /> : null}</>;
}

/* ---------- follow a feed ---------- */
function AddFeed({ url, onClose }: { url?: string; onClose: () => void }) {
  const lib = useLib();
  const [text, setText] = useState(url ?? "");
  const [state, setState] = useState<{ step: "ask" } | { step: "looking"; site: string } | { step: "found"; site: string; found: FeedCandidate[] } | { step: "none"; message: string }>({ step: "ask" });
  const [pick, setPick] = useState(0), [categoryId, setCategoryId] = useState<string>(""), [every, setEvery] = useState(360), [first, setFirst] = useState(false), [busy, setBusy] = useState(false);
  const site = (value: string) => value.trim().replace(/^https?:\/\//i, "").replace(/\/.*$/, "") || "the site";
  const find = async () => {
    const vaultId = openVaultId(), wanted = text.trim();
    if (!vaultId || !wanted) return;
    setState({ step: "looking", site: site(wanted) });
    try {
      const found = await feedsApi.feedFind({ vaultId, url: wanted });
      if (!found.length) setState({ step: "none", message: "No feed was found at that address." });
      else { setState({ step: "found", site: site(wanted), found }); setPick(Math.max(0, found.findIndex((item) => !item.following))); }
    } catch (reason) {
      const error = toCommandError(reason);
      setState({ step: "none", message: error.code === "offline" ? "The app is offline, so it cannot look at the site. Try again when you are connected." : error.message });
    }
  };
  useEffect(() => { if (url) void find(); /* once, for an address handed in */ }, []); // eslint-disable-line react-hooks/exhaustive-deps
  const chosen = state.step === "found" ? state.found[pick] : undefined;
  const follow = async () => {
    const vaultId = openVaultId();
    if (!vaultId || !chosen || chosen.following) return;
    setBusy(true);
    try {
      const feed = await feedsApi.feedFollow({ vaultId, url: chosen.url, ...(chosen.title ? { title: chosen.title } : {}), categoryId: categoryId || null, everyMinutes: every, suggestFirst: first });
      onClose();
      openScope({ kind: "feed", id: feed.id }, { status: "all" });
      toast(<>Following <b dir="auto">{feed.title}</b>. {feed.total ? `${feed.total} ${feed.total === 1 ? "article" : "articles"} came in.` : ""}</>, { undo: () => void unfollowQuiet(feed.id) });
    } catch (reason) { setBusy(false); if (isCommandError(reason) && reason.code === "already_exists") setState({ step: "none", message: "You already follow this feed." }); else fail(reason); }
  };
  return <Dialog title="Follow a feed" onClose={onClose} width={520} footer={<><span className="grow muted">{state.step === "found" ? "You can change all of this later." : ""}</span>
    <Button onClick={onClose}>Cancel</Button><Button kind="primary" disabled={!chosen || chosen.following || busy} onClick={() => void follow()}>Follow</Button></>}>
    <p className="muted">Paste a site or a feed address. ClipCatcher looks for the feeds the site offers.</p>
    <form className="row af-find" onSubmit={(event) => { event.preventDefault(); void find(); }}>
      <Field icon="globe" label="Site or feed address" placeholder="fieldnotes.example" className="grow" autoComplete="off" data-autofocus="" value={text} dir="ltr"
        onChange={(event) => { setText(event.target.value); if (state.step === "none") setState({ step: "ask" }); }} />
      <Button submit kind={state.step === "found" ? "default" : "primary"} disabled={!text.trim() || state.step === "looking"}>Find feeds</Button></form>
    {state.step === "looking" && <div className="af-wait"><Spinner label={`Looking at ${state.site}`} /></div>}
    {state.step === "none" && <p className="af-none" role="alert"><Icon name="warn" />{state.message}</p>}
    {state.step === "found" && <>
      <div className="af-lab" id="af-found">Found {state.found.length === 1 ? "1 feed" : `${state.found.length} feeds`} on {state.site}</div>
      <div role="radiogroup" aria-labelledby="af-found" onKeyDown={(event) => {
        const by = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
        if (!by) return;
        event.preventDefault();
        const next = (pick + by + state.found.length) % state.found.length;
        setPick(next);
        (event.currentTarget.children[next] as HTMLElement | undefined)?.focus();
      }}>{state.found.map((item, i) => <button key={item.url} type="button" className="found" role="radio" aria-checked={pick === i} tabIndex={pick === i ? 0 : -1} onClick={() => setPick(i)}>
        <span className={cx("chk", "round")} aria-hidden="true" data-on={pick === i}><Icon name="check" size={11} /></span>
        <span className="grow"><b dir="auto">{item.title ?? item.url}</b> <span className="muted">{item.following ? "You follow this already" : item.description ?? item.format}</span><br />
          <span className="mono muted" dir="ltr">{item.url.replace(/^https?:\/\//, "")}</span></span></button>)}</div>
      <div className="af-form">
        <label htmlFor="af-cat">Category</label><select className="select" id="af-cat" value={categoryId} onChange={(event) => setCategoryId(event.target.value)}>
          <option value="">No category</option>{(lib.categories ?? []).map((category) => <option key={category.id} value={category.id}>{category.name}</option>)}</select>
        <label htmlFor="af-every">Check every</label><select className="select" id="af-every" value={every} onChange={(event) => setEvery(Number(event.target.value))}>
          {EVERY.map(([minutes, label]) => <option key={minutes} value={minutes}>{label}</option>)}</select>
        <span id="af-first">Suggest first</span><span className="row"><Switch label="Suggest its articles first" on={first} onChange={setFirst} /><span className="muted">Its articles come first in Read next</span></span>
      </div></>}
  </Dialog>;
}
