// What the mock keeps in memory. Nothing here is part of the contract.
import type { ArrivalLine } from "../../api/contract/clips";
import type {
  ArticleId, CategoryId, ClipId, FeedId, FolderPath, Job, JobId, PluginId, Revision, UnixSeconds, VaultId,
} from "../../api/contract/common";
import type { EncryptionState, MigrationFile, MigrationResult, WaitingClipDetail } from "../../api/contract/vaults";
import type {
  Attachment, CanvasEdge, CanvasGroup, CanvasNode, ClipOrigin, SavedView, SwitcherKindLike,
} from "./types-extra";
import type { FeedProblem, SavedSearch } from "../../api/contract/feeds";
import type {
  AgentAccess, AgentFolderMode, AgentKey, AppSettings, BrowserConnection, AgentFolderProtection, UpdateState, VaultSettings, WhatsNew,
} from "../../api/contract/settings";
import type { Blocker } from "../../api/contract/common";
import type {
  CatalogDetail, Contribution, Field, FieldValues, PdfOrder, PermissionSet, PluginCommand, PluginSource, PluginUpdate,
  PreviewSpec, Review,
} from "../../api/contract/plugins";
import type { Bus } from "./bus";
import type { Clock } from "./clock";
import type { Switches } from "./switches";

export interface ClipRec {
  id: ClipId;
  title: string;
  folder: FolderPath;
  markdown: string;
  tags: string[];
  categoryId: CategoryId | null;
  suggestedCategoryId: CategoryId | null;
  /** Address of the page. null for an own note. */
  source: string | null;
  author: string | null;
  published: string | null;
  savedAt: UnixSeconds | null;
  feedTitle: string | null;
  minutes: number;
  words: number;
  read: boolean;
  rtl: boolean;
  picture: string | null;
  own: boolean;
  progress: number;
  origin: ClipOrigin;
  /** Rises with every save; part of the revision. */
  version: number;
  modifiedMs: number;
  attachments: Attachment[];
  draft: { id: string; text: string | null; markdown: string; baseRevision: Revision | null; savedAt: UnixSeconds } | null;
}

export interface ArticleRec {
  id: ArticleId;
  feedId: FeedId;
  title: string;
  url: string;
  excerpt: string;
  content: string | null;
  authors: string[];
  publishedAt: UnixSeconds | null;
  minutes: number;
  read: boolean;
  later: boolean;
  starred: boolean;
  clipIds: ClipId[];
  rtl: boolean;
  picture: string | null;
}

export interface FeedRec {
  id: FeedId;
  url: string;
  title: string;
  site: string;
  categoryId: CategoryId | null;
  everyMinutes: number;
  suggestFirst: boolean;
  enabled: boolean;
  rtl: boolean;
  lastCheckedAt: UnixSeconds | null;
  retryAfter: UnixSeconds | null;
  problem: FeedProblem | null;
}

export interface CanvasRec {
  id: string;
  name: string;
  revision: number;
  view: { x: number; y: number; zoom: number };
  nodes: CanvasNode[];
  groups: CanvasGroup[];
  edges: CanvasEdge[];
  updatedAt: UnixSeconds;
}

export interface NoteRec {
  id: string;
  title: string;
  path: string;
  markdown: string;
}

/** One protected folder: a folder with a key of its own. See engine/protect.ts. */
export interface ProtectedRec {
  /** The folder itself. Follows a rename or a move. */
  path: FolderPath;
  folderId: string;
  locked: boolean;
  /** Its key files are gone: it behaves as locked and cannot be unlocked. */
  damaged: boolean;
  password: string;
  recoveryKey: string;
  pendingRecoveryKey: string | null;
  hello: boolean;
  /**
   * While locked: the clips and the folders below it, taken out of `VaultData.clips` and `VaultData.folders`,
   * so that no list, count, search or link can show them. `at` is the folder's path when they were taken.
   */
  hidden: { at: FolderPath; folders: FolderPath[]; clips: ClipRec[] } | null;
  /** The protect or unprotect job, running, paused, stopped or done. */
  jobId: JobId | null;
  lastResult: MigrationResult | null;
  files: MigrationFile[];
  /** A clip was saved into it while it was locked. Filed at the next unlock. */
  waiting: boolean;
  /** Notes of other programs that came while it was locked (engine/arrive.ts), and one that is still readable. */
  arrived: number;
  held: number;
  recent: ArrivalLine[];
  /** The protection was removed. The record stays for the result list of that run. */
  gone: boolean;
}

