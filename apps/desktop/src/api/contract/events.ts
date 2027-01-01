// Events the hub sends to the window. Each is a Tauri event with this name and payload.
// An event says "this changed, ask again"; it never carries clip text or titles. One exception:
// `folder-arrivals` names the files of a folder that is open, and only then.
import type { ClipId, FlushReason, FolderPath, Job, PluginId, VaultId } from "./common";
import type { FolderArrivals } from "./clips";
import type { ObsidianImport, Session, VaultSummary } from "./vaults";
import type { FeedCounts } from "./feeds";
import type { BrowserConnection, UpdateState } from "./settings";
import type { CatalogStatus } from "./plugins";
import type { Part } from "./commands";

/** What changed inside a vault. The window reloads the lists that show it. */
export type ChangeKind =
  | "clips" | "folders" | "tags" | "views" | "canvases" | "categories" | "feeds" | "articles" | "settings" | "home";

export interface EventMap {
  /**
   * The session opened, locked, unlocked, switched or failed. On "locked" the window drops everything it holds.
   * A protected folder that locks (`folder_lock`) also sends this: state "open" with a higher
   * generation, so the window rebuilds its screens and drops answers that were on their way.
   */
  "session-changed": Session;
  /** A vault was added, renamed, removed, or its state changed. */
  "vaults-changed": { vaults: VaultSummary[] };
  /**
   * Something inside the open vault changed. `generation` is the session's; older ones are ignored.
   * Also after a protected folder was unlocked, a clip that waited for it was filed, or its job ended:
   * kinds `folders`, `clips`, `tags`, `categories`, `home`, with `folder`.
   */
  "vault-data-changed": { vaultId: VaultId; generation: number; kinds: ChangeKind[]; clipIds?: ClipId[]; folder?: FolderPath };
  /** A clip's file changed on disk while it may be open in an editor. */
  "clip-changed-outside": { vaultId: VaultId; id: ClipId };
  /** Unread numbers and the state of feed checks. */
  "feeds-counts": { vaultId: VaultId; counts: FeedCounts };
  /** A job started, moved on, paused or ended. For `folder_protect` and `folder_unprotect`, `current` stays null. */
  "job-changed": { job: Job };
  /** Notes another program put into a protected folder are encrypted. Progress, the end, and what waits. */
  "folder-arrivals": FolderArrivals;
  /** The whole state; null when it ended and left nothing to say. */
  "obsidian-import": ObsidianImport | null;
  /** Clips saved while locked were filed or need a decision. A number only. */
  "waiting-clips": { vaultId: VaultId; waiting: number; unknownOrigin: number };
  /** The app will lock this vault in `seconds`. */
  "lock-soon": { vaultId: VaultId; seconds: number };
  /**
   * The vault is about to close (lock by any path, switch, quit, window close, restart). The window answers
   * `flush_done` with the token twice: at once with `writing: true`, so the app knows it is alive, and when
   * the writing is over with the result. The app waits a short time for the first answer and longer for the
   * second; a result that does not come counts as unwritten. Token 0 needs no answer.
   */
  "flush-now": { token: number; reason?: FlushReason; /** The closing goes on whatever the answer ("Close anyway"). */ anyway?: boolean };
  /**
   * The closing that `flush-now` announced has ended, with the session changed or not: the window takes input
   * again. A window that never hears this asks `flush_state` and stays as it is while the closing runs.
   */
  "flush-end": { token: number };
  "browser-changed": { connections: BrowserConnection[] };
  /** Installed, removed, turned on or off, allowed, failed, update found. */
  "plugins-changed": { pluginId: PluginId | null };
  "catalog-changed": { status: CatalogStatus };
  /** The extension, the tray or a second start asks the window to show something. */
  "open-request": { vaultId: VaultId | null; view: "clip" | "feeds" | "home" | "settings" | "unlock"; itemId: string | null };
  "app-settings-changed": Record<string, never>;
  /** A check ended, a newer version is on offer, the download moved on or ended. The whole state. */
  "update-changed": UpdateState;
}

export type EventName = keyof EventMap;

export interface EventMeta {
  part: Part;
  /** "" when new; else the event of today it grows from. */
  today: string;
  what: string;
}
const e = (part: Part, today: string, what: string): EventMeta => ({ part, today, what });

export const EVENTS: Record<EventName, EventMeta> = {
  "session-changed": e("vaults", "", "Open, locked, unlocked, switching, unavailable"),
  "vaults-changed": e("vaults", "", "The list of vaults or one vault's state changed"),
  "vault-data-changed": e("vaults", "library-changed", "Lists inside the open vault changed"),
  "clip-changed-outside": e("encrypt", "", "A clip's file changed on disk"),
  "feeds-counts": e("vaults", "library-changed", "Unread numbers and feed check state"),
  "job-changed": e("vaults", "pdf-job-changed", "Progress of PDF, migration, export, feed check, install"),
  "obsidian-import": e("vaults", "", "The import of a vault from Obsidian moved on, waits or ended"),
  "folder-arrivals": e("encrypt", "", "Notes put into a protected folder are being encrypted"),
  "waiting-clips": e("encrypt", "", "Clips saved while locked"),
  "lock-soon": e("encrypt", "", "Automatic lock is about to happen"),
  "flush-now": e("encrypt", "", "Write what is unsaved now: the vault is about to close"),
  "flush-end": e("encrypt", "", "The closing that flush-now announced has ended"),
  "browser-changed": e("vaults", "", "A browser connected or disconnected"),
  "plugins-changed": e("plugins", "", "Installed plugins or their state changed"),
  "catalog-changed": e("plugins", "", "The catalog was fetched, went offline or expired"),
  "open-request": e("vaults", "library-open", "Show a clip, the feeds, or the unlock screen"),
  "app-settings-changed": e("vaults", "", "App settings changed, for example the theme from the tray"),
  "update-changed": e("update", "", "Where the app stands with updating itself"),
};

/** Events of the earlier window that the hub still sends. No screen listens to them. */
export const LEGACY_EVENTS: readonly string[] = [];
