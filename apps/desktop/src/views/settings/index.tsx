import { startSession } from "../../api/client";
import { acceptAnswer, acceptSession, getSession, subscribeSession } from "../../api/session";
import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { app, isCommandError, listen, lock, vaults, type Session, type VaultSummary } from "../../api/index";
import { flushLayout, flushPending, markDiscard, registerCommand, unmarkDiscard, ribbonActions, setShellStore, setTheme, setThemeKeeper, setVaultSlot, Shell, shell, statusItems, type VaultInfo } from "../../shell/index";
import { Button, confirm, Dialog, endDrag, ErrorState, Icon, Layer, resetOverlays, Spinner, toast, vaultLook, type MenuItem } from "../../ui/index";
import { Setup } from "../setup";
import { ObsidianHost } from "../obsidian";
import { Locked, Locking, state, Vaults, Waiting } from "../vaults";
import { forgetOldLayouts, vaultLayoutStore } from "../vaults/layoutStore";
import { StatusEntry, VaultStatus } from "../vaults/Status";
import { HelloOffer } from "./HelloOffer";
import { Settings, type Section } from "./Settings";
import { problem, useEvent, useLoad } from "./shared";
import { installUpdate, newsSince, RELEASES, setUnsavedAsker, UpdateHost, WhatsNew } from "../update";
import type { Release } from "../update/notes.ts";
import "./settings.css";

/** A section of Settings, "catalog" (the plugin catalog inside Plugins), or one of the vault's own windows. */
type WindowName = Section | "catalog" | "manage" | "waiting";
let display: ((name: WindowName) => void) | undefined;
export function openSettings(name: WindowName = "general") { display?.(name); }

// A vault's tabs are kept in its own database, not in the web view's storage.
setShellStore(vaultLayoutStore);

/* The vault in view, for the frame (switcher, status bar, what the layout is kept under). A small store: the
   frame draws again when the name, the path or the state of the vault changes, without the gate drawing it. */
const inView = { value: null as VaultInfo | null, menu: (): MenuItem[] => [], listeners: new Set<() => void>() };
const subscribeVault = (fn: () => void) => { inView.listeners.add(fn); return () => { inView.listeners.delete(fn); }; };
const vaultNow = () => inView.value;
const frameSlot = { useVault: () => useSyncExternalStore(subscribeVault, vaultNow, vaultNow), menu: () => inView.menu(), status: StatusEntry };

/** The status bar says whether a browser is connected and leads to its settings. */
function BrowserStatus() {
  const [connected, set] = useState<boolean>();
  useEffect(() => {
    let live = true;
    const read = () => { app.browserConnections().then(list => { if (live) set(list.some(b => b.connected)); }, () => {}); };
    read();
    return () => { live = false; };
  }, []);
  useEvent("browser-changed", e => set(e.connections.some(b => b.connected)));
  if (connected === undefined) return null;
  return <button type="button" className="si" data-tip="Browser settings" onClick={() => openSettings("browser")}><Icon name="globe" size={14}/>{connected ? "Browser connected" : "Browser not connected"}</button>;
}
statusItems.add({ id: "settings.browser", order: 40, side: "right", component: BrowserStatus });

/**
 * Drafts of open edits, canvas changes that wait, and the tabs: all of it goes into the open vault now.
 * `last`: the vault closes after this. `anyway`: it closes whatever the answer. True when nothing is left
 * unwritten; the tabs do not count, a layout that could not be kept loses no work.
 */
const writeUnsaved = (last = false, anyway = false): Promise<boolean> => Promise.all([flushPending(last, anyway), flushLayout().catch(() => {})]).then(([clean]) => clean);
/**
 * How long a lock or switch by hand waits for the save it makes before it asks the app. That save is a
 * courtesy (the tabs and what waits go in while nothing is closing yet); the one that counts is the app's
 * own question right before the vault closes, which has its own limits and its own answer for a write
 * that still runs. A write that never comes back must not keep the window from ever asking.
 */
const FIRST_SAVE_MS = 3000;
/** Resolves when the work has ended, either way, or after `ms`. */
const within = (work: Promise<unknown>, ms: number): Promise<void> => new Promise(done => {
  const timer = setTimeout(done, ms);
  const over = () => { clearTimeout(timer); done(); };
  work.then(over, over);
});

