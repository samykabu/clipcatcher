// Clips, folders, tags, saved views, canvases, properties and links between clips.
import type {
  CategoryId, ClipId, FolderPath, InVault, Job, Page, PageRequest, ReadStatus, Revision, Undo, UnixSeconds, VaultId,
} from "./common";
import type { MigrationResult } from "./vaults";

// --- Folders --------------------------------------------------------------

/**
 * A protected folder has a key of its own, whatever the vault is.
 * - "locked": the key is not in memory. Only the folder's name shows.
 * - "open": unlocked; its clips are read and written as any other.
 * - "converting": open, and a `folder_protect` or `folder_unprotect` job has not ended.
 * - "damaged": its key files are missing or do not open. It behaves as locked and cannot be unlocked.
 */
export type ProtectedFolderState = "locked" | "open" | "converting" | "damaged";

export interface Folder {
  /**
   * Set on a protected folder itself, not on the folders below it. For "locked" and "damaged":
   * `direct`, `clips` and `unread` are 0, no folder below it is listed, and the vault's totals leave it out.
   */
  protection?: ProtectedFolderState;
  /** Stable id of a protected folder. It stays when the folder is renamed or moved. */
  folderId?: string;
  /** Most recent categorized clip directly in this folder, for the board colour. */
  categoryId?: CategoryId | null;
  path: FolderPath;
  /** Last part of the path. */
  name: string;
  /** "" for a top-level folder. */
  parent: FolderPath;
  /** Clips directly in this folder. The tree shows the first few and "Show all 412". */
  direct: number;
  /** Clips in this folder and every folder below it. */
  clips: number;
  unread: number;
}

export interface FolderTree {
  undo?: Undo | null;
  /** Every folder, parents before children, each level sorted by name. */
  folders: Folder[];
  /** Clips in the whole vault. */
  clips: number;
  /** Clips directly in the root. */
  rootDirect: number;
  /** Where the next clip goes. */
  defaultFolder: FolderPath;
  /** Newest first, at most 8. */
  recentFolders: FolderPath[];
  /** Notes the app did not make. */
  otherNotes: number;
  /** Clips whose suggested category waits for a yes or no ("To file"). */
  toFile: number;
}

// --- Protected folders ------------------------------------------------------

/** What protecting a folder would do, before anything is written. Nothing starts while `blockers` has an entry. */
export interface FolderProtectCheck {
  clips: number;
  pictures: number;
  /** Notes of other programs in the folder. They stay as they are unless named in `include`. */
  otherNotes: number;
  /** Pictures that clips outside the folder use too. They stay readable beside a sealed copy. */
  sharedPictures: number;
  /**
   * "nested": the folder lies in a protected folder (`path` names that one). "contains_protected": a protected
   * folder lies in it. "root": the whole vault, which vault encryption is for. "job_running": a vault or folder
   * job has not ended ("" for the vault's own).
   */
  blockers: { path: FolderPath; reason: "nested" | "contains_protected" | "root" | "job_running" | "in_use" | "online_only" }[];
  /** This computer can do Windows Hello. */
  helloAvailable: boolean;
}

export interface FolderProtectionStatus {
  state: ProtectedFolderState;
  /** 0 to 100 while a job has not ended (running, paused or stopped half way), else null. */
  percent: number | null;
  /** The running or paused job of this folder, if any. */
  job: Job | null;
  /** The last finished run. Its `kind` is "encrypt" for protecting and "decrypt" for removing the protection. */
  lastResult: MigrationResult | null;
  /** Files of the folder that are still readable without its key. */
  notProtected: number;
  /** Windows Hello opens this folder on this computer. */
  hello: boolean;
  /** Clips saved while it was locked wait to be filed. Never a number or a title. */
  waiting: boolean;
  /** Notes that other programs put into the folder while it was locked. They are encrypted and come in at the unlock. */
  arrived: number;
  /** What was encrypted by itself lately, newest first, at most 20. Empty while the folder is locked. */
  recent: ArrivalLine[];
}
/** One line of a folder's past. `name` only for "kept_both": the note's path in the folder, under its new name. */
export interface ArrivalLine {
  at: UnixSeconds;
  kind: "encrypted" | "kept_both";
  count: number;
  /** The folder was locked. */
  locked: boolean;
  name: string | null;
}
/** Why a note is still readable: open in another program, not on this computer, too big for a locked folder, … */
export type ArrivalReason = "in_use" | "online_only" | "needs_unlock" | "too_long" | "unreadable" | "changed_during";
/** One note, by its path in the protected folder. */
export interface ArrivalItem {
  path: string;
  state: "done" | "working" | "next" | "held";
  reason: ArrivalReason | null;
  /** The name was taken, so both notes were kept: what this one is called now. */
  keptAs: string | null;
}
/**
 * Notes that another program put into a protected folder are being encrypted.
 * - "working": `done` of `total`.
 * - "done": all of them.
 * - "held": `held` of them wait for something; the app keeps trying.
 * - "idle": nothing is left to say, for example because a waiting note was deleted.
 */
