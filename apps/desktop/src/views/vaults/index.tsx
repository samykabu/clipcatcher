import { isLocked, unlockFirst } from "../clips/Protection";
import { useEffect, useRef, useState } from "react";
import { errorText, folders, lock, vaults, type Features, type Unlock, type VaultSummary, type WaitingClipDetail } from "../../api/index";
import { ask, Button, Chip, confirm, Dialog, Icon, IconButton, Labeled, Mark, openMenu, toast, vaultLook, VaultSymbol, workWords } from "../../ui/index";
import { Setup } from "../setup";
import { ObsidianButton } from "../obsidian";
import { problem, Row, useAction, useEvent, useLoad } from "../settings/shared";
import { Migration, type Operation } from "./Migration";
import { Secret } from "./Secrets";
import { useVaultWork } from "./work";

/** The state of a vault in words, as everywhere else (src/ui/vaultWords.ts). */
export const state = (v: VaultSummary) => vaultLook(v).words;

export type VaultActions = {
  listed: VaultSummary[]; features: Features; open: (vault: VaultSummary, locking?: boolean) => Promise<void>;
};

export function Vaults({ listed, features, open, close }: VaultActions & { close: () => void }) {
  const [form, show] = useState<"new" | "existing">();
  const [hold, protect] = useState(false);
  const [work, launch] = useState<{ vault: VaultSummary; operation: Operation }>();
  function name(v: VaultSummary) {
    void ask({ title: "Rename vault", initial: v.name, label: "Vault name", hint: "The folder name stays the same.", action: "Rename" })
      .then(value => value ? vaults.vaultRename({ vaultId: v.id, name: value }) : null).catch(problem);
  }
  async function remove(v: VaultSummary) {
    if (!await confirm({ title: "Remove from the list?", body: <><bdi>{v.name}</bdi> and its data stay on disk. You can add the folder again.</>, action: "Remove", danger: true })) return;
    const { undo } = await vaults.vaultRemove({ vaultId: v.id });
    toast("Removed from the list.", undo ? { undo: () => void vaults.vaultRemoveUndo({ token: undo.token }).catch(problem) } : {});
  }
  // The one action that fits the state of a vault. Everything else is in its menu.
  const held = useVaultWork();
  const jobOf = (v: VaultSummary) => held && held.vault.id === v.id && v.open ? held.job : null;
  function action(v: VaultSummary) {
    const job = jobOf(v), can = features.migration && !v.readOnly;
    if (v.missing) return <Button onClick={() => show("existing")}>Locate</Button>;
    if (!v.open) return <Button onClick={() => void open(v)}>{v.encryption !== "none" && features.encryption ? "Unlock" : "Open"}</Button>;
    if (v.locked) return <Button onClick={close}>Unlock</Button>;
    if (job) return job.phase === "paused" ? <Button onClick={held!.resume}>Resume</Button> : job.canPause && <Button onClick={held!.pause}>Pause</Button>;
    if (v.encryption === "full") return features.encryption && <Button icon="lock" onClick={() => void open(v, true)}>Lock</Button>;
    return can && <Button onClick={() => launch({ vault: v, operation: "encrypt" })}>{v.encryption === "partial" ? "Continue" : "Encrypt"}</Button>;
  }
  // A step that changes files shows alone; the list comes back when it closes.
  const working = work && listed.find(v => v.id === work.vault.id && v.open && !v.locked);
  if (work && working) return <Migration vault={working} hello={features.hello} operation={work.operation} close={() => launch(undefined)}/>;
  if (form) return <Dialog width={600} title="Add vault" hideTitle onClose={() => { if (!hold) show(undefined); }}>
    <Setup listed={listed} features={features} existing={form === "existing"} protect={protect} finish={v => open(v)} cancel={() => show(undefined)}/></Dialog>;
  return <Dialog title="Manage vaults" icon="vault" width={640} onClose={close}
    footer={<><div className="pref-actions"><Button icon="folder" onClick={() => show("existing")}>Open folder as vault</Button>
      {features.encryption && <Button icon="plus" onClick={() => show("new")}>New vault</Button>}
      <ObsidianButton before={close}/></div><span className="grow"/><Button kind="primary" onClick={close}>Done</Button></>}>
    <p>Each vault has its own clips, folders, tags, feeds and settings. One is open at a time.</p>
    {listed.map(v => <div className="pref-vault" key={v.id} data-open={v.open}>
      <VaultSymbol tile kind={vaultLook(v).kind}/>
      <div className="grow"><bdi><b>{v.name}</b></bdi> {v.open && vaultLook(v).kind !== "open" && <Chip on>Open now</Chip>}
        <div className="pref-state">{jobOf(v) ? workWords(jobOf(v)!).state : state(v)}</div>
        <div className="mono" dir="auto">{v.path}</div>
        {v.missing ? "Reconnect the drive or add the moved folder." : <div>{v.fileCount != null && v.fileCount + " files"} {v.readOnly && "· Read-only"} {v.lastOpenedAt && "· Last opened " + new Date(v.lastOpenedAt * 1000).toLocaleDateString()}</div>}</div>
      {action(v)}
      <IconButton icon="more" label={"Manage " + v.name} onClick={e => openMenu(e.currentTarget, [
        { label: "Rename", icon: "edit", run: () => name(v) },
        // Locking is for the vault in view; a locked one asks for its passphrase when it is opened.
        features.encryption && !v.missing && v.encryption !== "none" && (v.open && !v.locked
          ? { label: "Lock now", icon: "lock", run: () => void open(v, true) } : !v.open && { label: "Unlock", icon: "unlock", run: () => void open(v) }),
        // Files are changed and copied only in the vault that is open and unlocked.
        features.migration && v.open && !v.locked && !v.readOnly && v.encryption !== "full" && { label: v.encryption === "partial" ? "Continue encrypting" : "Encrypt this vault", icon: "shield",
          run: () => launch({ vault: v, operation: "encrypt" }) },
        features.migration && v.open && !v.locked && { label: "Export as plain Markdown", icon: "down", run: () => launch({ vault: v, operation: "export_plain" }) },
        !v.missing && { label: "Show folder", icon: "folder", run: () => void vaults.vaultReveal({ vaultId: v.id }).catch(problem) },
        !v.open && "-", !v.open && { label: "Remove from list", icon: "x", danger: true, run: () => void remove(v).catch(problem) },
      ], { right: true, label: v.name })}/></div>)}
  </Dialog>;
}

