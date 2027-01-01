import { useRef, useState } from "react";
import { app, clips, feeds, lock, vaults, type Features, type FolderScan, type VaultSummary, type VaultAdd } from "../../api/index";
import { Button, Field, Icon, Labeled, Mark, toast } from "../../ui/index";
import { Browser } from "../settings/Browser";
import { useAction } from "../settings/shared";
import { ObsidianButton } from "../obsidian";
import { Password, Recovery } from "../vaults/Secrets";

const steps = ["Choose your vault", "Set a passphrase", "Save the recovery key", "Connect your browser", "Follow a site", "Make your first clip"];

export function Setup({ features, first, finish, existing = false, cancel, protect, listed, hold }: {
  features: Features; first?: boolean; existing?: boolean; listed: VaultSummary[];
  finish: (vault: VaultSummary) => Promise<void>; cancel?: () => void; protect?: (on: boolean) => void;
  /** First run: while on, a locked session does not end the wizard. */
  hold?: (on: boolean) => void;
}) {
  // The passphrase just typed, kept in memory only until the new vault is open, so first run does not ask for it twice.
  const typed = useRef("");
  const [step, go] = useState(0);
  const [name, rename] = useState(first ? "Personal" : "");
  const [scan, scanned] = useState<FolderScan>();
  const [path, pick] = useState("");
  const [duplicate, resolve] = useState<VaultAdd["duplicate"]>();
  const [target, choose] = useState<VaultSummary>();
  const [secret, show] = useState("");
  const [address, type] = useState("");
  const { run, busy } = useAction();
  const known = listed.find(v => v.id === scan?.knownAs);
  const same = known?.path.toLowerCase() === path.toLowerCase();
  const optional = first && target && !target.locked && !target.missing;
  const count = first ? features.clipFromAddress ? 6 : 5 : 3;
  function folder(old: boolean) {
    run(async () => {
      const { path } = await app.appPickFolder({ title: old ? "Choose an existing vault" : "Create or choose an empty folder" });
      if (!path) return;
      const info = old ? await vaults.vaultScan({ path }) : undefined;
      scanned(info);
      pick(path);
      resolve(undefined);
      if (!name.trim()) rename(path.split(/[\\/]/).pop() ?? "");
    });
  }
  function ready(vault: VaultSummary) {
    choose(vault);
    go(3);
  }
  function begin() {
    run(async () => {
      // Opening an open vault again would lock it, so ask first.
      const now = await vaults.sessionGet();
      const session = now.state === "open" && now.vault?.id === target!.id ? now : await vaults.vaultOpen({ vaultId: target!.id });
      if (session.state === "open") go(4);
      else await finish(target!);
    });
  }
  const body = step === 0 ? <>
    <p> A vault is one folder with everything you clip and write. Start a new one, or pick a folder you already use for notes.</p>
    <Labeled label="Name of the vault"><input className="input" dir="auto" maxLength={60} value={name} onChange={e => rename(e.target.value)}/></Labeled>
    <div className="pref-actions"><code className="grow">{path || "No folder chosen yet"}</code>
      {!existing && features.encryption && <Button disabled={busy} kind="primary" onClick={() => folder(false)}>Create a new folder</Button>}
      <Button disabled={busy} onClick={() => folder(true)}>Choose a folder I have</Button>{first && <ObsidianButton/>}</div>
    {scan ? <><p>Found {scan.markdownFiles} Markdown files. {scan.encryption === "none" ? "This folder and new clips stay plain until you encrypt it separately in Settings." : "Existing encryption stays in place."}
      {!scan.writable && " This folder is read-only."}{scan.synced && " This folder is synced."}</p>
      {known && <p>Already listed as <bdi>{known.name}</bdi> at <bdi>{known.path}</bdi>.</p>}
      {scan.knownAs && !same && <Labeled label="Did you move or copy this vault?"><select className="input" value={duplicate ?? ""} onChange={e => resolve(e.target.value as VaultAdd["duplicate"])}>
        <option disabled value="">Choose one</option><option value="moved">Moved · keep its identity</option><option value="copied">Copied · give it a new identity</option></select></Labeled>}</>
      : path ? <div className="pref-note ok"><Icon name="check" size={14}/><span>Everything you clip here is encrypted from the first file.</span></div>
        : <div className="pref-note"><Icon name="info" size={14}/><span>No account and no cloud. You can add more vaults later, for example one for work.</span></div>}
    <div className="pref-foot">{cancel && <><Button onClick={cancel}>Cancel</Button><span className="grow"/></>}
      <Button kind="primary" size="lg" disabled={busy || !path || !name.trim() || (!!scan?.knownAs && !same && !duplicate)} onClick={() => {
        if (!scan) return go(1);
        run(async () => ready(same && known ? known : await vaults.vaultAdd({ name: name.trim(), path, duplicate })));
      }}>{same ? "Use listed vault" : "Continue"}</Button></div>
  </> : step === 1 ? <Password next big={first} hello={features.hello} action="Create encrypted vault" submit={async (_, passphrase, hello) => {
    protect?.(true);
    const result = await vaults.vaultCreate({ name: name.trim(), path, passphrase, hello }).catch(error => { protect?.(false); throw error; });
    choose(result.vault);
    if (result.helloProblem) toast(result.helloProblem, { bad: true });
    if (!result.recoveryKey) throw new Error("Missing recovery key");
    if (first) typed.current = passphrase;
    show(result.recoveryKey);
    go(2);
  }}><Button onClick={() => go(0)}>Back</Button><span className="grow"/></Password>
    : step === 2 ? <Recovery big={first} secret={secret} vaultId={target!.id} done={() => {
      show("");
      const passphrase = typed.current, vaultId = target!.id;
      typed.current = "";
      if (!first || !passphrase) { protect?.(false); return go(3); }
      run(async () => {
        hold?.(true);
        try {
          let session = await vaults.vaultOpen({ vaultId });
          if (session.state === "locked") session = await lock.vaultUnlock({ vaultId, with: { kind: "passphrase", passphrase } });
          if (session.vault?.id === vaultId) choose(session.vault);
        } catch { /* The next step offers "Open vault", which asks for the passphrase. */ }
        finally { hold?.(false); protect?.(false); go(3); }
      });
    }}/>
    : !optional ? <><p><bdi>{target!.name}</bdi> is in your vault list.</p><div className="pref-foot">
      {cancel && <Button onClick={cancel}>Done</Button>}<Button kind="primary" disabled={busy} onClick={() => run(() => finish(target!))}>Open vault</Button></div></>
    : step === 3 ? <><Browser/><div className="pref-foot"><Button kind="quiet" disabled={busy} onClick={begin}>Skip</Button>
      <Button kind="primary" size="lg" disabled={busy} onClick={begin}>Continue</Button></div></>
    : <form className="pref-stack" onSubmit={e => {
      e.preventDefault();
      run(async () => {
        const input = { vaultId: target.id, url: address.trim() };
        if (step === 4) await feeds.feedFollow(input);
        else await clips.clipFromAddress(input);
        type("");
        if (step + 1 === count) await finish(target);
        else go(5);
      });
    }}>
      <p>{step === 4 ? "Feeds bring new articles to you, and Clip keeps the good ones. Type the address of a site or of its feed, or skip this and only clip."
        : <>Paste the address of a page worth keeping. ClipCatcher saves its text into <b dir="auto">{target.name}</b>{target.encryption !== "none" && ", encrypted,"} where you can read and edit it.</>}</p>
      <Field key={step} icon={step === 4 ? "globe" : "link"} label={step === 4 ? "Feed address" : "Page address"} type="url" required placeholder="https://" value={address} onChange={e => type(e.target.value)}/>
      {step === 5 && <div className="pref-note"><Icon name="clip" size={14}/><span>In your browser, open ClipCatcher and press Save.</span></div>}
      <div className="pref-foot"><Button disabled={busy} onClick={() => { type(""); go(step - 1); }}>Back</Button><span className="grow"/>
        <Button kind="quiet" disabled={busy} onClick={() => { type(""); if (step + 1 === count) run(() => finish(target)); else go(5); }}>{step === 5 ? "Finish without clipping" : "Skip"}</Button>
        <Button kind="primary" size="lg" disabled={busy} submit>{step === 4 ? "Follow" : "Clip it and open ClipCatcher"}</Button></div>
    </form>;

  const title = step === 0 ? "Where should your clips live?" : step === 3 ? optional ? "Put the clip button in your browser" : "Vault ready" : steps[step];
  const content = <section key={step} className="pref-stack pref-step">
    {first && <div className="row muted" role="status">Step {step + 1} of {count}<progress className="grow" value={step + 1} max={count}/></div>}
    <h1>{title}</h1>{body}</section>;
  return first ? <main className="pref-mat"><div className="pref-wizard"><aside><div className="pref-brand"><Mark size={28} tile/>ClipCatcher</div>
    {steps.slice(0, count).map((label, i) => <div key={label} className="pref-stage" aria-current={i === step ? "step" : undefined} data-ahead={i > step ? "" : undefined}>
      <span>{i < step ? <Icon name="check" size={12}/> : i + 1}</span><div><b>{label}</b><div>{i === count - 1 && i > 3 ? "Last step" : i > 2 ? "Optional" : scan && i ? "Existing folder" : "Required"}</div></div></div>)}
    <div className="grow"/><small>Everything stays on this computer.</small></aside>{content}</div></main> : content;
}
