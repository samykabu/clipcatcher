// The vault's state and its file work, on every page: the entry in the status bar, the card that opens
// from it (state, or progress with Pause and Hide), and the message at the end of file work.
// <VaultStatus> is mounted once by the vault gate while a vault is open; <StatusEntry> is what the frame
// draws in its status bar. The window of a file step itself is Migration.tsx, as before.
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { encryption, pages, type Features, type Job, type MigrationResult, type VaultSummary } from "../../api/index";
import { Button, IconButton, Popover, VaultSymbol, cx, isWork, isolate, resultWords, say, toast, vaultLook, workTitle, workWords } from "../../ui/index";
import { problem, useAction, useEvent } from "../settings/shared";
import { FolderKeys, Migration, type Operation } from "./Migration";
import { markSeen, onWatchEnd, publishWork, seenResult, useVaultWork, workWatched, type VaultWork } from "./work";
import "./status.css";

const OVER = ["done", "failed", "cancelled"];

/**
 * Keeps the open vault's file work for the whole window and shows the message at its end.
 * `lockNow` and `settings` are the gate's own: lock this vault, open Settings on "Encryption and lock".
 */
export function VaultStatus({ vault, features, lockNow, settings }: { vault: VaultSummary; features: Features; lockNow: () => void; settings: () => void }) {
  const vaultId = vault.id;
  const [job, setJob] = useState<Job | null>(null);
  const [result, setResult] = useState<MigrationResult | null>(null);
  const [operation, launch] = useState<Operation>();
  const { busy, run } = useAction();
  // A job is heard of in the answers to commands, in events and in the status; any may be the later one.
  // One that has ended is never shown as running again.
  const ended = useRef(new Set<string>());
  const live = useRef(true);
  const said = useRef("");
  const name = useRef(vault.name);
  name.current = vault.name;
  function take(update: Job | null) {
    if (update && (OVER.includes(update.phase) || ended.current.has(update.id))) { ended.current.add(update.id); update = null; }
    // Said once when work starts, pauses or goes on: not at every file.
    const key = update ? update.id + update.phase : "";
    if (update && key !== said.current && update.phase !== "checking") say(workTitle(update, name.current));
    said.current = key;
    setJob(update);
  }
  /** Reads the status: the job after a restart, and a result nobody has been told of yet. */
  function read() {
    void encryption.encryptionStatus({ vaultId }).then(status => {
      if (!live.current) return;
      take(status.job && isWork(status.job.kind) ? status.job : null);
      const last = status.lastResult;
      if (!last || status.job) { setResult(null); return; }
      if (seenResult(vaultId, last)) { setResult(null); return; }
      // The window of the file step shows this result itself.
      if (workWatched()) { markSeen(vaultId, last); setResult(null); return; }
      setResult(last);
    }, () => {});
  }
  useEffect(() => { live.current = true; read(); const off = onWatchEnd(read); return () => { live.current = false; off(); }; }, [vaultId]);
  useEvent("job-changed", ({ job: update }) => {
    if (update.vaultId !== vaultId || !isWork(update.kind)) return;
    const over = OVER.includes(update.phase);
    // A retry reuses the completed job's id. An event, unlike a late command reply, starts it again.
    if (!over) ended.current.delete(update.id);
    if (update.error && !ended.current.has(update.id) && !workWatched()) toast(update.error.message, { bad: true });
    take(update);
    if (over) read();
  });
  const shown = result && [result.finishedAt, result.kind, result.converted, result.failed].join();
  useEffect(() => {
    if (!result) return;
    const words = resultWords(result);
    say(`${isolate(name.current)} ${words.done}. ${words.counts}. ${words.left}`.trim());
  }, [shown]);
  const change = (act: typeof encryption.jobPause) => { if (job) void act({ jobId: job.id }).then(take, problem); };
  // What the frame and the vault list read. The actions stay the same objects, so a new one is told only
  // when the vault or its work changed; before the paint, so the status bar never shows without it.
  const latest = useRef({ lockNow, settings, pause: () => change(encryption.jobPause), resume: () => change(encryption.jobResume) });
  latest.current = { lockNow, settings, pause: () => change(encryption.jobPause), resume: () => change(encryption.jobResume) };
  const [acts] = useState(() => ({ launch: (next: Operation) => launch(next), lockNow: () => latest.current.lockNow(), settings: () => latest.current.settings(),
    pause: () => latest.current.pause(), resume: () => latest.current.resume() }));
  const told = JSON.stringify([vault, features, job]);
  useLayoutEffect(() => { publishWork({ vault, features, job, ...acts }); }, [told]);
  useLayoutEffect(() => () => publishWork(null), []);
  function close() {
    if (result) markSeen(vaultId, result);
    setResult(null);
  }
  /** Every file that failed, once more. Files left as they are have no "again": the person looks at them. */
  const again = () => run(async () => {
    const failed = pages(cursor => encryption.migrationFiles({ vaultId, outcome: "failed", cursor }));
    do await failed.more(); while (!failed.done);
    ended.current.clear();
    take(await encryption.migrationRetry({ vaultId, paths: failed.items.map(file => file.path) }));
    close();
  });
  const words = result && resultWords(result);
  return <>
    {result && words && <section className="endmsg" role="region" aria-label="File work finished">
      <div className="row"><VaultSymbol tile kind={vaultLook(vault).kind}/>
        <div className="grow"><b><bdi>{vault.name}</bdi> {words.done}</b><div className="muted">{words.counts}</div></div>
        <IconButton icon="x" label="Close this message" onClick={close}/></div>
      {result.folder && <p>The plain copy is in <bdi>{result.folder}</bdi>. Anyone with that folder can read it.</p>}
      {words.left && <p>{words.left}</p>}
      {words.others && <p className="muted">{words.others}</p>}
      {result.recoveryKey && <p>The old recovery key no longer works. Save the new one now.</p>}
      <div className="row endmsg-acts">
        {result.recoveryKey && <Button kind="primary" onClick={() => launch("status")}>Save the recovery key</Button>}
        {words.again && <Button kind={result.recoveryKey ? "default" : "primary"} disabled={busy} onClick={again}>{words.again}</Button>}
        {words.needYou > 0 && <Button onClick={() => launch("status")}>{words.needYou === 1 ? "Show it" : "Show them"}</Button>}
        {!words.needYou && !result.recoveryKey && <Button onClick={close}>Close</Button>}</div>
    </section>}
    {operation && <Migration vault={vault} hello={features.hello} operation={operation} close={() => launch(undefined)}/>}
  </>;
}

