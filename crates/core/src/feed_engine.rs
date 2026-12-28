//! Desktop-facing feed services (F03 integration surface).
//!
//! The desktop lane (`apps/desktop/src-tauri/src/services.rs`) defines the
//! pinned traits `FeedService::poll`, `EntryService::list` and
//! `EntryService::mark_read` with these DTO field names:
//!
//! - `FeedStatus { subscription_id, ok, status_code, new_entries, error }`
//! - `FeedEntry { id, subscription_id, title, url, summary, published_at, read, image_url, authors }`
//!
//! This module exposes the core-side implementation the desktop lane wraps
//! (field names match exactly; the core type names differ because `feed` and
//! `scheduler` already own `FeedEntry`/`FeedStatus`):
//!
//! - [`PollStatus`] — the `FeedStatus` shape.
//! - [`EntryView`] — the `FeedEntry` shape.
//! - [`FeedEngine`] — `poll` / `list` / `mark_read` over a [`FeedStore`].
//!
//! ## Dependency injection
//!
//! The HTTP call is a [`SharedFetcher`] closure, not a hard `reqwest`
//! dependency, so the scheduler's fetch path and the integration tests share
//! one seam: tests inject a fake (conditional requests, 304, redirects,
//! offline) and the real build uses [`real_fetcher`], which wraps
//! [`crate::fetcher::fetch_once`] on a shared bounded client.
//!
//! ## Subscription bookkeeping
//!
//! `FeedEngine` is the single writer of `feed_fetch_state` (validators,
//! backoff). The frozen `subscriptions` table's `last_fetched_at` / `error`
//! columns drive due selection ([`crate::subscriptions::SubscriptionService::due_subscriptions`]),
//! so they MUST be updated on every poll outcome — success AND 304 AND error
//! (M2 review #1). The engine does not reach into the subscriptions database
//! (it is frozen); instead the caller injects a [`PollRecorder`] (e.g. one
//! built by [`recorder_from`] over `SubscriptionService::record_fetch` /
//! `record_error`). The scheduler wires this recorder; the desktop lane wires
//! the same closure from the returned [`PollStatus`].

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crate::error::{Error, Result};
use crate::feed::{FetchOutcome, FetchState, FeedStore, StoredEntry};
use crate::fetcher::{self, FetchResult};
use crate::subscriptions::Subscription;

/// Recover the received HTTP status code from an error message (M2 review
/// #10a). The fetcher wraps parse failures that arrived WITH a response as
/// `"feed parse failed (HTTP <code>): ..."`, so a 200-with-HTML parse error
/// still reports the code it received instead of `None`. Returns `None` when
/// the message carries no code (transport errors — no response arrived).
fn extract_status_code(msg: &str) -> Option<u16> {
    let start = msg.find("(HTTP ")? + "(HTTP ".len();
    let rest = msg.get(start..)?;
    let end = rest.find(')')?;
    rest.get(..end)?.parse::<u16>().ok()
}

/// Boxed future returned by a [`SharedFetcher`]. Owned (no borrows): the
/// fetcher takes owned url/state, which keeps the seam trivial to implement
/// in tests and avoids higher-ranked lifetime pitfalls.
pub type BoxFeedFuture = Pin<Box<dyn Future<Output = Result<FetchResult>> + Send>>;

/// The injected HTTP fetch: `(url, stored validators, timeout) -> future`.
/// The real implementation is [`real_fetcher`]; tests supply a fake.
pub type SharedFetcher = Arc<dyn Fn(String, FetchState, Duration) -> BoxFeedFuture + Send + Sync>;

/// The injected subscription-bookkeeping hook, called once per poll outcome.
/// `Ok(true)` = a successful fetch (200 or 304): the recorder must refresh
/// `subscriptions.last_fetched_at` and clear `subscriptions.error` (via
/// `SubscriptionService::record_fetch`). `Ok(false)` = a failed poll: the
/// recorder must set `subscriptions.error` (via `SubscriptionService::record_error`).
/// A `None` recorder skips bookkeeping (the desktop lane may prefer to drive
/// it from the returned [`PollStatus`] instead).
pub type PollRecorder = Arc<dyn Fn(String, bool) + Send + Sync>;

