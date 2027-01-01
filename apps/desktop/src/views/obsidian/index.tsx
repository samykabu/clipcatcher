// "Import from Obsidian": choose a vault, say how it comes over, look at what will happen, and follow the
// work. The app does the work by itself, so the window can be closed: the status bar and "Manage vaults"
// lead back to it. `<ObsidianHost/>` is mounted once beside the vault window, also in first run.
import { useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { app, vaults, type Features, type ObsidianImport, type ObsidianScan, type VaultSummary } from "../../api/index";
import { statusItems } from "../../shell/index";
import { Button, Chip, Dialog, Icon, Labeled, Switch, toast, VaultSymbol, type IconName } from "../../ui/index";
import { formatSize } from "../../format";
import { problem, useAction, useEvent, useLoad } from "../settings/shared";
import { Password, Recovery, Secret } from "../vaults/Secrets";
import { brief, drive, folderFor, many, missedTitle, num, percent, problems, reasons, summary, vaultLine } from "./words";
import "./obsidian.css";

interface Store { open: null | "new" | "work"; work: ObsidianImport | null }
let store: Store = { open: null, work: null };
const listeners = new Set<() => void>();
const set = (patch: Partial<Store>) => { store = { ...store, ...patch }; listeners.forEach((fn) => fn()); };
const subscribe = (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn); }; };
const now = () => store;
const useStore = () => useSyncExternalStore(subscribe, now, now);

const active = (work: ObsidianImport | null) => !!work && work.phase !== "done";
/** Opens the import that runs, or a new one. */
export function showObsidian() { set({ open: active(store.work) ? "work" : "new" }); }
export function ObsidianButton({ before }: { /** Closes the window the button is in: the import has its own. */ before?: () => void }) {
  const { work } = useStore();
  return <Button icon="down" onClick={() => { before?.(); showObsidian(); }}>{active(work) ? "Show the import" : "Import from Obsidian"}</Button>;
}
function ObsidianStatus() {
  const { work } = useStore(), words = work && brief(work);
  if (!words) return null;
  return <button type="button" className="si obs-si" data-tip="Show the import from Obsidian" onClick={() => set({ open: "work" })}>
    {work.phase === "copying" || work.phase === "stopping" ? <span className="spin"/> : <Icon name={work.phase === "paused" ? "later" : "warn"} size={14}/>}<span>{words}</span></button>;
}
statusItems.add({ id: "obsidian.import", order: 14, side: "left", component: ObsidianStatus });

interface HostProps { features: Features; listed: VaultSummary[]; open: (vault: VaultSummary) => Promise<void> }
export function ObsidianHost(props: HostProps) {
  const { open, work } = useStore();
  const listed = useRef(props.listed), openVault = useRef(props.open);
  listed.current = props.listed;
  openVault.current = props.open;
  useEffect(() => { void vaults.obsidianImportState().then((state) => set({ work: state }), () => {}); }, []);
  useEvent("obsidian-import", (next) => {
    const before = store.work;
    set({ work: next, open: store.open === "work" && !next ? null : store.open });
    if (next?.phase !== "done" || !active(before) || store.open) return;
    // Nobody is looking: say that it is over.
    const vault = () => listed.current.find((v) => v.id === next.vaultId);
    if (next.missedCount) toast(<><bdi>{next.name}</bdi> is ready. {missedTitle(next)}.</>, { action: ["Show", () => set({ open: "work" })] });
    else toast(<><bdi>{next.name}</bdi> is ready. {summary(next)}</>, { action: ["Open vault", () => { const v = vault(); if (v) void openVault.current(v).catch(problem); }] });
  });
  if (!open) return null;
  const close = () => set({ open: null });
  return open === "work" && work ? <Work work={work} close={close} {...props}/> : open === "new" ? <New close={close} {...props}/> : null;
}

