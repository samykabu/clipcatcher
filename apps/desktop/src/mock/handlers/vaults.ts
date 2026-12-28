// The list of vaults, the session, lock and unlock, and clips saved while locked.
import type { LockSettings, WaitingClip, WaitingClipDetail } from "../../api/contract/vaults";
import { makeClip } from "../data/make.ts";
import { emptyData } from "../data/make.ts";
import type { SomeHandlers } from "../engine/ctx";
import { needUnlocked } from "../engine/protect.ts";
import { HELLO_AVAILABLE, WEAK, strongEnough, lastFlush, lockVault, quit, waitForWork, needSecret, newRecoveryKey, openVault, settleBusy, strengthOf, unlockVault } from "../engine/session.ts";
import type { VaultData, VaultRec, World } from "../engine/types";
import { fail, hash32, isText, lastPart, uuid } from "../engine/util.ts";
import {
  changed, emitSession, emitVaults, findVault, keepUndo, newId, nowS, open, sessionOf, summaryOf, takeUndo, touchFolder,
} from "../engine/world.ts";

const named = (w: World, id: string): VaultRec => findVault(w, id) ?? fail("not_found", "That vault is not in the list.");
const samePath = (a: string, b: string): boolean => a.replace(/[\\/]+$/, "").toLowerCase() === b.replace(/[\\/]+$/, "").toLowerCase();

function lockSettings(v: VaultRec): LockSettings {
  return { lockAfterMinutes: v.lockAfterMinutes, lockWithWindows: v.lockWithWindows, hello: v.hello, helloAvailable: HELLO_AVAILABLE, deviceUnlock: v.deviceUnlock };
}

function newVault(w: World, name: string, path: string, files: number): VaultRec {
  const id = uuid(`vault/${path}/${w.seq += 1}`);
  return {
    id, name, path, encryption: "none", encryptedPercent: null, locked: false, hello: false, deviceUnlock: false, missing: false, readOnly: false,
    lastOpenedAt: null, files, passphrase: null, recoveryKey: null, pendingRecoveryKey: null, lockAfterMinutes: null,
    lockWithWindows: false, pendingWaiting: 0, waitingSeed: 0, allow: {}, lastResult: null, migrationFiles: [], plainNotes: files,
    // As the hub: no folder for PDFs and exports is chosen on the first day.
    build: (): VaultData => emptyData(""), data: null,
  };
}

function checkName(w: World, name: unknown, except?: string): string {
  if (!isText(name)) return fail("invalid_input", "Give the vault a name.", { kind: "field", field: "name" });
  const clean = name.trim();
  if (clean.length > 60) fail("name_too_long", "That name is too long.");
  if (w.vaults.some((v) => v.id !== except && v.name.toLowerCase() === clean.toLowerCase())) fail("already_exists", "A vault with that name is already listed.");
  return clean;
}

const publicWaiting = (x: WaitingClipDetail): WaitingClip => ({
  requestId: x.requestId, state: x.state, arrivedAt: x.arrivedAt, sizeBytes: x.sizeBytes, title: x.title, folder: x.folder, clipId: x.clipId,
});

function emitWaiting(w: World, v: VaultRec, d: VaultData): void {
  w.bus.emit("waiting-clips", {
    vaultId: v.id, waiting: d.waiting.filter((x) => x.state !== "filed").length,
    unknownOrigin: d.waiting.filter((x) => x.state === "unknown_origin").length,
  });
  emitVaults(w);
}

