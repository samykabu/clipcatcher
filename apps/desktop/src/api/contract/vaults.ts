// Vaults, the session, lock and unlock, encryption and migration.
import type { CommandError, FolderPath, InVault, Job, Page, PageRequest, UnixSeconds, VaultId } from "./common";

export type EncryptionState = "none" | "partial" | "full";

export interface VaultSummary {
  id: VaultId;
  name: string;
  /** Absolute folder. Paths are app data, readable without unlocking. */
  path: string;
  /** The one the window shows now. At most one. */
  open: boolean;
  encryption: EncryptionState;
  /** 0 to 100 while `encryption` is "partial", else null. */
  encryptedPercent: number | null;
  /** Encrypted and the key is not in memory. Always false for "none". */
  locked: boolean;
  /** Windows Hello is set up for this vault on this computer. */
  hello: boolean;
  deviceUnlock: boolean;
  /** The folder cannot be found or reached. */
  missing: boolean;
  readOnly: boolean;
  lastOpenedAt: UnixSeconds | null;
  /** Markdown files under the folder. A count of files is readable on disk, so it may show while locked. */
  fileCount: number | null;
  /** Clips saved while locked that are not filed yet. A number only, never titles. */
  waiting: number;
}

export type SessionState =
  /** No vault is chosen: first run. */
  | "none"
  | "opening"
  | "open"
  | "locked"
  /** Closing one vault and opening another. */
  | "switching"
  /**
   * The chosen vault cannot be shown. `problem` says why: it could not open, or (`vault_busy`) it is
   * locking by itself while a file is still being written. Then nothing of it may stay on screen;
   * "locked" follows as soon as its keys are gone, with no action needed.
   */
  | "unavailable";

/** What the window is looking at. Changes arrive as the `session-changed` event. */
export interface Session {
  state: SessionState;
  vault: VaultSummary | null;
  /** Rises with every open, lock, unlock and switch. A late answer with an older number is dropped. */
  generation: number;
  /** While "switching": the vault that opens next. */
  next: VaultId | null;
  problem: CommandError | null;
}

export type Unlock =
  | { kind: "passphrase"; passphrase: string }
  | { kind: "recovery"; recoveryKey: string }
  | { kind: "hello" }
  | { kind: "device" };

export interface VaultCreate {
  name: string;
  /** Folder to create or an empty folder. */
  path: string;
  /** Leave out for a vault without encryption. */
  passphrase?: string;
  hello?: boolean;
}
export interface VaultCreated {
  vault: VaultSummary;
  /** Shown once. The vault is not usable until `recovery_key_confirm` succeeds. null without encryption. */
  recoveryKey: string | null;
  /** Windows Hello was asked for and not turned on: why, in words for the person. The vault is made all the same. */
  helloProblem?: string | null;
}

export interface FolderScan {
  path: string;
  /** A `.clipperfeed/vault.json` is there. */
  isVault: boolean;
  /** Already in the list under this id (moved or copied folder). */
  knownAs: VaultId | null;
  encryption: EncryptionState;
  markdownFiles: number;
  writable: boolean;
  /** OneDrive and similar. The recovery key must not be kept here. */
  synced: boolean;
}

export interface VaultAdd {
  name: string;
  path: string;
  /** Needed when `vault_scan` reported `knownAs`: "copied" gives the folder a new id. */
  duplicate?: "moved" | "copied";
}

// --- Import from Obsidian --------------------------------------------------
export interface ObsidianVault {
  path: string;
  name: string;
  /** The folder cannot be found. */
  missing: boolean;
  /** Obsidian runs and has it open. */
  openNow: boolean;
  lastOpenedAt: UnixSeconds | null;
  notes: number | null;
  attachments: number | null;
}
export interface ObsidianScan {
  path: string;
  name: string;
  /** It has a `.obsidian` folder. */
  isObsidian: boolean;
  openNow: boolean;
  notes: number;
  attachments: number;
  folders: number;
  /** Of the attachments. */
  canvases: number;
  onlineOnly: number;
  /** The first folders at its top, at most 4. */
  topFolders: string[];
  sizeBytes: number;
  saveIn: string;
  freeBytes: number | null;
  fits: boolean;
}
export type ImportReason = "online_only" | "not_text" | "in_use" | "too_large" | "too_long" | "link" | "taken" | "gone" | "name" | "no_space" | "stopped" | "changed_during" | "unreadable";
export interface ObsidianImport {
  /** "interrupted": the app ended, or `problem` stands in the way; it goes on with `obsidian_import_resume`. */
  phase: "copying" | "paused" | "stopping" | "done" | "interrupted";
  vaultId: VaultId;
  /** Of the new vault, or of the new folder. */
  name: string;
  /** The new folder below the clips, when it goes into a vault that was there before. Else null. */
  into: string | null;
  encrypted: boolean;
  /** A later round that only brings what was missed. */
  again: boolean;
  done: number;
  total: number;
  notes: number;
  attachments: number;
  /** At most 200; `missedCount` counts all. */
  missed: { path: string; reason: ImportReason; note: boolean }[];
  missedCount: number;
  /** Links that led nowhere in Obsidian either. At most 200. */
  brokenLinks: { note: string; link: string }[];
  brokenCount: number;
  /**
   * With `into` also: "not_open" (the vault was locked or left), "folder_locked", "folder_gone", and "kept":
   * it was stopped without the Obsidian vault, so the copied files stay; a second stop ends it.
   */
  problem: "source_gone" | "no_space" | "not_removed" | "not_open" | "folder_locked" | "folder_gone" | "kept" | null;
  /** To go on or try again the passphrase of the new vault is needed. */
  needsPassphrase: boolean;
}