export function Locked({ vault, features, manage, startup, offer }: {
  startup: boolean; offer: (id: string) => void; vault: VaultSummary; features: Features; manage: () => void }) {
  const hello = features.hello && vault.hello;
  const vaultId = vault.id;
  const [method, mode] = useState<Unlock["kind"]>(hello ? "hello" : vault.deviceUnlock ? "device" : "passphrase");
  const key = method === "recovery";
  const label = key ? "Recovery key" : "Passphrase";
  const { run, busy } = useAction();
  const [failure, fail] = useState("");
  function attempt(secret: Unlock) {
    run(async () => {
      fail("");
      try {
        const result = await lock.vaultUnlock({ vaultId, with: secret });
        if (secret.kind === "passphrase" && result.state === "open" && result.vault?.id === vaultId && !result.vault.hello) offer(vaultId);
      } catch (error) {
        fail(errorText(error));
        if (secret.kind === "device") mode("passphrase");
      }
    });
  }
  const tried = useRef(false);
  useEffect(() => {
    if (tried.current || !startup || !hello || vault.deviceUnlock) return;
    tried.current = true;
    if (document.visibilityState === "visible" && document.hasFocus()) attempt({ kind: "hello" });
  }, []);
  function choose(next: Unlock["kind"]) { fail(""); mode(next); }
  return <main className="pref-mat"><section className="pref-lock">
    <div className="pref-brand"><Mark size={28} tile/>ClipCatcher</div>
    <h1><bdi>{vault.name}</bdi> is locked</h1><div className="mono muted" dir="auto">{vault.path}</div>
    <div className="pref-stack">
      {hello && <><p className="muted">Use your Windows PIN, face or fingerprint.</p>
        <Button autoFocus data-autofocus="" icon="unlock" kind="primary" size="lg" disabled={busy} onClick={() => attempt({ kind: "hello" })}>Unlock with Windows Hello</Button></>}
      {vault.deviceUnlock && <Button autoFocus={!hello} kind={hello ? "default" : "primary"} size="lg" disabled={busy} onClick={() => attempt({ kind: "device" })}>Unlock with this Windows account</Button>}
      {method === "passphrase" || key ? <form className="pref-stack" autoComplete="off" onSubmit={e => {
        e.preventDefault();
        const input = e.currentTarget.querySelector("input")!;
        const value = input.value;
        input.value = "";
        input.focus();
        attempt(key ? { kind: "recovery", recoveryKey: value.trim() } : { kind: "passphrase", passphrase: value });
      }}>
        <Labeled label={label}><Secret key={label} label={label} first error={failure ? "unlock-error" : undefined}/></Labeled>
        {failure && <div id="unlock-error" role="alert">{failure}</div>}
        <Button kind="primary" size="lg" submit disabled={busy}>{key ? "Unlock with the recovery key" : "Unlock"}</Button>
      </form> : failure && <div role="alert">{failure}</div>}
      {method !== "passphrase" && <Button kind="quiet" disabled={busy} onClick={() => choose("passphrase")}>{key ? "Back to the passphrase" : "Use the passphrase"}</Button>}
      {!key && <Button kind="quiet" disabled={busy} onClick={() => choose("recovery")}>Use the recovery key instead</Button>}
    </div>
    <div className="pref-lock-foot"><div className="row"><Icon name="clip"/>The clip button still works while the app runs. Clips wait encrypted until you unlock.</div>
      <div className="row"><Icon name="feed"/>Feeds are paused. They catch up after you unlock.</div>
      {features.vaults && <Button icon="vault" size="sm" kind="quiet" disabled={busy} onClick={manage}>Open another vault</Button>}</div>
  </section></main>;
}

