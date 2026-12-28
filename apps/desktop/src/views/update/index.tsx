// The app updating itself, as the person sees it: a quiet mark, the offer with its notes, the download,
// "Restart to update", the settings in About, and "What's new" after an update.
import { useEffect, useRef, useState } from "react";
import type { AppSettings, UpdateState } from "../../api/index";
import { statusItems } from "../../shell/index";
import { Button, Dialog, Icon, Spinner, Switch } from "../../ui/index";
import { Row } from "../settings/shared";
import { pictureUrl, RELEASES } from "./bundled";
import { parseNotes, sizeText, type Note, type Release } from "./notes.ts";
import { installUpdate, showUpdate, updateStep, useUpdate } from "./store";
import "./update.css";

export { newsSince } from "./notes.ts";
export { RELEASES } from "./bundled";
export { installUpdate, setUnsavedAsker } from "./store";

/** The mark shows while a newer version waits for the person, and not after "Later". */
const waits = (s?: UpdateState): UpdateState | undefined => s && !s.later && (s.phase === "available" || s.phase === "downloading" || s.phase === "ready" || s.phase === "installing") ? s : undefined;
const percent = (s: UpdateState) => s.total ? Math.min(100, Math.floor(s.received / s.total * 100)) : null;

function markText(s: UpdateState): string {
  if (s.phase === "downloading") return `Downloading ${s.version}` + (percent(s) === null ? "" : ` · ${percent(s)}%`);
  if (s.phase === "ready") return "Restart to update";
  if (s.phase === "installing") return "Updating";
  return `Version ${s.version} is ready`;
}

/** Notes as a list. The text is shown as text: an update offer's notes were not written by this app. */
function Notes({ notes }: { notes: Note[] }) {
  return <ul className="upd-notes">{notes.map((note, i) => {
    const url = note.picture && pictureUrl(note.picture.file);
    return <li key={i}><span dir="auto">{note.text}</span>{url && <img src={url} alt={note.picture!.alt} loading="lazy"/>}</li>;
  })}</ul>;
}