export type SwitchWhenBusy =
  /** Fail with `vault_busy` and its blockers, so the window can ask. */
  | "ask"
  /** Let the save or PDF finish, then switch. */
  | "wait"
  /** Stop the PDF, then switch. A save always finishes. */
  | "stop";

export interface PassphraseCheck {
  ok: boolean;
  /** 0 (useless) to 4 (strong). */
  strength: number;
  hint: string | null;
}

export interface LockSettings {
  /** 5, 15, 60, or null for never. */
  lockAfterMinutes: number | null;
  /** Also at sleep and sign-out. */
  lockWithWindows: boolean;
  hello: boolean;
  deviceUnlock: boolean;
  /** This computer can do Windows Hello. */
  helloAvailable: boolean;
}

// --- Clips saved while locked ---------------------------------------------

export type WaitingState = "folder_locked" | "filed" | "unknown_origin" | "failed";
export interface WaitingClip {
  requestId: string;
  state: WaitingState;
  /** Filed successfully, but the inbox copy could not be removed. */
  cleanupFailed?: boolean;
  arrivedAt: UnixSeconds;
  sizeBytes: number;
  /** Known after unlock only. */
  title: string | null;
  folder: FolderPath | null;
  /** For "filed". */
  clipId: string | null;
}
export interface WaitingClipDetail extends WaitingClip {
  /** What the file claims. Shown as text, never followed. */
  claimedUrl: string | null;
  pictures: number;
  markdown: string;
}

// --- Encrypting existing files (part: migrate) ----------------------------

export type MigrationIssue =
  | "low_space" | "open_recovery_records" | "scan_problems" | "online_only_files" | "read_only" | "synced_folder"
  /** A note of another program could not be read: it stays as it is, and so do the pictures of clips. Stops nothing. */
  | "unread_notes";

export interface EncryptCheck {
  issues: MigrationIssue[];
  /** Clips the app made, and their pictures. */
  willEncrypt: number;
  pictures: number;
  /** Could be ours or not. The owner decides for each. */
  uncertain: number;
  /** Notes the app did not make. Left as they are. */
  untouched: number;
  bytes: number;
  freeBytes: number;
  /** What stops the encryption, by name: the first few. Nothing starts until these are gone. */
  blocked: { path: string; reason: SkipReason }[];
  blockedMore: number;
  /** Notes in the clips folder that the app lists as clips and did not make. They stay readable. */
  plainInClips: number;
}

export type PlanGroup = "will_encrypt" | "uncertain" | "untouched";
export interface PlanFile {
  /** Vault-relative path. File names are readable on disk. */
  path: string;
  group: PlanGroup;
  sizeBytes: number;
  /** Why the file is not converted. null for one that is. */
  reason: SkipReason | null;
}

export interface EncryptStart extends InVault {
  /** Vault-relative paths of uncertain files to encrypt too. */
  include: string[];
}

export type MigrationOutcome = "converted" | "skipped" | "failed";
export type SkipReason = "shared_picture" | "not_ours" | "in_use" | "changed_during" | "online_only" | "unreadable" | "too_long" | "left_by_choice"
  | "no_clip_id" | "not_text" | "too_large" | "link" | "unfinished" | "misplaced" | "read_only";
export interface MigrationFile {
  path: string;
  outcome: MigrationOutcome;
  reason: SkipReason | null;
}
export interface MigrationResult {
  /** Folders left out of this vault conversion because they keep their own keys. */
  protectedFolders?: string[];
  kind: "encrypt" | "decrypt" | "rekey" | "export_plain";
  converted: number;
  /** Left as they are: notes of other programs, and whatever else was not converted. */
  skipped: number;
  /** Of `skipped`, those that are not plainly a note of another program. The person should look at them. */
  attention: number;
  failed: number;
  /** Where plain copies may remain. The window has the words for each. */
  leftovers: Leftover[];
  /** For "export_plain": the folder written. */
  folder: string | null;
  /** For "rekey": shown once, confirmed like any new recovery key. */
  recoveryKey: string | null;
  finishedAt: UnixSeconds;
}
export type Leftover = "onedrive_history" | "onedrive_bin" | "recycle_bin" | "backups" | "shadow_copies" | "search_index";

export interface EncryptionStatus {
  /** Relative paths only, after unlock. These files have not been accepted. */
  problems?: { path: string; code: "unknown_origin" | "unreadable" | "frontmatter" }[];
  state: EncryptionState;
  encryptedPercent: number | null;
  /** The running or paused migration, if any. */
  job: Job | null;
  /** The last finished run, kept until dismissed. */
  lastResult: MigrationResult | null;
  /** Notes not made by the app that stay plain. */
  plainNotes: number;
}

export type MigrationFilesRequest = InVault & PageRequest & { outcome: MigrationOutcome };
export type PlanRequest = InVault & PageRequest & { group: PlanGroup };
export type PlanPage = Page<PlanFile>;
