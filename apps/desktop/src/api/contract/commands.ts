// Every Cutting mat command: its name, what goes in and what comes back.
//
// On the wire: invoke(name, { request: <in> }). The answer is <out>, or the
// command rejects with a CommandError. Names here never equal a command of the
// earlier window (see LEGACY_COMMANDS).
import type {
  ArticleId, CategoryId, ClipId, FeedId, FolderPath, InVault, Job, JobId, Page, PageRequest, PluginId, Undo, VaultId, WhenUnsaved,
} from "./common";
import type {
  EncryptCheck, EncryptStart, EncryptionStatus, FolderScan, LockSettings, MigrationFile, MigrationFilesRequest, MigrationOutcome,
  ObsidianImport, ObsidianScan, ObsidianVault, PassphraseCheck, PlanPage, PlanRequest, Session, SwitchWhenBusy, Unlock, VaultAdd, VaultCreate, VaultCreated,
  VaultSummary, WaitingClip, WaitingClipDetail,
} from "./vaults";
import type {
  Attachment, Canvas, CanvasCreate, CanvasSave, CanvasSummary, ClipCreate, ClipDocument, ClipGroup, ClipGroupBy, DraftKeep,
  ClipLinks, ClipPage, ClipQuery, ClipSave, ClipSaved, ClipsPageRequest, ClipTitlesRequest, DeleteResult, FolderProtectCheck,
  FolderProtectionStatus, FolderTree,
  LinkRef, MoveResult, OtherNote, PictureAdd, PicturesGet, PicturesGot, SavedView, TagCount, ViewDraft, ViewKind,
} from "./clips";
import type {
  ArticleDocument, ArticleGroup, ArticleGroupBy, ArticlePage, ArticleQuery, ArticlesPageRequest, Category,
  ClippedArticle, Feed, FeedCandidate, FeedChange, FeedCounts, FeedFollow, HomeOverview, MarkAllRead, OpmlImported,
  OpmlPreview, ReadingPlan, SavedSearch, SearchPage, SearchRequest, SearchScope, SearchWordHelp, SwitcherItem,
} from "./feeds";
import type {
  AgentAccess, AgentAct, AgentClient, AgentKeyCreated, AgentScopeInput, AppInfo, AppSettings, BrowserConnection, UpdateState, VaultSettings, WhatsNew,
} from "./settings";
import type {
  CatalogDetail, CatalogPage, CatalogRequest, CatalogStatus, Contribution, FieldValues, PdfJob, PdfJobRef, PdfLook,
  PdfOrder, PdfPages, PdfPlan, PdfSource, PdfStarted, Place, PluginAllow, PluginDetail, PluginPreview,
  PluginPreviewRequest, PluginRun, PluginSummary, RunResult,
} from "./plugins";

type None = Record<string, never>;
type Cmd<In, Out> = { in: In; out: Out };
type V<Extra = unknown> = InVault & Extra;

export interface CommandMap {
  // --- app ---
  app_info: Cmd<None, AppInfo>;
  app_quit: Cmd<{ unsaved?: WhenUnsaved }, null>;
  app_settings_get: Cmd<None, AppSettings>;
  app_settings_set: Cmd<{ change: Partial<AppSettings> }, AppSettings>;
  app_open_address: Cmd<{ url: string }, null>;
  app_reveal_data_folder: Cmd<None, null>;
  app_pick_folder: Cmd<{ title?: string; startIn?: string }, { path: string | null }>;
  app_pick_file: Cmd<{ title?: string; extensions?: string[]; save?: boolean; suggestedName?: string }, { path: string | null }>;
  browser_connections: Cmd<None, BrowserConnection[]>;
  update_state: Cmd<None, UpdateState>;
  update_check: Cmd<None, UpdateState>;
  update_download: Cmd<None, UpdateState>;
  update_cancel: Cmd<None, UpdateState>;
  update_later: Cmd<None, UpdateState>;
  update_install: Cmd<{ unsaved?: WhenUnsaved }, null>;
  whats_new: Cmd<None, WhatsNew>;
  whats_new_seen: Cmd<None, null>;
  browser_connect: Cmd<{ browser: "chrome" | "edge" }, BrowserConnection>;
  browser_disconnect: Cmd<{ browser: "chrome" | "edge" }, BrowserConnection>;

  // --- vaults ---
  vaults_list: Cmd<None, VaultSummary[]>;
  session_get: Cmd<None, Session>;
  vault_scan: Cmd<{ path: string }, FolderScan>;
  vault_create: Cmd<VaultCreate, VaultCreated>;
  vault_add: Cmd<VaultAdd, VaultSummary>;
  /** The vaults in Obsidian's own list. Numbers are null when counting took too long. */
  obsidian_vaults: Cmd<None, ObsidianVault[]>;
  obsidian_scan: Cmd<{ path: string; /** The folder the new vault is made in, for its free space. */ saveIn?: string }, ObsidianScan>;
  obsidian_import_state: Cmd<None, ObsidianImport | null>;
  /** The vault is a new, empty one, made with `vault_create`; an encrypted one needs its passphrase. */
  obsidian_import_start: Cmd<V<{ path: string; passphrase?: string; /** A new or empty folder of the vault that is open, instead of a new vault. */ into?: string }>, ObsidianImport | null>;
  obsidian_import_pause: Cmd<None, ObsidianImport | null>;
  obsidian_import_resume: Cmd<{ passphrase?: string }, ObsidianImport | null>;
  obsidian_import_stop: Cmd<None, ObsidianImport | null>;
  obsidian_import_retry: Cmd<{ passphrase?: string }, ObsidianImport | null>;
  obsidian_import_dismiss: Cmd<None, ObsidianImport | null>;
  obsidian_import_report: Cmd<{ path: string }, null>;
  vault_rename: Cmd<V<{ name: string }>, VaultSummary>;
  vault_remove: Cmd<V<{ deleteAppData?: boolean }>, { undo: Undo | null }>;
  vault_remove_undo: Cmd<{ token: string }, VaultSummary>;
  vault_reveal: Cmd<V, null>;
  vault_open: Cmd<V<{ whenBusy?: SwitchWhenBusy; unsaved?: WhenUnsaved }>, Session>;

