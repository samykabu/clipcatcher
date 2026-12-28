/** Home v1 wire bindings. The schemas enforce bounds and closed objects. */
export interface HomeEnvelope<Input> {
  version: 1;
  input: Input;
}

export interface HomeResult<Result> {
  version: 1;
  result: Result;
}

export type HomeItemKind = "feed_entry" | "clip";

export interface HomeDismissal {
  kind: HomeItemKind;
  itemId: string;
}

interface ReadingEstimate {
  estimatedMinutes: number;
  estimatedMinutesKnown: boolean;
}

export interface HomeRecommendation extends HomeDismissal, ReadingEstimate {
  title: string;
  reason: string;
}

export interface FeedItemCard extends ReadingEstimate {
  itemId: string;
  subscriptionId: string;
  title: string;
  publishedAt: number;
}

export interface CategoryGroup {
  categoryId: string | null;
  name: string;
  clipCount: number;
}

export interface ClipCard extends ReadingEstimate {
  itemId: string;
  title: string;
  capturedAt: number | null;
  categoryId: string | null;
}

export interface HomeInterest {
  categoryId: string;
  name: string;
}

export type HomeWindow =
  | { startMinute: number; endMinute: number }
  | { startMinute: null; endMinute: null };

/** A proposed reading-time window from retained activity (RS-9 / F20).
 *  A proposal, never applied automatically: the manual `window` always wins. */
export interface SuggestedWindow {
  startMinute: number;
  endMinute: number;
  /** Retained `open` observations that backed the proposal (>= 20). */
  evidenceCount: number;
}

export interface HomeSnapshot {
  recommended: HomeRecommendation[];
  newFromFeeds: FeedItemCard[];
  byCategory: CategoryGroup[];
  recentClips: ClipCard[];
  emptyState: "AddFeed" | "AllCaughtUp" | "NothingFitsWindow" | "None";
  vaultStatus: "readWrite" | "readOnly" | "unavailable";
  window: HomeWindow;
  /** Proposed window from retained activity (RS-9 / F20); null when none. */
  suggestedWindow: SuggestedWindow | null;
  batchToken: string;
  generation: number;
}

export interface ClipDocument {
  clipId: string;
  relativePath: string;
  revision: {
    size_bytes: number;
    modified_ms: number;
    content_hash: string;
  };
  readOnly: boolean;
  title: string;
  summary: string;
  folder: string;
  markdown: string;
  frontmatter: {
    id?: string;
    title?: string;
    url?: string;
    date?: string;
    tags?: string[];
    category?: string | null;
    feed_source?: string | null;
  };
  classifier_key?: string | null;
  confirmed_category_id?: string | null;
}

export interface HomeBatchRendered {
  batchToken: string;
}

export interface HomeMutationId {
  mutationId: string;
}

type HomeBatchMutation = HomeBatchRendered & HomeMutationId;

export interface HomeFeedOpened extends HomeMutationId {
  itemId: string;
}

export interface HomeOpenEntry extends HomeFeedOpened {
  subscriptionId: string;
}

export interface HomeClipRendered extends HomeMutationId {
  clipId: string;
}

export interface HomeOpenClip extends HomeClipRendered {
  document: ClipDocument;
}

export type HomeFeedActivation = HomeFeedOpened & HomeBatchRendered;

export interface HomeClipOpenRequest extends HomeBatchMutation {
  id: string;
}

export interface HomeClipOpenResult {
  clip: ClipDocument;
  openReceipt: string;
}

export interface HomeRecordOpened extends HomeMutationId {
  kind: "clip";
  itemId: string;
  openReceipt: string;
}

type NoClipPayload = { openReceipt?: never; document?: never };

export type HomeMutationOutcome = HomeMutationId & (
  | { outcome: "committed"; openReceipt: string; document: ClipDocument }
  | ({ outcome: "committed" | "rolled_back" } & NoClipPayload)
);

export type HomeMutationStatus =
  | (HomeMutationOutcome & { state: "terminal" })
  | (HomeMutationId & { state: "pending" | "unavailable"; outcome?: never } & NoClipPayload);

export type HomeErrorCode =
  | "invalid_input" | "category_unavailable" | "invalid_window" | "storage_failure"
  | "vault_unavailable" | "timeout" | "contract_error";

export type HomeCommandError = { message: string } & (
  | { code: "timeout"; outcome: "not_applied" | "unknown" }
  | { code: Exclude<HomeErrorCode, "timeout">; outcome?: never }
);

type InterestMutation = HomeMutationId & { categoryId: string };

export interface HomeCommands {
  home_get_snapshot: [{ nowUnix: number }, HomeSnapshot];
  home_list_interests: [Record<string, never>, HomeInterest[]];
  home_add_interest: [InterestMutation, HomeInterest];
  home_remove_interest: [InterestMutation, null];
  home_get_window: [Record<string, never>, HomeWindow];
  home_set_window: [HomeWindow & HomeMutationId, HomeWindow];
  /** Dismiss a suggested reading-time window for its start hour (RS-9 / F20). */
  home_dismiss_suggested_window: [HomeMutationId & { startMinute: number }, null];
  home_activate_feed_entry: [HomeFeedActivation, { activated: true }];
  clip_read_home: [HomeClipOpenRequest, HomeClipOpenResult];
  home_mutation_status: [HomeMutationId, HomeMutationStatus];
  home_feed_opened: [HomeFeedOpened, null];
  home_clip_rendered: [HomeClipRendered, null];
  home_dismiss: [HomeDismissal & HomeBatchMutation, null];
  home_dismiss_all: [HomeBatchMutation & { items: HomeDismissal[] }, null];
  home_record_opened: [HomeRecordOpened, null];
}

export interface HomeNotifications {
  home_batch_rendered: HomeBatchRendered;
}

export interface HomeEvents {
  home_mutation_outcome: HomeMutationOutcome;
  home_open_entry: HomeOpenEntry;
  home_open_clip: HomeOpenClip;
}
