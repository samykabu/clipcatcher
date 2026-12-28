import { useId, useRef, useState, type ReactNode } from "react";
import { lock, type PassphraseCheck, type Unlock } from "../../api/index";
import { Button, Checkbox, Icon, IconButton, Labeled, toast } from "../../ui/index";
import { problem, useAction } from "../settings/shared";

export const visible = "Titles, vault and folder names, dates, file times, sizes, counts and the public key remain visible.";
export const loss = "If you lose both the passphrase and recovery key, nobody can recover your clips.";

export function Secret({ label, change, first, error, blur }: { label: string; error?: string; blur?: () => void; change?: (value: string) => void; first?: boolean }) {
  const [show, set] = useState(false);
  return <div className="pref-secret"><input className="input" type={show ? "text" : "password"}
    data-autofocus={first ? "" : undefined} autoFocus={first} aria-label={label} required autoComplete="off"
    aria-invalid={error ? true : undefined} aria-describedby={error} onBlur={blur} spellCheck={false} autoCapitalize="off" onChange={e => change?.(e.target.value)}/>
    <IconButton icon="eye" label={(show ? "Hide " : "Show ") + label.toLowerCase()} pressed={show} onClick={() => set(!show)}/></div>;
}

export function Password({ passphraseOnly = false, current = false, next = false, hello = false, action, submit, children, pending, big, noun = "passphrase" }: {
  pending?: (busy: boolean) => void; /** The main button in the size of a wizard's foot. */ big?: boolean;
  /** What the secret is called: "passphrase" for a vault, "folder password" for a protected folder. */ noun?: string;
  passphraseOnly?: boolean; current?: boolean; next?: boolean; hello?: boolean; action: string; children?: ReactNode;
  submit: (current: Unlock, passphrase: string, hello: boolean) => Promise<void>;
}) {
  const [strength, set] = useState<PassphraseCheck>();
  const [useHello, choose] = useState(false);
  const [recovery, mode] = useState(false);
  const [agreed, agree] = useState(false);
  const request = useRef(0);
  const mismatchId = useId();
  const [matches, match] = useState(false);
  const [touched, touch] = useState(false);
  const mismatch = next && touched && !matches;
  const ready = !next || (strength?.ok && matches);
  const { run, busy } = useAction();
  function check(passphrase: string) {
    const id = ++request.current;
    set(undefined);
    void lock.passphraseCheck({ passphrase }).then(value => { if (id === request.current) set(value); }, problem);
  }
  // What is sent is taken out of the boxes first, as on the lock screen: a refusal leaves no secret on
  // the screen or in the page. What did not pass the checks here was not sent, and stays to be corrected.
  function forget(fields: NodeListOf<HTMLInputElement>) {
    fields.forEach(field => { field.value = ""; });
    match(false); touch(false);
    request.current += 1;
    set(undefined);
  }
  const Noun = noun[0]!.toUpperCase() + noun.slice(1);
  const label = current ? "New " + noun : Noun;
  return <form className="pref-stack" autoComplete="off" onChange={event => {
    if (!next) return;
    const fields = event.currentTarget.querySelectorAll<HTMLInputElement>(".pref-secret input");
    const again = fields[fields.length - 1]!.value;
    const same = !!again && fields[fields.length - 2]!.value === again;
    match(same);
    if (same && event.target === fields[fields.length - 2]) touch(true);
  }} onSubmit={event => {
    event.preventDefault();
    const fields = event.currentTarget.querySelectorAll<HTMLInputElement>(".pref-secret input");
    const old = current ? fields[0]!.value : "";
    const passphrase = next ? fields[current ? 1 : 0]!.value : "";
    if (next && passphrase !== fields[fields.length - 1]!.value) {
      touch(true);
      fields[fields.length - 1]!.focus();
      return;
    }
    // A new passphrase must be new: the old one may be the reason for the change.
    if (current && next && !recovery && passphrase === old) {
      toast(`Choose a ${noun} that is different from the current one.`, { bad: true });
      fields[1]!.focus();
      return;
    }
    forget(fields);
    run(async () => {
      pending?.(true);
      try {
        await submit(recovery ? { kind: "recovery", recoveryKey: old.trim() } : { kind: "passphrase", passphrase: old }, passphrase, useHello);
      } finally { pending?.(false); }
    });
  }}>
    {current && <><Labeled label={recovery ? "Recovery key" : "Current " + noun}>
      <Secret key={String(recovery)} label={recovery ? "Recovery key" : "Current " + noun} first/></Labeled>
      {!passphraseOnly && <Button kind="quiet" onClick={() => mode(!recovery)}>Use {recovery ? noun : "recovery key"} instead</Button>}</>}
    {next && <><p>{noun === "passphrase" ? "Use several unrelated words you can remember." : "Use five different random words, at least 20 characters in total."}</p>
      <Labeled label={label}><Secret label={label} change={check} first={!current}/></Labeled>
      <Labeled label="Type it again"><Secret label="Type it again" blur={() => touch(true)} error={mismatch ? mismatchId : undefined}/></Labeled>
      {mismatch && <div role="alert" id={mismatchId}>The two {noun}s do not match.</div>}
      <div role="status">{strength && <><meter aria-label="Strength" min={0} max={4} value={strength.strength}/> {strength.hint || (strength.strength === 4 ? "Strong" : "Good")}</>}</div>
      {!current && hello && <Checkbox visible label="Also unlock with Windows Hello on this computer" on={useHello} onChange={choose}/>}
      {!current && noun === "passphrase" && <><div className="pref-note"><Icon name="lock" size={14}/><span>Text, properties, pictures and feeds are protected on disk.</span></div>
        <div className="pref-note"><Icon name="eye" size={14}/><span>{visible}</span></div>
        <Checkbox visible label={"I understand. " + loss} on={agreed} onChange={agree}/></>}</>}
    <div className="pref-actions">{!busy && children}<Button submit kind="primary" size={big ? "lg" : undefined} disabled={busy || !ready || (next && !current && noun === "passphrase" && !agreed)}>{action}</Button></div>
    {current && hello && <Button disabled={busy || !ready} onClick={e => {
      const fields = e.currentTarget.form!.querySelectorAll<HTMLInputElement>(".pref-secret input");
      const value = next ? fields[1]!.value : "";
      if (next && value !== fields[2]!.value) return touch(true);
      forget(fields);
      run(async () => {
        pending?.(true);
        try { await submit({ kind: "hello" }, value, false); } finally { pending?.(false); }
      });
    }}>Confirm with Windows Hello</Button>}
  </form>;
}

