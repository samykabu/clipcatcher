//! Shared policy for offline Home recommendations.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

use icu_properties::{
    props::{GeneralCategory, GeneralCategoryGroup},
    CodePointMapData,
};
use uuid::Uuid;

use crate::{feed::StoredEntry, home_store::HomeStore, subscriptions::Subscription};

/// Home recommendation and eligibility failures.
#[derive(Debug, thiserror::Error)]
pub enum HomeError {
    #[error("invalid Home input")]
    InvalidInput,

    #[error("category unavailable")]
    CategoryUnavailable,

    #[error("invalid reading window")]
    InvalidWindow,

    #[error("Home storage failed")]
    StorageFailure(#[from] rusqlite::Error),
}

pub const TOPIC_CONFIRMED: i32 = 60;
pub const TOPIC_FEED: i32 = 25;
pub const INTEREST: i32 = 15;
/// Thirty-day horizon for linear freshness decay and recent activity.
pub const FRESHNESS_HORIZON_S: i64 = 2_592_000;
pub const ACTIVITY_CAP: i32 = 5;
pub const WPM: usize = 200;
pub const PANEL_RECOMMENDED: usize = 3;
pub const PANEL_NEW_FEEDS: usize = 4;
pub const PANEL_CATEGORIES: usize = 5;
pub const PANEL_RECENT_CLIPS: usize = 3;
pub const DISMISS_BATCH_MAX: usize = 200;
pub const COMMAND_TIMEOUT_MS: u64 = 10_000;
pub const SNAPSHOT_LATENCY_BUDGET_MS: u64 = 50;
/// Home Read transport limit for the authoritative Markdown body.
pub const MARKDOWN_WIRE_BOUND_BYTES: usize = 67_108_864;

/// Stable kind of a Home item. Clip item IDs are already vault-scoped.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Deserialize, serde::Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    FeedEntry,
    Clip,
}

impl ItemKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::FeedEntry => "feed_entry",
            Self::Clip => "clip",
        }
    }
}

/// A configured local wall-clock interval. An unset window is `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadingWindow {
    start_minute: u16,
    end_minute: u16,
}

impl ReadingWindow {
    pub fn from_minutes(start: Option<u16>, end: Option<u16>) -> Result<Option<Self>, HomeError> {
        match (start, end) {
            (None, None) => Ok(None),
            (Some(start_minute), Some(end_minute))
                if start_minute < 1440 && end_minute < 1440 && start_minute != end_minute =>
            {
                Ok(Some(Self {
                    start_minute,
                    end_minute,
                }))
            }
            _ => Err(HomeError::InvalidWindow),
        }
    }

    fn budget(self) -> u32 {
        u32::from((self.end_minute + 1440 - self.start_minute) % 1440)
    }

    pub fn endpoints(self) -> (u16, u16) {
        (self.start_minute, self.end_minute)
    }
}

/// A suggested reading-time window derived from retained `open` activity
/// (RS-9 / F20). A proposal is never applied automatically: the snapshot's
/// `window` (the manual window) always wins, and accepting a suggestion
/// writes the manual window via `home_set_window`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SuggestedWindow {
    pub start_minute: u16,
    pub end_minute: u16,
    /// Retained `open` observations that backed the proposal (>= 20).
    pub evidence_count: usize,
}

impl SuggestedWindow {
    /// The 1-hour window starting at `hour` (0..23), wrapping past midnight.
    fn for_hour(hour: u8, evidence_count: usize) -> Self {
        SuggestedWindow {
            start_minute: hour as u16 * 60,
            end_minute: ((hour as u16 + 1) % 24) * 60,
            evidence_count,
        }
    }
}

/// Minimum retained `open` observations for a window proposal (RS-9 R3).
pub const WINDOW_PROPOSAL_MIN_OPENS: usize = 20;

