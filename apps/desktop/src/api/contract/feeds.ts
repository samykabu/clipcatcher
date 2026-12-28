// Feeds, articles, categories, Home, search and the quick switcher.
import type {
  ArticleId, CategoryId, ClipId, FeedId, FolderPath, InVault, Page, PageRequest, ReadStatus, Segment, Undo, UnixSeconds,
} from "./common";
import type { CanvasSummary, ClipCard, DateGroup } from "./clips";

// --- Categories (shared by clips and feeds) -------------------------------

export interface Category {
  id: CategoryId;
  name: string;
  clips: number;
  feeds: number;
  unread: number;
}

// --- Feeds ----------------------------------------------------------------

export type FeedProblem =
  | { kind: "moved"; newUrl: string }
  | { kind: "unreachable" | "not_a_feed" | "blocked" | "gone"; newUrl?: undefined };

export interface Feed {
  id: FeedId;
  url: string;
  title: string;
  /** Host of the site. */
  site: string;
  categoryId: CategoryId | null;
  /** 15, 60, 360 or 1440. */
  everyMinutes: number;
  /** Its articles come first on Home. */
  suggestFirst: boolean;
  enabled: boolean;
  rtl: boolean;
  unread: number;
  total: number;
  lastCheckedAt: UnixSeconds | null;
  /** Not before this time. null when there is no wait. */
  retryAfter: UnixSeconds | null;
  problem: FeedProblem | null;
}

export interface FeedCounts {
  unread: number;
  later: number;
  starred: number;
  /** Feeds with a problem. */
  failing: number;
  lastCheckedAt: UnixSeconds | null;
  /** A check is running now. */
  checking: boolean;
  /** Paused because the vault is locked or the computer is offline. */
  paused: "locked" | "offline" | null;
}

export interface FeedCandidate {
  url: string;
  title: string | null;
  description: string | null;
  format: string;
  /** Already followed in this vault. */
  following: boolean;
}

export interface FeedFollow extends InVault {
  url: string;
  title?: string;
  categoryId?: CategoryId | null;
  everyMinutes?: number;
  suggestFirst?: boolean;
}
export interface FeedChange {
  title?: string;
  url?: string;
  categoryId?: CategoryId | null;
  everyMinutes?: number;
  suggestFirst?: boolean;
  enabled?: boolean;
}

export interface OpmlPreview {
  found: number;
  fresh: number;
  refused: number;
  feeds: { url: string; title: string | null; category: string | null; fresh: boolean }[];
}
export interface OpmlImported {
  added: number;
  existing: number;
  refused: number;
}

// --- Articles -------------------------------------------------------------

export type ArticleScope =
  | { kind: "all" | "later" | "starred" }
  | { kind: "category"; id: CategoryId | null }
  | { kind: "feed"; id: FeedId };
export type ArticleGroupBy = "none" | "feed" | "date";

export interface ArticleQuery {
  scope: ArticleScope;
  /** Default "all". */
  status?: ReadStatus;
  /** Default "new". */
  sort?: "new" | "old";
  /** Words in title, description and feed name. */
  search?: string;
  group?: { by: ArticleGroupBy; key: string };
}

export interface ArticleCard {
  id: ArticleId;
  feedId: FeedId;
  feedTitle: string;
  title: string;
  url: string;
  excerpt: string;
  authors: string[];
  publishedAt: UnixSeconds | null;
  minutes: number;
  read: boolean;
  later: boolean;
  starred: boolean;
  /** Ids of the clips made from this article. */
  clipIds: ClipId[];
  rtl: boolean;
  picture: string | null;
}
export interface ArticlePage extends Page<ArticleCard> {
  counts: { unread: number; read: number; all: number };
}
export interface ArticleGroup {
  /** Feed id or a DateGroup. */
  key: FeedId | DateGroup;
  name: string;
  articles: number;
  unread: number;
}

export interface FilingAdvice {
  /** Folders offered as keys 1 to 9: recent ones first. */
  targets: FolderPath[];
  suggested: FolderPath | null;
  /** "n clips there share words with this one." */
  alike: number;
}
export interface ArticleDocument {
  card: ArticleCard;
  /** Cleaned HTML without scripts, remote pictures replaced by app addresses. null when the feed gave no text. */
  content: string | null;
  categoryId: CategoryId | null;
  filing: FilingAdvice;
}
export interface ClippedArticle {
  waiting?: boolean;
  clipId: ClipId;
  title: string;
  folder: FolderPath;
  relativePath: string;
  undo: Undo | null;
}
export type ArticlesPageRequest = InVault & PageRequest & { query: ArticleQuery };
export interface MarkAllRead extends InVault {
  scope: ArticleScope;
  /** Only articles older than this. Leave out for everything. */
  olderThan?: "day" | "week";
}

// --- Home -----------------------------------------------------------------

export interface HomeOverview {
  clips: number;
  /** Clips started and not finished, newest first, at most 3. */
  continueReading: (ClipCard & { progress: number; minutesLeft: number })[];
  /** At most 6. */
  recentClips: ClipCard[];
  waiting: {
    toFile: number;
    unread: number;
    /** At most 4 clips with a suggested category. */
    rows: ClipCard[];
  };
  /** The one article to read next, with the reason in plain words. */
  readNext: { article: ArticleCard; reason: string } | null;
  /** At most 5. */
  unreadArticles: ArticleCard[];
  /** At most 2. */
  canvases: CanvasSummary[];
}
export interface ReadingPlan {
  minutes: number;
  /** At most 5, fitting the time. */
  articles: ArticleCard[];
  total: number;
}

// --- Search ---------------------------------------------------------------

export type SearchScope = "everything" | "clips" | "articles";
/** `tag:`, `folder:`, `feed:`, `is:`, `in:` and quoted phrases, as the hub understood them. */
export interface SearchWord {
  key: "tag" | "folder" | "feed" | "is" | "in" | "phrase";
  value: string;
  /** false when the value means nothing, for example `is:blue`. Such a word is ignored. */
  valid: boolean;
}
export interface SearchHit {
  kind: "clip" | "article";
  id: string;
  title: Segment[];
  /** About 170 characters around the first match. */
  snippet: Segment[];
  /** Folder for a clip, feed title for an article. */
  place: string;
  tags: string[];
  at: UnixSeconds | null;
  minutes: number;
  read: boolean;
  rtl: boolean;
  picture: string | null;
}
export interface SearchPage extends Page<SearchHit> {
  /** Clips come first, then articles. */
  clips: number;
  articles: number;
  words: SearchWord[];
}
export type SearchRequest = InVault & PageRequest & { text: string; scope?: SearchScope };

export interface SearchWordHelp {
  key: SearchWord["key"];
  /** For example `tag:local-first`. Made from what the vault holds. */
  example: string;
  /** Values that complete the word: tags, folders, feed names. At most 20. */
  values: string[];
}

/** A search the owner kept. Kept in the vault's database, so it is encrypted with the vault. */
export interface SavedSearch {
  id: string;
  /** As typed, with its search words. 1 to 400 characters. */
  text: string;
  scope: SearchScope;
  savedAt: UnixSeconds;
}

export type SwitcherKind = "folder" | "clip" | "view" | "canvas" | "note" | "feed" | "article";
export interface SwitcherItem {
  kind: SwitcherKind;
  id: string;
  title: string;
  /** Folder, category, feed or path, by kind. */
  detail: string;
  rtl: boolean;
}