  // --- lock ---
  vault_lock: Cmd<V<{ whenBusy?: SwitchWhenBusy; unsaved?: WhenUnsaved }>, Session>;
  vault_unlock: Cmd<V<{ with: Unlock }>, Session>;
  passphrase_check: Cmd<{ passphrase: string }, PassphraseCheck>;
  passphrase_change: Cmd<V<{ current: Unlock; next: string }>, null>;
  recovery_key_new: Cmd<V<{ current: Unlock }>, { recoveryKey: string }>;
  recovery_key_confirm: Cmd<V<{ recoveryKey: string }>, null>;
  recovery_key_cancel: Cmd<V, null>;
  device_unlock_set: Cmd<V<{ enabled: boolean; current?: Unlock }>, LockSettings>;
  hello_set: Cmd<V<{ enabled: boolean; current?: Unlock }>, LockSettings>;
  lock_settings_get: Cmd<V, LockSettings>;
  lock_settings_set: Cmd<V<{ change: Partial<Pick<LockSettings, "lockAfterMinutes" | "lockWithWindows">> }>, LockSettings>;
  draft_keep: Cmd<DraftKeep, null>;
  draft_drop: Cmd<V<{ id: ClipId; draft?: string }>, null>;
  flush_done: Cmd<{ token?: number; writing?: boolean; unsaved?: boolean }, null>;
  flush_state: Cmd<{ token: number }, { closing: boolean }>;
  waiting_clips: Cmd<V, WaitingClip[]>;
  waiting_clip_get: Cmd<V<{ requestId: string }>, WaitingClipDetail>;
  waiting_clip_accept: Cmd<V<{ requestId: string; folder?: FolderPath }>, WaitingClip>;
  waiting_clip_discard: Cmd<V<{ requestId: string }>, null>;

  // --- encryption ---
  encryption_status: Cmd<V, EncryptionStatus>;
  encryption_setup: Cmd<V<{ passphrase: string; hello?: boolean }>, { recoveryKey: string; helloProblem?: string | null }>;
  encrypt_check: Cmd<V, EncryptCheck>;
  encrypt_plan: Cmd<PlanRequest, PlanPage>;
  encrypt_start: Cmd<EncryptStart, Job>;
  decrypt_start: Cmd<V<{ current: Unlock }>, Job>;
  rekey_start: Cmd<V<{ current: Unlock; next: string }>, Job>;
  export_plain_start: Cmd<V<{ folder: string }>, Job>;
  migration_files: Cmd<MigrationFilesRequest, Page<MigrationFile>>;
  migration_retry: Cmd<V<{ paths: string[] }>, Job>;
  migration_dismiss: Cmd<V, null>;
  jobs_list: Cmd<{ vaultId?: VaultId }, Job[]>;
  job_pause: Cmd<{ jobId: JobId }, Job>;
  job_resume: Cmd<{ jobId: JobId }, Job>;
  job_cancel: Cmd<{ jobId: JobId }, Job>;

  // --- folders ---
  folders_tree: Cmd<V, FolderTree>;
  folder_add: Cmd<V<{ path: FolderPath }>, FolderTree>;
  folder_rename: Cmd<V<{ path: FolderPath; name: string }>, FolderTree>;
  folder_move: Cmd<V<{ path: FolderPath; parent: FolderPath }>, FolderTree>;
  folder_delete: Cmd<V<{ path: FolderPath }>, FolderTree>;
  folder_set_default: Cmd<V<{ path: FolderPath }>, FolderTree>;
  folder_reveal: Cmd<V<{ path: FolderPath }>, null>;
  // Protected folders. Nothing new among the events: a folder lock answers with a Session whose generation
  // is higher and sends `session-changed` (state "open"), so the window rebuilds and drops late answers;
  // an unlock, a filed clip and the end of a job send `vault-data-changed` (folders, clips, tags, categories,
  // home); progress is `job-changed`, where `current` stays null.
  folder_protect_check: Cmd<V<{ path: FolderPath }>, FolderProtectCheck>;
  folder_protect_setup: Cmd<V<{ path: FolderPath; password: string; hello?: boolean }>, { recoveryKey: string }>;
  folder_protect_start: Cmd<V<{ path: FolderPath; recoveryKey: string; include?: string[] }>, Job>;
  folder_protect_cancel: Cmd<V<{ path: FolderPath }>, null>;
  folder_unlock: Cmd<V<{ path: FolderPath; with: Unlock }>, FolderTree>;
  folder_lock: Cmd<V<{ path: FolderPath; unsaved?: WhenUnsaved }>, Session>;
  folder_protection_status: Cmd<V<{ path: FolderPath }>, FolderProtectionStatus>;
  folder_password_change: Cmd<V<{ path: FolderPath; current: Unlock; next: string }>, null>;
  folder_recovery_new: Cmd<V<{ path: FolderPath; current: Unlock }>, { recoveryKey: string }>;
  folder_recovery_confirm: Cmd<V<{ path: FolderPath; recoveryKey: string }>, null>;
  folder_recovery_cancel: Cmd<V<{ path: FolderPath }>, null>;
  folder_hello_set: Cmd<V<{ path: FolderPath; enabled: boolean; current?: Unlock }>, FolderProtectionStatus>;
  folder_unprotect_start: Cmd<V<{ path: FolderPath; current: Unlock }>, Job>;
  folder_arrivals_retry: Cmd<None, null>;
  folder_job_files: Cmd<V<PageRequest & { path: FolderPath; group: MigrationOutcome }>, Page<MigrationFile>>;

  // --- clips ---
  clips_page: Cmd<ClipsPageRequest, ClipPage>;
  clips_groups: Cmd<V<{ query: ClipQuery; by: ClipGroupBy }>, ClipGroup[]>;
  clip_get: Cmd<V<{ id: ClipId; markRead?: boolean }>, ClipDocument>;
  clip_save: Cmd<ClipSave, ClipSaved>;
  clip_pictures_get: Cmd<PicturesGet, PicturesGot>;
  clip_create: Cmd<ClipCreate, ClipDocument>;
  clip_from_address: Cmd<V<{ url: string; folder?: FolderPath }>, ClipDocument>;
  clips_mark: Cmd<V<{ ids: ClipId[]; read: boolean }>, { changed: ClipId[] }>;
  clips_move_to: Cmd<V<{ ids: ClipId[]; folder: FolderPath; confirmedFrom?: Record<ClipId, FolderPath> }>, MoveResult>;
  clips_remove: Cmd<V<{ ids: ClipId[] }>, DeleteResult>;
  clips_remove_undo: Cmd<V<{ token: string }>, { restored: number }>;
  clips_set_category: Cmd<V<{ ids: ClipId[]; categoryId: CategoryId | null }>, { changed: ClipId[] }>;
  clip_suggestion_dismiss: Cmd<V<{ id: ClipId }>, null>;
  clip_progress_set: Cmd<V<{ id: ClipId; progress: number }>, null>;
  clip_show_in_folder: Cmd<V<{ id: ClipId }>, null>;
  clip_picture_add: Cmd<PictureAdd, Attachment>;
  clip_picture_save_copy: Cmd<V<{ id: ClipId; target: string; path: string }>, null>;
  trash_reveal: Cmd<V, null>;
  tags_list: Cmd<V, TagCount[]>;
  other_notes: Cmd<V, OtherNote[]>;
  other_note_get: Cmd<V<{ id: string }>, { note: OtherNote; markdown: string }>;