/**
 * While the app closes the vault the window takes no input: what would be typed now could not be written
 * any more. It lasts exactly as long as the closing, which the app names with a token: until the session
 * changes (lock screen, other vault), or until the app says that this closing has ended without one
 * (`flush-end`: it was held up, refused, or failed). No clock gives the old editor back. Only as a last
 * resort, after a long time without either word, the window asks the app whether that closing still runs.
 * While it does (a switch whose old vault is slow to let go), the app refuses every write, so the window
 * stays as it is and asks again later. When the app says the closing is over, the window shows what the
 * app says the session is now: still the open one, and editing is safe again, because drafts are written
 * as before; or another one (locked, another vault), whose word was lost on the way and is taken now as
 * if it had come.
 */
const LAST_RESORT_MS = 30_000;
/** How often a window that waits for the app's word between two sessions asks for it. */
const ASK_AGAIN_MS = 3000;
/** The vault locks by itself and cannot finish yet: a file is still being written. "locked" follows. */
const isLocking = (s?: Session | null) => s?.state === "unavailable" && s.problem?.code === "vault_busy";
let closing: number | null = null, lastResort: ReturnType<typeof setTimeout> | undefined;
function thaw(token?: number) {
  if (token !== undefined && token !== closing) return;
  clearTimeout(lastResort);
  closing = null;
  document.body.inert = false;
  // A notice that opened while nothing could take the focus gets it now, on its safe choice.
  const front = [...document.querySelectorAll("[role=dialog]")].at(-1);
  if (front && !front.contains(document.activeElement)) front.querySelector<HTMLElement>("[data-autofocus]")?.focus();
}
function freeze(token: number) {
  clearTimeout(lastResort);
  closing = token;
  document.body.inert = true;
  const before = getSession();
  const wait = () => {
    lastResort = setTimeout(() => {
      void lock.flushState({ token }).then(async app => {
        if (closing !== token) return;
        if (!app.closing) {
          const now = await vaults.sessionGet();
          if (closing !== token) return;
          // "switching": a closing still runs after all (another one, or the last turns of this one, past
          // the window's part). Nothing is concluded from it: the window stays as it is and asks again.
          if (now.state === "switching" && before?.state !== "switching") { wait(); return; }
          // The session changed and the window never heard: it is shown now, which also ends the freeze.
          if (!(now.state === "open" && now.generation === before?.generation)) acceptSession(now);
          // Nothing is closing, and the window shows the session the app has.
          if (closing === token) thaw(token);
          return;
        }
        wait();
      }).catch(() => { if (closing === token) wait(); });
    }, LAST_RESORT_MS);
  };
  wait();
}