/** The newer version and what can be done about it now. In Settings and in the dialog. */
function Offer({ state: s, refused, busy }: { state: UpdateState; refused?: string; busy: boolean }) {
  const version = <bdi>{s.version}</bdi>;
  const notes = s.notes ? parseNotes(s.notes) : [];
  const problem = refused ?? s.problem?.message;
  const action = s.phase === "available" && s.mode === "on" ? "Update now"
    : s.phase === "downloading" ? "Cancel" : s.phase === "ready" ? "Restart to update" : null;
  return <div className="upd-offer">
    {s.phase === "available" && <p><b>Version {version} is ready.</b> You have version <bdi>{s.current}</bdi>.</p>}
    {s.phase === "ready" && <p><b>Version {version} is downloaded and checked.</b> The app saves your work, closes, installs the new version and starts again.</p>}
    {s.phase === "installing" && <Spinner label={`Closing to install version ${s.version}`}/>}
    {s.phase === "downloading" && <div className="upd-progress" role="group" aria-label="Download">
      <progress aria-label="Download progress" value={s.total ? s.received : undefined} max={s.total ?? undefined}/>
      <span>Downloading version {version} · {sizeText(s.received, s.total)}</span></div>}
    {notes.length > 0 && s.phase !== "installing" && <><h3>What's new in version {version}</h3><div className="upd-scroll" tabIndex={0} role="group" aria-label={`What's new in version ${s.version}`}><Notes notes={notes}/></div></>}
    {s.mode === "separate" && <p className="muted">This is a separate copy. It cannot install updates: update from the app you start normally.</p>}
    {problem && <p className="upd-problem" role="alert"><Icon name="warn" size={14}/><span>{problem}</span></p>}
    <div className="upd-actions">
      {/* Keep the focused button mounted. Both commands guard against repeat clicks while busy. */}
      {action && <Button kind={s.phase === "downloading" ? "default" : "primary"} data-autofocus="" aria-disabled={busy}
        icon={s.phase === "available" ? "down" : s.phase === "ready" ? "refresh" : undefined}
        onClick={() => s.phase === "ready" ? void installUpdate() : void updateStep(s.phase === "downloading" ? "cancel" : "download")}>{action}</Button>}
      {(s.phase === "available" || s.phase === "ready") && !s.later && <Button disabled={busy} onClick={() => void updateStep("later")}>Later</Button>}
    </div>
  </div>;
}

const offered = (s?: UpdateState): UpdateState | undefined => s && s.version !== null && (s.phase === "available" || s.phase === "downloading" || s.phase === "ready" || s.phase === "installing") ? s : undefined;

function UpdateDialog() {
  const { state: known, refused, busy } = useUpdate();
  const state = offered(known);
  if (!state) return <Dialog title="Updates" icon="update" onClose={() => showUpdate(false)} width={520} easy>
    <p>{known?.problem?.message ?? "You have the latest version."}</p>
    <div className="pref-foot"><Button data-autofocus="" onClick={() => showUpdate(false)}>Close</Button></div></Dialog>;
  const title = state.phase === "downloading" ? `Downloading version ${state.version}` : state.phase === "ready" ? "Restart to update"
    : state.phase === "installing" ? "Updating" : `Version ${state.version} is ready`;
  return <Dialog title={title} icon="update" onClose={() => showUpdate(false)} width={520} easy><Offer state={state} refused={refused} busy={busy}/></Dialog>;
}

/** In the status bar: quiet, and only while a newer version waits. */
function UpdateStatus() {
  const state = waits(useUpdate().state);
  if (!state) return null;
  return <button type="button" className="si upd-mark" data-tip="Show the update" onClick={() => showUpdate()}><Icon name="update" size={14}/><span>{markText(state)}</span></button>;
}
statusItems.add({ id: "update.mark", order: 50, side: "right", component: UpdateStatus });

/**
 * The parts that belong to no vault: the offer as a dialog, and the mark where there is no status bar
 * (`corner`: the lock screen and "Choose a vault"), so an update also works while a vault is locked.
 */
export function UpdateHost({ corner }: { corner: boolean }) {
  const { state, open } = useUpdate();
  const waiting = waits(state);
  const wasOpen = useRef(false);
  useEffect(() => {
    // Later removes the opener. Return to the last control before the mark.
    if (wasOpen.current && !open && state?.later && document.activeElement === document.body) {
      const buttons = document.querySelectorAll<HTMLButtonElement>(corner ? ".pref-mat button:enabled" : "#status button:enabled");
      [...buttons].filter(button => button.offsetParent !== null).at(-1)?.focus();
    }
    wasOpen.current = open;
  }, [open, state?.later, corner]);
  return <>
    {corner && waiting && <button type="button" className="upd-corner" onClick={() => showUpdate()}><Icon name="update" size={14}/>{markText(waiting)}</button>}
    {open && <UpdateDialog/>}
  </>;
}

/** "What's new": the notes of one or several versions, newest first. */
export function WhatsNew({ releases, close }: { releases: Release[]; close: () => void }) {
  return <Dialog title="What's new" icon="star" onClose={close} width={560}
    footer={<><span className="sp"/><Button kind="primary" data-autofocus="" onClick={close}>Got it</Button></>}>
    <div className="upd-news">{releases.map(release => <section key={release.version} aria-label={`Version ${release.version}`}>
      <h3>Version <bdi>{release.version}</bdi></h3><Notes notes={release.notes}/></section>)}
      {!releases.length && <p>No notes ship with this version.</p>}</div>
  </Dialog>;
}

function statusLine(s: UpdateState): string {
  if (s.mode === "unavailable") return "This build cannot update itself.";
  const checked = s.checkedAt ? " Last checked " + new Date(s.checkedAt * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" }) + "." : "";
  if (s.phase === "checking") return "Checking…";
  if (s.phase === "current") return "You have the latest version." + checked;
  if (s.phase === "available") return `Version ${s.version} is ready.`;
  if (s.phase === "downloading") return `Downloading version ${s.version}.`;
  if (s.phase === "ready") return `Version ${s.version} is ready to install.`;
  if (s.phase === "installing") return "Closing to install.";
  return (s.mode === "separate" ? "A separate copy does not check by itself." : "Not checked yet.") + checked;
}

/** Settings, About: the version, "What's new", the state of updates with "Check now", and the setting. */
export function AboutUpdates({ version, settings, change }: { version: string; settings?: AppSettings; change: (change: Partial<AppSettings>) => void }) {
  const { state, refused, busy } = useUpdate();
  const [notes, show] = useState(false);
  const idle = !state || state.phase === "idle" || state.phase === "current" || state.phase === "available";
  const offer = offered(state);
  return <>
    <Row title="ClipCatcher" hint={"Version " + version}><Button onClick={() => show(true)}>What's new</Button></Row>
    <Row title="Updates" hint={<span role="status">{state ? statusLine(state) : "…"}</span>}>
      <Button icon="refresh" disabled={busy || !idle || state?.mode === "unavailable"} onClick={() => void updateStep("check")}>Check now</Button></Row>
    {offer ? <Offer state={offer} refused={refused} busy={busy}/>
      : (refused ?? state?.problem?.message) && <p className="upd-problem" role="alert"><Icon name="warn" size={14}/><span>{refused ?? state?.problem?.message}</span></p>}
    {settings && <Row title="Check for updates automatically" hint="About once a day the app asks GitHub whether a newer version is published. It sends nothing about you or your vaults. GitHub sees your IP address, as any website does. Nothing is downloaded until you choose Update now.">
      <Switch label="Check for updates automatically" on={settings.updateCheck} onChange={updateCheck => change({ updateCheck })}/></Row>}
    {notes && <WhatsNew releases={RELEASES} close={() => show(false)}/>}
  </>;
}