  // --- links ---
  clip_titles: Cmd<ClipTitlesRequest, LinkRef[]>;
  clip_links: Cmd<V<{ id: ClipId }>, ClipLinks>;
  clip_by_title: Cmd<V<{ title: string; relativePath?: string; /** Path of the note that names it: of several clips with this title the nearest one is meant. */ from?: string }>, LinkRef | null>;

  // --- views ---
  views_list: Cmd<V<{ kind: ViewKind }>, SavedView[]>;
  view_save: Cmd<V<{ view: ViewDraft }>, SavedView>;
  view_delete: Cmd<V<{ id: string }>, SavedView[]>;
  views_order: Cmd<V<{ kind: ViewKind; ids: string[] }>, SavedView[]>;

  // --- canvas ---
  canvases_list: Cmd<V, CanvasSummary[]>;
  canvas_get: Cmd<V<{ id: string }>, Canvas>;
  canvas_create: Cmd<CanvasCreate, Canvas>;
  canvas_save: Cmd<CanvasSave, { revision: number }>;
  canvas_rename: Cmd<V<{ id: string; name: string }>, CanvasSummary>;
  /** `expectedRevision`: delete only the canvas at this revision; at another one nothing is deleted (`conflict`). Without it, whatever its revision. */
  canvas_delete: Cmd<V<{ id: string; expectedRevision?: number | null }>, null>;

  // --- categories ---
  categories_list: Cmd<V, Category[]>;
  category_add: Cmd<V<{ name: string }>, Category>;
  category_rename: Cmd<V<{ id: CategoryId; name: string }>, Category>;
  category_delete: Cmd<V<{ id: CategoryId; moveFeedsTo?: CategoryId | null }>, Category[]>;

  // --- feeds ---
  feeds_list: Cmd<V, Feed[]>;
  feeds_counts: Cmd<V, FeedCounts>;
  feed_find: Cmd<V<{ url: string }>, FeedCandidate[]>;
  feed_follow: Cmd<FeedFollow, Feed>;
  feed_change: Cmd<V<{ id: FeedId; change: FeedChange }>, Feed>;
  feed_unfollow: Cmd<V<{ id: FeedId }>, { undo: Undo | null }>;
  feed_unfollow_undo: Cmd<V<{ token: string }>, Feed>;
  feeds_check: Cmd<V<{ ids?: FeedId[] }>, Job>;
  opml_preview: Cmd<V<{ path: string }>, OpmlPreview>;
  opml_import: Cmd<V<{ path: string; urls?: string[] }>, OpmlImported>;
  opml_export: Cmd<V<{ path: string }>, { feeds: number }>;

  // --- articles ---
  articles_page: Cmd<ArticlesPageRequest, ArticlePage>;
  articles_groups: Cmd<V<{ query: ArticleQuery; by: ArticleGroupBy }>, ArticleGroup[]>;
  article_get: Cmd<V<{ id: ArticleId; markRead?: boolean }>, ArticleDocument>;
  articles_mark: Cmd<V<{ ids: ArticleId[]; read: boolean }>, { changed: ArticleId[] }>;
  articles_mark_all: Cmd<MarkAllRead, { changed: number; undo: Undo | null }>;
  articles_mark_undo: Cmd<V<{ token: string }>, { changed: number }>;
  article_flag: Cmd<V<{ id: ArticleId; flag: "later" | "starred"; on: boolean }>, null>;
  article_clip: Cmd<V<{ id: ArticleId; folder?: FolderPath }>, ClippedArticle>;
  article_clip_undo: Cmd<V<{ token: string }>, null>;

  // --- home ---
  home_overview: Cmd<V, HomeOverview>;
  home_plan: Cmd<V<{ minutes: number }>, ReadingPlan>;
  home_skip: Cmd<V<{ articleId: ArticleId }>, null>;

  // --- search ---
  search_page: Cmd<SearchRequest, SearchPage>;
  search_words: Cmd<V, SearchWordHelp[]>;
  switcher_find: Cmd<V<{ text: string; limit?: number }>, SwitcherItem[]>;
  searches_list: Cmd<V, SavedSearch[]>;
  search_save: Cmd<V<{ text: string; scope: SearchScope }>, SavedSearch[]>;
  search_delete: Cmd<V<{ id: string }>, SavedSearch[]>;

  // --- window layout ---
  /** The window's tabs, splits and sizes for this vault, as the window last kept them. The hub does not read it. */
  layout_get: Cmd<V, { layout: Record<string, unknown> | null }>;
  /** Keep them in the vault's database (encrypted with the vault). null forgets them. */
  layout_set: Cmd<V<{ layout: Record<string, unknown> | null }>, null>;

  // --- settings ---
  vault_settings_get: Cmd<V, VaultSettings>;
  vault_settings_set: Cmd<V<{ change: Partial<VaultSettings> }>, VaultSettings>;
  learning_clear: Cmd<V, { undo: Undo | null }>;
  learning_reset: Cmd<V, { undo: Undo | null }>;
  learning_undo: Cmd<V<{ token: string }>, null>;

  // --- plugins ---
  plugins_list: Cmd<{ vaultId?: VaultId }, PluginSummary[]>;
  plugin_get: Cmd<{ vaultId?: VaultId; pluginId: PluginId }, PluginDetail>;
  plugin_add_folder: Cmd<{ folder: string }, PluginSummary>;
  plugin_set_enabled: Cmd<{ pluginId: PluginId; enabled: boolean }, PluginSummary>;
  plugin_delete: Cmd<{ pluginId: PluginId }, { undo: Undo | null }>;
  plugin_delete_undo: Cmd<{ token: string }, PluginSummary>;
  plugin_allow: Cmd<PluginAllow, PluginDetail>;
  plugin_take_back: Cmd<V<{ pluginId: PluginId }>, PluginDetail>;
  plugin_update_check: Cmd<{ pluginId?: PluginId }, PluginSummary[]>;
  plugin_update: Cmd<{ pluginId: PluginId; vaultId?: VaultId; allowMore?: PluginAllow }, PluginDetail>;
  plugin_settings_set: Cmd<{ vaultId?: VaultId; pluginId: PluginId; values: FieldValues }, FieldValues>;
  plugin_options_remember: Cmd<V<{ pluginId: PluginId; values: FieldValues | null }>, null>;
  contributions: Cmd<V, Record<Place, Contribution[]>>;
  contribution_pin: Cmd<{ place: Place; pluginId: PluginId; command: string; pinned: boolean }, null>;
  plugin_run: Cmd<PluginRun, RunResult>;
  plugin_run_cancel: Cmd<{ runId: string }, null>;
  plugin_preview: Cmd<PluginPreviewRequest, PluginPreview>;
  plugin_file_save: Cmd<{ fileId: string; path: string }, { path: string }>;