/**
 * The vault locks by itself, and a file is still being written: nothing of the vault is shown, and there
 * is nothing to do but wait. The app says so again every second; the words stay the same, so they are
 * read out once.
 */
export function Locking({ vault, message }: { vault?: VaultSummary | null; message?: string }) {
  return <main className="pref-mat"><section className="pref-lock locking" role="status">
    <div className="pref-brand"><Mark size={28} tile/>ClipCatcher</div>
    <h1>{vault ? <>Locking <bdi>{vault.name}</bdi></> : "Locking this vault"}</h1>
    {vault && <div className="mono muted" dir="auto">{vault.path}</div>}
    <p className="pref-locking">{message ?? "This vault is locking."}</p>
  </section></main>;
}

export function Waiting({ vaultId, close }: { vaultId: string; close: () => void }) {
  const list = useLoad(() => lock.waitingClips({ vaultId }));
  const tree = useLoad(() => folders.foldersTree({ vaultId }));
  const [item, choose] = useState<WaitingClipDetail>();
  const [folder, pick] = useState<string>();
  const { busy, run } = useAction();
  useEvent("waiting-clips", e => { if (e.vaultId === vaultId) list.reload(); });
  function decide(accept: boolean) {
    run(async () => {
      const input = { vaultId, requestId: item!.requestId };
      if (accept) {
        const path = folder ?? tree.value?.defaultFolder;
        if (path && isLocked(tree.value?.folders.find(f => f.path === path))) {
          unlockFirst({ vaultId, path }, () => { tree.reload(); list.reload(); });
          return;
        }
        await lock.waitingClipAccept({ ...input, folder });
      }
      else if (await confirm({ title: "Throw away this clip?", action: "Throw away", danger: true })) await lock.waitingClipDiscard(input);
      else return;
      choose(undefined);
      list.reload();
    });
  }
  return <Dialog title="Clips saved while locked" width={560} onClose={close}>
    {item ? <div className="pref-stack"><b dir="auto">{item.title}</b>
      <p>Unverified source. Review this text before filing it.</p><code dir="auto">{item.claimedUrl}</code>
      <pre className="pref-raw" dir="auto">{item.markdown}</pre><p>{item.pictures} pictures</p>
      {tree.value && <Labeled label="File in"><select className="input" dir="auto" value={folder ?? tree.value.defaultFolder} onChange={e => pick(e.target.value)}>
        <option value="">Vault root</option>{tree.value.folders.map(f => <option key={f.path} dir="auto">{f.path}</option>)}</select></Labeled>}
      <div className="pref-actions"><Button onClick={() => choose(undefined)}>Back</Button>
        <Button disabled={busy} kind="danger" onClick={() => decide(false)}>Throw away</Button>
        <Button disabled={busy} kind="primary" onClick={() => decide(true)}>Accept</Button></div></div>
      : !list.value ? list.pending : !list.value.length ? <p>No clips waiting.</p> : list.value.map(c =>
        c.state === "folder_locked" ? <Row key={c.requestId} title={`Clips are waiting in ${c.folder}.`} hint="Unlock the folder to file them." /> :
        <Row key={c.requestId} title={c.title || "Untitled page"} hint={c.cleanupFailed ? "Filed. ClipCatcher will retry removing the inbox copy." : c.state === "filed" ? <>Filed in <bdi>{c.folder || "vault root"}</bdi></> : c.state === "failed" ? "Could not file" : "Unknown origin"}>
          {!c.cleanupFailed && c.state !== "filed" && <Button disabled={busy} onClick={() => run(async () => {
            pick(undefined);
            choose(await lock.waitingClipGet({ vaultId, requestId: c.requestId }));
          })}>Review</Button>}</Row>)}
  </Dialog>;
}