export const vaults = {
  vaults_list: (_i, w) => w.vaults.map((v) => summaryOf(w, v)),
  session_get: (_i, w) => sessionOf(w),
  vault_scan(input, w) {
    if (!isText(input.path)) fail("invalid_input", "Choose a folder.", { kind: "field", field: "path" });
    if (/missing|offline-drive/i.test(input.path)) fail("vault_unavailable", "That folder cannot be reached.");
    const known = w.vaults.find((v) => samePath(v.path, input.path));
    return {
      path: input.path, isVault: !!known || /vault/i.test(lastPart(input.path)), knownAs: known?.id ?? null,
      encryption: known?.encryption ?? "none", markdownFiles: known ? summaryOf(w, known).fileCount ?? 0 : hash32(input.path) % 240,
      writable: !/read-?only/i.test(input.path), synced: /onedrive|dropbox|google drive/i.test(input.path),
    };
  },
  vault_create(input, w) {
    const name = checkName(w, input.name);
    if (!isText(input.path)) fail("invalid_input", "Choose a folder.", { kind: "field", field: "path" });
    if (input.path.length > 200) fail("name_too_long", "That folder path is too long for Windows.");
    if (w.vaults.some((v) => samePath(v.path, input.path))) fail("already_exists", "That folder is already a vault in the list.");
    const v = newVault(w, name, input.path, 0);
    let recoveryKey: string | null = null;
    if (input.passphrase !== undefined) {
      if (strengthOf(input.passphrase) < 3) fail("weak_passphrase", "Choose a longer passphrase. Four or more words work well.");
      v.encryption = "full";
      v.passphrase = input.passphrase;
      v.hello = input.hello === true;
      recoveryKey = newRecoveryKey(w, v);
      v.pendingRecoveryKey = recoveryKey;
    }
    w.vaults.push(v);
    if (!w.app.setupDone) {
      w.app.setupDone = true;
      w.bus.emit("app-settings-changed", {});
    }
    emitVaults(w);
    return { vault: summaryOf(w, v), recoveryKey };
  },
  vault_add(input, w) {
    if (!isText(input.path)) fail("invalid_input", "Choose a folder.", { kind: "field", field: "path" });
    if (/missing|offline-drive/i.test(input.path)) fail("vault_unavailable", "That folder cannot be reached.");
    const known = w.vaults.find((v) => samePath(v.path, input.path));
    if (known && input.duplicate !== "copied") fail("already_exists", "That folder is already a vault in the list.");
    const name = checkName(w, input.name);
    const v = newVault(w, name, input.path, hash32(input.path) % 240);
    w.vaults.push(v);
    if (!w.app.setupDone) {
      w.app.setupDone = true;
      w.bus.emit("app-settings-changed", {});
    }
    emitVaults(w);
    return summaryOf(w, v);
  },
  vault_rename(input, w) {
    const v = named(w, input.vaultId);
    v.name = checkName(w, input.name, v.id);
    emitVaults(w);
    if (v.id === w.openVaultId) emitSession(w);
    return summaryOf(w, v);
  },
  vault_remove(input, w) {
    const at = w.vaults.findIndex((v) => v.id === input.vaultId);
    const v = named(w, input.vaultId);
    if (v.id === w.openVaultId) fail("conflict", "Open another vault first. The open vault cannot be removed.");
    v.deviceUnlock = false;
    w.vaults.splice(at, 1);
    if (input.deleteAppData) v.data = null;
    emitVaults(w);
    return { undo: keepUndo(w, "vault", null, () => { w.vaults.splice(Math.min(at, w.vaults.length), 0, v); emitVaults(w); return v; }) };
  },
  vault_remove_undo: (input, w) => summaryOf(w, takeUndo<VaultRec>(w, input.token, "vault", null)),
  vault_reveal(input, w) {
    if (named(w, input.vaultId).missing) fail("vault_unavailable", "This vault's folder cannot be found.");
    return null;
  },
  async vault_open(input, w) {
    const v = named(w, input.vaultId);
    if (w.switchingTo) fail("vault_busy", "Another vault is opening. Wait a moment.", { kind: "busy", blockers: [] });
    await openVault(w, v, input.whenBusy, input.unsaved);
    return sessionOf(w);
  },

  // --- lock ---
  async vault_lock(input, w) {
    const v = named(w, input.vaultId);
    if (v.encryption === "none") fail("unsupported", "This vault is not encrypted, so it cannot be locked.");
    if (!v.locked) {
      // Work that holds the lock up is waited for, stopped or reported first. The window writes its
      // drafts into the open vault as the last thing before it closes, not before a wait.
      await waitForWork(w, v, input.whenBusy);
      settleBusy(w, v, input.whenBusy);
      const end = v.id === w.openVaultId ? await lastFlush(w, "lock", input.unsaved) : () => {};
      lockVault(w, v);
      end();
    }
    return sessionOf(w);
  },
  vault_unlock(input, w) {
    const v = named(w, input.vaultId);
    if (v.missing) fail("vault_unavailable", "This vault's folder cannot be found.");
    if (v.encryption === "none" || !v.locked) return sessionOf(w);
    if (input.with?.kind === "hello" && w.sw.current.cancelHello) fail("cancelled", "Windows Hello was cancelled.");
    if (input.with?.kind === "device") {
      if (!v.deviceUnlock) fail("unsupported", "Use your passphrase to unlock this vault.");
    } else needSecret(v, input.with);
    unlockVault(w, v);
    return sessionOf(w);
  },
  passphrase_check(input) {
    const strength = strengthOf(input.passphrase);
    // The one rule (engine/session.ts) says whether it is good enough, for a vault and for a protected folder.
    const ok = strongEnough(input.passphrase);
    const hint = ok ? null : String(input.passphrase ?? "").length < 8 ? "Use at least 8 characters." : WEAK;
    return { ok, strength: ok ? Math.max(3, strength) : Math.min(2, strength), hint };
  },
  passphrase_change(input, w) {
    const { v } = open(w);
    if (v.encryption === "none") fail("unsupported", "This vault is not encrypted.");
    needSecret(v, input.current);
    if (strengthOf(input.next) < 3) fail("weak_passphrase", "Choose a longer passphrase. Four or more words work well.");
    v.passphrase = input.next;
    v.deviceUnlock = false;
    emitVaults(w);
    return null;
  },
  recovery_key_new(input, w) {
    const { v } = open(w);
    if (v.encryption === "none") fail("unsupported", "This vault is not encrypted.");
    needSecret(v, input.current);
    v.pendingRecoveryKey = newRecoveryKey(w, v);
    return { recoveryKey: v.pendingRecoveryKey };
  },
  async recovery_key_confirm(input, w) {
    const v = named(w, input.vaultId);
    if (v.pendingRecoveryKey === null) fail("not_found", "There is no new recovery key to confirm.");
    if (String(input.recoveryKey).trim().toUpperCase() !== v.pendingRecoveryKey) fail("wrong_secret", "That did not match. Try again.");
    // The key of a re-encryption is put in place by a restart of the app: the window writes first, and
    // unwritten work stops the step with the key still unconfirmed.
    if (v.lastResult?.kind === "rekey" && v.id === w.openVaultId && !v.locked) (await lastFlush(w, "restart", undefined))();
    v.recoveryKey = v.pendingRecoveryKey;
    if (v.lastResult?.kind === "rekey") v.lastResult.recoveryKey = null;
    v.pendingRecoveryKey = null;
    return null;
  },
  recovery_key_cancel(_i, w) {
    const { v } = open(w);
    v.pendingRecoveryKey = null;
    if (v.lastResult?.kind === "rekey") v.lastResult.recoveryKey = null;
    return null;
  },
  device_unlock_set(input, w) {
    const { v } = open(w);
    if (v.encryption === "none") fail("unsupported", "This vault is not encrypted.");
    if (input.enabled) {
      if (input.current?.kind !== "passphrase") fail("wrong_secret", "Enter your current passphrase.");
      needSecret(v, input.current);
    }
    v.deviceUnlock = input.enabled;
    emitVaults(w);
    return lockSettings(v);
  },
  hello_set(input, w) {
    const { v } = open(w);
    if (v.encryption === "none") fail("unsupported", "This vault is not encrypted.");
    if (input.enabled) {
      if (!input.current || input.current.kind === "hello") fail("wrong_secret", "That did not match. Try again.");
      needSecret(v, input.current);
    }
    v.hello = input.enabled;
    emitVaults(w);
    return lockSettings(v);
  },
  lock_settings_get: (_i, w) => lockSettings(open(w).v),
  lock_settings_set(input, w) {
    const { v } = open(w);
    const change = input.change ?? {};
    if (change.lockAfterMinutes !== undefined) {
      if (![5, 15, 60, null].includes(change.lockAfterMinutes)) fail("invalid_input", "Choose 5, 15 or 60 minutes, or never.", { kind: "field", field: "lockAfterMinutes" });
      v.lockAfterMinutes = change.lockAfterMinutes;
    }
    if (change.lockWithWindows !== undefined) v.lockWithWindows = change.lockWithWindows;
    changed(w, ["settings"]);
    return lockSettings(v);
  },
  draft_keep(input, w) {
    const { d } = open(w);
    const clip = d.clips.find((c) => c.id === input.id) ?? fail("not_found", "That clip is gone.");
    if (typeof input.markdown !== "string" || (input.draft !== undefined && (typeof input.draft !== "string" || !input.draft || input.draft.length > 128))
      || (input.text != null && typeof input.text !== "string") || (input.baseRevision != null && typeof input.baseRevision !== "object")) fail("invalid_input", "Check the supplied details.");
    clip.draft = { id: input.draft ?? `draft-${newId(w, "draft")}`, text: input.text ?? null, markdown: input.markdown, baseRevision: input.baseRevision ?? null, savedAt: nowS(w) };
    return null;
  },
  draft_drop(input, w) {
    const clip = open(w).d.clips.find((c) => c.id === input.id);
    // With a name, only that draft goes: a newer one of the same clip stays.
    if (clip?.draft && (input.draft === undefined || clip.draft.id === input.draft)) clip.draft = null;
    return null;
  },
  flush_done(input, w) {
    w.flush.listening = true;
    if (typeof input.token === "number") w.flush.waiting.get(input.token)?.(input.writing === true ? "heard" : input.unsaved === true ? "unsaved" : "written");
    return null;
  },
  flush_state: (input, w) => ({ closing: w.flush.open.has(input.token) || w.switchingTo !== null }),
  async app_quit(input, w) {
    await quit(w, input.unsaved);
    return null;
  },
  waiting_clips(_i, w) {
    const { d } = open(w);
    const items = d.waiting.map(publicWaiting);
    for (const f of d.protected) {
      if (f.locked && f.waiting && !f.gone) items.push({
        requestId: "folder-" + f.folderId, state: "folder_locked", folder: f.path,
        title: null, clipId: null, arrivedAt: 0, sizeBytes: 0,
      });
    }
    return items;
  },
  waiting_clip_get(input, w) {
    const item = open(w).d.waiting.find((x) => x.requestId === input.requestId) ?? fail("not_found", "That clip is no longer waiting.");
    return item;
  },
  waiting_clip_accept(input, w) {
    const { v, d } = open(w);
    const item = d.waiting.find((x) => x.requestId === input.requestId) ?? fail("not_found", "That clip is no longer waiting.");
    if (item.state === "filed") return publicWaiting(item);
    const folder = input.folder ?? d.defaultFolder;
    needUnlocked(d, folder);
    if (folder !== "" && !d.folders.includes(folder)) fail("not_found", "That folder does not exist.");
    const title = item.title ?? "Untitled page";
    if (title.length > 180) fail("name_too_long", "The title is too long for a file name.");
    const clip = makeClip({
      vault: `${v.id}/accepted/${item.requestId}`, title, folder, markdown: item.markdown, savedAt: nowS(w),
      site: "unknown.example", read: false, picture: false,
    });
    d.clips.push(clip);
    Object.assign(item, { state: "filed", folder, clipId: clip.id });
    touchFolder(d, folder);
    emitWaiting(w, v, d);
    changed(w, ["clips", "folders", "home"], { clipIds: [clip.id], folder });
    return publicWaiting(item);
  },
  waiting_clip_discard(input, w) {
    const { v, d } = open(w);
    const at = d.waiting.findIndex((x) => x.requestId === input.requestId);
    if (at === -1) fail("not_found", "That clip is no longer waiting.");
    d.waiting.splice(at, 1);
    emitWaiting(w, v, d);
    return null;
  },
} satisfies SomeHandlers;