function Steps({ at }: { at: number }) {
  return <ol className="obs-steps">{["Choose", "How", "Review", "Import"].map((name, i) => <li key={name} aria-current={i === at ? "step" : undefined} className={i < at ? "past" : undefined}>
    <span>{i < at ? <Icon name="check" size={12}/> : i + 1}</span>{name}</li>)}</ol>;
}
function Pick({ name, checked, pick, disabled, symbol, children }: { name: string; checked: boolean; pick: () => void; disabled?: boolean; symbol?: boolean; children: ReactNode }) {
  return <label className="pref-vault obs-pick" data-open={checked}><input type="radio" name={name} checked={checked} disabled={disabled} onChange={pick}/>
    {symbol && <VaultSymbol tile kind="plain"/>}<div className="grow">{children}</div></label>;
}
function Line({ icon, title, hint, count }: { icon: IconName; title: string; hint: string; count?: string }) {
  return <div className="obs-line"><Icon name={icon}/><div className="grow"><b>{title}</b><small>{hint}</small></div>{count && <span>{count}</span>}</div>;
}

type Step = "choose" | "how" | "review" | "passphrase" | "recovery";
function New({ features, open, close }: HostProps & { close: () => void }) {
  const list = useLoad(() => vaults.obsidianVaults());
  const [step, go] = useState<Step>("choose");
  const [path, pick] = useState("");
  const [other, add] = useState<string[]>([]);
  const [scan, scanned] = useState<ObsidianScan>();
  const [mode, choose] = useState<"copy" | "place">("copy");
  const [name, rename] = useState("");
  const [encrypt, seal] = useState(features.encryption);
  const [secret, show] = useState("");
  // Made once, also when the copy could not start the first time. The passphrase is kept only until it starts.
  const made = useRef<VaultSummary>(undefined), typed = useRef("");
  const { run, busy } = useAction();
  const known = list.value ?? [], first = known.find((v) => !v.missing);
  const chosen = path || first?.path || "";

  const look = (at: string, saveIn?: string) => vaults.obsidianScan({ path: at, saveIn }).then((found) => { scanned(found); return found; });
  const folder = (title: string, then: (path: string) => Promise<unknown>) => run(async () => {
    const { path } = await app.appPickFolder({ title });
    if (path) await then(path);
  });
  async function copy(vault: VaultSummary) {
    const passphrase = typed.current || undefined;
    const work = await vaults.obsidianImportStart({ path: scan!.path, vaultId: vault.id, passphrase });
    typed.current = "";
    set({ open: "work", work });
  }
  async function create(passphrase?: string, hello?: boolean) {
    const result = await vaults.vaultCreate({ name: name.trim(), path: folderFor(scan!.saveIn, name), passphrase, hello });
    made.current = result.vault;
    if (result.helloProblem) toast(result.helloProblem, { bad: true });
    return result;
  }
  const dialog = (body: ReactNode, footer?: ReactNode) => <Dialog title="Import from Obsidian" icon="down" width={680} footer={footer}
    onClose={() => { if (step !== "recovery" && !(step === "passphrase" && busy)) close(); }}>{body}</Dialog>;

  if (step === "choose" || !scan) return dialog(<><Steps at={0}/>
    {!list.value ? list.pending : <>
      <p>{known.length ? "Obsidian knows these vaults on this computer. Choose one to bring over." : "Obsidian has no list of vaults on this computer. Choose the folder of a vault."}</p>
      <div role="radiogroup" aria-label="Obsidian vaults">
        {known.map((v) => <Pick symbol key={v.path} name="obs-vault" checked={chosen === v.path} disabled={v.missing} pick={() => pick(v.path)}>
          <bdi><b>{v.name}</b></bdi><div className="mono" dir="auto">{v.path}</div><div className="pref-state">{vaultLine(v)}</div></Pick>)}
        {other.map((at) => <Pick symbol key={at} name="obs-vault" checked={chosen === at} pick={() => pick(at)}>
          <bdi><b>{at.split(/[\\/]/).filter(Boolean).pop()}</b></bdi><div className="mono" dir="auto">{at}</div></Pick>)}</div></>}
    <div className="obs-else"><Button icon="folder" disabled={busy} onClick={() => folder("Choose an Obsidian vault", async (at) => {
      if (!known.some((v) => v.path === at) && !other.includes(at)) add([...other, at]);
      pick(at);
    })}>Choose another folder</Button><span className="muted">For a vault from a backup, a USB drive or another computer.</span></div></>,
  <><Button onClick={close}>Cancel</Button><span className="grow"/><Button kind="primary" disabled={busy || !chosen} onClick={() => run(async () => {
    const found = await look(chosen, scan?.saveIn);
    if (!scan || scan.path !== found.path) rename(found.name.slice(0, 60));
    go("how");
  })}>Continue</Button></>);

  if (step === "how") return dialog(<><Steps at={1}/><p>How should <b><bdi>{scan.name}</bdi></b> come over?</p>
    <div role="radiogroup" aria-label="How it comes over">
      <Pick name="obs-mode" checked={mode === "copy"} pick={() => choose("copy")}><b>Copy into a new vault</b> <Chip on>Recommended</Chip>
        <div className="pref-state">Notes become clips you can edit, tag and encrypt. The Obsidian vault stays exactly as it is.</div></Pick>
      <Pick name="obs-mode" checked={mode === "place"} pick={() => choose("place")}><b>Use the same folder</b>
        <div className="pref-state">Keep writing in Obsidian and read the notes here under “Other notes”. They cannot be edited here. The folder is not encrypted, because Obsidian could no longer read it.</div></Pick></div>
    {mode === "copy" && <div className="obs-form"><Labeled label="Name of the vault"><input className="input" dir="auto" maxLength={60} value={name} onChange={(e) => rename(e.target.value)}/></Labeled>
      <div className="lab">Save in<div className="row"><code className="mono obs-path" dir="auto">{folderFor(scan.saveIn, name)}</code>
        <Button disabled={busy} onClick={() => folder("Save the new vault in", (at) => look(scan.path, at))}>Change</Button></div></div>
      {features.encryption && <Switch label="Encrypt the new vault" on={encrypt} onChange={seal}><div className="grow">Encrypt the new vault<small>You set a passphrase and save a recovery key before anything is copied.</small></div></Switch>}</div>}</>,
  <><Button onClick={() => go("choose")}>Back</Button><span className="grow"/>{mode === "copy" ? <Button kind="primary" disabled={busy || !name.trim()} onClick={() => go("review")}>Continue</Button>
    : <Button kind="primary" disabled={busy} onClick={() => run(async () => {
      const vault = await vaults.vaultAdd({ name: scan.name.slice(0, 60), path: scan.path });
      toast(<><bdi>{vault.name}</bdi> is in your vault list.</>, { action: ["Open vault", () => void open(vault).catch(problem)] });
      close();
    })}>Add vault</Button>}</>);

  if (step === "review") return dialog(<><Steps at={2}/><div className="obs-cols"><section><h3>Comes over</h3>
    <Line icon="file" title="Notes" hint="Text and properties kept. A clip ID is added to each." count={num(scan.notes)}/>
    <Line icon="image" title="Attachments" hint="Pictures, PDFs and other files" count={num(scan.attachments)}/>
    <Line icon="folder" title="Folders" hint="Same names and nesting" count={num(scan.folders)}/>
    <Line icon="tag" title="Tags" hint="From properties" count="Yes"/>
    <Line icon="link" title="Links between notes" hint="Kept as written, then checked" count="Yes"/></section>
    <section><h3>Stays in Obsidian</h3>
      <Line icon="puzzle" title="Plugins and themes" hint="ClipCatcher has its own"/>
      <Line icon="settings" title="Settings and hotkeys" hint="The .obsidian folder"/>
      <Line icon="trash" title="Obsidian’s trash" hint="The .trash folder"/>
      {scan.canvases > 0 && <Line icon="canvas" title="Canvas files" hint="Copied as files, not opened as canvases" count={num(scan.canvases)}/>}</section></div>
    {scan.openNow && <div className="pref-note warn" role="alert"><Icon name="warn"/><span>This vault is open in Obsidian. Close it first, so a note that is being saved is not missed.</span></div>}
    {scan.onlineOnly > 0 && <div className="pref-note warn"><Icon name="warn"/><span>{many(scan.onlineOnly, "file is", "files are")} only online and will not be copied. Download {scan.onlineOnly === 1 ? "it" : "them"} in OneDrive first.</span></div>}
    <div className={"pref-note" + (scan.fits ? "" : " warn")} role={scan.fits ? undefined : "alert"}><Icon name={scan.fits ? "info" : "warn"}/><span>Needs {formatSize(scan.sizeBytes, "up")}.
      {scan.freeBytes !== null && ` ${formatSize(scan.freeBytes, "down")} free on ${drive(scan.saveIn)}.`}{!scan.fits && " Free some space, or save the vault on another disk."}</span></div></>,
  <><Button disabled={busy} onClick={() => go("how")}>Back</Button><span className="grow"/>
    {(scan.openNow || scan.onlineOnly > 0 || !scan.fits) && <Button disabled={busy} onClick={() => run(() => look(scan.path, scan.saveIn))}>Check again</Button>}
    <Button kind="primary" disabled={busy || !scan.fits} onClick={() => {
      if (encrypt && !made.current) return go("passphrase");
      run(async () => copy(made.current ?? (await create()).vault));
    }}>{encrypt ? "Set passphrase and import" : "Import"}</Button></>);

  if (step === "passphrase") return dialog(<><Steps at={2}/><Password next hello={features.hello} action="Create encrypted vault" submit={async (_, passphrase, hello) => {
    const { recoveryKey } = await create(passphrase, hello);
    typed.current = passphrase;
    if (!recoveryKey) throw new Error("Missing recovery key");
    show(recoveryKey);
    go("recovery");
  }}><Button onClick={() => go("review")}>Back</Button><span className="grow"/></Password></>);

  return dialog(<><Steps at={2}/><Recovery secret={secret} vaultId={made.current!.id} action="Confirm recovery key and import"
    done={() => { show(""); go("review"); run(() => copy(made.current!)); }}/></>);
}