/// Build a [`PollRecorder`] over a `SubscriptionService`. Success maps to
/// `record_fetch` (refreshes `last_fetched_at`, clears `error`); failure maps
/// to `record_error`. This is the single place the frozen subscriptions API
/// is used for bookkeeping, so scheduled and manual polls stay consistent
/// (M2 review #1).
///
/// `SubscriptionService` is `RefCell`-based and therefore not `Sync`, so the
/// recorder is a `Send + Sync` closure that re-opens its OWN connection on
/// the same database file per call (SQLite WAL supports multiple connections;
/// `FeedStore` already does exactly this). Pass the database path.
pub fn recorder_from(db_path: &std::path::Path) -> PollRecorder {
    let db_path = db_path.to_path_buf();
    Arc::new(move |id: String, ok: bool| {
        let res = crate::subscriptions::SubscriptionService::open(&db_path).and_then(|subs| {
            if ok {
                subs.record_fetch(&id, None, None)
            } else {
                subs.record_error(&id, "poll failed")
            }
        });
        let _ = res;
    })
}

/// The `FeedStatus` DTO shape from `apps/desktop/src-tauri/src/services.rs`
/// (field names are pinned; the type name differs to avoid clashing with
/// [`crate::scheduler::FeedStatus`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PollStatus {
    pub subscription_id: String,
    /// True when the fetch+parse (or a 304) succeeded.
    pub ok: bool,
    /// HTTP status code when the server replied (200, 304, ...).
    pub status_code: Option<u16>,
    /// Number of entries upserted (inserted + updated) by this poll.
    pub new_entries: usize,
    /// Error message when `ok` is false.
    pub error: Option<String>,
}

/// The `FeedEntry` DTO shape from `apps/desktop/src-tauri/src/services.rs`
/// (field names are pinned; the type name differs to avoid clashing with
/// [`crate::feed::FeedEntry`], the parser's normalized entry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryView {
    /// Stable row id (the desktop `mark_read` key).
    pub id: String,
    pub subscription_id: String,
    pub title: String,
    /// Permalink; empty string when the feed gave no link (the pinned DTO
    /// uses a plain `String`, so "no link" maps to empty).
    pub url: String,
    /// Best available body text (full content, else summary).
    pub summary: Option<String>,
    /// Unix seconds of publication, if known.
    pub published_at: Option<i64>,
    pub read: bool,
    pub image_url: Option<String>,
    pub authors: Vec<String>,
}

impl From<&StoredEntry> for EntryView {
    fn from(e: &StoredEntry) -> Self {
        Self {
            id: e.id.clone(),
            subscription_id: e.subscription_id.clone(),
            title: e.title.clone().unwrap_or_default(),
            url: e.permalink.clone().unwrap_or_default(),
            summary: e.content.clone(),
            published_at: e.published_at,
            read: e.read,
            image_url: e.image_url.clone(),
            authors: e.authors.clone(),
        }
    }
}

/// Core-side feed services over one [`FeedStore`] and one injected fetcher.
/// Not `Sync` (the store is RefCell-based, mirroring `SubscriptionService`);
/// the desktop lane shares it behind its own mutex or per-connection.
pub struct FeedEngine {
    store: FeedStore,
    fetcher: SharedFetcher,
    timeout: Duration,
    /// Optional subscription-bookkeeping hook (see [`PollRecorder`]).
    recorder: Option<PollRecorder>,
}

impl FeedEngine {
    /// Build an engine. `fetcher` is the HTTP seam; pass
    /// [`real_fetcher`] for production.
    pub fn new(store: FeedStore, fetcher: SharedFetcher, timeout: Duration) -> Self {
        Self {
            store,
            fetcher,
            timeout,
            recorder: None,
        }
    }

    /// Attach a subscription-bookkeeping hook (see [`PollRecorder`]). Each
    /// poll outcome calls it once: `true` on success/304, `false` on error.
    pub fn with_recorder(mut self, recorder: PollRecorder) -> Self {
        self.recorder = Some(recorder);
        self
    }