/** A key as the mock keeps it. `as` is the protection a folder had when it was chosen: one chosen as normal and protected later has left the key. */
export interface AgentKeyRec extends Omit<AgentKey, "scopes"> {
  scopes: { vaultId: VaultId; mode: AgentFolderMode; memory: boolean; folders: { path: FolderPath; as: AgentFolderProtection }[] }[];
}

/** Everything inside one vault. Swapped as a whole when the window switches vaults. */
export interface VaultData {
  /** Protected folders, and passwords typed for a folder whose recovery key was not typed back yet. */
  protected: ProtectedRec[];
  protectSetups: { path: FolderPath; password: string; recoveryKey: string; hello: boolean }[];
  folders: FolderPath[];
  /** Protected folders and whether each is unlocked now. Folders inside one are protected with it; the rest are normal. */
  protectedFolders: Record<FolderPath, "locked" | "open">;
  /** Clips/Memory, which is not in `folders`. */
  memoryProtection: AgentFolderProtection;
  defaultFolder: FolderPath;
  recentFolders: FolderPath[];
  clips: ClipRec[];
  notes: NoteRec[];
  categories: { id: CategoryId; name: string }[];
  feeds: FeedRec[];
  articles: ArticleRec[];
  views: SavedView[];
  searches: SavedSearch[];
  /** The window's tabs for this vault (`layout_get`, `layout_set`). */
  layout?: Record<string, unknown> | null;
  canvases: CanvasRec[];
  settings: VaultSettings;
  waiting: WaitingClipDetail[];
  /** Articles Home should not suggest again. */
  skipped: ArticleId[];
  /** Newest first: what the quick switcher shows before anything is typed. */
  recent: { kind: SwitcherKindLike; id: string }[];
  pdfNames: string[];
  pdfJobId: JobId | null;
  pdfOrder: PdfOrder | null;
  rememberedOptions: Record<PluginId, FieldValues>;
  pluginValues: Record<PluginId, FieldValues>;
  lastCheckedAt: UnixSeconds | null;
}

export interface VaultRec {
  id: VaultId;
  name: string;
  path: string;
  encryption: EncryptionState;
  encryptedPercent: number | null;
  locked: boolean;
  hello: boolean;
  deviceUnlock: boolean;
  missing: boolean;
  readOnly: boolean;
  lastOpenedAt: UnixSeconds | null;
  /** Shown while the data was never built (a locked vault). */
  files: number;
  passphrase: string | null;
  recoveryKey: string | null;
  pendingRecoveryKey: string | null;
  lockAfterMinutes: number | null;
  lockWithWindows: boolean;
  /** Clips saved while locked that nobody has looked at yet. */
  pendingWaiting: number;
  /** How many clips arrive the next time this vault is locked. */
  waitingSeed: number;
  allow: Record<PluginId, { allowedAt: UnixSeconds; keep: "once" | "always" }>;
  lastResult: MigrationResult | null;
  migrationFiles: MigrationFile[];
  plainNotes: number;
  build: (nowSeconds: number) => VaultData;
  data: VaultData | null;
}

