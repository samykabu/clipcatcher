// Shared shapes of the Cutting mat boundary between the window and the hub.
// plan/cutting-mat-contract.md explains the rules; this folder is the exact wording.
// Type-only: nothing here may run code, so it costs nothing in the bundle.

/** UUID written in `.clipperfeed/vault.json`. Stable across moves and copies of the folder. */
export type VaultId = string;
/** Stable logical clip id, never a path. */
export type ClipId = string;
/** Folder under `clips/`, forward slashes, no leading `clips/`. "" is the root. */
export type FolderPath = string;
export type FeedId = string;
export type ArticleId = string;
/** UUID of a category. Clips and feeds share one category list per vault. */
export type CategoryId = string;
export type PluginId = string;
export type JobId = string;
/** Seconds since 1970, UTC. */
export type UnixSeconds = number;

/** First field of every request that works inside a vault. */
export interface InVault {
  vaultId: VaultId;
}

// --- Errors ---------------------------------------------------------------

/**
 * Every failed command rejects with this object.
 * `message` is short plain English that may be shown as it is. It never holds
 * clip text, a title or a full address.
 */
export interface CommandError {
  code: ErrorCode;
  message: string;
  detail?: ErrorDetail;
}

export type ErrorCode =
  /** The request does not fit the contract. A bug in the caller. */
  | "invalid_input"
  /** The clip, folder, feed, view, canvas, plugin or job is not there (any more). */
  | "not_found"
  | "already_exists"
  /** The thing changed since the caller read it. `detail.kind = "conflict"` where there is a newer version. */
  | "conflict"
  /** The named vault is locked. Nothing about its content is in the answer. */
  | "vault_locked"
  /** The named vault is not the one the hub has open now. Never answered from another vault. */
  | "vault_changed"
  /** The vault folder is missing or cannot be reached. */
  | "vault_unavailable"
  | "vault_read_only"
  /** A save, a PDF or a migration is under way. `detail.kind = "busy"`. */
  | "vault_busy"
  /** Wrong passphrase, recovery key or Windows Hello answer. Deliberately without detail. */
  | "wrong_secret"
  | "weak_passphrase"
  /** The plugin or agent has no permission for this in this vault. */
  | "not_allowed"
  /** Plugin is off, failed, revoked or answered badly. `detail.kind = "plugin"`. */
  | "plugin_failed"
  /** No catalog address is configured in this build. */
  | "catalog_unavailable"
  /** The network or the remote server cannot be reached. */
  | "offline"
  | "timeout"
  | "cancelled"
  /** The paging cursor belongs to a list that changed too much. Start again from the first page. */
  | "stale_cursor"
  /** What the form showed no longer holds (a folder was protected, unlocked or locked since). Nothing was saved; read again. */
  | "stale"
  /** The file name or path would be too long for Windows. */
  | "name_too_long"
  /** This build cannot do it (for example Windows Hello on this PC). */
  | "unsupported"
  | "storage_failure"
  /** An update was not accepted: its description, its size or its signature failed a check. Nothing was installed. */
  | "update_rejected"
  | "internal"
  /** The target is a protected folder that is locked. Unlock the folder (`folder_unlock`) and ask again. */
  | "folder_locked"
  /** A protected folder whose key files are missing or do not open. It stays closed until they are put back. */
  | "folder_damaged"
  /** Made by the client when the hub's answer does not fit the contract. */
  | "contract_error";

export type ErrorDetail =
  | { kind: "conflict"; revision: Revision | null }
  | { kind: "busy"; blockers: Blocker[] }
  | { kind: "vault"; openVaultId: VaultId | null }
  | { kind: "plugin"; pluginId: PluginId; reason: PluginFailure }
  | { kind: "field"; field: string }
  /** Files that stop work on a vault's files: the first few by relative path, and how many more. */
  | { kind: "files"; files: { path: string; reason: string }[]; more: number };

/**
 * What stops a switch or a lock. "unsaved": the window answered the last flush with "something could
 * not be written"; the vault stays open until the person says "close anyway" (`unsaved: "close"`).
 */
export type Blocker = "saving" | "pdf" | "migration" | "feeds" | "unsaved";
/** What a lock or switch the person asked for does when the window could not write everything. Default "ask": refuse with the blocker "unsaved". */
export type WhenUnsaved = "ask" | "close";
/** Why the app asks the window to write. "hide" and "shutdown" close nothing for certain: the window writes and goes on. */
export type FlushReason = "lock" | "auto" | "switch" | "quit" | "close" | "hide" | "shutdown" | "restart";
export type PluginFailure = "off" | "needs_permission" | "revoked" | "crashed" | "too_slow" | "too_large" | "bad_answer";

// --- Paging ---------------------------------------------------------------

export interface PageRequest {
  /** From the previous page. Leave out, or null, for the first page. */
  cursor?: string | null;
  /** 1 to 200. Default 30. */
  limit?: number;
}

export interface Page<T> {
  items: T[];
  /** null at the end of the list. */
  nextCursor: string | null;
  /** How many items the whole list has, for "60 of 412". */
  total: number;
}

/** File revision used to detect a change made elsewhere. Over the bytes on disk (encrypted or plain). */
export interface Revision {
  sizeBytes: number;
  modifiedMs: number;
  /** 64 lowercase hex digits. */
  contentHash: string;
}

/** Text with the matching parts marked, for search results. */
export interface Segment {
  text: string;
  hit: boolean;
}

export type ReadStatus = "unread" | "read" | "all";

/** An undo the hub keeps for a short time. */
export interface Undo {
  token: string;
  expiresAt: UnixSeconds;
}

// --- Long work ------------------------------------------------------------

export type JobKind = "encrypt" | "decrypt" | "rekey" | "export_plain" | "pdf" | "feeds_check" | "catalog_install"
  /** Sealing the files of a folder with the folder's own key, and the reverse. `current` stays null for both. */
  | "folder_protect" | "folder_unprotect";
export type JobPhase = "checking" | "running" | "paused" | "done" | "failed" | "cancelled";

/** One piece of long work. Changes arrive as the `job-changed` event. */
export interface Job {
  id: JobId;
  kind: JobKind;
  /** null for work that belongs to the app (catalog install). */
  vaultId: VaultId | null;
  phase: JobPhase;
  done: number;
  total: number;
  /** Title of the file in hand. null when the vault is locked or there is none. */
  current: string | null;
  canPause: boolean;
  startedAt: UnixSeconds;
  error: CommandError | null;
}
