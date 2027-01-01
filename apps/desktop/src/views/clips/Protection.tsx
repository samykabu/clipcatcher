import { useState } from "react";
import { clips, encryption, folders, type Folder, type FolderProtectionStatus, type Job, type Unlock } from "../../api/index";
import { acceptSession, announceLock, sealedRoot } from "../../api/session";
import { Button, Checkbox, Chip, Dialog, Icon, Switch, VaultSymbol, showDialog, toast, type MenuItem } from "../../ui/index";
import { problem, toggle, useAction, useEvent, useLoad } from "../settings/shared";
import { Password, Recovery } from "../vaults/Secrets";
import { FileProgress, Result } from "../vaults/Migration";
import { GateArrivals, retry, useArrivals } from "./arrivals";
import { heldWhy, noteName } from "./arrivalWords";
import { useAppSettings } from "./vault";
import { count, leaf, nowSeconds, whenSaid } from "./words";

type Target = { vaultId: string; path: string };
type Action = "Protect" | "Change password" | "New recovery key" | "Windows Hello" | "Remove protection" | "Protection status";
export const isLocked = (folder?: Folder) => folder?.protection === "locked" || folder?.protection === "damaged";

async function lockFolder(target: Target) {
  announceLock([target.path]);
  try { acceptSession(await folders.folderLock(target)); }
  catch (error) { problem(error); }
  finally { announceLock(undefined); }
}

export function protectionItems(target: Target, folder: Folder | undefined, readOnly: boolean, open: () => void): MenuItem[] {
  const item = (action: Action): MenuItem => ({ label: action, icon: action === "Windows Hello" ? "hello" : "lock",
    run: () => showDialog(close => <Protection target={target} action={action} close={close}/>) });
  if (!folder?.protection) return readOnly || sealedRoot(target.path) ? [] : [item("Protect")];
  if (isLocked(folder)) return [{ label: "Unlock folder", icon: "unlock", run: open }];
  return [{ label: "Lock", icon: "lock", run: () => void lockFolder(target) }, item("Protection status"),
    ...(!readOnly && folder.protection === "open" ? [item("Change password"), item("New recovery key"), item("Windows Hello"), item("Remove protection")] : [])];
}

/** The protection status of a folder that is open. */
export const showProtection = (target: Target) => showDialog(close => <Protection target={target} action="Protection status" close={close}/>);

export function unlockFirst(target: Target, retry: () => void) {
  showDialog(close => <Dialog title="Unlock folder" onClose={close} width={430}>
    <UnlockCard {...target} done={() => { close(); retry(); }}/>
  </Dialog>);
}

export function UnlockCard({ vaultId, path, done }: Target & { done?: () => void }) {
  const status = useLoad(() => folders.folderProtectionStatus({ vaultId, path }), path);
  useEvent("waiting-clips", e => { if (vaultId === e.vaultId) status.reload(); });
  const [manual, set] = useState(false);
  const { busy, run } = useAction();
  const unlock = async (withKey: Unlock) => {
    await folders.folderUnlock({ vaultId, path, with: withKey });
    done?.();
  };
  const info = status.value;
  return <div className="folder-gate"><section className="pref-stack">
    <span className="folder-symbol"><Icon name="lock" size={26}/></span>
    <h2>{leaf(path)} is locked</h2>
    {!info ? status.pending : info.state === "damaged" ? <p role="alert">The key files are missing or damaged. Restore them from a backup.</p> : <>
      <p className="muted">New clips can still be saved here after the first unlock on this computer. They wait encrypted.</p>
      <GateArrivals path={path} waiting={info.arrived}/>
      {info.waiting && <p role="status">Clips are waiting in {path}. Unlock it to file them.</p>}
      {info.job && <p>Unlock to continue. {info.notProtected} files are still readable.</p>}
      {info.hello && !manual ? <>
        <Button kind="primary" size="lg" icon="hello" disabled={busy} onClick={() => run(() => unlock({ kind: "hello" }))}>Unlock with Windows Hello</Button>
        <Button disabled={busy} onClick={() => set(true)}>Use the folder password</Button>
      </> : <Password current noun="folder password" action="Unlock folder" submit={unlock}/>}
    </>}
  </section></div>;
}

