// Settings of the app and of one vault, the browser connection, and AI agents.
import type { ErrorCode, FolderPath, UnixSeconds, VaultId } from "./common";
import type { ArticleLayout } from "./clips";

/** What this build can do. A screen hides what is false instead of showing a dead button. */
export interface Features {
  vaults: boolean;
  encryption: boolean;
  migration: boolean;
  hello: boolean;
  /** A catalog address is configured. false means "The catalog is not available yet". */
  catalog: boolean;
  pluginsInEncryptedVaults: boolean;
  clipFromAddress: boolean;
  agentVaultAccess: boolean;
}

export interface AppInfo {
  version: string;
  /** Where app data lives, for "Show data folder". */
  dataFolder: string;
  features: Features;
  /** First run is finished. */
  setupDone: boolean;
}

export type Theme = "system" | "light" | "dark";

/** Belongs to the app, whichever vault is open. Kept in the plain `app.db`. */
export interface AppSettings {
  theme: Theme;
  /** Show pictures. Off: lists, articles and clips show none, and the app fetches no picture from the web. */
  pictures: boolean;
  /** Start at sign-in, with only the tray icon. */
  openAtStartup: boolean;
  /** Properties of a clip: open, closed, or as left last time. */
  propertiesDefault: "open" | "closed" | "left";
  editorStartsIn: "visual" | "source";
  slashMenu: boolean;
  /** Ask the catalog once a day about revoked plugins. Only used when a catalog plugin is installed. */
  contentProtection: boolean;
  catalogDailyCheck: boolean;
  setupDone: boolean;
  /** Ask GitHub shortly after the start and about once a day whether a newer version is published. On unless the person turned it off. */
  updateCheck: boolean;
  /** Say when notes put into a protected folder were encrypted. Problems are always said. */
  arrivalNotices: boolean;
}

/**
 * Where the app stands with updating itself.
 * - "idle": nothing is known yet, or the last check got no answer.
 * - "current": the published version is not newer.
 * - "available": a newer version is announced. Nothing is downloaded before `update_download`.
 * - "ready": the setup file is downloaded and its signature checked. `update_install` closes the app.
 */
export type UpdatePhase = "idle" | "checking" | "current" | "available" | "downloading" | "ready" | "installing";
export interface UpdateState {
  phase: UpdatePhase;
  /** The version that runs. */
  current: string;
  /** The newer version, from "available" on. */
  version: string | null;
  /** Its release notes as plain text, one note per line. Written by the release, not by this app: shown as text only. */
  notes: string | null;
  /** Bytes downloaded, and the size when the server said it. */
  received: number;
  total: number | null;
  /** Why the last check by hand, the download or the last update did not work. Plain English. */
  problem: { code: ErrorCode; message: string } | null;
  /** When GitHub last answered a check. */
  checkedAt: UnixSeconds | null;
  /** The person said "Later" to this version in this run: no mark outside Settings. */
  later: boolean;
  /** "separate": a separate copy, which never checks by itself and never installs. "unavailable": this build has no update key. */
  mode: "on" | "separate" | "unavailable";
}
/** The version that runs and, when there is news to show, the version whose notes the person last saw. */
export interface WhatsNew {
  current: string;
  since: string | null;
}

/** Belongs to one vault. Kept in that vault's database, so it is encrypted with it. */
export interface VaultSettings {
  /** Where the next clip goes. */
  defaultFolder: FolderPath;
  whatToSave: "article" | "page" | "selection";
  /** Copy the pictures of a new clip into the vault. On unless the person chose otherwise. Off: a clip loads them from their sites when it is opened. */
  keepPictures: boolean;
  clipsUnreadOnly: boolean;
  feedsUnreadOnly: boolean;
  articleLayout: ArticleLayout;
  /** Show notes the app did not make. */
  showOtherNotes: boolean;
  /** Learn from what is opened and read. */
  learnFromReading: boolean;
  /**
   * Absolute folder for PDFs and exports. For an encrypted vault it must be
   * outside the vault folder; the hub refuses another choice with `invalid_input`.
   */
  exportFolder: string;
}

export interface BrowserConnection {
  browser: "chrome" | "edge";
  /** The native host is registered for this browser. */
  registered: boolean;
  /** The extension talked to the app since it started. */
  connected: boolean;
  lastSeenAt: UnixSeconds | null;
  extensionVersion: string | null;
}

// --- AI agents (MCP server in the app) ------------------------------------

export type AgentAct = "read_clips" | "search" | "save_clips" | "manage_feeds";
/** normal: not protected. locked: protected and not unlocked now. open: protected and unlocked now. */
export type AgentFolderProtection = "normal" | "locked" | "open";
/** all: every normal folder of the vault. only: the folders the key names. */
export type AgentFolderMode = "all" | "only";
/** One folder a key names, in the open vault. */
export interface AgentFolderChoice {
  path: FolderPath;
  protection: AgentFolderProtection;
  /** Protected after it was chosen, so the key no longer reaches it until the owner adds it again. */
  left: boolean;
}
/** What a key reaches in one of its vaults. */
export interface AgentScope {
  vaultId: VaultId;
  mode: AgentFolderMode;
  /** The key may use the memory tools and see Clips/Memory. Every key with this shares the same notes. */
  memory: boolean;
  /** Chosen folders that still exist. null for a vault that is not the open one: its folder names stay in its own database. */
  folders: AgentFolderChoice[] | null;
  /** Chosen folders that are gone (deleted, or renamed outside the app). null for a vault that is not open. */
  gone: number | null;
  /** How many folders are chosen, known for every vault. */
  chosen: number;
}
/** What a key shall reach in one of its vaults. A vault of the key without one reaches nothing. */
export interface AgentScopeInput {
  vaultId: VaultId;
  mode: AgentFolderMode;
  memory: boolean;
  /** What the form showed for Memory. */
  memoryProtection?: AgentFolderProtection;
  /** Omit to keep the stored choice: the only possibility for a vault that is not open. `protection` is what the form showed; if it no longer holds the hub answers `stale` and nothing is saved. */
  folders?: { path: FolderPath; protection: AgentFolderProtection }[];
}
/** The folders of the open vault a key can name. Memory is not in `items`. */
export interface AgentFolders {
  vaultId: VaultId;
  items: { path: FolderPath; protection: AgentFolderProtection }[];
  memory: AgentFolderProtection;
}
export interface AgentKey {
  id: string;
  name: string;
  acts: AgentAct[];
  /** Last characters of the key, to tell keys apart. */
  hint: string;
  createdAt: UnixSeconds;
  lastUsedAt: UnixSeconds | null;
  /** Vaults this key may use. Agents only ever reach the open, unlocked vault. */
  vaults: VaultId[];
  /** One per entry of `vaults`. */
  scopes: AgentScope[];
}
export interface AgentAccess {
  enabled: boolean;
  running: boolean;
  port: number;
  address: string;
  /** Why the server is not running, for example the port is taken. */
  problem: string | null;
  keys: AgentKey[];
  /** The open vault's folders, for the key form. null when no vault is open and unlocked. */
  folders: AgentFolders | null;
}
export interface AgentKeyCreated {
  key: AgentKey;
  /** The full key. Given once and never shown again. */
  secret: string;
}
export type AgentClient = "vscode" | "vscode_insiders";