/// Compute a suggested reading-time window from retained `open` activity
/// (RS-9 / F20), or `None` when retention is off, fewer than the sufficiency
/// floor of opens exist within the horizon, or the modal hour is dismissed.
///
/// Buckets `observed_at` by local hour-of-day (UTC offset at `now`); the
/// modal hour wins, the earlier hour on a tie. The proposal is computed at
/// snapshot time and never stored.
pub fn suggest_window(
    store: &HomeStore<'_>,
    now: i64,
    dismissed: &std::collections::HashSet<u8>,
) -> Result<Option<SuggestedWindow>, HomeError> {
    use rusqlite::params;
    // The proposal is a bonus, not a load-bearing path: if the activity or
    // settings tables are not yet migrated (an older database, a partial
    // test fixture), return no proposal instead of failing the snapshot.
    // This mirrors ranking_evidence's `unwrap_or_default()` on the same
    // query, which never fails the snapshot on an unmigrated database.
    let Ok(mut query) = store.conn.prepare(
        "SELECT observed_at FROM classifier_activity
         WHERE kind = 'open' AND typeof(observed_at) = 'integer'
           AND observed_at BETWEEN ?1 AND ?2
           AND (SELECT activity_retention FROM classifier_settings
                WHERE id = 1 AND typeof(activity_retention) = 'integer') = 1",
    ) else {
        return Ok(None);
    };
    // The upper bound is the end of the current local day, not `now` itself:
    // a retained open later today than the snapshot's `now` (e.g. a seed at
    // the modal hour) must still count toward the routine.
    let upper = (now / 86_400 + 1) * 86_400;
    let rows = match query.query_map(params![now - FRESHNESS_HORIZON_S, upper], |row| {
        row.get::<_, i64>(0)
    }) {
        Ok(rows) => rows,
        Err(_) => return Ok(None),
    };
    let mut buckets: [usize; 24] = [0; 24];
    let mut total = 0usize;
    let offset = local_utc_offset_seconds(now);
    for row in rows {
        let observed_at = row?;
        let local = observed_at + offset;
        let hour = ((local.div_euclid(3600) % 24) + 24) % 24;
        buckets[hour as usize] += 1;
        total += 1;
    }
    if total < WINDOW_PROPOSAL_MIN_OPENS {
        return Ok(None);
    }
    // The modal hour among NON-dismissed hours (a dismissal suppresses only
    // that hour's proposals, not the whole routine). Scan ascending so the
    // earlier hour wins on a tie.
    let mut best: Option<(usize, u8)> = None; // (count, hour)
    for (hour, count) in buckets.iter().enumerate() {
        if *count == 0 || dismissed.contains(&(hour as u8)) {
            continue;
        }
        if best.is_none_or(|(best_count, _)| *count > best_count) {
            best = Some((*count, hour as u8));
        }
    }
    match best {
        Some((_, hour)) => Ok(Some(SuggestedWindow::for_hour(hour, total))),
        None => Ok(None),
    }
}

