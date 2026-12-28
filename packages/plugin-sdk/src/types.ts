/**
 * ClipCatcher plugin SDK — TypeScript type definitions (F11).
 *
 * Mirrors the host API contract in
 * specs/004-f11-plugin-platform/contracts/plugin-host-api.md and the event
 * payloads in crates/plugin-host/src/types.rs, which the hub sends as JSON.
 */

// ---------------------------------------------------------------------------
// Event payloads (crates/plugin-host/src/types.rs)
// ---------------------------------------------------------------------------

/** Payload for `clip.saved` — identity + metadata only, never body text. */
export interface ClipSavedPayload {
  /** The clip's id. `readItem` takes it. */
  itemId: string;
  /** The vault's id, not its path. */
  vaultId: string;
  title: string;
  url: string;
  category?: string;
  /** The address of the feed the clip came from. */
  feedSource?: string;
  tags?: string[];
  captureMode?: string;
  /** Unix milliseconds. */
  savedAt: number;
}

/** Payload for `clip.classified` — identity + label reference only. */
export interface ClipClassifiedPayload {
  itemId: string;
  vaultId: string;
  classification: {
    source: "user" | "suggestion-accepted" | "suggestion-auto";
    categoryId?: string;
    categoryName?: string;
    confidence?: number;
  };
  /** Unix milliseconds. */
  classifiedAt: number;
}

/** Payload for `feed.item.upserted` — identity + metadata only. */
export interface FeedItemUpsertedPayload {
  feedId: string;
  entryId: string;
  title: string;
  url: string;
  /** Unix milliseconds. */
  publishedAt?: number;
}

/** The event types a plugin may subscribe to. */
export type PluginEventType =
  | "clip.saved"
  | "clip.classified"
  | "feed.item.upserted";

// ---------------------------------------------------------------------------
// Host API (contracts/plugin-host-api.md §Host Functions)
// ---------------------------------------------------------------------------

/** Result of a mediated item read. */
export interface ItemData {
  itemId: string;
  title: string;
  url: string;
  feedUrl?: string;
  /** Present only when scope="body", and the vault.read capability is granted
   * or the clip belongs to the job that is running. */
  body?: string;
  savedAt: number;
}

/** Result of a mediated write proposal. */
export interface WriteOutcome {
  applied: boolean;
  outcome: "state_updated";
}

/** Result of a mediated network request. */
export interface NetworkResponse {
  status: number;
  headers: Record<string, string>;
  body: string;
}

/** Typed host errors (contracts/plugin-host-api.md §Error Types). */
export type HostErrorCode =
  | "PermissionDenied"
  | "NotFound"
  | "VaultUnavailable"
  | "QuotaExceeded"
  | "UrlNotAllowed"
  | "Timeout"
  | "ResponseTooLarge"
  | "NetworkError"
  | "StateCorrupt"
  | "InvalidTarget"
  | "PluginError"
  | "Cancelled";

export interface HostError {
  code: HostErrorCode;
  message: string;
}

/**
 * The host API surface a plugin may call. The sandbox injects these; plugin
 * authors consume them through the SDK rather than calling WASI directly.
 */
export interface HostApi {
  readItem(itemId: string, scope: "metadata" | "body"): Promise<ItemData>;
  /** Write to the plugin's own state. No plugin can write to the vault. */
  proposeWrite(
    target: "state",
    path: string | undefined,
    content: string
  ): Promise<WriteOutcome>;
  /**
   * Public https addresses only, and no redirects. `headers` needs host API
   * 1.2.0 (`host_network_request_with_headers`). `Host`, `Content-Length` and
   * other headers that say where or how a request goes are refused.
   */
  networkRequest(
    url: string,
    method: string,
    headers?: Record<string, string>,
    body?: string
  ): Promise<NetworkResponse>;
  /** ClipCatcher throws the text away, so that no log can hold article text. */
  log(level: "debug" | "info" | "warn" | "error", message: string): void;
  getState(key: string): Promise<Uint8Array>;
  setState(key: string, value: Uint8Array): Promise<void>;
  /**
   * Hand ClipCatcher a piece of the job's document as HTML. Only during a job,
   * with `jobs.document.write`. Pieces of one section are joined in the order
   * they arrive; the sections go in the order style, cover, contents, body.
   */
  writeDocument(section: DocumentSection, html: string): Promise<void>;
  /** Tell the user how far a job is. Only during a job. */
  reportProgress(done: number, total: number): Promise<void>;
}

// ---------------------------------------------------------------------------
// Folder actions and jobs (host API 1.1.0)
// ---------------------------------------------------------------------------

/** `style` takes CSS, the others HTML. ClipCatcher cleans both. */
export type DocumentSection = "style" | "cover" | "contents" | "body";

/** An action a plugin adds to folders. */
export interface FolderAction {
  /** One of the manifest's commands. */
  command: string;
  /** The words on the button; 1..40 characters on one line. */
  label: string;
  output: "pdf";
}