/** The vault in the status bar: symbol, name and state, or running work with its bar. A click opens the card. */
export function StatusEntry() {
  const work = useVaultWork();
  const [open, show] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const id = useId();
  if (!work) return null;
  const { vault, job } = work;
  const look = vaultLook(vault), w = job && workWords(job);
  return <>
    <button ref={button} type="button" className={cx("si vs", w && "work")} aria-haspopup="dialog" aria-expanded={open} aria-controls={open ? id : undefined}
      data-tip={w ? "Show progress" : "Vault status and actions"} onClick={() => show(!open)}>
      <VaultSymbol kind={w ? "partial" : look.kind} size={14}/><bdi><b>{vault.name}</b></bdi><span className="vs-words">{w ? w.brief : look.brief}</span></button>
    {job && w && <progress className="vs-bar" aria-label={workTitle(job, vault.name)} value={job.done} max={Math.max(1, job.total)}/>}
    {open && <Popover anchor={button.current} id={id} label={w ? "Progress" : "Vault status"} className="vcard" onClose={() => show(false)}>
      {job ? <ProgressCard work={work} job={job} hide={() => { show(false); button.current?.focus(); }}/> : <StateCard work={work} close={() => show(false)}/>}</Popover>}
  </>;
}

function StateCard({ work, close }: { work: VaultWork; close: () => void }) {
  const { vault, features } = work, look = vaultLook(vault);
  // Files are changed only where the build can and the vault may be written.
  const can = features.migration && !vault.readOnly;
  const then = (act: () => void) => () => { close(); act(); };
  const full = vault.encryption === "full", partial = vault.encryption === "partial";
  return <>
    <div className="row vcard-head"><VaultSymbol tile kind={look.kind}/><div className="grow">
      <b><bdi>{vault.name}</bdi> is {full ? "encrypted" : partial ? "partly encrypted" : "not encrypted"}</b>
      <div className="muted">{full ? "Clips, notes you wrote here, pictures and your feed list"
        : partial ? `${vault.encryptedPercent ?? 0}% of the files are encrypted` : "Anyone who can open the folder can read its files"}</div></div></div>
    <p className="muted">{full ? "Clip titles, folder names and dates stay readable in Windows."
      : partial ? "The other files can still be read by anyone who can open the folder." : "Encrypting protects them if the disk, the folder or a synced copy gets into other hands."}</p>
    <FolderKeys vaultId={vault.id}/>
    {vault.readOnly && <p className="muted">This vault is read-only, so its files cannot be changed here.</p>}
    <div className="row vcard-acts">
      {!full && can && <Button kind="primary" data-autofocus="" onClick={then(() => work.launch("encrypt"))}>{partial ? "Continue" : "Encrypt"}</Button>}
      {(full || partial) && features.encryption && <Button kind={full ? "primary" : "default"} icon="lock" data-autofocus={full ? "" : undefined} onClick={then(work.lockNow)}>Lock now</Button>}
      <Button onClick={then(work.settings)}>Settings</Button>
      {full && can && <Button kind="quiet" onClick={then(() => work.launch("decrypt"))}>Remove encryption</Button>}</div>
  </>;
}

function ProgressCard({ work, job, hide }: { work: VaultWork; job: Job; hide: () => void }) {
  const w = workWords(job), paused = w.paused;
  return <>
    <div className="row vcard-head"><h3 className="grow">{w.doing} <bdi>{work.vault.name}</bdi></h3><b className="vcard-pc">{w.percent}%</b></div>
    <progress className="vcard-bar" aria-label={workTitle(job, work.vault.name)} value={job.done} max={Math.max(1, job.total)}/>
    <p role="status">{w.files}</p>
    {paused && job.error && <p role="alert">{job.error.message}</p>}
    <p className="muted">{w.promise}</p>
    <div className="row vcard-acts">
      {(job.canPause || paused) && <Button data-autofocus="" onClick={paused ? work.resume : work.pause}>{paused ? "Resume" : "Pause"}</Button>}
      <Button kind="quiet" onClick={hide}>Hide</Button></div>
  </>;
}