export interface FolderArrivals {
  vaultId: VaultId;
  /** The protected folder. */
  path: FolderPath;
  folderId: string;
  locked: boolean;
  phase: "working" | "done" | "held" | "idle";
  done: number;
  total: number;
  held: number;
  /** At most 200, and none while the folder is locked. */
  items: ArrivalItem[];
}


// --- Lists of clips -------------------------------------------------------

export type ClipSort = "new" | "old" | "title" | "minutes" | "source";
export type ClipGroupBy = "none" | "folder" | "category" | "source" | "status" | "date";
export type ClipFlag = "to_file" | "own_notes";
export type DateGroup = "today" | "yesterday" | "this_week" | "last_week" | "earlier";

export interface ClipQuery {
  /** Leave out for the whole vault. */
  folder?: FolderPath;
  /** With `folder`: also clips in folders below it. Default true. */
  subfolders?: boolean;
  /** Default "all". */
  status?: ReadStatus;
  /** A category id, or null for "no category yet". Leave out for any. */
  categoryId?: CategoryId | null;
  tag?: string;
  flag?: ClipFlag;
  /** Search inside this list: words in title, description and tags. All words must match. */
  search?: string;
  /** Default "new". */
  sort?: ClipSort;
  /** Only the clips of one group, as named by `clips_groups` (a board column, a timeline day). */
  group?: { by: ClipGroupBy; key: string };
}

export interface ClipCard {
  id: ClipId;
  title: string;
  folder: FolderPath;
  /** Vault-relative, for example `clips/Research/2026-12-24-title.md`. */
  relativePath: string;
  /** First lines, at most 240 characters. */
  excerpt: string;
  tags: string[];
  categoryId: CategoryId | null;
  /** A category the app proposes and the owner has not answered. */
  suggestedCategoryId: CategoryId | null;
  /** Host of the page, for example "fieldnotes.example". null for an own note. */
  site: string | null;
  /** Feed it came from, if any. */
  feedTitle: string | null;
  savedAt: UnixSeconds | null;
  minutes: number;
  read: boolean;
  /** Right to left. */
  rtl: boolean;
  /** Address for an <img>, served by the app. null when there is none. */
  picture: string | null;
  /** Written in the app, not clipped. */
  own: boolean;
  /** The clip lies in a protected folder (which is open, or it would not be listed). */
  sealed?: true;
}

export interface ClipCounts {
  unread: number;
  read: number;
  all: number;
}

export interface ClipPage extends Page<ClipCard> {
  /** Counts for the same query with each status, for the Unread / Read / All buttons. */
  counts: ClipCounts;
}

export interface ClipGroup {
  /** Folder path, category id ("" for none), site, "unread" | "read", or a DateGroup. */
  key: string;
  /** Text to show. For "date" groups the window has its own words and this is the key again. */
  name: string;
  clips: number;
  minutes: number;
}

export type ClipsPageRequest = InVault & PageRequest & {
  query: ClipQuery;
  /** Start at this clip after switching layouts. A cursor takes precedence. */
  anchorId?: ClipId;
};

export interface TagCount {
  tag: string;
  clips: number;
}

// --- One clip -------------------------------------------------------------

/** The fixed set of properties. There are no custom properties. */
export interface ClipProperties {
  title: string;
  /** Address of the page. null for an own note. */
  source: string | null;
  author: string | null;
  /** ISO date or date-time as written in the file. */
  published: string | null;
  site?: string | null;
  lang?: string | null;
  dir?: "ltr" | "rtl" | null;
  saved: string | null;
  categoryId: CategoryId | null;
  tags: string[];
  feedSource: string | null;
}