function Protect({ target, setup, include, select, pending }: {
  pending: (busy: boolean) => void;
  target: Target; setup: (key: string) => void; include: string[]; select: (files: string[]) => void;
}) {
  const check = useLoad(async () => {
    const result = await folders.folderProtectCheck(target);
    const notes = result.otherNotes ? await clips.otherNotes({ vaultId: target.vaultId }) : [];
    return { ...result, notes: notes.filter(note => note.path.startsWith("clips/" + target.path + "/")) };
  });
  const info = check.value;
  if (!info) return check.pending;
  if (info.blockers.length) return <div role="alert">{info.blockers.map(({ path, reason }) =>
    <p key={path + reason}>{path} {{ root: "Use vault encryption for the whole vault.", nested: "Already inside a protected folder.",
      contains_protected: "Contains a protected folder.", job_running: "Finish the current conversion first.",
      in_use: "Close this file and try again.", online_only: "Download this file first." }[reason]}</p>)}</div>;
  return <>
    <p>{info.clips} clips and {info.pictures} pictures will be encrypted with a separate key.</p>
    {info.sharedPictures > 0 && <p>{info.sharedPictures} shared pictures will also have readable copies.</p>}
    {info.otherNotes > 0 && <details><summary>{info.otherNotes} notes by other programs stay readable unless selected</summary>
      <p>Other programs cannot read the notes you protect.</p>
      {info.notes.map(({ path }) => <Checkbox key={path} visible label={path} on={include.includes(path)} onChange={() => select(toggle(include, path))}/>)}</details>}
    <p><strong>Titles and the number of files stay readable in Windows.</strong> You also get a recovery key for this folder.</p>
    <details><summary>What folder protection covers</summary>
      <p>ClipCatcher hides the contents when you lock the folder, lock the vault or close the window. Copies and synced files need the folder password, recovery key or Windows Hello. Even in an encrypted vault, the folder password alone opens a copy.</p>
      <p>Windows also shows folder names, dates and sizes. While unlocked, people at your screen and programs on your account can see the contents. PDFs, clipboard copies and clips moved out can be read elsewhere. An AI key with access can send content to its service.</p>
      <p>Older copies may remain in OneDrive history, backups, the Recycle Bin, Windows search and unused disk space. ClipCatcher cannot erase them. Anyone with access can delete or damage files. Keep a backup.</p>
      <p>A copied folder allows password guessing. Old copies still open with the old password. Lose every way in and nobody can recover the contents.</p>
    </details>
    <Password next pending={pending} noun="folder password" hello={info.helloAvailable} action="Protect folder" big
      submit={async (_, password, hello) => setup((await folders.folderProtectSetup({ ...target, password, hello })).recoveryKey)}/>
  </>;
}

function Protection({ target, action, close }: { target: Target; action: Action; close: () => void }) {
  const [saving, pending] = useState(false);
  const [key, show] = useState("");
  const [include, select] = useState<string[]>([]);
  const [job, start] = useState<Job>();
  const protect = action === "Protect";
  const cancel = protect ? folders.folderProtectCancel : folders.folderRecoveryCancel;
  function dismiss() {
    if (saving) return;
    if (key) void cancel(target).catch(problem);
    close();
  }
  const title = key ? "Save the folder recovery key" : job ? "Protection status" : action;
  return <Dialog icon="lock" title={title + " · " + leaf(target.path)} width={490} onClose={dismiss}>
    <div className="pref-stack">{key ? <Recovery secret={key} fileName="ClipCatcher-folder-recovery.txt"
      intro="Save this key now. It opens this folder if you forget the folder password."
      note="Keep it outside the vault and synced folders, ideally in a password manager. Confirming replaces any previous folder recovery key."
      confirm={async recoveryKey => {
        pending(true);
        try {
          if (protect) start(await folders.folderProtectStart({ ...target, recoveryKey, include }));
          else await folders.folderRecoveryConfirm({ ...target, recoveryKey });
        } finally { pending(false); }
      }} done={() => { show(""); if (!protect) close(); }}/>
      : job || action === "Protection status" ? <Progress target={target} initial={job} close={close}/>
      : protect ? <Protect target={target} pending={pending} setup={show} include={include} select={select}/>
      : <Manage target={target} pending={pending} action={action} start={start} show={show} close={close}/>}</div>
  </Dialog>;
}

function Manage({ target, action, start, show, close, pending }: {
  pending: (busy: boolean) => void;
  target: Target; action: Action; start: (job: Job) => void; show: (key: string) => void; close: () => void;
}) {
  const status = useLoad(() => folders.folderProtectionStatus(target));
  const { busy, run } = useAction();
  if (!status.value) return status.pending;
  const hello = action === "Windows Hello", change = action === "Change password";
  if (hello && status.value.hello) return <Button disabled={busy} onClick={() => run(async () => {
    await folders.folderHelloSet({ ...target, enabled: false }); close();
  })}>Turn off Windows Hello</Button>;
  return <>
    {change && <p>Older copies will still open with the old password.</p>}
    {action === "Remove protection" && <p>These files will use the vault’s protection. In a plain vault anyone with access can read them.</p>}
    <Password current pending={pending} next={change} noun="folder password" hello={!hello && status.value.hello}
      action={hello ? "Enable Windows Hello" : action} submit={async (current, next) => {
        if (change) await folders.folderPasswordChange({ ...target, current, next });
        else if (hello) await folders.folderHelloSet({ ...target, current, enabled: true });
        else if (action === "New recovery key") return show((await folders.folderRecoveryNew({ ...target, current })).recoveryKey);
        else return start(await folders.folderUnprotectStart({ ...target, current }));
        toast(change ? "Folder password changed." : "Windows Hello enabled for this folder.");
        close();
      }}/>
  </>;
}