/// The local UTC offset (seconds) in effect at `now` (unix seconds). Uses the
/// OS local timezone via `chrono` when available; falls back to UTC (offset 0)
/// so the proposal is always deterministic and testable.
fn local_utc_offset_seconds(now: i64) -> i64 {
    use chrono::{Local, TimeZone};
    match Local.timestamp_opt(now, 0) {
        chrono::LocalResult::Single(dt) => dt.offset().local_minus_utc() as i64,
        _ => 0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadingEstimate {
    pub minutes: u32,
    pub known: bool,
}

/// Estimate from the locally projected body or cached feed text.
pub fn estimate_minutes(body_or_text: Option<&str>) -> ReadingEstimate {
    let text = body_or_text.unwrap_or_default();
    let words = if text.is_ascii() {
        let mut words = 0;
        let mut counted = false;
        for &byte in text.as_bytes() {
            // Include vertical tab, as Unicode whitespace does.
            if matches!(byte, b' ' | b'\t'..=b'\r') {
                counted = false;
            } else if !counted && byte.is_ascii_alphanumeric() {
                words += 1;
                counted = true;
            }
        }
        words
    } else {
        let categories = CodePointMapData::<GeneralCategory>::new();
        let letters_and_numbers = GeneralCategoryGroup::Letter.union(GeneralCategoryGroup::Number);
        text.split_whitespace()
            .filter(|token| {
                token.chars().any(|ch| {
                    if ch.is_ascii() {
                        ch.is_ascii_alphanumeric()
                    } else {
                        letters_and_numbers.contains(categories.get(ch))
                    }
                })
            })
            .count()
    };
    match words {
        0 => ReadingEstimate {
            minutes: 2,
            known: false,
        },
        _ => ReadingEstimate {
            minutes: u32::try_from(words.div_ceil(WPM)).unwrap_or(u32::MAX),
            known: true,
        },
    }
}

/// Project cached feed HTML to inert text. Markdown clip bodies go directly to the estimator.
pub fn project_reading_text(body: &str) -> std::borrow::Cow<'_, str> {
    crate::discovery::project_html_text(body)
}

/// A cached reader entry and its local text projection supplied by the caller.
#[derive(Debug)]
pub struct FeedInput<'a> {
    pub entry: &'a StoredEntry,
    pub projected_text: Option<&'a str>,
}

/// A clip index row and its local text projection supplied by the caller.
#[derive(Debug)]
pub struct ClipInput<'a> {
    /// Current vault-scoped index ID.
    pub clip_id: &'a str,
    pub vault_id: &'a str,
    pub relative_path: &'a str,
    pub title: &'a str,
    pub captured_date: Option<&'a str>,
    pub modified_unix: Option<i64>,
    pub category_id: Option<Uuid>,
    pub live: bool,
    pub readable: bool,
    pub projected_text: Option<&'a str>,
    /// Precomputed estimate for an unchanged clip (F-04): when set, the
    /// body need not be read to score the candidate.
    pub cached_estimate: Option<ReadingEstimate>,
}

#[derive(Debug)]
pub enum CandidateSource<'a> {
    FeedEntry(&'a StoredEntry),
    Clip(&'a ClipInput<'a>),
}

#[derive(Debug)]
pub struct Candidate<'a> {
    pub source: CandidateSource<'a>,
    pub estimate: ReadingEstimate,
}

impl<'a> Candidate<'a> {
    pub fn item_key(&self) -> (ItemKind, &'a str) {
        match self.source {
            CandidateSource::FeedEntry(entry) => (ItemKind::FeedEntry, &entry.id),
            CandidateSource::Clip(clip) => (ItemKind::Clip, clip.clip_id),
        }
    }
}

#[derive(Debug)]
pub struct CandidatePool<'a> {
    pub candidates: Vec<Candidate<'a>>,
    /// At least one otherwise eligible item exceeded the whole window.
    pub has_over_budget: bool,
}

/// Assemble eligible recommendations from the current local sources.
pub fn assemble_candidate_pool<'a>(
    store: &HomeStore<'_>,
    subscriptions: &[Subscription],
    feeds: &[FeedInput<'a>],
    clips: &'a [ClipInput<'a>],
    vault_id: Option<&str>,
    window: Option<ReadingWindow>,
) -> Result<CandidatePool<'a>, HomeError> {
    let exclusions = store.list_exclusions(vault_id)?;
    let current_subscriptions: HashSet<_> =
        subscriptions.iter().map(|sub| sub.id.as_str()).collect();
    let budget = window.map(ReadingWindow::budget);

    let mut pool = CandidatePool {
        candidates: Vec::new(),
        has_over_budget: false,
    };
    let mut add_candidate = |source: CandidateSource<'a>, projected_text: Option<&str>, cached_estimate: Option<ReadingEstimate>| {
        let estimate = cached_estimate.unwrap_or_else(|| estimate_minutes(projected_text));
        if budget.is_some_and(|minutes| estimate.minutes > minutes) {
            pool.has_over_budget = true;
        } else {
            pool.candidates.push(Candidate { source, estimate });
        }
    };

    for feed in feeds {
        let entry = feed.entry;
        if !entry.read
            && current_subscriptions.contains(entry.subscription_id.as_str())
            && !exclusions.feed_entries.contains(&entry.id)
        {
            add_candidate(CandidateSource::FeedEntry(entry), feed.projected_text, None);
        }
    }
    for clip in clips {
        if Some(clip.vault_id) == vault_id
            && clip.live
            && clip.readable
            && !exclusions.clips.contains(clip.clip_id)
            && !exclusions.opened_clips.contains(clip.clip_id)
        {
            add_candidate(CandidateSource::Clip(clip), clip.projected_text, clip.cached_estimate);
        }
    }
    Ok(pool)
}