export function VaultWindow({ children }: { children?: ReactNode }) {
  const data = useLoad(async () => {
    // Release notes never stop the window from starting.
    const [info, session, listed, prefs, told] = await Promise.all([app.appInfo(), vaults.sessionGet(), vaults.vaultsList(), app.appSettingsGet(), app.whatsNew().catch(() => null)]);
    return { info, session, listed, prefs, told };
  });
  const [panel, show] = useState<WindowName>();
  const [session, update] = useState<Session>();
  const [listed, list] = useState<VaultSummary[]>([]);
  const [first, setup] = useState(false);
  const [busy, ask] = useState<{ blockers: string[]; vault: VaultSummary; locking: boolean; discard: boolean }>();
  /** A Quit, lock or switch the person asked for was held: something could not be written into the vault. */
  const [stuck, hold] = useState<{ what: "quit"; slow?: boolean } | { what: "update" } | { what: "lock" | "switch"; vault: VaultSummary; whenBusy: "ask" | "wait" | "stop"; discard: boolean }>();
  /** "What's new": the versions to tell about at this start, until the person has seen them. */
  const [news, tell] = useState<Release[]>();
  const [working, wait] = useState(false);
  const [candidate, offer] = useState<string>();
  const startup = useRef<number | null>();
  const active = useRef<Session>();
  const holding = useRef(false);
  const begun = useRef(false);
  function accept(s: Session, changed = true) {
    const old = active.current;
    // Only the first settled session can prompt. A later vault switch may also pass through opening.
    if (startup.current === undefined && s.state !== "opening") startup.current = s.state === "locked" ? s.generation : null;
    // The app says every second that the vault is still locking. Nothing of the vault is on the screen, so
    // nothing needs to be kept from typing; and nothing new is shown, said or asked for the same words.
    if (isLocking(s)) thaw();
    if (!changed && isLocking(s) && isLocking(old) && s.problem?.message === old?.problem?.message) { active.current = s; return; }
    if (changed) {
      thaw();
      hold(undefined);
      endDrag();
      window.getSelection()?.removeAllRanges();
      resetOverlays();
      ask(undefined);
      show(s.state === "open" && (s.vault?.waiting || old?.state === "locked" && old.vault?.waiting) ? "waiting" : undefined);
    }
    if ((s.state === "locked" || s.state === "unavailable") && !holding.current) setup(false);
    // No vault is open: what an older build kept of any vault in the web view has no vault to move into, and goes.
    if (s.state !== "open") forgetOldLayouts();
    active.current = s;
    update(s);
    // The session knows its own vault best; the list catches up for the others.
    const fresh = s.vault;
    if (fresh) list(prior => prior.map(v => v.id === fresh.id ? fresh : v));
    void vaults.vaultsList().then(next => { if (active.current === s) list(next); }, () => {});
  }
  useLayoutEffect(() => {
    startSession();
    const now = getSession();
    if (now) accept(now);
    return subscribeSession(accept);
  }, []);
  // Between two sessions (the vault is locking by itself, or one closes and the next opens) the window waits
  // for the app's word. Should that word get lost, the window asks, slowly, and takes any other answer.
  const between = isLocking(session) || session?.state === "switching";
  useEffect(() => {
    if (!between) return;
    const timer = setInterval(() => {
      void vaults.sessionGet().then(now => {
        const shown = active.current;
        if (shown && (now.state !== shown.state || now.generation !== shown.generation || now.vault?.id !== shown.vault?.id)) acceptAnswer(now);
      }, () => {});
    }, ASK_AGAIN_MS);
    return () => clearInterval(timer);
  }, [between]);
  useEvent("vaults-changed", e => list(e.vaults));
  // What the computer can do may change while the app runs: a PIN set up in Windows brings Windows Hello.
  // The window asks again when the person comes back to it.
  useEffect(() => {
    const again = () => { void app.appInfo().then(info => data.set(now => now && { ...now, info }), () => {}); };
    window.addEventListener("focus", again);
    return () => window.removeEventListener("focus", again);
  }, []);
  useEvent("open-request", e => { if (e.view === "settings" && active.current?.state === "open") show("general"); });
  useEvent("lock-soon", e => { if (e.vaultId === active.current?.vault?.id) { void writeUnsaved(); toast("Locking in " + e.seconds + " seconds."); } });
  // The app is about to close the vault (lock by any path, switch, quit, window close, restart): what is
  // unsaved is written into it first. The app hears twice: at once that the window is alive and writes,
  // and at the end whether everything is written. It waits for the writing itself, for a long time when
  // the person asked for the closing; a window it hears nothing of is taken for gone after a short time.
  useEffect(() => {
    let live = true;
    /** The last writes that still run, by the token of their closing. True: a Quit the person asked for. */
    const writing = new Map<number, boolean>();
    const stop = listen("flush-now", e => {
      const reason = e.reason ?? "restart";
      // Hiding the window closes nothing, and a Windows shutdown may not happen: written, not frozen.
      const closes = reason !== "hide" && reason !== "shutdown";
      // Editing stops first, so nothing is typed behind the last write.
      if (closes && e.token) freeze(e.token);
      // Quit and closing the window come from outside the window's own commands: it says so itself.
      const quit = !e.anyway && (reason === "quit" || reason === "close");
      if (e.token) {
        writing.set(e.token, quit);
        void lock.flushDone({ token: e.token, writing: true }).catch(() => {});
      }
      // `anyway`: the vault closes whatever the answer, so edits the person marked for discard are
      // dropped also while something else is unwritten.
      void writeUnsaved(reason !== "hide", e.anyway === true).then(clean => {
        // The answer says whether anything is still unwritten: the app keeps the vault open for a Quit,
        // lock or switch the person asked for.
        if (e.token) {
          writing.delete(e.token);
          void lock.flushDone({ token: e.token, unsaved: !clean }).catch(() => {});
        }
        if (!clean && quit) hold({ what: "quit" });
      });
    });
    const ended = listen("flush-end", e => {
      // The app stopped waiting for a write that still runs, and did not quit.
      if (writing.get(e.token)) hold({ what: "quit", slow: true });
      thaw(e.token);
    });
    // Once the window hears the question, the app may ask it.
    stop.then(() => { if (live) void lock.flushDone({}).catch(() => {}); }, () => {});
    return () => { live = false; void stop.then(off => off(), () => {}); void ended.then(off => off(), () => {}); };
  }, []);
  // The theme chosen with the ribbon's button or the palette is the app's setting, so Settings shows it and the next start keeps it.
  useEffect(() => { setThemeKeeper(theme => { void app.appSettingsSet({ change: { theme } }).catch(problem); }); return () => setThemeKeeper(null); }, []);
  useEffect(() => {
    // Once: what was read at the start is old by the time the window comes back to the front and only
    // `info` is read again. Taking it again would show the vault as it was then, such as locked.
    if (!data.value || begun.current) return;
    begun.current = true;
    const { prefs, listed, session } = data.value;
    setTheme(prefs.theme);
    list(listed);
    if (!active.current) acceptSession(session);
    setup(active.current?.state === "none" && !listed.length);
    const { told } = data.value;
    if (told && told.since !== null) {
      const releases = newsSince(RELEASES, told.since, told.current);
      // A newer version without notes has nothing to show: it counts as seen.
      if (releases.length) tell(releases); else void app.whatsNewSeen().catch(() => {});
    }
  }, [data.value]);
  // "Restart to update" was held because something could not be written: the same question as for Quit.
  useEffect(() => { setUnsavedAsker(() => hold({ what: "update" })); return () => setUnsavedAsker(undefined); }, []);
  const vault = listed.find(v => v.id === session?.vault?.id) ?? session?.vault;
  const info = data.value?.info;
  const features = info?.features;
  const close = () => show(undefined);
  const manage = () => show("manage");
  /** `discard`: the person already said "discard" for this lock or switch, before work that was still running held it up. */
  async function open(target: VaultSummary, locking = false, whenBusy: "ask" | "wait" | "stop" = "ask", discard = false, unsaved: "ask" | "close" = "ask") {
    if (working) return;
    wait(true);
    const before = active.current;
    try {
      const edits = shell.unsaved();
      if (whenBusy === "ask" && edits.length && !discard) {
        if (!await confirm({ title: "Discard unsaved edits?",
          body: "Stay to save your work. Continuing will discard unsaved changes.", danger: true, action: locking ? "Discard and lock" : "Discard and switch" })) return;
        if (active.current !== before) return;
        discard = true;
      }
      if (active.current !== before) return;
      // The person's word counts when the vault really closes: the app asks the window to write a last
      // time right before that, and only there the marked edits are dropped instead of written. A lock
      // that is held up or given up drops nothing.
      if (discard) markDiscard();
      // The tabs are kept inside the vault, and so is everything that still waits to be written
      // (canvas changes): it goes in while the vault is open.
      await within(writeUnsaved(), FIRST_SAVE_MS);
      if (active.current !== before) return;
      ask(undefined);
      const next = await (locking ? lock.vaultLock : vaults.vaultOpen)({ vaultId: target.id, whenBusy, unsaved });
      acceptSession(next);
    } catch (e) {
      // Something could not be written, and the app kept the vault open: the person decides.
      if (isCommandError(e) && e.code === "vault_busy" && e.detail?.kind === "busy" && e.detail.blockers.includes("unsaved"))
        hold({ what: locking ? "lock" : "switch", vault: target, whenBusy, discard });
      else if (isCommandError(e) && e.code === "vault_busy" && e.detail?.kind === "busy" && e.detail.blockers.length)
        ask({ blockers: e.detail.blockers, vault: target, locking, discard });
      else problem(e);
    // The window is unfrozen by the app's word that the closing ended, not here: another closing may run.
    } finally { unmarkDiscard(); wait(false); }
  }
  /** The held Quit, lock or switch once more: writing again, or closing whatever is unwritten. */
  function again(unsaved: "ask" | "close") {
    const now = stuck;
    hold(undefined);
    if (!now) return;
    if (now.what === "quit") void app.appQuit({ unsaved }).catch(problem);
    else if (now.what === "update") void installUpdate(unsaved);
    else void open(now.vault, now.what === "lock", now.whenBusy, now.discard, unsaved);
  }
  const openRef = useRef(open);
  openRef.current = open;
  const others = listed.filter(v => v.id !== vault?.id).map(v => v.id + "\u0000" + v.name).join("\u0001");
  useLayoutEffect(() => {
    if (!vault || session?.state !== "open" || !features || first) return;
    display = show;
    const me = vault, go = (v: VaultSummary, locking = false) => void openRef.current(v, locking);
    const settings = { id: "settings.open", keys: "Ctrl+,", run: () => openSettings() };
    const shortcuts = { keys: "Ctrl+/", run: () => openSettings("keys") };
    const add = registerCommand;
    const offs = [
      add({ ...settings, title: "Open settings", group: "Settings", icon: "settings" }),
      ribbonActions.add({ ...settings, place: "bottom", order: 90, icon: "settings", label: "Settings" }),
      add({ id: "settings.plugins", title: "Plugins", group: "Settings", icon: "plug", run: () => openSettings("plugins") }),
      add({ id: "settings.editor", title: "Editor and notes", group: "Settings", icon: "edit", run: () => openSettings("editor") }),
      add({ id: "settings.browser", title: "Browser connection", group: "Settings", icon: "globe", run: () => openSettings("browser") }),
      add({ id: "settings.catalog", title: "Browse the plugin catalog", group: "Settings", icon: "plug", run: () => openSettings("catalog") }),
      // The frame's own list of shortcuts gives way to the section of Settings, as in the design.
      add({ ...shortcuts, id: "window.shortcuts", title: "Keyboard shortcuts", group: "Settings", icon: "kbd" }),
      ribbonActions.add({ ...shortcuts, id: "shell.shortcuts", place: "bottom", order: 85, icon: "kbd", label: "Keyboard shortcuts" }),
      ...(features.agentVaultAccess ? [add({ id: "settings.agents", title: "AI agents", group: "Settings", icon: "agent", run: () => openSettings("agents") }),
        ribbonActions.add({ id: "settings.agents", place: "bottom", order: 70, icon: "agent", label: "AI agents", run: () => openSettings("agents") })] : []),
      ...(features.vaults ? [add({ id: "vault.manage", title: "Manage vaults", group: "Vaults", icon: "vault", run: () => openSettings("manage") }),
        ...listed.filter(v => v.id !== me.id).map(v => add({ id: "vault.switch." + v.id, title: `Switch to the ${v.name} vault`, group: "Vaults", icon: "vault", run: () => go(v) }))] : []),
      ...(features.encryption ? [add({ id: "vault.security", title: "Encryption and lock", group: "Vaults", icon: "lock", run: () => openSettings("security") }),
        add({ id: "vault.waiting", title: "Show clips saved while locked", group: "Vaults", icon: "clip", run: () => openSettings("waiting") }),
        ...(me.encryption !== "none" ? [add({ id: "vault.lock", title: `Lock ${me.name} now`, group: "Vaults", icon: "lock", keys: "Ctrl+Shift+L", run: () => go(me, true) })] : [])] : []),
    ];
    return () => { display = undefined; offs.forEach(off => off()); };
  }, [session?.state, vault?.id, vault?.name, vault?.encryption, features, others, first]);
  const workspace = !first && session?.state === "open" && vault || undefined;
  const encrypted = workspace && workspace.encryption !== "none" ? workspace.id : undefined;
  const plain = useRef<string>();
  useEffect(() => {
    if (!workspace || !data.value) return;
    if (encrypted && (plain.current === encrypted || !data.value.listed.some(v => v.id === encrypted))) offer(encrypted);
    plain.current = encrypted ? undefined : workspace.id;
  }, [workspace?.id, encrypted]);
  // What the frame shows of the vault. Set while drawing, so the frame's first paint has it; told to a frame
  // that is already there after the paint.
  const [slotSet] = useState(() => { setVaultSlot(frameSlot); return true; });
  const now: VaultInfo | null = workspace ? { id: workspace.id, name: workspace.name, path: workspace.path, note: state(workspace), brief: vaultLook(workspace).brief, look: vaultLook(workspace).kind } : null;
  const changed = slotSet && JSON.stringify(now) !== JSON.stringify(inView.value);
  if (changed) inView.value = now;
  inView.menu = () => !workspace || !features ? [] : [
    ...(features.vaults ? listed.map(v => ({ label: v.name, checked: v.id === workspace.id, run: () => { if (v.id !== workspace.id) void open(v); } })) : []),
    "-", features.encryption && workspace.encryption !== "none" && { label: "Lock now", icon: "lock", keys: "Ctrl+Shift+L", run: () => void open(workspace, true) },
    features.encryption && { label: "Waiting clips", icon: "clip", run: () => show("waiting") },
    features.encryption && { label: "Encryption and lock", icon: "lock", run: () => show("security") },
    { label: "Vault settings", icon: "settings", run: () => show("general") },
    features.vaults && { label: "Manage vaults", icon: "vault", run: manage }
  ];
  useLayoutEffect(() => { inView.listeners.forEach(fn => fn()); }, [JSON.stringify(now)]);
  if (!info || !features) return data.pending;
  if (!session) return <Spinner/>;
  const actions = { features, listed, open };
  /** The end of first run: this vault opens, and it is not asked again. */
  const begin = async (v: VaultSummary) => {
    const now = await vaults.sessionGet();
    const next = now.state === "open" && now.vault?.id === v.id ? now : await vaults.vaultOpen({ vaultId: v.id });
    await app.appSettingsSet({ change: { setupDone: true } });
    acceptSession(next);
    setup(false);
  };
  return <>
    {workspace ? <div key={workspace.id + ":" + session.generation} className="pref-host">{children ?? <Shell/>}</div> : <Layer/>}
    {first ? <Setup first listed={listed} features={features} hold={on => { holding.current = on; }} finish={begin}/> : session.state === "locked" && vault ? <Locked startup={session.generation === startup.current} offer={offer} key={session.generation} vault={vault} manage={manage} features={features}/>
      : isLocking(session) ? <Locking vault={vault} message={session.problem?.message}/>
      : session.state === "unavailable" || session.state === "none" ? <main className="pref-mat"><ErrorState title="Choose a vault"
        message={session.problem?.message} actions={<Button onClick={manage}>Manage vaults</Button>}/></main>
      : !workspace && <main className="pref-mat"><Spinner label={session.state === "switching" && !session.next ? "Closing vault" : "Opening vault"}/></main>}
    {workspace && <VaultStatus key={workspace.id} vault={workspace} features={features} lockNow={() => void open(workspace, true)} settings={() => show("security")}/>}
    {panel === "manage" ? <Vaults {...actions} close={close}/> : workspace && panel && (panel === "waiting" ?
      <Waiting vaultId={workspace.id} close={close}/> :
      <Settings key={panel} {...actions} initial={panel === "catalog" ? "plugins" : panel} catalog={panel === "catalog"} vault={workspace} info={info} close={close} manage={manage} waiting={() => show("waiting")}/>)}
    {workspace && !(info.setupDone && news?.length) && candidate === workspace.id && features.hello && !workspace.hello && !workspace.deviceUnlock && !panel && !stuck && !busy &&
      <HelloOffer key={"hello:" + workspace.id} vault={workspace} close={() => offer(undefined)}/>}
    {stuck && <Dialog title="Changes could not be saved" onClose={() => hold(undefined)} width={540}>
      <p>{stuck.what === "quit" && stuck.slow ? "Some of your changes are still being written into the vault" : "Some of your changes could not be written into the vault"}. If you {stuck.what === "quit" ? "quit" : stuck.what === "update" ? "update" : stuck.what === "lock" ? "lock the vault" : "switch to the other vault"} now, they are lost.</p>
      <p className="muted">Stay to keep working. ClipCatcher keeps trying to save them.</p>
      <div className="pref-foot"><Button data-autofocus="" onClick={() => hold(undefined)}>Stay</Button>
        <Button onClick={() => again("ask")}>Try again</Button>
        <Button kind="danger" onClick={() => again("close")}>Close anyway</Button></div>
    </Dialog>}
    {features.vaults && <ObsidianHost features={features} listed={listed} open={async v => {
      if (first) return begin(v);
      close();
      await open(v);
    }}/>}
    <UpdateHost corner={!workspace && !first}/>
    {workspace && !panel && !stuck && !busy && info.setupDone && news?.length ? <WhatsNew releases={news} close={() => { tell(undefined); void app.whatsNewSeen().catch(problem); }}/> : null}
    {busy && <Dialog title="Work is still running" onClose={() => ask(undefined)} width={540}>
      <p>Running now · {busy.blockers.join(", ")}. Saves always finish. File conversion pauses between files.</p>
      <div className="pref-foot"><Button onClick={() => ask(undefined)}>Stay</Button>
        <Button onClick={() => void open(busy.vault, busy.locking, "stop", busy.discard)}>Stop and {busy.locking ? "lock" : "switch"}</Button>
        <Button kind="primary" onClick={() => void open(busy.vault, busy.locking, "wait", busy.discard)}>Wait, then {busy.locking ? "lock" : "switch"}</Button></div>
    </Dialog>}
  </>;
}