function Work({ work, close, listed, open }: HostProps & { work: ObsidianImport; close: () => void }) {
  const { run, busy } = useAction();
  const [asks, ask] = useState<"resume" | "retry">();
  const field = useRef<HTMLFormElement>(null);
  const go = (what: "resume" | "retry", passphrase?: string) => run(async () => {
    const next = await (what === "resume" ? vaults.obsidianImportResume : vaults.obsidianImportRetry)({ passphrase });
    ask(undefined);
    set({ work: next });
  });
  const need = (what: "resume" | "retry") => work.needsPassphrase ? ask(what) : go(what);
  const name = <b><bdi>{work.name}</bdi></b>;
  const gone = work.phase === "done" ? undefined : work.problem;
  const unlock = asks && <form ref={field} className="pref-stack obs-unlock" autoComplete="off" onSubmit={(event) => {
    event.preventDefault();
    const input = event.currentTarget.querySelector("input")!, value = input.value;
    input.value = "";
    go(asks, value);
  }}><Labeled label={`Passphrase of ${work.name}`}><Secret first label="Passphrase"/></Labeled>
    <div className="pref-actions"><Button disabled={busy} onClick={() => ask(undefined)}>Cancel</Button><Button kind="primary" submit disabled={busy}>{asks === "resume" ? "Continue the import" : "Retry"}</Button></div></form>;

  if (work.phase !== "done") {
    const paused = work.phase === "paused", cut = work.phase === "interrupted", stopping = work.phase === "stopping";
    return <Dialog title="Import from Obsidian" icon="down" width={560} onClose={close} footer={asks ? undefined : <>
      <Button disabled={busy || stopping} onClick={() => run(async () => {
        const next = await vaults.obsidianImportStop();
        set({ work: next, open: next ? "work" : null });
      })}>{work.again ? "Stop" : "Stop import"}</Button><span className="grow"/>
      {cut ? <Button kind="primary" disabled={busy} onClick={() => need("resume")}>Continue</Button>
        : paused ? <Button disabled={busy} onClick={() => go("resume")}>Resume</Button>
          : <Button disabled={busy || stopping} onClick={() => run(() => vaults.obsidianImportPause())}>Pause</Button>}</>}>
      <Steps at={3}/><div className="pref-stack" role="status">
        <div>{stopping ? "Removing the unfinished copy of " : cut ? "Not finished: " : paused ? "Paused: " : "Importing "}{name}</div>
        <progress value={work.done} max={Math.max(1, work.total)} aria-label="Import progress"/>
        <p>{work.total ? `${num(work.done)} of ${many(work.total, "file", "files")}` : cut ? "Some files may be copied already. They are not copied twice." : "Looking through the vault…"}</p></div>
      {gone && <div className="pref-note warn" role="alert"><Icon name="warn"/><span>{problems[gone]}</span></div>}
      {unlock ?? <p className="muted">{cut ? "Continue when you are ready. Stopping removes the unfinished copy; the Obsidian vault stays as it is."
        : "You can close this window. The import goes on, and the status bar shows how far it is."}</p>}
    </Dialog>;
  }

  const vault = listed.find((v) => v.id === work.vaultId), retry = work.missed.filter((file) => file.reason !== "link").length > 0;
  return <Dialog title="Import finished" icon="check" width={600} onClose={close} footer={asks ? undefined : <>
    <Button disabled={busy} onClick={() => run(async () => {
      const { path } = await app.appPickFile({ title: "Save the report", save: true, suggestedName: `Import of ${work.name}.txt`.replace(/[<>:"/\\|?*]/g, " "), extensions: ["txt"] });
      if (!path) return;
      await vaults.obsidianImportReport({ path });
      toast("Saved the report.");
    })}>Save report</Button><span className="grow"/>
    <Button disabled={busy} onClick={() => { close(); if (!work.missedCount) void vaults.obsidianImportDismiss().then((next) => set({ work: next }), problem); }}>Later</Button>
    <Button kind="primary" disabled={busy || !vault} onClick={() => { close(); if (!vault?.open) void open(vault!).catch(problem); }}>Open vault</Button></>}>
    <div className="obs-ok"><VaultSymbol tile kind="open"/><div>{name} is ready<div className="pref-state">{summary(work)}</div></div></div>
    {(work.missedCount > 0 || work.brokenCount > 0) && <h3 className="obs-h">Needs a look</h3>}
    {work.missedCount > 0 && <details className="obs-det" open><summary>{missedTitle(work)}</summary>
      <div className="obs-list">{work.missed.map((file) => <div className="obs-file" key={file.path}><bdi className="mono">{file.path}</bdi>{reasons[file.reason]}</div>)}
        {work.missedCount > work.missed.length && <div className="obs-file">And {num(work.missedCount - work.missed.length)} more. The report names them all.</div>}</div>
      {unlock ?? (retry && <Button icon="refresh" size="sm" disabled={busy} onClick={() => need("retry")}>{work.missedCount === 1 ? "Retry this one" : `Retry these ${num(work.missedCount)}`}</Button>)}</details>}
    {work.brokenCount > 0 && <details className="obs-det"><summary>{many(work.brokenCount, "link points", "links point")} to {work.brokenCount === 1 ? "a note that does" : "notes that do"} not exist</summary>
      <div className="obs-list"><div className="obs-file">{work.brokenCount === 1 ? "It was" : "They were"} already broken in Obsidian. Nothing was changed.</div>
        {work.brokenLinks.map((item, i) => <div className="obs-file" key={i}><bdi className="mono">{item.note}</bdi><bdi>[[{item.link}]]</bdi></div>)}</div></details>}
  </Dialog>;
}