/// Wire-compatible bounds for known Unix seconds.
pub const MIN_TIMESTAMP: i64 = -62_135_596_800;
pub const MAX_TIMESTAMP: i64 = 253_402_300_799;

fn known_timestamp(seconds: i64) -> Option<i64> {
    (MIN_TIMESTAMP..=MAX_TIMESTAMP)
        .contains(&seconds)
        .then_some(seconds)
}

fn feed_timestamp(entry: &StoredEntry, now: i64) -> Option<i64> {
    entry
        .published_at
        .and_then(known_timestamp)
        .or_else(|| known_timestamp(entry.fetched_at))
        .map(|time| time.min(now))
}

fn clip_timestamp(clip: &ClipInput<'_>, now: i64) -> Option<i64> {
    clip.captured_date
        .and_then(|date| {
            chrono::DateTime::parse_from_rfc3339(date)
                .ok()
                .map(|date| date.timestamp())
                .or_else(|| {
                    chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
                        .ok()
                        .and_then(|date| date.and_hms_opt(0, 0, 0))
                        .map(|date| date.and_utc().timestamp())
                })
        })
        .and_then(known_timestamp)
        .or_else(|| clip.modified_unix.and_then(known_timestamp))
        .map(|time| time.min(now))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Score {
    pub topic: i32,
    pub interest: i32,
    pub freshness: i32,
    pub activity: i32,
}

impl Score {
    pub fn total(self) -> i32 {
        self.topic + self.interest + self.freshness + self.activity
    }
}

struct RankingEvidence {
    categories: HashMap<Uuid, String>,
    feed_topics: HashMap<String, Uuid>,
    confirmed: HashSet<Uuid>,
    interests: HashSet<Uuid>,
    activity: HashMap<Uuid, i32>,
}

impl RankingEvidence {
    fn clip_topic(&self, clip: &ClipInput<'_>) -> Option<Uuid> {
        clip.category_id
            .filter(|id| self.categories.contains_key(id))
    }

    fn score(
        &self,
        source: &CandidateSource<'_>,
        time: Option<i64>,
        now: i64,
    ) -> (Score, Option<&str>) {
        let topic = match source {
            CandidateSource::FeedEntry(entry) => {
                self.feed_topics.get(&entry.subscription_id).copied()
            }
            CandidateSource::Clip(clip) => self.clip_topic(clip),
        }
        .and_then(|id| self.categories.get(&id).map(|name| (id, name.as_str())));
        let mut score = Score {
            topic: 0,
            interest: 0,
            freshness: time.map_or(0, |time| {
                let age = now - time;
                (10 * (FRESHNESS_HORIZON_S - age).max(0) / FRESHNESS_HORIZON_S) as i32
            }),
            activity: 0,
        };
        if let Some((id, _)) = topic {
            score.topic = if self.confirmed.contains(&id) {
                TOPIC_CONFIRMED
            } else {
                TOPIC_FEED
            };
            score.interest = if self.interests.contains(&id) {
                INTEREST
            } else {
                0
            };
            score.activity = self.activity.get(&id).copied().unwrap_or_default();
        }
        (score, topic.map(|(_, name)| name))
    }
}

fn reason(kind: ItemKind, score: Score, topic: Option<&str>) -> String {
    let mut reason = match topic {
        Some(name) if score.topic == TOPIC_CONFIRMED => format!("Confirmed topic \u{2014} {name}"),
        Some(name) if score.interest > 0 => format!("Your interest \u{2014} {name}"),
        Some(name) if score.topic == TOPIC_FEED => format!("Feed topic \u{2014} {name}"),
        _ if kind == ItemKind::FeedEntry => "Recent unread item".into(),
        _ => "Recently saved clip".into(),
    };
    if let Some(name) = topic.filter(|_| score.activity > 0) {
        reason.push_str(&format!(" \u{b7} Opened clips in {name}"));
    }
    reason
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum EmptyState {
    AddFeed,
    AllCaughtUp,
    NothingFitsWindow,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum VaultStatus {
    ReadWrite,
    ReadOnly,
    Unavailable,
}

pub struct HomeSnapshotInput<'a> {
    pub now_unix: i64,
    pub subscriptions: &'a [Subscription],
    pub vault_id: Option<&'a str>,
    pub vault_status: VaultStatus,
    /// Captured by the hub before reading local evidence.
    pub evidence_epoch: u64,
}

#[derive(Debug)]
pub struct Recommendation {
    pub kind: ItemKind,
    pub item_id: String,
    pub title: String,
    pub reason: String,
    pub estimate: ReadingEstimate,
    pub score: Score,
}

#[derive(Debug)]
pub struct FeedItemCard {
    pub item_id: String,
    pub subscription_id: String,
    pub title: String,
    pub published_at: Option<i64>,
    pub estimate: ReadingEstimate,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryGroup {
    pub category_id: Option<Uuid>,
    pub name: String,
    pub clip_count: usize,
}

#[derive(Debug)]
pub struct ClipCard {
    pub item_id: String,
    pub title: String,
    pub captured_at: Option<i64>,
    pub category_id: Option<Uuid>,
    pub estimate: ReadingEstimate,
}

#[derive(Debug)]
pub struct CoreSnapshot {
    pub recommended: Vec<Recommendation>,
    pub new_from_feeds: Vec<FeedItemCard>,
    pub by_category: Vec<CategoryGroup>,
    pub recent_clips: Vec<ClipCard>,
    pub empty_state: EmptyState,
    pub vault_status: VaultStatus,
    pub window: Option<ReadingWindow>,
    /// A proposed reading-time window from retained activity (RS-9 / F20).
    /// Never applied automatically; the manual `window` always wins.
    pub suggested_window: Option<SuggestedWindow>,
    pub evidence_epoch: u64,
}

/// Build every Home panel from local evidence and the caller's source projections.
pub fn build_snapshot(
    store: &HomeStore<'_>,
    feeds: &[FeedInput<'_>],
    clips: &[ClipInput<'_>],
    input: HomeSnapshotInput<'_>,
) -> Result<CoreSnapshot, HomeError> {
    let HomeSnapshotInput {
        now_unix: now,
        subscriptions,
        vault_id,
        vault_status,
        evidence_epoch,
    } = input;
    if !(0..=MAX_TIMESTAMP).contains(&now) {
        return Err(HomeError::InvalidInput);
    }
    // Vault loss removes live clip labels, but retained activity is app-data evidence.
    let vault_id = vault_id.filter(|_| vault_status != VaultStatus::Unavailable);
    let window = store.get_window()?;
    let mut evidence = ranking_evidence(store, now)?;
    let mut browsable_clips: Vec<_> = clips
        .iter()
        .filter(|clip| Some(clip.vault_id) == vault_id && clip.live && clip.readable)
        .map(|clip| (clip_timestamp(clip, now), clip))
        .collect();
    let mut groups = HashMap::<_, usize>::new();
    for (_, clip) in &browsable_clips {
        let topic = evidence.clip_topic(clip);
        evidence.confirmed.extend(topic);
        *groups.entry(topic).or_default() += 1;
    }

    let pool = assemble_candidate_pool(store, subscriptions, feeds, clips, vault_id, window)?;
    let mut ordered: Vec<_> = pool
        .candidates
        .into_iter()
        .map(|candidate| {
            let time = match candidate.source {
                CandidateSource::FeedEntry(entry) => feed_timestamp(entry, now),
                CandidateSource::Clip(clip) => clip_timestamp(clip, now),
            };
            let (score, topic) = evidence.score(&candidate.source, time, now);
            (candidate, time, score, topic)
        })
        .collect();
    let ranked = ordered
        .iter()
        .any(|(_, _, score, _)| score.topic + score.interest + score.activity > 0);
    if !ranked
        && ordered
            .iter()
            .any(|(candidate, ..)| matches!(candidate.source, CandidateSource::FeedEntry(_)))
    {
        ordered.retain(|(candidate, ..)| matches!(candidate.source, CandidateSource::FeedEntry(_)));
    }
    ordered.sort_unstable_by_key(|(candidate, time, score, _)| {
        (
            Reverse(if ranked { score.total() } else { 0 }),
            Reverse(*time),
            candidate.item_key(),
        )
    });

    let mut remaining = window.map_or(u32::MAX, ReadingWindow::budget);
    let mut recommended = Vec::new();
    for (candidate, _, score, topic) in ordered {
        if window.is_some() && candidate.estimate.minutes > remaining {
            continue;
        }
        if window.is_some() {
            remaining -= candidate.estimate.minutes;
        }
        let (kind, item_id) = candidate.item_key();
        let title = match candidate.source {
            CandidateSource::FeedEntry(entry) => entry.title.as_deref().unwrap_or_default(),
            CandidateSource::Clip(clip) => clip.title,
        };
        recommended.push(Recommendation {
            kind,
            item_id: item_id.into(),
            title: title.into(),
            reason: reason(kind, score, topic),
            estimate: candidate.estimate,
            score,
        });
        if recommended.len() == PANEL_RECOMMENDED {
            break;
        }
    }
    let empty_state = if !recommended.is_empty() {
        EmptyState::None
    } else if pool.has_over_budget {
        EmptyState::NothingFitsWindow
    } else if subscriptions.is_empty() && browsable_clips.is_empty() {
        EmptyState::AddFeed
    } else {
        EmptyState::AllCaughtUp
    };

    let current: HashSet<_> = subscriptions.iter().map(|sub| sub.id.as_str()).collect();
    let mut browsable_feeds: Vec<_> = feeds
        .iter()
        .filter(|feed| !feed.entry.read && current.contains(feed.entry.subscription_id.as_str()))
        .map(|feed| (feed_timestamp(feed.entry, now), feed))
        .collect();
    browsable_feeds.sort_unstable_by_key(|(time, feed)| (Reverse(*time), feed.entry.id.as_str()));
    let new_from_feeds = browsable_feeds
        .into_iter()
        .take(PANEL_NEW_FEEDS)
        .map(|(time, feed)| FeedItemCard {
            item_id: feed.entry.id.clone(),
            subscription_id: feed.entry.subscription_id.clone(),
            title: feed.entry.title.clone().unwrap_or_default(),
            published_at: time,
            estimate: estimate_minutes(feed.projected_text),
        })
        .collect();

    let mut by_category: Vec<_> = groups
        .into_iter()
        .map(|(category_id, clip_count)| CategoryGroup {
            category_id,
            name: category_id.map_or_else(
                || "Unclassified".into(),
                |id| evidence.categories[&id].clone(),
            ),
            clip_count,
        })
        .collect();
    by_category.sort_unstable_by_key(|group| {
        (
            Reverse(group.clip_count),
            group.category_id.is_none(),
            group.category_id,
        )
    });
    by_category.truncate(PANEL_CATEGORIES);

    browsable_clips.sort_unstable_by_key(|(time, clip)| (Reverse(*time), clip.clip_id));
    let recent_clips = browsable_clips
        .into_iter()
        .take(PANEL_RECENT_CLIPS)
        .map(|(time, clip)| ClipCard {
            item_id: clip.clip_id.into(),
            title: clip.title.into(),
            captured_at: time,
            category_id: evidence.clip_topic(clip),
            estimate: clip
                .cached_estimate
                .unwrap_or_else(|| estimate_minutes(clip.projected_text)),
        })
        .collect();

    // RS-9 / F20: a suggested reading-time window from retained activity
    // (computed at snapshot time; never stored; manual window always wins).
    // Fail-soft: an unmigrated database (no home_window_dismissals) yields no
    // proposal rather than failing the snapshot.
    let suggested_window = {
        let mut dismissed = std::collections::HashSet::new();
        for hour in 0..24u8 {
            if let Ok(true) = store.is_window_hour_dismissed(hour) {
                dismissed.insert(hour);
            }
        }
        suggest_window(store, now, &dismissed).unwrap_or(None)
    };

    Ok(CoreSnapshot {
        recommended,
        new_from_feeds,
        by_category,
        recent_clips,
        empty_state,
        vault_status,
        window,
        suggested_window,
        evidence_epoch,
    })
}

fn ranking_evidence(store: &HomeStore<'_>, now: i64) -> Result<RankingEvidence, HomeError> {
    use crate::classifier_store::ClassifierStore;
    use crate::subscriptions::retry_transaction;
    use rusqlite::{params, TransactionBehavior};

    let (categories, feed_topics, activity) =
        retry_transaction(store.conn, TransactionBehavior::Deferred, |tx| {
            let classifier = ClassifierStore::new(tx);
            let as_sql_error = |error| match error {
                crate::Error::DbError(error) => error,
                _ => rusqlite::Error::InvalidQuery,
            };
            let categories = classifier
                .list_categories()
                .map_err(as_sql_error)?
                .into_iter()
                .map(|category| (category.id, category.name))
                .collect();
            let feed_topics = classifier
                .list_feed_topics()
                .map_err(as_sql_error)?
                .into_iter()
                .map(|topic| (topic.subscription_id.to_string(), topic.category_id))
                .collect();

            // The retention predicate and grouped rows share one SQLite read snapshot.
            let activity = (|| -> rusqlite::Result<_> {
                let mut query = tx.prepare(
                    "SELECT category_id, min(?3, count(*))
                     FROM classifier_activity
                     WHERE kind = 'open' AND typeof(observed_at) = 'integer'
                       AND observed_at BETWEEN ?1 AND ?2
                       AND (SELECT activity_retention FROM classifier_settings
                            WHERE id = 1 AND typeof(activity_retention) = 'integer') = 1
                     GROUP BY category_id",
                )?;
                let rows = query.query_map(
                    params![now - FRESHNESS_HORIZON_S, now, ACTIVITY_CAP],
                    |row| {
                        let id: String = row.get(0)?;
                        Ok((Uuid::parse_str(&id).ok(), row.get::<_, i32>(1)?))
                    },
                )?;
                Ok(rows
                    .collect::<rusqlite::Result<Vec<_>>>()?
                    .into_iter()
                    .filter_map(|(id, count)| id.map(|id| (id, count)))
                    .collect())
            })()
            .unwrap_or_default();
            Ok((categories, feed_topics, activity))
        })?;
    Ok(RankingEvidence {
        categories,
        feed_topics,
        activity,
        confirmed: HashSet::new(),
        interests: store.list_interests()?.into_iter().collect(),
    })
}