    /// Record one poll outcome through the injected hook, if any.
    fn record(&self, sub: &Subscription, ok: bool) {
        if let Some(rec) = &self.recorder {
            rec(sub.id.clone(), ok);
        }
    }

    /// Borrow the underlying store (scheduler, status reads, tests).
    pub fn store(&self) -> &FeedStore {
        &self.store
    }

    /// Poll one subscription: fetch with stored validators, parse, upsert,
    /// record the outcome (validators, backoff, error, subscription
    /// bookkeeping). Never panics; every failure path returns `ok: false`
    /// with a message and grows backoff.
    ///
    /// This is the SUPPORTED synchronous entry point (M2 review #7): it
    /// drives the injected fetch on a current-thread runtime it owns, so it
    /// works from a plain thread with no ambient tokio runtime. It must NOT
    /// be called from inside an async task (that would block the executor);
    /// async callers use [`poll_async`]. Calling it from an async context
    /// returns a typed `Error::NotSupported` instead of panicking.
    pub fn poll(&self, sub: &Subscription) -> Result<PollStatus> {
        // M2 review #7: refuse (typed error, no panic) inside an async task.
        if tokio::runtime::Handle::try_current().is_ok() {
            return Err(Error::NotSupported(
                "FeedEngine::poll (sync) cannot run inside an async task; use poll_async"
                    .to_string(),
            ));
        }
        let revision = self.store.address_revision(sub)?;
        let state = self.store.fetch_state(&sub.id)?;
        drop(self.store.accept_poll(sub, revision)?);
        let result = {
            // Own a current-thread runtime so a plain thread works; the
            // injected fetch is driven here, not on any ambient runtime.
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| Error::NotSupported(format!("sync poll runtime: {e}")))?;
            let fut = (self.fetcher)(sub.feed_url.clone(), state.clone(), self.timeout);
            rt.block_on(fut)
        };
        let _guard = self.store.accept_poll(sub, revision)?;
        match result {
            Ok(fr) => self.apply_fetch(sub, state, fr),
            Err(e) => self.apply_error(sub, e),
        }
    }

    /// Shared failure path: persist the error outcome, record bookkeeping,
    /// and build the `ok: false` status. M2 review #10a: when the error came
    /// from a response that ARRIVED (parse failure carrying an HTTP code),
    /// the status code is preserved rather than reported as `None`.
    fn apply_error(&self, sub: &Subscription, e: Error) -> Result<PollStatus> {
        let msg = e.to_string();
        let status_code = extract_status_code(&msg);
        self.store.save_fetch_state(
            &sub.id,
            &FetchOutcome::Error {
                message: msg.clone(),
                retry_after_secs: None,
            },
        )?;
        self.record(sub, false);
        Ok(PollStatus {
            subscription_id: sub.id.clone(),
            ok: false,
            status_code,
            new_entries: 0,
            error: Some(msg),
        })
    }

    /// Async variant of [`poll`] for tokio callers (the scheduler's shape).
    pub async fn poll_async(&self, sub: &Subscription) -> Result<PollStatus> {
        let revision = self.store.address_revision(sub)?;
        let state = self.store.fetch_state(&sub.id)?;
        drop(self.store.accept_poll(sub, revision)?);
        let result = (self.fetcher)(sub.feed_url.clone(), state.clone(), self.timeout).await;
        let _guard = self.store.accept_poll(sub, revision)?;
        match result {
            Ok(fr) => self.apply_fetch(sub, state, fr),
            Err(e) => self.apply_error(sub, e),
        }
    }

    /// Persist a successful fetch result and build the status DTO. Every
    /// outcome (success, 304, error) records subscription bookkeeping
    /// through the injected hook (M2 review #1).
    fn apply_fetch(
        &self,
        sub: &Subscription,
        _state: FetchState,
        fr: FetchResult,
    ) -> Result<PollStatus> {
        let FetchResult {
            outcome,
            entries,
            status_code,
            ..
        } = fr;
        match outcome {
            FetchOutcome::Success {
                etag,
                last_modified,
                ..
            } => {
                let (inserted, updated) = self.store.upsert_entries(&sub.id, &entries)?;
                let new_entries = inserted + updated;
                self.store.save_fetch_state(
                    &sub.id,
                    &FetchOutcome::Success {
                        etag,
                        last_modified,
                        new_entries,
                        updated_entries: updated,
                    },
                )?;
                self.record(sub, true);
                Ok(PollStatus {
                    subscription_id: sub.id.clone(),
                    ok: true,
                    status_code,
                    new_entries,
                    error: None,
                })
            }
            FetchOutcome::NotModified => {
                self.store.save_fetch_state(&sub.id, &FetchOutcome::NotModified)?;
                // M2 review #1: a 304 is a success for due-selection and
                // error-clearing purposes; record it like a 200.
                self.record(sub, true);
                Ok(PollStatus {
                    subscription_id: sub.id.clone(),
                    ok: true,
                    status_code,
                    new_entries: 0,
                    error: None,
                })
            }
            FetchOutcome::Error {
                message,
                retry_after_secs,
            } => {
                self.store.save_fetch_state(
                    &sub.id,
                    &FetchOutcome::Error {
                        message: message.clone(),
                        retry_after_secs,
                    },
                )?;
                self.record(sub, false);
                Ok(PollStatus {
                    subscription_id: sub.id.clone(),
                    ok: false,
                    status_code,
                    new_entries: 0,
                    error: Some(message),
                })
            }
        }
    }

    /// List entries for one subscription (newest first), mapped to the
    /// pinned `FeedEntry` DTO shape.
    pub fn list(&self, subscription_id: &str, unread_only: bool) -> Result<Vec<EntryView>> {
        Ok(self
            .store
            .list_entries(subscription_id, unread_only)?
            .iter()
            .map(EntryView::from)
            .collect())
    }

    /// Mark one entry read/unread by its row id. `false` when no such row.
    pub fn mark_read(&self, entry_id: &str, read: bool) -> Result<bool> {
        self.store.set_read(entry_id, read)
    }
}

