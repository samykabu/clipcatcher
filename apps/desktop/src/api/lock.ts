// Lock, unlock, passphrase, recovery key, drafts and clips saved while locked. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** Drop the key and close the vault's database. */
export const vaultLock = (input: In<"vault_lock">) => call("vault_lock", input);
/** Unlock with passphrase, recovery key, Windows Hello or the Windows account. */
export const vaultUnlock = (input: In<"vault_unlock">) => call("vault_unlock", input);
/** Strength of a passphrase while it is typed. Nothing is kept. */
export const passphraseCheck = (input: In<"passphrase_check">) => call("passphrase_check", input);
/** Wrap the vault secret with a new passphrase. */
export const passphraseChange = (input: In<"passphrase_change">) => call("passphrase_change", input);
/** Make a new recovery key. It takes effect at recovery_key_confirm. */
export const recoveryKeyNew = (input: In<"recovery_key_new">) => call("recovery_key_new", input);
/** The owner typed the key back: it now counts. */
export const recoveryKeyConfirm = (input: In<"recovery_key_confirm">) => call("recovery_key_confirm", input);
/** Keep the old recovery key. */
export const recoveryKeyCancel = (input: In<"recovery_key_cancel">) => call("recovery_key_cancel", input);
/** Enabling requires the current passphrase. */
export const deviceUnlockSet = (input: In<"device_unlock_set">) => call("device_unlock_set", input);
/** Turn Windows Hello on or off for this vault on this computer. */
export const helloSet = (input: In<"hello_set">) => call("hello_set", input);
/** Lock after a time, lock with Windows, Hello. */
export const lockSettingsGet = (input: In<"lock_settings_get">) => call("lock_settings_get", input);
/** Change the lock timers. */
export const lockSettingsSet = (input: In<"lock_settings_set">) => call("lock_settings_set", input);
/** Keep an unsaved edit in the vault's database: the whole text, the body and the revision it started from. */
export const draftKeep = (input: In<"draft_keep">) => call("draft_keep", input);
/** Forget a kept draft; with `draft`, only the one with that name. */
export const draftDrop = (input: In<"draft_drop">) => call("draft_drop", input);
/**
 * The window's answers to `flush-now`: at once `writing: true` (it heard and writes), then the result.
 * Without a token: it has started and listens.
 */
export const flushDone = (input: In<"flush_done">) => call("flush_done", input);
/** Whether the closing that `flush-now` announced still runs. */
export const flushState = (input: In<"flush_state">) => call("flush_state", input);
/** Clips saved while locked: filed, unknown origin or failed. */
export const waitingClips = (input: In<"waiting_clips">) => call("waiting_clips", input);
/** Look at one waiting clip of unknown origin. */
export const waitingClipGet = (input: In<"waiting_clip_get">) => call("waiting_clip_get", input);
/** Accept an unknown-origin clip into a folder. */
export const waitingClipAccept = (input: In<"waiting_clip_accept">) => call("waiting_clip_accept", input);
/** Throw a waiting clip away. */
export const waitingClipDiscard = (input: In<"waiting_clip_discard">) => call("waiting_clip_discard", input);