export interface PluginRec {
  id: PluginId;
  name: string;
  publisher: string;
  bundled: boolean;
  source: PluginSource;
  category: string;
  version: string;
  summary: string;
  icon: string;
  sizeBytes: number;
  updatedAt: UnixSeconds | null;
  review: Review | null;
  enabled: boolean;
  problem: string | null;
  revoked: boolean;
  writeUp: string;
  homepage: string | null;
  licence: string | null;
  permissions: PermissionSet;
  commands: PluginCommand[];
  contributions: Omit<Contribution, "pluginId" | "pluginName" | "pinned" | "ready">[];
  /** "place/command" of pinned commands. */
  pinned: string[];
  settings: Field[];
  values: FieldValues;
  settingsReset: string[];
  options: Field[];
  previews: PreviewSpec[];
  pendingUpdate: PluginUpdate | null;
  /** An update the next check finds. */
  nextUpdate: PluginUpdate | null;
}

export type CatalogRec = Omit<CatalogDetail, "installed" | "installing">;

export interface JobRec {
  job: Job;
  stepMs: number;
  perStep: number;
  timer: number | null;
  /** Titles of the files, to show the one in hand. */
  titles: string[];
  onStep: ((rec: JobRec) => void) | null;
  onDone: ((rec: JobRec) => void) | null;
  /** Fails when the job cannot go on now (a folder job while its folder is locked). */
  gate: (() => void) | null;
}

export interface UndoRec {
  kind: string;
  vaultId: VaultId | null;
  expiresAt: UnixSeconds;
  run: () => unknown;
}

export interface World {
  /** A note another program has open is free again (engine/arrive.ts). */
  freed?: (() => void) | null;
  /** The import from Obsidian (handlers/obsidian.ts). */
  obsidian?: import("../handlers/obsidian").ObsidianMock;
  bus: Bus;
  clock: Clock;
  /** The live switches. */
  sw: { current: Switches };
  generation: number;
  openVaultId: VaultId | null;
  /** While a switch is under way. */
  switchingTo: VaultId | null;
  /**
   * A lock that came by itself and cannot finish yet (a file is still being written): the vault is hidden
   * as "unavailable" with the reason, and the window is told again every second until it is locked.
   */
  owed: boolean;
  /** A closing still runs (its last turns): `session_get` and the event say "switching", with no next vault. */
  closing: boolean;
  vaults: VaultRec[];
  app: AppSettings;
  plugins: PluginRec[];
  catalog: CatalogRec[];
  catalogCheckedAt: UnixSeconds | null;
  installing: PluginId[];
  agents: Omit<AgentAccess, "keys" | "folders"> & { keys: AgentKeyRec[] };
  browsers: BrowserConnection[];
  jobs: Map<JobId, JobRec>;
  undo: Map<string, UndoRec>;
  /** Finished plugin files that wait to be saved. */
  files: Map<string, { name: string; sizeBytes: number }>;
  seq: number;
  commands: number;
  /** What the folder and file choosers answer. null means "cancelled". */
  pick: { folder: string | null; file: string | null };
  /** How long a vault switch shows "switching", in milliseconds. */
  switchMs: number;
  cancelledRuns: Set<string>;
  /** Folders plugins were added from. */
  pluginFolders: string[];
  /** Asking the window to write what is unsaved before a vault closes, as the hub does. */
  flush: {
    listening: boolean; next: number;
    /** Who waits for the window: "heard" keeps the wait going, a result ends it. */
    waiting: Map<number, (word: "heard" | "written" | "unsaved") => void>;
    /** The closings the window was told of that have not ended. */
    open: Set<number>;
    /** The waits of the hub (flush.rs), in milliseconds. */
    ms: { heard: number; write: number; anyway: number };
  };
  /** For tests: the app has quit (the window would be gone). */
  quitted: boolean;
  /**
   * The app updating itself. `busy`: work that refuses "Restart to update", for tests.
   * `stepMs`: how long one fifth of the download takes.
   */
  update: { state: UpdateState; timer: number | null; stepMs: number; busy: Blocker[] };
  /** "What's new": the version that runs, and the one last seen while there is news. */
  news: WhatsNew;
  /**
   * For tests: "wait, then lock or switch" waits for this before the PDF counts as done, as the hub waits
   * for the real job. null: the PDF is done at once.
   */
  busyGate: Promise<void> | null;
}

export type { EncryptionState };