/// The real fetcher: `reqwest::fetch_once` on a shared bounded client
/// (redirects bounded to [`fetcher::MAX_REDIRECTS`], HTTP(S) only).
pub fn real_fetcher(client: Arc<crate::net::HttpClient>) -> SharedFetcher {
    Arc::new(move |url, state, timeout| {
        let client = Arc::clone(&client);
        Box::pin(async move { fetcher::fetch_once(&client, &url, &state, timeout).await })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_view_maps_stored_entry_fields() {
        let stored = StoredEntry {
            id: "row-1".into(),
            subscription_id: "sub-1".into(),
            entry_id: "entry-1".into(),
            permalink: Some("https://example.com/1".into()),
            title: Some("Hello".into()),
            explicit_published_at: None,
            published_at: Some(1_700_000_000),
            fetched_at: 1_700_000_000,
            read: false,
            content: Some("body".into()),
            authors: vec![],
            image_url: None,
        };
        let view = EntryView::from(&stored);
        assert_eq!(view.id, "row-1");
        assert_eq!(view.subscription_id, "sub-1");
        assert_eq!(view.title, "Hello");
        assert_eq!(view.url, "https://example.com/1");
        assert_eq!(view.summary.as_deref(), Some("body"));
        assert_eq!(view.published_at, Some(1_700_000_000));
        assert!(!view.read);
    }

    #[test]
    fn entry_view_maps_missing_title_and_permalink_to_empty() {
        let stored = StoredEntry {
            id: "row-2".into(),
            subscription_id: "sub-1".into(),
            entry_id: "e2".into(),
            permalink: None,
            title: None,
            explicit_published_at: None,
            published_at: None,
            fetched_at: 0,
            read: true,
            content: None,
            authors: vec![],
            image_url: None,
        };
        let view = EntryView::from(&stored);
        assert_eq!(view.title, "");
        assert_eq!(view.url, "");
        assert!(view.read);
    }
}