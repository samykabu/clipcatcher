// Plugins, their places, settings, options and preview; the catalog; Save as PDF.
// How it works underneath: plan/plugin-structure.md.
import type { ClipId, FolderPath, InVault, Job, JobId, Page, PageRequest, PluginId, UnixSeconds, VaultId } from "./common";

export type PluginSource = "bundled" | "catalog" | "folder";
export type PluginState =
  | "on"
  | "off"
  /** Never allowed in the open vault. It asks the first time it runs here. */
  | "needs_permission"
  /** An update wants more. The old version keeps running. */
  | "update_needs_permission"
  /** It failed to start or was stopped. `problem` has a code. */
  | "problem"
  | "revoked";

/** Named places a plugin may add a command to. */
export type Place =
  | "editorToolbar" | "slashMenu" | "clipToolbar" | "folderMenu" | "commandPalette" | "sidebarPanel" | "export" | "codeBlocks";

export interface Review {
  /** "checked": a person read this version. "automatic": only the tests ran. */
  level: "checked" | "automatic";
  /** The version that was checked, which may be older than the installed one. */
  version: string;
}

export interface PluginSummary {
  id: PluginId;
  name: string;
  publisher: string;
  /** Made by ClipCatcher and shipped with it. It cannot be removed. */
  bundled: boolean;
  source: PluginSource;
  category: string;
  version: string;
  /** One line. Plugin text is always shown as text, never as markup. */
  summary: string;
  icon: string;
  sizeBytes: number;
  updatedAt: UnixSeconds | null;
  review: Review | null;
  /** Turned on for the app. */
  enabled: boolean;
  /** Allowed in the vault named in the request. false when none was named. */
  allowedHere: boolean;
  state: PluginState;
  /** A code such as "failed_to_start", never the plugin's own words. */
  problem: string | null;
  update: { version: string; wantsMore: boolean } | null;
}

export interface Permission {
  capability: string;
  /** Plain words, written by the app. */
  text: string;
}
export interface PermissionSet {
  can: Permission[];
  cannot: string[];
  /** Sites it may reach. null: no internet. An empty list with internet means "any website" (old plugins). */
  hosts: string[] | null;
  /** It may read clips and go online, so it can send what it reads. Shown on its own line. */
  canSendOut: boolean;
}

export type FieldType = "toggle" | "choice" | "number" | "text" | "longText" | "colour" | "folder" | "info";
/** One field of a settings or options form. The app draws all forms itself. */
export interface Field {
  key: string;
  type: FieldType;
  label: string;
  help?: string;
  default?: FieldValue;
  choices?: { value: string; label: string }[];
  min?: number;
  max?: number;
  step?: number;
  maxLength?: number;
  /** Shown only while another field has this value. */
  showWhen?: Record<string, FieldValue>;
  /** Settings only. */
  scope?: "app" | "vault";
  /** Options only: may be kept with "Use these next time". */
  remember?: boolean;
}
export type FieldValue = string | number | boolean;
export type FieldValues = Record<string, FieldValue>;

export type CommandInput = "none" | "selection" | "block" | "document" | "clip" | "clips";
export type CommandOutput = "none" | "edit" | "file" | "pdf";
export type PreviewShape = "line" | "wide" | "square" | "page" | "tall";

export interface PluginCommand {
  name: string;
  title: string;
  description: string | null;
  input: CommandInput;
  output: CommandOutput;
  /** Keys of the option fields it asks for. */
  options: string[];
  /** Id of the preview it has, if any. */
  preview: string | null;
}
export interface PreviewSpec {
  id: string;
  format: "html" | "svg";
  shape: PreviewShape;
  emptyText: string | null;
  paper: boolean;
}

/** One thing a plugin offers in one place. The bars and menus read only these. */
export interface Contribution {
  place: Place;
  pluginId: PluginId;
  pluginName: string;
  command: string;
  title: string;
  /** A name from the app's own icon set. */
  icon: string;
  keywords: string[];
  input: CommandInput;
  output: CommandOutput;
  hasOptions: boolean;
  preview: string | null;
  /** For "codeBlocks": the language. For "export": the format. For "sidebarPanel": the panel id. */
  key: string | null;
  /** Pinned to the bar by the owner. At most four per bar. */
  pinned: boolean;
  /** false: the plugin is not allowed here yet, so the command leads to the permission question. */
  ready: boolean;
}

export interface VaultAllowance {
  vaultId: VaultId;
  vaultName: string;
  allowedAt: UnixSeconds | null;
  /** The vault is locked, so its plugin state cannot be read or changed. */
  locked: boolean;
}

export interface PluginUpdate {
  version: string;
  /** Newly requested websites, supplied separately so consent never parses prose. */
  newHosts?: string[];
  /** What it newly asks for. Empty: the update needs no new permission. */
  more: Permission[];
  /** New buttons, settings or text. */
  changes: string[];
  canSendOut: boolean;
}