export function Recovery({ secret, vaultId, done, cancel, big, confirm, intro, note, action = "Confirm recovery key", fileName = "ClipCatcher-recovery.txt" }: {
  secret: string; /** The vault whose key this is. Leave it out with `confirm`. */ vaultId?: string; done: () => void; cancel?: () => void; /** The main button in the size of a wizard's foot. */ big?: boolean;
  /** What the typed-back key is handed to, in place of the vault's own confirmation: a protected folder has its own. */ confirm?: (recoveryKey: string) => Promise<unknown>;
  /** Other words than the vault's: the first paragraph, the warning, the button, the name of the saved file. */
  intro?: ReactNode; note?: ReactNode; action?: string; fileName?: string;
}) {
  const [saved, set] = useState(false);
  const { busy, run } = useAction();
  return <form className="pref-stack" autoComplete="off" onSubmit={e => {
    e.preventDefault();
    const field = e.currentTarget.querySelector("input.pref-verify") as HTMLInputElement;
    run(async () => {
      if (field.value.trim() !== secret.trim()) {
        field.focus();
        return void toast("The recovery key does not match. Type it again.", { bad: true });
      }
      const recoveryKey = field.value.trim();
      field.value = "";
      if (confirm) await confirm(recoveryKey);
      else await lock.recoveryKeyConfirm({ vaultId: vaultId!, recoveryKey });
      done();
    });
  }}>
    <p>{intro ?? <>Either key or passphrase opens the vault. {loss} This key is shown once.</>}</p>
    <div className="pref-key"><code>{secret}</code><IconButton autoFocus icon="copy" label="Copy the recovery key" onClick={() => {
      navigator.clipboard.writeText(secret).then(() => toast("Copied the recovery key. Paste it somewhere safe, then copy something else."), () => toast("The key could not be copied. Save it as a file instead.", { bad: true }));
    }}/></div>
    <div className="pref-actions"><Button onClick={() => {
      const url = URL.createObjectURL(new Blob([secret], { type: "text/plain" }));
      const a = document.createElement("a");
      a.download = fileName;
      a.href = url;
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    }}>Save as a file</Button><Button onClick={() => window.print()}>Print</Button></div>
    <div className="pref-note warn"><Icon name="warn" size={14}/><span>{note ?? "Keep the key outside the vault and its synced folder, ideally in a password manager. Any previous recovery key stops working when you confirm."}</span></div>
    <Checkbox visible label="I saved the key somewhere else" on={saved} onChange={set}/>
    <Labeled label="Type the recovery key back"><input className="input pref-verify" aria-label="Type the recovery key back" autoComplete="off" required type="password" spellCheck={false}/></Labeled>
    <div className="pref-actions">{cancel && <Button disabled={busy} onClick={cancel}>Keep the old key</Button>}
      <Button submit disabled={!saved || busy} kind="primary" size={big ? "lg" : undefined}>{action}</Button></div>
  </form>;
}