  // --- catalog ---
  catalog_status: Cmd<None, CatalogStatus>;
  catalog_refresh: Cmd<None, CatalogStatus>;
  catalog_page: Cmd<CatalogRequest, CatalogPage>;
  catalog_entry: Cmd<{ pluginId: PluginId }, CatalogDetail>;
  catalog_install: Cmd<{ pluginId: PluginId; version?: string }, Job>;

  // --- pdf ---
  pdf_plan: Cmd<V<{ source: PdfSource }>, PdfPlan>;
  pdf_pages: Cmd<V<{ title: string; clipIds: ClipId[]; look: PdfLook; clipId: ClipId }>, PdfPages>;
  pdf_make: Cmd<PdfOrder, PdfStarted>;
  pdf_job: Cmd<V, PdfJob | null>;
  pdf_stop: Cmd<PdfJobRef, PdfJob | null>;
  pdf_again: Cmd<PdfJobRef, PdfJob>;
  pdf_show: Cmd<PdfJobRef & { how: "open" | "reveal" }, null>;

  // --- agents ---
  agents_get: Cmd<None, AgentAccess>;
  agents_set: Cmd<{ enabled?: boolean; port?: number }, AgentAccess>;
  agent_key_add: Cmd<{ name: string; acts: AgentAct[]; vaults: VaultId[]; scopes: AgentScopeInput[] }, AgentKeyCreated>;
  agent_key_change: Cmd<{ id: string; acts?: AgentAct[]; vaults?: VaultId[]; scopes?: AgentScopeInput[] }, AgentAccess>;
  agent_key_remove: Cmd<{ id: string }, { access: AgentAccess; undo: Undo | null }>;
  agent_key_remove_undo: Cmd<{ token: string }, AgentAccess>;
  agent_client_setup: Cmd<{ client: AgentClient }, null>;
}

export type CommandName = keyof CommandMap;
export type In<K extends CommandName> = CommandMap[K]["in"];
export type Out<K extends CommandName> = CommandMap[K]["out"];

// --- What the document and the tests need to know about each command -------

export type Area =
  | "app" | "vaults" | "lock" | "encryption" | "folders" | "clips" | "links" | "views" | "canvas" | "categories"
  | "feeds" | "articles" | "home" | "search" | "settings" | "plugins" | "catalog" | "pdf" | "agents";

/**
 * - "app": no vault.
 * - "vault": works inside the open, unlocked vault. Carries `vaultId`; answers
 *   `vault_locked` or `vault_changed` otherwise.
 * - "named": names a vault but works whatever its state (unlock, rename, remove).
 * - "either": `vaultId` is optional; vault-bound parts of the answer are empty without it.
 */
export type Scope = "app" | "vault" | "named" | "either";
/** The part of plan/cutting-mat-build.md that builds the Rust side. */
export type Part = "vaults" | "encrypt" | "migrate" | "plugins" | "update";

export interface CommandMeta {
  area: Area;
  scope: Scope;
  part: Part;
  /** "" when the hub has nothing like it today; else the command(s) of today it grows from. */
  today: string;
  /** Error codes beyond those every command of its scope can give. */
  errors: string;
  what: string;
}

const m = (area: Area, scope: Scope, part: Part, today: string, errors: string, what: string): CommandMeta =>
  ({ area, scope, part, today, errors, what });