/** What the user chose for the document. */
export interface JobOptions {
  title: string;
  /** The folder the clips came from, or empty for a selection. */
  from: string;
  paper: "A4" | "Letter";
  cover: boolean;
  contents: boolean;
  pictures: boolean;
  sourceAddress: boolean;
  newPage: boolean;
  /** Today, as YYYY-MM-DD. */
  date: string;
}

/** A clip in a job. Its text comes from `readItem(itemId, "body")`. */
export interface JobClip {
  itemId: string;
  /** Its number in the document, from 1. Use `clip-<number>` as its anchor. */
  number: number;
  title: string;
  url: string;
  /** YYYY-MM-DD, or empty. */
  date: string;
  folder: string;
}

/**
 * The payload of a folder action's command. ClipCatcher calls the command once
 * per step, each time in a fresh sandbox, so nothing stays in memory between
 * steps: `start`, then `clip` for every clip, then `finish` with the clips
 * that worked. A step that fails for one clip leaves that clip out.
 */
export type JobStep =
  | { step: "start"; options: JobOptions; clipCount: number }
  | { step: "clip"; options: JobOptions; clip: JobClip }
  | { step: "finish"; options: JobOptions; clips: JobClip[] };

// ---------------------------------------------------------------------------
// Command + event contribution declarations
// ---------------------------------------------------------------------------

/** A command a plugin contributes; invokable through the hub's dispatch. */
export interface CommandContribution {
  /** Command name; the plugin exports `on_<name>`. */
  name: string;
  /** Human-readable description surfaced in the hub. */
  description?: string;
}

/** A handler signature for an event contribution. */
export type EventHandler<P> = (payload: P) => Promise<void> | void;

/**
 * Capabilities a plugin may request. The manifest schema also has `vault.write`
 * and `ui.contribution`, but ClipCatcher refuses a plugin that asks for them.
 */
export type Capability =
  | "events.clip.saved"
  | "events.clip.classified"
  | "events.feed.item.upserted"
  | "commands.item.read"
  | "commands.write.propose"
  | "network.request"
  | "vault.read"
  | "ui.folder.action"
  | "jobs.clips.read"
  | "jobs.document.write" | "jobs.file.write" | "clip.current.read"
  | "editor.selection.read" | "editor.selection.replace" | "editor.document.read"
  | "editor.block.read" | "editor.codeblock.read";

export interface Field {
  help?: string;
  key: string;
  label: string;
  type: "toggle"|"choice"|"number"|"text"|"longText"|"colour"|"folder"|"info";
  default?: string|boolean|number;
  min?: number;
  max?: number;
  step?: number;
  maxLength?: number;
  choices?: {label:string; value:string}[];
  showWhen?: Record<string,string|number|boolean>;
}
export type PluginResult = {edit:{replace:string}|{insertAfter:string}} | {nothing:string} | {error:string}
  | {file:string} | {preview:({svg:string}|{html:string}) & {title:string;style?:string}};
type Button = {command:string;icon?:string};
export interface Contributions {
  editorToolbar?: Button[];
  clipToolbar?: Button[];
  slashMenu?: {command:string;keywords?:string[]}[];
  commandPalette?: {command:string}[];
  folderMenu?: {command:string}[];
  export?: {command:string;format:"svg"|"html"|"md"|"txt"|"csv"|"json"}[];
  sidebarPanel?: {id:string;title:string;preview:string;input:"none"|"clip"}[];
  codeBlocks?: {language:string;preview:string}[];
}

/** An optional command contribution (RS-8 T045, additive within v1). Wires to
 * the guest export `on_<name with underscores>`. */
export interface PluginCommandContribution {
  title?: string;
  input?: "none"|"selection"|"block"|"document"|"clip"|"clips";
  output?: "none"|"edit"|"pdf"|"file";
  options?: string[];
  preview?: string;
  /** Command name (kebab-case, `^[a-z][a-z0-9-]{0,63}$`). */
  name: string;
  description?: string;
}

/** The plugin manifest shape (data-model.md §PluginManifest). */
export interface PluginManifest {
  network?: {hosts:string[]};
  category?: string;
  contributes?: Contributions;
  settings?: (Field & {scope?:"app"|"vault"})[];
  options?: (Field & {remember?:boolean})[];
  previews?: {id:string;format:"html"|"svg";shape:"line"|"wide"|"square"|"page"|"tall";paper?:boolean;emptyText?:string}[];
  locales?: Record<string,Record<string,string>>;
  pluginId: string;
  publisher: string;
  version: string;
  apiRange: string;
  entryPoint: string;
  capabilities: Capability[];
  displayName?: string;
  description?: string;
  homepage?: string;
  /** Optional command contributions (RS-8 T045). Absent/empty is valid. */
  commands?: PluginCommandContribution[];
  /** Actions on folders. Needs the `ui.folder.action` capability. */
  folderActions?: FolderAction[];
}