export interface LinkRef {
  relativePath: string;
  id: ClipId;
  title: string;
  folder: FolderPath;
}
export interface ClipLinks {
  /** Clips that link to this one. */
  to: LinkRef[];
  /** Clips this one links to. */
  from: LinkRef[];
  /** `[[Titles]]` in this clip that name no clip. */
  unresolved: string[];
}

export interface Attachment {
  /** As written in the Markdown, for example `picture-01.png`. */
  target: string;
  /** Address for an <img>, served by the app. */
  url: string;
  sizeBytes: number;
  /** True while the picture is still on the web and only shown through the app; then `sizeBytes` is 0. `clip_pictures_get` brings these in. */
  remote?: boolean;
}

export interface PicturesGet extends InVault {
  id: ClipId;
  /** The clip as the window shows it. At another revision nothing is fetched or changed (`conflict`). */
  expectedRevision: Revision;
}

/** What "Get pictures" did with the web pictures of a clip. All three are 0 when the text names none. */
export interface PicturesGot {
  /** Copied into the vault; the text points at the copies now. */
  kept: number;
  /** Could not be fetched or written; they stay on the web. */
  failed: number;
  /** Not asked for in this run, which takes 40 at most. */
  left: number;
  /** The clip after it; the one that was named when nothing was kept. */
  revision: Revision;
}

export type ClipOrigin =
  /** Made by ClipCatcher. */
  | "app"
  /** A Markdown file something else put in the folder. Read-only, never encrypted. */
  | "other"
  /** Encrypted, but without the vault's proof of origin. Shown, never merged or given to plugins and agents. */
  | "unknown";

export interface ClipDocument {
  id: ClipId;
  relativePath: string;
  folder: FolderPath;
  revision: Revision;
  properties: ClipProperties;
  /** Body without front matter, line endings as in the file. */
  markdown: string;
  readOnly: boolean;
  origin: ClipOrigin;
  encrypted: boolean;
  read: boolean;
  rtl: boolean;
  minutes: number;
  words: number;
  /** 0 to 100: how far the owner read. */
  progress: number;
  suggestedCategoryId: CategoryId | null;
  links: ClipLinks;
  attachments: Attachment[];
  /** The unsaved edit of this clip, if one is kept. It stays until it is saved, dropped or kept as a copy. */
  draft: ClipDraft | null;
  /** The clip lies in a protected folder. The window keeps no tab or history step of it over a folder lock. */
  sealed?: true;
}
/**
 * An unsaved edit, kept in the vault's database (encrypted with it) while the person types. Reading a
 * clip does not use it up: it goes when `clip_save` or `draft_drop` names it.
 */
export interface ClipDraft {
  /** Names this draft. Saving or dropping acknowledges exactly this one, never a newer one. */
  id: string;
  /** The whole text of the edit: properties, then Markdown. null when only the body was kept. */
  text: string | null;
  /** The body alone. */
  markdown: string;
  /** The revision of the file the edit started from. null when it was not told. */
  baseRevision: Revision | null;
  savedAt: UnixSeconds;
}
/** What `draft_keep` takes. */
export interface DraftKeep extends InVault {
  id: ClipId;
  markdown: string;
  /** The name of the draft, made by the window once per edit. Left out: the hub makes one. */
  draft?: string;
  text?: string | null;
  baseRevision?: Revision | null;
}

/** Leave a field out to keep it. null clears it. */
export interface PropertyChange {
  title?: string;
  source?: string | null;
  author?: string | null;
  published?: string | null;
  saved?: string | null;
  categoryId?: CategoryId | null;
  tags?: string[];
}

export interface ClipSave extends InVault {
  id: ClipId;
  /** From the document that was edited. A newer file gives `conflict` and changes nothing. */
  expectedRevision: Revision;
  /** Leave out to keep the body. */
  markdown?: string;
  properties?: PropertyChange;
  /** The draft this save came from. It is dropped with the save; another draft of the clip stays. */
  draft?: string;
}
export interface ClipSaved {
  revision: Revision;
  /** Changes when the title changed, because the title is the file name. */
  relativePath: string;
  /** Other clips whose `[[links]]` named the old title and were rewritten. */
  relinked: number;
}

export interface ClipCreate extends InVault {
  /** Default: the vault's default folder. */
  folder?: FolderPath;
  title: string;
  markdown: string;
  properties?: PropertyChange;
}