export const COMMANDS: Record<CommandName, CommandMeta> = {
  app_info: m("app", "app", "vaults", "", "", "Version, data folder, what this build can do, first run done"),
  app_quit: m("app", "app", "encrypt", "", "", "Quit, as from the tray: the window writes first. Unwritten changes keep the app open unless `unsaved` is \"close\""),
  app_settings_get: m("app", "app", "vaults", "preferences_get, startup_get", "", "Settings that belong to the app"),
  app_settings_set: m("app", "app", "vaults", "preferences_set, startup_set", "", "Change some app settings; answers all of them"),
  app_open_address: m("app", "app", "vaults", "open_url", "", "Open an http(s) address in the default browser"),
  app_reveal_data_folder: m("app", "app", "vaults", "", "", "Show the app's data folder in Explorer"),
  app_pick_folder: m("app", "app", "vaults", "pdf_choose_folder, dialog plugin", "", "Windows folder chooser; null path when cancelled"),
  app_pick_file: m("app", "app", "vaults", "dialog plugin", "", "Windows open or save chooser; null path when cancelled"),
  update_state: m("app", "app", "update", "", "", "Where the app stands with updating itself. Works while locked"),
  update_check: m("app", "app", "update", "", "", "Check now. Always answers with the state; what went wrong is in its `problem`"),
  update_download: m("app", "app", "update", "", "unsupported", "Update now: start the download and answer at once. Progress follows as `update-changed`"),
  update_cancel: m("app", "app", "update", "", "", "Stop the download. The version stays on offer"),
  update_later: m("app", "app", "update", "", "", "Later: no mark for this version in this run"),
  update_install: m("app", "app", "update", "", "vault_busy, conflict, unsupported", "Restart to update: the window writes first, then the app closes and the setup file runs. Answers only when refused: running work, or unwritten changes unless `unsaved` is \"close\""),
  whats_new: m("app", "app", "update", "", "", "The version that runs and, when there is news, the version last seen"),
  whats_new_seen: m("app", "app", "update", "", "", "The release notes were shown: not again by themselves"),
  browser_connections: m("app", "app", "vaults", "", "", "Chrome and Edge: registered, connected, last seen"),
  browser_connect: m("app", "app", "vaults", "", "unsupported", "Register the native host for a browser and open its store page"),
  browser_disconnect: m("app", "app", "vaults", "", "", "Remove the native host registration for a browser"),

  vaults_list: m("vaults", "app", "vaults", "vault_state", "", "Every listed vault with its state. No clip titles or feed names"),
  session_get: m("vaults", "app", "vaults", "vault_state", "", "The open vault, its state and the generation number"),
  vault_scan: m("vaults", "app", "vaults", "", "vault_unavailable", "Look at a folder before adding it: files found, already a vault, synced"),
  vault_create: m("vaults", "app", "vaults", "vault_choose", "already_exists, weak_passphrase, name_too_long", "Make a new vault, encrypted when a passphrase is given"),
  vault_add: m("vaults", "app", "vaults", "vault_choose", "already_exists, vault_unavailable", "List an existing folder as a vault. Never converts or encrypts anything"),
  obsidian_vaults: m("vaults", "app", "vaults", "", "", "The vaults Obsidian knows on this computer, with their number of notes"),
  obsidian_scan: m("vaults", "app", "vaults", "", "vault_unavailable", "What an import from Obsidian would bring over, before anything is written"),
  obsidian_import_state: m("vaults", "app", "vaults", "", "", "The import that runs, waits or has just finished; null when there is none"),
  obsidian_import_start: m("vaults", "named", "vaults", "", "already_exists, folder_locked, not_found, vault_busy, vault_locked, vault_read_only, vault_unavailable, wrong_secret", "Copy a vault of Obsidian into a new, empty vault, or with `into` into a new folder of the open one. Answers at once; progress follows as `obsidian-import`"),
  obsidian_import_pause: m("vaults", "app", "vaults", "", "", "Pause between two files"),
  obsidian_import_resume: m("vaults", "app", "vaults", "", "not_found, wrong_secret", "Go on, also after a restart of the app. An encrypted vault then needs its passphrase"),
  obsidian_import_stop: m("vaults", "app", "vaults", "", "", "Stop, and remove the unfinished copy. In a folder of a vault in use, files that were changed since stay. Obsidian's vault is never touched"),
  obsidian_import_retry: m("vaults", "app", "vaults", "", "not_found, wrong_secret", "Try the files again that were not copied"),
  obsidian_import_dismiss: m("vaults", "app", "vaults", "", "", "The result was read: forget it"),
  obsidian_import_report: m("vaults", "app", "vaults", "", "not_found", "Save the result as a text file, outside encrypted vaults"),
  vault_rename: m("vaults", "named", "vaults", "", "not_found, already_exists", "New name in the list; the folder on disk keeps its name"),
  vault_remove: m("vaults", "named", "vaults", "", "not_found, conflict", "Take a vault off the list. Files stay; refused for the open vault"),
  vault_remove_undo: m("vaults", "app", "vaults", "", "not_found", "Put a removed vault back on the list"),
  vault_reveal: m("vaults", "named", "vaults", "", "not_found, vault_unavailable", "Show the vault folder in Explorer"),
  vault_open: m("vaults", "named", "vaults", "vault_choose", "not_found, vault_busy, vault_unavailable", "Switch the window to this vault. A locked one opens as locked"),

  vault_lock: m("lock", "named", "encrypt", "", "vault_busy, unsupported", "Drop the key and close the vault's database"),
  vault_unlock: m("lock", "named", "encrypt", "", "wrong_secret, unsupported, cancelled, vault_unavailable", "Unlock with passphrase, recovery key, Windows Hello or the Windows account"),
  passphrase_check: m("lock", "app", "encrypt", "", "", "Strength of a passphrase while it is typed, for a vault or a protected folder. Nothing is kept"),
  passphrase_change: m("lock", "vault", "encrypt", "", "wrong_secret, weak_passphrase", "Wrap the vault secret with a new passphrase"),
  recovery_key_new: m("lock", "vault", "encrypt", "", "wrong_secret", "Make a new recovery key. It takes effect at recovery_key_confirm"),
  recovery_key_confirm: m("lock", "named", "encrypt", "", "wrong_secret, not_found, vault_busy", "The owner typed the key back: it now counts. The key of a re-encryption is put in place by a restart, which unwritten changes in the window stop (`vault_busy`, blocker `unsaved`)"),
  recovery_key_cancel: m("lock", "vault", "encrypt", "", "", "Keep the old recovery key"),
  device_unlock_set: m("lock", "vault", "migrate", "", "wrong_secret, unsupported", "Turn automatic unlock on or off for this Windows account"),
  hello_set: m("lock", "vault", "migrate", "", "wrong_secret, unsupported, cancelled", "Turn Windows Hello on or off for this vault on this computer"),
  lock_settings_get: m("lock", "vault", "encrypt", "", "", "Lock after a time, lock with Windows, Hello"),
  lock_settings_set: m("lock", "vault", "encrypt", "", "", "Change the lock timers"),
  draft_keep: m("lock", "vault", "encrypt", "", "not_found", "Keep an unsaved edit in the vault's database: whole text, body and base revision"),
  draft_drop: m("lock", "vault", "encrypt", "", "", "Forget a kept draft; with `draft`, only the one with that name"),
  flush_done: m("lock", "app", "encrypt", "", "", "The window's answers to `flush-now`: at once `writing: true` (it heard and writes), then the result, `unsaved: true` when something could not be written. Without a token: it has started and listens"),
  flush_state: m("lock", "app", "encrypt", "", "", "Whether the closing that `flush-now` announced still runs. The window asks before it takes input again without having heard `flush-end`"),
  waiting_clips: m("lock", "vault", "encrypt", "", "", "Clips saved while locked: filed, unknown origin or failed"),
  waiting_clip_get: m("lock", "vault", "encrypt", "", "not_found", "Look at one waiting clip of unknown origin"),
  waiting_clip_accept: m("lock", "vault", "encrypt", "", "not_found, name_too_long, folder_locked", "Accept an unknown-origin clip into a folder"),
  waiting_clip_discard: m("lock", "vault", "encrypt", "", "not_found", "Throw a waiting clip away"),

  encryption_status: m("encryption", "named", "encrypt", "", "not_found", "None, partial or full; the running job; the last result"),
  encryption_setup: m("encryption", "vault", "migrate", "", "already_exists, weak_passphrase", "Give a plain vault a passphrase and recovery key. Encrypts no file yet"),
  encrypt_check: m("encryption", "vault", "migrate", "", "", "Checks before encrypting: space, problems, what will change"),
  encrypt_plan: m("encryption", "vault", "migrate", "", "stale_cursor", "The files that will change, are uncertain, or stay untouched"),
  encrypt_start: m("encryption", "vault", "migrate", "", "vault_busy, conflict", "Start or continue encrypting existing files. The app restarts for it, which unwritten changes in the window stop (`vault_busy`, blocker `unsaved`)"),
  decrypt_start: m("encryption", "vault", "migrate", "", "wrong_secret, vault_busy", "Stop encrypting this vault: back to plain Markdown in place"),
  rekey_start: m("encryption", "vault", "migrate", "", "wrong_secret, weak_passphrase, vault_busy", "Re-encrypt everything with a new key"),
  export_plain_start: m("encryption", "vault", "migrate", "", "vault_busy, already_exists", "Write a plain Markdown copy into a folder the owner chose"),
  migration_files: m("encryption", "vault", "migrate", "", "stale_cursor", "Files of the last run by outcome, with the reason"),
  migration_retry: m("encryption", "vault", "migrate", "", "vault_busy", "Try failed files again"),
  migration_dismiss: m("encryption", "vault", "migrate", "", "", "Forget the last result"),
  jobs_list: m("encryption", "either", "vaults", "pdf_status", "", "Long work that is running or paused"),
  job_pause: m("encryption", "app", "migrate", "", "not_found, unsupported", "Pause a job that can pause"),
  job_resume: m("encryption", "app", "migrate", "", "not_found, vault_locked, folder_locked", "Continue a paused job"),
  job_cancel: m("encryption", "app", "vaults", "pdf_cancel", "not_found", "Stop a job. A migration stops between two files"),

  folders_tree: m("folders", "vault", "vaults", "clips_folders", "", "Every folder with counts, default and recent folders"),
  folder_add: m("folders", "vault", "vaults", "folder_create", "already_exists, name_too_long, vault_read_only, folder_locked", "New folder. Refused inside a locked protected folder"),
  folder_rename: m("folders", "vault", "vaults", "", "not_found, already_exists, name_too_long, vault_read_only", "Rename a folder"),
  folder_move: m("folders", "vault", "vaults", "", "not_found, already_exists, conflict, vault_read_only", "Move a folder under another; a move into itself is refused, and so is one into or out of a protected folder (`conflict`)"),
  folder_delete: m("folders", "vault", "vaults", "folder_remove", "not_found, conflict, vault_read_only", "Remove a folder. Its clips move to Inbox; no file is deleted. A protected folder goes only when it holds no clips (`conflict`)"),
  folder_set_default: m("folders", "vault", "vaults", "", "not_found", "Use this folder for the next clip"),
  folder_reveal: m("folders", "vault", "vaults", "", "not_found", "Show the folder in Explorer"),
  folder_protect_check: m("folders", "vault", "migrate", "", "not_found, folder_locked", "What protecting this folder would seal, and what stops it. Writes nothing"),
  folder_protect_setup: m("folders", "vault", "migrate", "", "not_found, already_exists, conflict, weak_passphrase, unsupported, vault_busy, folder_locked, vault_read_only", "Take the folder's password and show its recovery key. Nothing is on disk yet"),
  folder_protect_start: m("folders", "vault", "migrate", "", "not_found, wrong_secret, conflict, vault_busy, vault_read_only", "The owner typed the recovery key back: write the key files and seal the folder's files as a job"),
  folder_protect_cancel: m("folders", "vault", "migrate", "", "", "Forget a password and recovery key that were not confirmed"),
  folder_unlock: m("folders", "vault", "encrypt", "", "not_found, wrong_secret, unsupported, folder_damaged", "Open a protected folder with its password, recovery key or Windows Hello. A paused job of the folder goes on"),
  folder_lock: m("folders", "vault", "encrypt", "", "not_found, vault_busy", "Drop the folder's key: the window writes first, a job of the folder pauses, and the session gets a higher generation"),
  folder_protection_status: m("folders", "vault", "encrypt", "", "not_found", "State, progress, last result and Hello of one protected folder, locked or open"),
  folder_password_change: m("folders", "vault", "encrypt", "", "not_found, wrong_secret, weak_passphrase, folder_locked, folder_damaged", "Wrap the folder's key with a new password"),
  folder_recovery_new: m("folders", "vault", "encrypt", "", "not_found, wrong_secret, folder_locked, folder_damaged", "Make a new recovery key for the folder. It takes effect at folder_recovery_confirm"),
  folder_recovery_confirm: m("folders", "vault", "encrypt", "", "not_found, wrong_secret", "The owner typed the folder's new recovery key back: it now counts"),
  folder_recovery_cancel: m("folders", "vault", "encrypt", "", "not_found", "Keep the folder's old recovery key"),
  folder_hello_set: m("folders", "vault", "migrate", "", "not_found, wrong_secret, unsupported, cancelled, folder_locked, folder_damaged", "Turn Windows Hello on or off for this folder on this computer"),
  folder_unprotect_start: m("folders", "vault", "migrate", "", "not_found, wrong_secret, vault_busy, folder_locked, folder_damaged, vault_read_only", "Remove the protection as a job: the folder must be open and its secret is asked again"),
  folder_arrivals_retry: m("folders", "app", "encrypt", "", "", "Try the notes that wait to be encrypted again now"),
  folder_job_files: m("folders", "vault", "migrate", "", "not_found, stale_cursor, folder_locked", "Files of the folder's last run by outcome, with the reason"),

  clips_page: m("clips", "vault", "vaults", "clips_query, clips_cards, clips_list", "stale_cursor", "One page of clips, filtered, searched and sorted, with counts"),
  clips_groups: m("clips", "vault", "vaults", "", "", "Board columns or timeline days of a query, with counts"),
  clip_get: m("clips", "vault", "encrypt", "clip_read", "not_found", "One clip: text, properties, links, pictures, revision"),
  clip_save: m("clips", "vault", "encrypt", "clip_edit", "not_found, conflict, vault_read_only, name_too_long", "Save text and properties if the file is unchanged"),
  clip_pictures_get: m("clips", "vault", "encrypt", "", "not_found, conflict, vault_read_only, unsupported", "Get pictures: copy the web pictures of a clip into the vault, whatever `keepPictures` says. `unsupported` when pictures are switched off for the app"),
  clip_create: m("clips", "vault", "encrypt", "", "vault_read_only, name_too_long, folder_locked", "New own note"),
  clip_from_address: m("clips", "vault", "encrypt", "", "offline, unsupported, vault_read_only, folder_locked", "Clip a page from its address, without the browser"),
  clips_mark: m("clips", "vault", "vaults", "clips_set_read", "", "Mark clips read or unread"),
  clips_move_to: m("clips", "vault", "encrypt", "clips_move", "not_found, vault_read_only, folder_locked", "Move clips to a folder"),
  clips_remove: m("clips", "vault", "encrypt", "clips_delete", "vault_read_only", "Delete clips; kept 30 days, with undo"),
  clips_remove_undo: m("clips", "vault", "encrypt", "clips_restore", "not_found", "Undo a deletion, folder change or clip move"),
  clips_set_category: m("clips", "vault", "vaults", "classifier_set_clip_label, classifier_remove_clip_label", "not_found", "Set or clear the category; also accepts a suggestion"),
  clip_suggestion_dismiss: m("clips", "vault", "vaults", "", "not_found", "Say no to the suggested category"),
  clip_progress_set: m("clips", "vault", "vaults", "", "", "Remember how far a clip was read"),
  clip_show_in_folder: m("clips", "vault", "vaults", "clip_reveal", "not_found", "Show the clip's file in Explorer"),
  clip_picture_add: m("clips", "vault", "encrypt", "", "not_found, vault_read_only", "Put a picture beside a clip, for the editor"),
  clip_picture_save_copy: m("clips", "vault", "encrypt", "clip_open_attachment", "not_found", "Save a plain copy of a picture where the owner chose"),
  trash_reveal: m("clips", "vault", "vaults", "deleted_clips_reveal", "", "Show the deleted clips folder"),
  tags_list: m("clips", "vault", "vaults", "", "", "Every tag with its number of clips"),
  other_notes: m("clips", "vault", "vaults", "", "", "Markdown notes the app did not make"),
  other_note_get: m("clips", "vault", "vaults", "", "not_found", "Read one such note. It is never changed"),

  clip_titles: m("links", "vault", "vaults", "", "", "Clips whose title fits the typed text, for the link dialog"),
  clip_links: m("links", "vault", "vaults", "", "not_found", "Links to and from a clip"),
  clip_by_title: m("links", "vault", "vaults", "", "", "Match the logical Markdown path if given, otherwise the exact title, or null"),

  views_list: m("views", "vault", "vaults", "", "", "Saved views of clips or of articles, in tab order"),
  view_save: m("views", "vault", "vaults", "", "not_found, already_exists", "Make or change a saved view"),
  view_delete: m("views", "vault", "vaults", "", "not_found, conflict", "Delete a view; the last one of a kind stays"),
  views_order: m("views", "vault", "vaults", "", "", "Order of the view tabs"),

  canvases_list: m("canvas", "vault", "vaults", "", "", "Canvases with a small picture each; first is the whole library"),
  canvas_get: m("canvas", "vault", "vaults", "", "not_found", "One canvas with the cards it points at"),
  canvas_create: m("canvas", "vault", "vaults", "", "already_exists", "New canvas, empty or from clips or a folder"),
  canvas_save: m("canvas", "vault", "vaults", "", "not_found, conflict, unsupported", "Save nodes, groups, edges and the view"),
  canvas_rename: m("canvas", "vault", "vaults", "", "not_found, already_exists", "Rename a canvas"),
  canvas_delete: m("canvas", "vault", "vaults", "", "not_found, conflict", "Delete a canvas, or only at the revision named. Clips stay"),

  categories_list: m("categories", "vault", "vaults", "categories_overview, classifier_list_categories", "", "Categories with their clips, feeds and unread"),
  category_add: m("categories", "vault", "vaults", "classifier_create_category", "already_exists", "New category"),
  category_rename: m("categories", "vault", "vaults", "classifier_rename_category, feeds_rename_category", "not_found, already_exists", "Rename a category"),
  category_delete: m("categories", "vault", "vaults", "classifier_delete_category", "not_found, conflict", "Delete a category; its feeds move; the last one stays"),

  feeds_list: m("feeds", "vault", "vaults", "subscriptions_list", "", "Followed feeds with state and unread"),
  feeds_counts: m("feeds", "vault", "vaults", "reader_counts", "", "Unread, read later, starred, failing, last check"),
  feed_find: m("feeds", "vault", "vaults", "discover, validate_candidate", "offline, not_found", "Find the feeds of a site or address"),
  feed_follow: m("feeds", "vault", "vaults", "subscription_add", "already_exists, offline", "Check that exact address, then follow it"),
  feed_change: m("feeds", "vault", "vaults", "subscription_update, feed_change_url, feed_set_category", "not_found, already_exists", "Rename, move, change interval or address"),
  feed_unfollow: m("feeds", "vault", "vaults", "subscription_remove", "not_found", "Unfollow; its articles go, clips stay"),
  feed_unfollow_undo: m("feeds", "vault", "vaults", "", "not_found", "Follow again with the old articles"),
  feeds_check: m("feeds", "vault", "vaults", "poll_feed", "offline, not_found", "Check some or all feeds now"),
  opml_preview: m("feeds", "vault", "vaults", "", "not_found", "Read an OPML file and say what is new"),
  opml_import: m("feeds", "vault", "vaults", "feeds_import", "not_found", "Follow the new feeds of an OPML file"),
  opml_export: m("feeds", "vault", "vaults", "feeds_export", "", "Write the feed list as OPML. That file is plain"),

  articles_page: m("articles", "vault", "vaults", "articles_query, articles_cards, list_entries", "stale_cursor", "One page of articles for a scope, with counts"),
  articles_groups: m("articles", "vault", "vaults", "", "", "Groups by feed or by date, with counts"),
  article_get: m("articles", "vault", "vaults", "article_open, article_filing", "not_found", "One article with its text and filing advice"),
  articles_mark: m("articles", "vault", "vaults", "articles_set_read, mark_read", "", "Mark articles read or unread"),
  articles_mark_all: m("articles", "vault", "vaults", "", "", "Mark a whole scope read, optionally only older ones"),
  articles_mark_undo: m("articles", "vault", "vaults", "", "not_found", "Undo a mark-all"),
  article_flag: m("articles", "vault", "vaults", "bookmark_set, favorite_set", "not_found", "Read later or star"),
  article_clip: m("articles", "vault", "encrypt", "save_feed_clip, article_file", "not_found, vault_read_only, name_too_long, folder_locked", "File a copy of an article as a clip"),
  article_clip_undo: m("articles", "vault", "encrypt", "article_unfile", "not_found", "Take that copy back"),

  home_overview: m("home", "vault", "vaults", "home_get_snapshot", "", "Everything Home shows in one answer"),
  home_plan: m("home", "vault", "vaults", "", "", "Up to five articles that fit the time"),
  home_skip: m("home", "vault", "vaults", "home_dismiss", "", "Do not suggest this article again"),

  search_page: m("search", "vault", "vaults", "library_search", "stale_cursor", "Search clips and articles, 20 at a time"),
  search_words: m("search", "vault", "vaults", "", "", "The search words with examples from this vault"),
  switcher_find: m("search", "vault", "vaults", "", "", "Quick switcher: folders, clips, views, canvases, notes, feeds, articles"),
  searches_list: m("search", "vault", "vaults", "", "", "Saved searches of this vault, newest first"),
  search_save: m("search", "vault", "vaults", "", "conflict", "Keep a search; the same one is not kept twice; at most 50; answers the list"),
  search_delete: m("search", "vault", "vaults", "", "not_found", "Forget a saved search; answers the list"),

  layout_get: m("views", "vault", "vaults", "", "", "The window's tabs, splits and sizes for this vault, or null"),
  layout_set: m("views", "vault", "vaults", "", "", "Keep the window's tabs for this vault in its database; null forgets them"),

  vault_settings_get: m("settings", "vault", "vaults", "preferences_get", "", "Settings kept with this vault"),
  vault_settings_set: m("settings", "vault", "vaults", "preferences_set", "", "Change some vault settings; answers all of them"),
  learning_clear: m("settings", "vault", "vaults", "classifier_clear_activity", "", "Clear the reading history"),
  learning_reset: m("settings", "vault", "vaults", "classifier_reset", "", "Reset suggestions"),
  learning_undo: m("settings", "vault", "vaults", "", "not_found", "Undo a clear or reset"),

  plugins_list: m("plugins", "either", "plugins", "plugins_overview, plugin_list", "", "Installed plugins and their state in the named vault"),
  plugin_get: m("plugins", "either", "plugins", "plugin_review", "not_found", "One plugin's page: permissions, places, forms, update"),
  plugin_add_folder: m("plugins", "app", "plugins", "plugin_install_from_folder", "already_exists", "Add a plugin from a folder. Not checked; starts off"),
  plugin_set_enabled: m("plugins", "app", "plugins", "plugin_enable, plugin_disable", "not_found, plugin_failed", "Turn a plugin on or off for the app"),
  plugin_delete: m("plugins", "app", "plugins", "plugin_uninstall", "not_found, not_allowed", "Remove a plugin and its settings"),
  plugin_delete_undo: m("plugins", "app", "plugins", "", "not_found", "Put a removed plugin back"),
  plugin_allow: m("plugins", "vault", "plugins", "plugin_enable_with_approval", "not_found, conflict", "Allow a plugin in this vault, once or always"),
  plugin_take_back: m("plugins", "vault", "plugins", "", "not_found", "Take the permission back for this vault"),
  plugin_update_check: m("plugins", "app", "plugins", "", "offline, catalog_unavailable", "Look for newer versions; answers only the plugins that have one"),
  plugin_update: m("plugins", "either", "plugins", "", "not_found, not_allowed, offline, plugin_failed", "Install an update; one that wants more needs allowMore"),
  plugin_settings_set: m("plugins", "either", "plugins", "", "not_found, vault_locked", "Save a plugin's settings, checked against its fields"),
  plugin_options_remember: m("plugins", "vault", "plugins", "", "not_found", "Keep or forget the options for next time"),
  contributions: m("plugins", "vault", "plugins", "folder_actions_list", "", "What plugins offer in each place, here and now"),
  contribution_pin: m("plugins", "app", "plugins", "", "not_found, conflict", "Pin a plugin command to a bar, at most four"),
  plugin_run: m("plugins", "vault", "plugins", "", "not_found, not_allowed, plugin_failed, cancelled", "Run a plugin command and get its one result; not_allowed when it has no permission in this vault"),
  plugin_run_cancel: m("plugins", "app", "plugins", "", "", "Stop a running command; its result is dropped"),
  plugin_preview: m("plugins", "vault", "plugins", "pdf_preview", "not_found, not_allowed", "Ask a plugin to draw its preview; cleaned by the hub"),
  plugin_file_save: m("plugins", "app", "plugins", "", "not_found, already_exists", "Write a finished plugin file where the owner chose"),

  catalog_status: m("catalog", "app", "plugins", "", "", "Configured or not, fresh, offline or expired"),
  catalog_refresh: m("catalog", "app", "plugins", "", "catalog_unavailable, offline", "Fetch and check the signed index"),
  catalog_page: m("catalog", "app", "plugins", "", "catalog_unavailable, stale_cursor", "Search the catalog on this computer"),
  catalog_entry: m("catalog", "app", "plugins", "", "catalog_unavailable, not_found, offline", "One catalog plugin with its write-up"),
  catalog_install: m("catalog", "app", "plugins", "", "catalog_unavailable, offline, not_found, already_exists, not_allowed", "Download, check and install; it starts off"),

  pdf_plan: m("pdf", "vault", "encrypt", "pdf_prepare", "not_found, not_allowed", "What a PDF of these clips would hold and where it goes"),
  pdf_pages: m("pdf", "vault", "encrypt", "pdf_preview", "not_found, not_allowed", "Cleaned pages for the preview"),
  pdf_make: m("pdf", "vault", "encrypt", "pdf_start", "vault_busy, not_allowed", "Start making the PDF"),
  pdf_job: m("pdf", "vault", "encrypt", "pdf_status", "", "The PDF job of this vault, if any"),
  pdf_stop: m("pdf", "vault", "encrypt", "pdf_cancel", "", "Stop it; no PDF is written"),
  pdf_again: m("pdf", "vault", "encrypt", "pdf_retry", "not_found", "Make the same PDF again"),
  pdf_show: m("pdf", "vault", "encrypt", "pdf_open, pdf_reveal", "not_found", "Open the PDF or show it in its folder"),

  agents_get: m("agents", "app", "encrypt", "agent_access_get", "", "Server state, address and keys"),
  agents_set: m("agents", "app", "encrypt", "agent_access_set_enabled, agent_access_set_port", "", "Turn the server on or off, change the port"),
  agent_key_add: m("agents", "app", "encrypt", "agent_key_create", "stale", "Make a key for some folders of its vaults; the secret is given once"),
  agent_key_change: m("agents", "app", "encrypt", "", "not_found, stale", "Change what a key may do, in which vaults and in which folders"),
  agent_key_remove: m("agents", "app", "encrypt", "agent_key_revoke", "not_found", "Revoke a key at once; undo for a short time"),
  agent_key_remove_undo: m("agents", "app", "encrypt", "", "not_found", "Make a revoked key work again"),
  agent_client_setup: m("agents", "app", "encrypt", "agent_open_editor", "unsupported", "Open the editor's own add-server link"),
};

export const LEGACY_COMMANDS: readonly string[] = [];

/** Codes any command may give. */
export const COMMON_ERRORS = ["invalid_input", "storage_failure", "internal", "timeout"] as const;
/** Added for scope "vault". "named" and "either" (with a vault id) add `not_found` for an unknown vault. */
export const VAULT_ERRORS = ["vault_locked", "vault_changed", "vault_unavailable"] as const;