export interface PluginDetail extends PluginSummary {
  /** Markdown, shown by the app's viewer without remote pictures. */
  writeUp: string;
  homepage: string | null;
  licence: string | null;
  permissions: PermissionSet;
  allowances: VaultAllowance[];
  commands: PluginCommand[];
  /** Every place, also unused ones (an empty list). */
  places: Record<Place, Contribution[]>;
  settings: Field[];
  /** null while the vault is locked and a field has vault scope. */
  settingValues: FieldValues | null;
  /** After an update: keys that were dropped or went back to the default. */
  settingsReset: string[];
  options: Field[];
  /** Kept by "Use these next time". */
  rememberedOptions: FieldValues;
  previews: PreviewSpec[];
  pendingUpdate: PluginUpdate | null;
}

export interface PluginAllow extends InVault {
  pluginId: PluginId;
  /** The capabilities the owner saw. Must equal what the plugin asks for, or the hub refuses. */
  capabilities: string[];
  hosts: string[];
  /** "once": until the vault closes. */
  keep: "once" | "always";
}

export type RunInput =
  | { kind: "none" }
  | { kind: "selection" | "block" | "document"; text: string; block: string; direction: "ltr" | "rtl" }
  | { kind: "clip"; id: ClipId }
  | { kind: "clips"; ids: ClipId[] }
  | { kind: "folder"; path: FolderPath };

export interface PluginRun extends InVault {
  pluginId: PluginId;
  command: string;
  /** Made by the window, so it can cancel. */
  runId: string;
  input: RunInput;
  options: FieldValues;
  theme: "light" | "dark";
}
/** Exactly one of these. Plugin words are text. */
export type RunResult =
  | { kind: "edit"; replace: string }
  | { kind: "edit_after"; insertAfter: string }
  | { kind: "nothing"; text: string }
  | { kind: "error"; text: string }
  /** A finished file waits in the hub. `plugin_file_save` writes it where the owner chooses. */
  | { kind: "file"; fileId: string; suggestedName: string; format: string; sizeBytes: number }
  | { kind: "done" };

export interface PluginPreviewRequest extends InVault {
  pluginId: PluginId;
  previewId: string;
  input: RunInput;
  options: FieldValues;
  theme: "light" | "dark";
}
/** Cleaned by the hub. Put it in `<iframe sandbox="" srcdoc>` only. */
export type PluginPreview =
  | { kind: "drawn"; format: "html" | "svg"; body: string; style: string; title: string; shape: PreviewShape; paper: boolean; pages: number }
  | { kind: "nothing"; text: string }
  | { kind: "failed"; text: string | null };

// --- Catalog --------------------------------------------------------------

export type CatalogState =
  /** No address in this build. */
  | "not_configured"
  | "never_loaded"
  | "fresh"
  /** Showing the last good copy; the server could not be reached. */
  | "offline"
  /** The copy is past its date: browsing works, installing waits. */
  | "expired";
export interface CatalogStatus {
  state: CatalogState;
  lastCheckedAt: UnixSeconds | null;
  plugins: number;
  categories: { id: string; name: string; plugins: number }[];
}
export interface CatalogEntry {
  id: PluginId;
  name: string;
  publisher: string;
  summary: string;
  category: string;
  version: string;
  sizeBytes: number;
  updatedAt: UnixSeconds;
  review: Review | null;
  canSendOut: boolean;
  /** Installed version, or null. */
  installed: string | null;
  installing: boolean;
}
export interface CatalogDetail extends CatalogEntry {
  writeUp: string;
  licence: string | null;
  sourceUrl: string | null;
  permissions: PermissionSet;
  changes: string[];
}
export type CatalogRequest = PageRequest & { text?: string; category?: string; checkedOnly?: boolean };
export type CatalogPage = Page<CatalogEntry>;

// --- Save as PDF (Clip to PDF) --------------------------------------------

export type PdfSource = { kind: "folder"; path: FolderPath } | { kind: "clips"; ids: ClipId[] };
export interface PdfLook {
  paper: "A4" | "Letter";
  cover: boolean;
  contents: boolean;
  pictures: boolean;
  sourceAddress: boolean;
  newPage: boolean;
}
export interface PdfClip {
  id: ClipId;
  title: string;
  folder: FolderPath;
  date: string;
  site: string;
  rtl: boolean;
  nested: boolean;
}
export interface PdfPlan {
  title: string;
  fileName: string;
  /** Absolute. For an encrypted vault: outside the vault. */
  saveFolder: string;
  /** PDFs are not encrypted. true: the window says so in one line. */
  plainWarning: boolean;
  clips: PdfClip[];
  look: PdfLook;
}
export interface PdfOrder extends InVault {
  title: string;
  /** In this order; left-out clips are simply not listed. */
  clipIds: ClipId[];
  look: PdfLook;
  folder: string;
  fileName: string;
  existing: "ask" | "keepBoth" | "replace";
  /** With "replace": the `replaceToken` of the `fileExists` answer. Only that file is replaced; if another one has the name by now, both are kept. */
  replaceToken?: string;
}
export interface PdfPages {
  style: string;
  cover: string;
  contents: string;
  clip: string;
  pages: number;
}
export interface PdfJob extends Job {
  fileName: string;
  folder: string;
  clips: number;
  pages: number;
  bytes: number;
  skipped: { id: ClipId; title: string; reason: string }[];
  missingPictures: number;
}
export type PdfStarted = { kind: "started"; job: PdfJob } | { kind: "fileExists"; fileName: string; freeName: string; replaceToken: string };
export type PdfJobRef = InVault & { jobId: JobId };