export interface MoveResult {
  undo?: Undo | null;
  moved: ClipId[];
  failed: { id: ClipId; code: string }[];
}
export interface DeleteResult {
  deleted: number;
  failed: { id: ClipId; code: string }[];
  /** Deleted clips are kept 30 days. */
  undo: Undo | null;
}

export interface PictureAdd extends InVault {
  id: ClipId;
  /** File name with its ending. The hub picks a free name. */
  name: string;
  /** Base64 of the bytes. At most 8 MB. */
  data: string;
}

export interface OtherNote {
  id: string;
  title: string;
  /** Vault-relative. */
  path: string;
}

// --- Saved views (kept in the vault's database) ---------------------------

export type ViewKind = "clips" | "articles";
export type ClipLayout = "cards" | "board" | "table" | "timeline";
export type ArticleLayout = "list" | "expanded" | "column" | "card" | "magazine";
export type TableColumn = "folder" | "category" | "tags" | "saved" | "minutes";

/**
 * A named way of looking at clips or articles. It does not keep the folder,
 * the search text or the scroll place.
 */
export interface SavedView {
  id: string;
  kind: ViewKind;
  name: string;
  layout: ClipLayout | ArticleLayout;
  status: ReadStatus;
  /** An explicit All overrides the vault default. Older All views inherit it. */
  explicitAll?: boolean;
  /** ClipSort for clips; "new" or "old" for articles. */
  sort: ClipSort;
  /** ClipGroupBy for clips; "none" | "source" | "date" for articles. */
  group: ClipGroupBy;
  flag: ClipFlag | null;
  /** Leave out for any; null for "no category yet". */
  categoryId?: CategoryId | null;
  tag: string | null;
  /** Table columns that are hidden. */
  hide: TableColumn[];
  pictures: boolean;
  /** Its place among the view tabs. */
  order: number;
}
/** Without `id`: a new view. */
export type ViewDraft = Omit<SavedView, "id" | "order"> & { id?: string };

// --- Canvases (kept in the vault's database) ------------------------------

export type CanvasNodeType = "clip" | "article" | "note";
export interface CanvasNode {
  id: string;
  type: CanvasNodeType;
  /** Clip id or article id. null for a note. */
  ref: string | null;
  x: number;
  y: number;
  w: number;
  h: number;
  /** For a note. */
  text: string | null;
}
export interface CanvasGroup {
  id: string;
  name: string;
  /** Sets the colour. */
  categoryId: CategoryId | null;
  /** Tied to a folder: dropping a clip in moves the file. */
  folder: FolderPath | null;
  x: number;
  y: number;
  w: number;
  h: number;
}
export interface CanvasEdge {
  id: string;
  from: string;
  to: string;
  label: string | null;
}
/** What a card shows for a clip or article it points at. */
export interface CanvasCard {
  title: string;
  picture: string | null;
  rtl: boolean;
  /** The clip or article is gone. The card stays, greyed. */
  missing: boolean;
}
export interface Canvas {
  id: string;
  name: string;
  /** Rises with every save. */
  revision: number;
  view: { x: number; y: number; zoom: number };
  nodes: CanvasNode[];
  /** A node belongs to a group when its centre is inside it. */
  groups: CanvasGroup[];
  edges: CanvasEdge[];
  /** By node `ref`. Filled by the hub on read, ignored on save. */
  cards: Record<string, CanvasCard>;
  /** The made-up "Whole library" canvas: one group per folder. It cannot be saved or renamed. */
  generated: boolean;
}
export interface CanvasSummary {
  id: string;
  name: string;
  nodes: number;
  updatedAt: UnixSeconds;
  generated: boolean;
  /** Shapes only, for the small picture on Home. At most 60 nodes. */
  thumbnail: { nodes: { x: number; y: number; w: number; h: number }[]; groups: { x: number; y: number; w: number; h: number }[] };
}
export interface CanvasSave extends InVault {
  canvas: Omit<Canvas, "cards" | "generated" | "revision">;
  expectedRevision: number;
}
export interface CanvasCreate extends InVault {
  name: string;
  /** Lay these clips out as cards. */
  clipIds?: ClipId[];
  /** Or every clip of a folder, as one group. */
  folder?: FolderPath;
}

export type ClipTitlesRequest = InVault & { text: string; limit?: number };
export type ClipsPageResult = ClipPage;
export type PageOf<T> = Page<T>;