function focusStep(el: HTMLElement | null) {
  if (document.activeElement === document.body) el?.focus();
}

function Progress({ target, initial, close }: { target: Target; initial?: Job; close: () => void }) {
  const status = useLoad(() => folders.folderProtectionStatus(target));
  const [job, set] = useState(initial);
  const { busy, run } = useAction();
  const [settings, change] = useAppSettings();
  const current = job ?? status.value?.job;
  useEvent("job-changed", ({ job }) => {
    if (job.id !== current?.id) return;
    if (job.phase === "done" || job.phase === "failed" || job.phase === "cancelled") {
      if (job.error) problem(job.error);
      set(job);
      status.reload();
    } else set(job);
  });
  useEvent("folder-arrivals", e => { if (e.vaultId === target.vaultId && e.path === target.path && e.phase !== "working") status.reload(); });
  const info = status.value;
  if (current?.phase === "failed" || current?.phase === "cancelled") return <p role="alert">{current.error?.message ?? "Conversion stopped. Check the folder before relying on its protection."}</p>;
  if (current?.phase === "done" && current.kind === "folder_unprotect") return <>
    <Removed target={target} job={current} close={close}/></>;
  if (current && !["done", "failed", "cancelled"].includes(current.phase)) {
    const paused = current.phase === "paused";
    return <>
      <b ref={focusStep} tabIndex={-1}>{current.kind === "folder_protect" ? "Protecting folder" : "Removing protection"}</b>
      <FileProgress progress={current}/>
      {current.kind === "folder_protect" && <p>{current.total - current.done} files are still readable until this finishes.</p>}
      {(paused || current.canPause) && <Button disabled={busy} onClick={() => run(async () => {
        await (paused ? encryption.jobResume : encryption.jobPause)({ jobId: current.id });
        status.reload();
      })}>{paused ? "Resume" : "Pause"}</Button>}
    </>;
  }
  if (!info) return status.pending;
  return <>
    <State target={target} info={info}/>
    {info.recent.length > 0 && <><h3>Recent</h3><div className="arr-past" role="list">{info.recent.slice(0, 8).map((line, index) => <div key={index} role="listitem">
      <div className="grow">{line.kind === "kept_both" ? <><bdi>{line.name}</bdi>, name was taken</> : <>{count(line.count, "note")} added{line.locked && " while locked"}</>}<small>{whenSaid(line.at, nowSeconds())}</small></div>
      <Chip on>{line.kind === "kept_both" ? "Kept both" : "Encrypted"}</Chip></div>)}</div></>}
    <Switch label="Show a notification when notes are encrypted" hint="Problems are always shown." on={settings.arrivalNotices} onChange={arrivalNotices => change({ arrivalNotices })}/>
    {info.lastResult && (initial || info.notProtected > 0) ? <Result {...target} result={info.lastResult} done={close} headingRef={focusStep}/>
      : <div className="row arr-end"><Button kind="primary" onClick={close}>Done</Button></div>}
  </>;
}

/** The first line: everything is encrypted, or what is not and why. */
function State({ target, info }: { target: Target; info: FolderProtectionStatus }) {
  const event = useArrivals().get(target.path), waits = event?.items.filter(item => item.state === "held") ?? [], name = leaf(target.path);
  const fine = info.notProtected === 0;
  return <><div className="arr-state" role="status"><VaultSymbol tile kind={fine ? "open" : "partial"}/><div>
    <b>{fine ? <>Everything in <bdi>{name}</bdi> is encrypted</> : <>{count(info.notProtected, "file")} in <bdi>{name}</bdi> {info.notProtected === 1 ? "is" : "are"} still readable</>}</b>
    <div className="muted">New notes are encrypted automatically.</div></div></div>
    {waits.length > 0 && <div className="arr-past" role="list" aria-label="Waiting">{waits.slice(0, 8).map(item => <div key={item.path} role="listitem"><div className="grow"><bdi>{noteName(item.path)}</bdi><small>{heldWhy(item.reason)}</small></div></div>)}
      <Button size="sm" onClick={retry}>Try now</Button></div>}</>;
}

// After removal there is no protection status. The result pages remain available.
function Removed({ target, job, close }: { target: Target; job: Job; close: () => void }) {
  const result = useLoad(async () => {
    const total = async (group: "converted" | "skipped" | "failed") =>
      (await folders.folderJobFiles({ ...target, group, limit: 1 })).total;
    const [converted, skipped, failed] = await Promise.all([total("converted"), total("skipped"), total("failed")]);
    return { converted, skipped, failed };
  });
  if (!result.value) return result.pending;
  return <Result {...target} done={close} headingRef={focusStep} result={{ ...result.value, kind: "decrypt", attention: result.value.skipped,
    folder: null, leftovers: [], finishedAt: job.startedAt }}/>;
}
