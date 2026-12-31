import { useRef, useState } from "react";
import { encryption, lock, vaults, type VaultSummary, type Features } from "../../api/index";
import { Banner, Button, Dialog, Segmented, Switch, toast } from "../../ui/index";
import { FolderKeys } from "../vaults/Migration";
import { loss, Password, Recovery, visible } from "../vaults/Secrets";
import type { Operation } from "../vaults/Migration";
import { problem, Row, useAction, useLoad } from "./shared";

const warning = "Anyone using your Windows account can open the vault. The files stay encrypted if they are copied elsewhere.";

export function Security({ vault, features, launch, lockNow, waiting }: {
  vault: VaultSummary; features: Features; launch: (op: Operation) => void; lockNow: () => void; waiting: () => void;
}) {
  const vaultId = vault.id;
  // Asked again when Windows Hello appears or goes on this computer, for example after a PIN is set up.
  const data = useLoad(() => lock.lockSettingsGet({ vaultId }), [features.hello, vault.deviceUnlock, vault.hello].join());
  const [form, show] = useState<"pass" | "key" | "hello" | "device">();
  const [key, reveal] = useState("");
  const [saving, pending] = useState(false);
  const status = useLoad(() => encryption.encryptionStatus({ vaultId }));
  const problems = status.value?.problems ?? [];
  const strangers = problems.filter(file => file.code === "unknown_origin");
  const notes = problems.filter(file => file.code !== "unknown_origin");
  const timers = data.value;
  const policies = useRef<HTMLFieldSetElement>(null);
  const full = vault.encryption === "full";
  const partial = vault.encryption === "partial";
  const { busy, run } = useAction();
  const policy = timers?.deviceUnlock ? "device" : timers?.lockWithWindows ? "custom"
    : timers?.lockAfterMinutes === null ? "start" : timers?.lockAfterMinutes === 15 ? "idle" : "custom";
  function closeForm(saved = false) {
    show(undefined);
    if (form === "device") {
      const target = saved || policy === "custom" ? "label:last-of-type input" : "input:checked";
      policies.current?.querySelector<HTMLInputElement>(target)?.focus();
    }
  }
  function preset(lockAfterMinutes: number | null) {
    run(async () => {
      if (timers?.deviceUnlock) data.set(await lock.deviceUnlockSet({ vaultId, enabled: false }));
      data.set(await lock.lockSettingsSet({ vaultId, change: { lockAfterMinutes, lockWithWindows: false } }));
    });
  }
  const title = form === "device" ? "Never on this computer" : form === "pass" ? "Change passphrase" : form === "key" ? "New recovery key" : "Enable Windows Hello";
  return <>
    <Row title={<><bdi>{vault.name}</bdi> is {full ? "encrypted and unlocked" : partial ? (vault.encryptedPercent ?? 0) + "% encrypted" : "not encrypted"}</>}
      hint={full ? "Text, properties, pictures and feeds are protected. " + visible : "Anyone with the folder can read plain files."}>
      {(full || partial) && <Button icon="lock" kind="primary" onClick={lockNow}>Lock now</Button>}
      {!full && features.migration && <Button kind="primary" onClick={() => launch("encrypt")}>{partial ? "Continue encrypting" : "Encrypt this vault"}</Button>}</Row>
    <FolderKeys vaultId={vaultId}/>
    {strangers.length > 0 && <Banner title={strangers.length === 1 ? "1 file in this vault was not accepted" : strangers.length + " files in this vault were not accepted"}
      actions={<Button size="sm" onClick={() => void vaults.vaultReveal({ vaultId }).catch(problem)}>Show folder</Button>}>
      They were not written by this vault, so ClipCatcher does not open or change them. Look at them yourself, then move them out of the vault folder.
      <ul className="pref-strangers">{strangers.slice(0, 50).map(file => <li key={file.path}><code dir="auto">{file.path}</code></li>)}</ul>
      {strangers.length > 50 && <div className="muted">And {strangers.length - 50} more.</div>}</Banner>}
    {notes.length > 0 && <Banner title={notes.length === 1 ? "1 note needs attention" : notes.length + " notes need attention"}
      actions={<Button size="sm" onClick={() => void vaults.vaultReveal({ vaultId }).catch(problem)}>Show folder</Button>}>
      <ul className="pref-strangers">{notes.slice(0, 50).map(file => <li key={file.path}><code dir="auto">{file.path}</code>{" "}
        {file.code === "frontmatter" ? "Check the YAML at the top of the note." : "Check that the file opens and uses UTF-8."}</li>)}</ul>
      {notes.length > 50 && <div className="muted">And {notes.length - 50} more.</div>}</Banner>}
    {(full || partial) && (!timers ? data.pending : <>
      <fieldset ref={policies} className="pref-ask pref-stack" disabled={busy}>
        <legend>Ask me to unlock</legend>
        <label><input name="ask" type="radio" checked={policy === "idle"} onChange={() => preset(15)}/>When the app starts, and after 15 minutes away</label>
        <label><input name="ask" type="radio" checked={policy === "start"} onChange={() => preset(null)}/>Only when the app starts</label>
        <label><input name="ask" type="radio" checked={policy === "device"} onChange={() => show("device")}/>
          <span>Never on this computer<small className="muted">{warning}</small></span></label>
        {policy === "device" && <span className="muted">Lock now and your lock settings below still work. Anyone using your Windows account can unlock again.</span>}
        {policy === "custom" && <span className="muted">Custom lock settings are active below.</span>}
      </fieldset>
      <Row title="Lock after" hint="When you have not used ClipCatcher for this long.">
        <Segmented label="Lock after" value={String(timers.lockAfterMinutes)} options={[5,15,60,null].map(n => ({ id: String(n), label: n === null ? "Never" : n === 60 ? "1 hour" : n + " minutes" }))}
          onChange={n => void lock.lockSettingsSet({ vaultId, change: { lockAfterMinutes: Number(n) || null } }).then(data.set, problem)}/></Row>
      {navigator.platform.startsWith("Win") && <Row title="Lock when Windows locks" hint="Also when the computer sleeps or you sign out.">
        <Switch label="Lock when Windows locks" on={timers.lockWithWindows} onChange={lockWithWindows => void lock.lockSettingsSet({ vaultId, change: { lockWithWindows } }).then(data.set, problem)}/></Row>}
      {features.hello && timers.helloAvailable && <Row title="Windows Hello" hint="Unlock with your face, fingerprint or PIN on this computer only.">
        <Switch label="Windows Hello" on={timers.hello} onChange={enabled => enabled ? show("hello") : void lock.helloSet({ vaultId, enabled }).then(data.set, problem)}/></Row>}
      <Row title="Passphrase" hint={loss}><Button onClick={() => show("pass")}>Change passphrase</Button></Row>
      <Row title="Recovery key" hint="Replace a lost or exposed recovery key."><Button onClick={() => show("key")}>New recovery key</Button></Row>
      <Row title="Clipping while locked" hint="Clips wait encrypted and are filed when you unlock."><Button onClick={waiting}>Waiting clips</Button></Row>
      {features.migration && full && <>
        <Row title="Re-encrypt everything with a new key" hint="For when someone may have a copy of your vault key."><Button onClick={() => launch("rekey")}>Re-encrypt</Button></Row>
        <Row title="Remove encryption" hint="Convert files in place to plain Markdown."><Button onClick={() => launch("decrypt")}>Remove encryption</Button></Row></>}
    </>)}
    {features.migration && <Row title="Progress and results" hint="Resume work, review skipped files or retry failed files."><Button onClick={() => launch("status")}>File activity</Button></Row>}
    <p>Encryption cannot protect against programs running on this computer while the vault is unlocked. PDFs and exports are plain copies.</p>
    {form && <Dialog title={title} hideTitle={!!key || saving} onClose={() => {
      if (key || saving) return;
      closeForm();
    }}>
      {key ? <><h2>Save the recovery key</h2><Recovery secret={key} vaultId={vaultId} done={() => { reveal(""); show(undefined); toast("Recovery key replaced."); }}
        cancel={() => void lock.recoveryKeyCancel({ vaultId }).then(() => { reveal(""); show(undefined); }, problem)}/></>
        : <>{form === "device" ? <p>{warning}</p> : form !== "hello" && <p>Older backups still open with the previous passphrase or key. If one leaked, re-encrypt everything with a new key.</p>}
          <Password current passphraseOnly={form === "device"} pending={pending} hello={form !== "device" && form !== "hello" && features.hello && timers?.helloAvailable && timers.hello} next={form === "pass"} action={title} submit={async (current, next) => {
            if (form === "key") return reveal((await lock.recoveryKeyNew({ vaultId, current })).recoveryKey);
            if (form === "pass") {
              await lock.passphraseChange({ vaultId, current, next });
              data.reload();
            } else if (form === "device") data.set(await lock.deviceUnlockSet({ vaultId, enabled: true, current }));
            else data.set(await lock.helloSet({ vaultId, enabled: true, current }));
            closeForm(true);
            toast(form === "device" ? "This Windows account can now open the vault." : form === "pass" ? "Passphrase changed." : "Windows Hello enabled.");
          }}/></>}
    </Dialog>}
  </>;
}
