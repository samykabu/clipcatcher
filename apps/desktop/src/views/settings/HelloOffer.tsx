import { useEffect, useState } from "react";
import { lock, type VaultSummary } from "../../api/index";
import { Button, Dialog, toast } from "../../ui/index";
import { Password } from "../vaults/Secrets";

export function HelloOffer({ vault, close }: { vault: VaultSummary; close: () => void }) {
  const vaultId = vault.id;
  const [visible, show] = useState(false);
  const [enable, choose] = useState(false);
  const [saving, pending] = useState(false);
  useEffect(() => {
    let live = true;
    void lock.lockSettingsGet({ vaultId }).then(async settings => {
      if (!live || !settings.helloAvailable || settings.hello || settings.deviceUnlock) return;
      // Remember the offer per vault without keeping its ID in the web view.
      const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(vaultId));
      const key = "hello-offered/" + btoa(String.fromCharCode(...new Uint8Array(digest)));
      if (!live || localStorage.getItem(key)) return;
      const old = "hello-offered/" + vaultId;
      localStorage.setItem(key, "1");
      if (localStorage.getItem(old)) { localStorage.removeItem(old); return; }
      show(true);
    }).catch(() => {}); // Skip the suggestion if we cannot remember it or verify availability.
    return () => { live = false; };
  }, [vaultId]);
  if (!visible) return null;
  return <Dialog title={enable ? "Turn on Windows Hello" : "Unlock faster next time?"} width={400} onClose={() => { if (!saving) close(); }}>
    {enable ? <Password current pending={pending} action="Enable Windows Hello" submit={async current => {
      await lock.helloSet({ vaultId, enabled: true, current });
      close();
      toast("Windows Hello enabled.");
    }}/> : <div className="pref-stack">
      <p>Use your Windows PIN, face or fingerprint for <bdi>{vault.name}</bdi> on this computer.</p>
      <p className="muted">Keep your passphrase and recovery key in your password manager. You need them on another computer.</p>
      <Button kind="primary" size="lg" onClick={() => choose(true)}>Turn on Windows Hello</Button>
      <Button kind="quiet" onClick={close}>Not now</Button>
    </div>}
  </Dialog>;
}
