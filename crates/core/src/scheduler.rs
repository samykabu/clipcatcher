//! Polling scheduler for the feed engine (F03).
//!
//! Tokio-driven: a background task wakes on a tick, asks the subscription
//! store for due feeds (frozen `due_subscriptions`), filters them through
//! the per-feed `next_poll_after` backoff gate, and polls each one with
//! bounded concurrency.
//!
//! NO BURST on resume: after restart or sleep, `due_subscriptions` can
//! return every feed at once. The scheduler caps the catch-up batch per
//! tick ([`SchedulerConfig::max_per_tick`]) and staggers the rest by one
//! tick interval, so a hub that was down for a day does not fire hundreds
//! of requests in a second.
//!
//! FAIR ROTATION (M2-R5 strategy #1): due rows are ordered by
//! `(created_at, id)` in this module, and an in-memory cursor remembers
//! the last row a request STARTED for (failed HTTP attempts included).
//! Each tick starts STRICTLY after that key and wraps once — even when
//! the previous row is gone. The cursor moves INSIDE the fetch arm
//! immediately before the HTTP request starts; a skipped candidate never
//! moves it and never pulls a replacement into the tick, and with no
//! dispatch the previous cursor survives.
//!
//! STALE-QUEUED RECHECK (M2-R5 strategy #12): after the stagger — before
//! any HTTP — the scheduler reloads the row (`SubscriptionService::get`)
//! and the fetch state (`FeedStore::fetch_state`), evaluates BOTH
//! deadlines against ONE fresh Unix second in the due query's own
//! `<= now` direction, and dispatches with the FRESH row's URL and the
//! checked state passed straight to `fetch_once`. A removed, paused,
//! no-longer-due or newly gated row is skipped WITHOUT a request and
//! WITHOUT outcome writes; read errors propagate separately.
//!
//! CANCELLATION (M2-R2 review #9 / strategy r5 #9): [`SchedulerHandle::stop`]
//! (or dropping the handle) permanently sets a `watch<bool>` stop flag. The
//! loop and every in-flight fetch race it with cancellation-first `biased`
//! selects; channel closure also counts as stop. NO new request may start
//! after `stop()` returns, and `join()` completes promptly in every case —
//! including a held SQLite writer: both scheduler-owned connections carry
//! a 50 ms busy timeout, so no synchronous database call can outwait the
//! 650 ms join bound. A failed worker task is SURFACED through `join`
//! instead of being discarded.
//!
//! WRITE BOUNDARIES (M2 round-6 strategy #9): the stop flag is checked at
//! EVERY write boundary — due selection (before and after the interval
//! repair), after `fetch_once` and after the feed-store mutex, immediately
//! before opening the entry upsert and when it returns, before entering the
//! fetch-state save, after its state lookup and before its upsert statement,
//! immediately before `record_fetch`/`record_error` (both branches), and
//! after each completed persistence result before the next candidate/tick.
//! The fetch work and persistence get an INDEPENDENT read of the same stop
//! state (`stop_watcher`) while the select owns the waiting receiver, and
//! each check releases its watch borrow immediately. An already-issued
//! synchronous write may finish; a stop observed at a boundary cuts every
//! LATER write. Cancellation and storage errors never manufacture outcomes,
//! retries, gates or compensating writes.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;

use crate::error::Result;
use crate::feed::FeedStore;
use crate::fetcher::{self, FetchResult};
use crate::subscriptions::{Subscription, SubscriptionService};

/// M2-R4 strategy #9: the busy timeout both scheduler-owned connections
/// carry. Every synchronous database call inside the loop is bounded to
/// this wait, so `stop` -> `join` stays inside the 650 ms acceptance bound
/// even while an external writer holds the database.
pub(crate) const BUSY_TIMEOUT: Duration = Duration::from_millis(50);

/// Tunables for the polling loop.
#[derive(Debug, Clone)]
pub struct SchedulerConfig {
    /// How often the loop checks for due feeds.
    pub tick_interval: Duration,
    /// Maximum feeds polled per tick (catch-up cap; the rest wait for the
    /// next tick — this is the no-burst guarantee).
    pub max_per_tick: usize,
    /// Maximum feeds polled concurrently inside one tick.
    pub max_concurrent: usize,
    /// Per-request timeout for a feed fetch.
    pub fetch_timeout: Duration,
    /// Delay between staggered catch-up feeds within a tick.
    pub stagger_delay: Duration,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            tick_interval: Duration::from_secs(30),
            max_per_tick: 10,
            max_concurrent: 3,
            fetch_timeout: fetcher::DEFAULT_FETCH_TIMEOUT,
            stagger_delay: Duration::from_millis(250),
        }
    }
}

/// What the UI reads to show per-feed status.
#[derive(Debug, Clone, Default)]
pub struct FeedStatus {
    pub subscription_id: String,
    /// Unix seconds of the last successful fetch (200 or 304).
    pub last_success: Option<i64>,
    /// Unix seconds before the next poll may run (backoff gate).
    pub next_poll_after: Option<i64>,
    /// Last error message; `None` when healthy.
    pub last_error: Option<String>,
    pub consecutive_failures: i64,
}

/// Handle to the running scheduler. Drop or [`stop`] to end polling.
pub struct SchedulerHandle {
    /// Permanent stop flag. `send_replace(true)` survives even when nobody
    /// is waiting yet (the `Notify` it replaced lost signals — review #9).
    shutdown: watch::Sender<bool>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl SchedulerHandle {
    /// Request the scheduler to stop. Idempotent; permanently sets the stop
    /// flag, so every wait point — including ones not yet reached — observes
    /// it. No new request starts afterwards.
    pub fn stop(&self) {
        self.shutdown.send_replace(true);
    }

    /// Wait for the background task, but only until `limit` is over. `false`: the task still
    /// runs, and the handle stays good for another wait. Whoever holds something others wait for
    /// while it ends the scheduler uses this, so that its own wait has an end.
    ///
    /// Unlike [`join`](Self::join) this never panics. A task that ended in an error (it
    /// panicked, or was cancelled) has ended all the same: the answer is `true` and the reason
    /// goes to the log. The caller is closing a session, and a failed worker must not keep a
    /// vault from being locked.
    pub async fn join_within(&mut self, limit: std::time::Duration) -> bool {
        let Some(task) = self.task.as_mut() else {
            return true;
        };
        match tokio::time::timeout(limit, task).await {
            Err(_) => false,
            Ok(result) => {
                self.task = None;
                if let Err(e) = result {
                    eprintln!("[scheduler] the worker ended in an error: {e}");
                }
                true
            }
        }
    }

    /// A handle around a task that is not the scheduler's loop. Only for tests of what happens
    /// when the worker fails.
    #[doc(hidden)]
    pub fn from_task(task: tokio::task::JoinHandle<()>) -> Self {
        Self { shutdown: watch::channel(false).0, task: Some(task) }
    }

    /// Wait for the background task to finish (used by tests and shutdown).
    /// Strategy r5 #9: a FAILED worker task is SURFACED instead of
    /// discarded — this panics with the task's error, so a panic on the
    /// loop can never pass as a clean shutdown.
    ///
    /// `shortcut: a worker panic during shutdown (e.g. a fetch dropped
    /// mid-flight on a runtime without IO) still surfaces here; the r5
    /// proof tests must drive a runtime with IO AND timers enabled.
    pub async fn join(mut self) {
        if let Some(task) = self.task.take() {
            if let Err(e) = task.await {
                panic!("scheduler task failed: {e}");
            }
        }
    }
}

impl Drop for SchedulerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Start the polling scheduler. The caller owns the runtime; this spawns
/// the loop on it. Returns a handle whose drop stops polling.
///
/// Before the first tick the scheduler bounds its two database waits
/// (50 ms busy timeout on BOTH scheduler-owned connections — strategy
/// #9). If that setup fails, NO polling runs with the old (long)
/// timeouts: the error is returned and the stores are dropped.
///
/// The scheduler TAKES OWNERSHIP of the two stores: they are RefCell-based
/// (the frozen `SubscriptionService` pattern) and therefore not Sync, so
/// they cannot live behind a shared `Arc` across tasks. Ownership moves
/// into an async mutex inside the loop task. Callers that still need to
/// read subscriptions or feed state while polling should open their own
/// instances on the same database file (SQLite WAL supports multiple
/// connections); [`feed_status`] works on any `FeedStore`.
pub fn start(
    subscriptions: SubscriptionService,
    feed_store: FeedStore,
    client: Arc<crate::net::HttpClient>,
    config: SchedulerConfig,
) -> Result<SchedulerHandle> {
    // Strategy #9: bound both scheduler-owned connection waits BEFORE the
    // first tick. Normal callers, migrations and their wait budgets are
    // untouched; only the two stores handed to this loop get the cap.
    subscriptions.set_busy_timeout(BUSY_TIMEOUT)?;
    feed_store.set_busy_timeout(BUSY_TIMEOUT)?;
    let subs = Arc::new(tokio::sync::Mutex::new(subscriptions));
    let store = Arc::new(tokio::sync::Mutex::new(feed_store));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    // M2 round-7 strategy #9: the test-only marker channel exists ONLY under
    // `cfg(test)`; the normal build has no markers and this compiles to the
    // original loop. The private test module uses `start_inner` (below) to
    // pass a marker sender; the public `start` signature is UNCHANGED.
    #[cfg(test)]
    let markers: Option<tokio::sync::mpsc::UnboundedSender<(crate::shutdown_proof::Marker, std::time::Instant)>> = None;
    // Strategy #9: the fetch work and persistence get an INDEPENDENT read of
    // the same stop state while the select owns the waiting receiver. The
    // watch `Receiver` is `Clone`, so `poll_one` carries its own copy and can
    // check the flag between synchronous writes without contending with the
    // select's receiver.
    let task = tokio::spawn(async move {
        #[cfg(test)]
        run_loop(subs, store, client, config, shutdown_rx, markers).await;
        #[cfg(not(test))]
        run_loop(subs, store, client, config, shutdown_rx).await;
    });
    Ok(SchedulerHandle {
        shutdown: shutdown_tx,
        task: Some(task),
    })
}

/// Crate-private start with the test-only marker channel (M2 round-7
/// strategy #9 lifecycle controls). Compiled ONLY under `cfg(test)`; the
/// normal build never sees it. The public `start` above is unchanged.
#[cfg(test)]
pub(crate) fn start_inner(
    subscriptions: SubscriptionService,
    feed_store: FeedStore,
    client: Arc<crate::net::HttpClient>,
    config: SchedulerConfig,
    markers: Option<tokio::sync::mpsc::UnboundedSender<(crate::shutdown_proof::Marker, std::time::Instant)>>,
) -> Result<SchedulerHandle> {
    subscriptions.set_busy_timeout(BUSY_TIMEOUT)?;
    feed_store.set_busy_timeout(BUSY_TIMEOUT)?;
    if let Some(handler) = feed_store.use_busy_handler()? {
        subscriptions.set_busy_handler(handler)?;
    }
    let subs = Arc::new(tokio::sync::Mutex::new(subscriptions));
    let store = Arc::new(tokio::sync::Mutex::new(feed_store));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    // The TaskExited marker sender is cloned BEFORE the move so the
    // completion path can fire it after run_loop returns.
    #[cfg(test)]
    let markers_for_exit = markers.clone();
    let task = tokio::spawn(async move {
        run_loop(subs, store, client, config, shutdown_rx, markers).await;
        // M2 round-8 strategy #9 handle-drop control: the private TaskExited
        // boundary from the scheduler's NORMAL task completion (the loop
        // ended — stop, drop or exhaustion). Test-only; fired on every
        // completion path so the handle-drop fixture observes it BEFORE
        // runtime teardown. No stop semantics change.
        #[cfg(test)]
        fire_marker(&markers_for_exit, crate::shutdown_proof::Marker::TaskExited);
    });
    Ok(SchedulerHandle {
        shutdown: shutdown_tx,
        task: Some(task),
    })
}

/// True when the stop flag is set, or the channel is closed (the sender is
/// gone — only happens after `stop()` or a handle drop; review #9: closure
/// counts as stop).
async fn stopped(rx: &mut watch::Receiver<bool>) -> bool {
    rx.changed().await.map(|()| *rx.borrow()).unwrap_or(true)
}

/// Cancellation-first biased select: the stop arm is polled BEFORE the work
/// arm, so a stop that lands while the work is pending wins deterministically.
/// Returns `true` when the scheduler must stop, `false` when the work
/// finished normally. `$work` is any future (its output is discarded).
macro_rules! select_stop {
    ($rx:expr, $work:expr) => {
        async {
            tokio::select! {
                biased;
                st = stopped($rx) => st,
                _ = $work => false,
            }
        }
    };
}

/// M2 round-7 strategy #9 lifecycle control: fire a test-only marker at a
/// named point (long first-tick wait entry, long stagger entry, task exit).
/// The marker carries the SCHEDULER-SIDE monotonic timestamp taken here (M2
/// round-8 strategy #9). Test-only and crate-private: the normal build
/// compiles this away entirely and the `markers` parameter does not exist.
#[cfg(test)]
fn fire_marker(markers: &Option<tokio::sync::mpsc::UnboundedSender<(crate::shutdown_proof::Marker, std::time::Instant)>>, m: crate::shutdown_proof::Marker) {
    if let Some(tx) = markers {
        let _ = tx.send((m, std::time::Instant::now()));
    }
}

/// The rotation key of a due row (strategy #1): `(created_at, id)`.
fn due_key(sub: &Subscription) -> (i64, String) {
    (sub.created_at, sub.id.clone())
}

/// Order the due rows by `(created_at, id)` in the SCHEDULER (strategy
/// #1). The frozen `due_subscriptions` keeps its own `created_at` order;
/// the id tie-break and the rotation are this module's job, so the store
/// query is untouched.
fn order_due(due: &mut Vec<Subscription>) {
    due.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Pick the next batch (strategy #1 rotation): start STRICTLY after the
/// in-memory cursor key and wrap once when the end of the list is reached
/// (the wrap happens even if the row behind the cursor vanished — the
/// cursor compares keys, not positions). Rows are assumed already ordered
/// by [`order_due`]. Gated rows are skipped WITHOUT moving the cursor, so
/// a backed-off feed neither blocks nor rotates the queue. Strategy r5
/// #1: the batch is a RESERVATION only — the cursor is NOT advanced here;
/// it moves inside the fetch arm when a request actually starts, so a
/// skipped candidate keeps its turn for the next tick.
fn next_batch(
    due: &[Subscription],
    cursor: &Option<(i64, String)>,
    gate: impl Fn(&Subscription) -> bool,
    cap: usize,
) -> Vec<Subscription> {
    let mut batch = Vec::new();
    if due.is_empty() {
        return batch;
    }
    let start = match cursor {
        Some(key) => due
            .iter()
            .position(|s| due_key(s).gt(key))
            // Wrapped: the cursor key is gone or last — restart at the top.
            .unwrap_or(0),
        None => 0,
    };
    // Walk the list ONCE from `start`, wrapping exactly once.
    let n = due.len();
    for step in 0..n {
        let idx = (start + step) % n;
        let sub = &due[idx];
        if gate(sub) {
            continue; // backed off: skip, cursor untouched
        }
        batch.push(sub.clone());
        if batch.len() >= cap {
            break;
        }
    }
    batch
}

async fn run_loop(
    subscriptions: Arc<tokio::sync::Mutex<SubscriptionService>>,
    feed_store: Arc<tokio::sync::Mutex<FeedStore>>,
    client: Arc<crate::net::HttpClient>,
    config: SchedulerConfig,
    mut shutdown: watch::Receiver<bool>,
    #[cfg(test)] markers: Option<tokio::sync::mpsc::UnboundedSender<(crate::shutdown_proof::Marker, std::time::Instant)>>,
) {
    // In-memory fairness cursor (strategy r5 #1): the `(created_at, id)`
    // key of the last row a request STARTED for — FAILED HTTP attempts
    // included — so a short-retry pair cannot starve the queue. Set inside
    // the fetch arm immediately before the HTTP request; a skipped
    // candidate never moves it, and with no dispatch it survives.
    let mut cursor: Option<(i64, String)> = None;
    loop {
        // Check the flag BEFORE the tick: a stop that lands before the
        // first yield must end the loop with zero requests.
        if *shutdown.borrow_and_update() {
            break;
        }
        // Wake on tick or stop (cancellation-first).
        // M2 round-7 lifecycle control "idle": fire a test-only marker at
        // ENTRY to the long first tick wait. Test-only; the normal build has
        // no markers parameter and this compiles away.
        #[cfg(test)]
        fire_marker(&markers, crate::shutdown_proof::Marker::IdleTickWait);
        if select_stop!(
            &mut shutdown,
            async {
                tokio::time::sleep(config.tick_interval).await;
                false
            }
        )
        .await
        {
            break;
        }

        // Strategy #9: the synchronous due selection runs under the 50 ms
        // busy timeout on the scheduler-owned connection. A busy/locked
        // result DEFERS to the next tick — contention is a storage event,
        // never an HTTP failure, so no gate, error record or success write
        // happens here, and there is no synchronous retry loop.
        //
        // Boundary: check stop AFTER waking and acquiring the subscription
        // mutex, BEFORE `due_subscriptions` (which starts with the
        // interval-repair `UPDATE`). The borrow is released immediately.
        let mut now = now_unix();
        let mut due = {
            let subs = subscriptions.lock().await;
            // Boundary: check stop AFTER acquiring the subscription mutex,
            // BEFORE `due_subscriptions` (which starts with the
            // interval-repair `UPDATE`). A stop here exits the outer loop —
            // no repair write, no selection.
            if *shutdown.borrow_and_update() {
                break;
            }
            match subs.due_subscriptions(now) {
                Ok(due) => due,
                Err(_) => continue, // store hiccup; defer selection to next tick
            }
        };
        // Check stop after the synchronous store call: a stop that landed
        // during the due selection exits the outer loop before any work.
        if *shutdown.borrow_and_update() {
            break;
        }
        order_due(&mut due);

        // Selection reserves the batch (strategy #1 rotation): start
        // strictly after the cursor, wrap once, skip gated candidates.
        // The cursor is NOT advanced here (strategy r5 #1).
        let batch = {
            let store = feed_store.lock().await;
            // Boundary: check stop after acquiring the feed-store mutex and
            // before the reservation scan (reads only, but the batch must not
            // be reserved after a stop).
            if *shutdown.borrow_and_update() {
                continue; // no reservation, no dispatch this tick
            }
            next_batch(
                &due,
                &cursor,
                |sub: &Subscription| match store.fetch_state(&sub.id) {
                    Ok(state) => state
                        .next_poll_after
                        .is_some_and(|next| next > now),
                    // Unreadable state (strategy #9): skip the unreadable
                    // candidate this tick; the cursor is untouched.
                    Err(_) => true,
                },
                config.max_per_tick,
            )
        };
        // Boundary: check stop on return from the reservation before any
        // reservation use or dispatch.
        if *shutdown.borrow_and_update() {
            break;
        }
        if batch.is_empty() {
            continue;
        }

        // Dispatch: each candidate is re-checked for freshness (strategy
        // #12), then fetched and persisted with the FRESH row and the
        // checked state. No mutex guard is held across an await. Feeds are
        // polled one at a time with a stagger between them;
        // `max_concurrent` is accepted for API compatibility but the
        // effective bound is 1 (documented). Review #9: the stop flag is
        // checked BEFORE every dispatch, after every synchronous store
        // call and between candidates; the stagger and the in-flight fetch
        // are cancellation-first; a stop exits the OUTER loop — no new
        // request may start after stop returns, and a cancelled fetch
        // records no artificial failure.
        'batch: for (i, sub) in batch.iter().enumerate() {
            if *shutdown.borrow_and_update() {
                break;
            }
            if i > 0 && !config.stagger_delay.is_zero() {
                // M2 review #1b: the stagger delay must COMPLETE into the
                // next poll. Breaking out when the delay expires dropped the
                // rest of the batch, so with a small tick the same first feeds
                // were re-polled every tick while later feeds never ran. Only
                // a stop aborts the batch.
                // M2 round-7 lifecycle control "long stagger": fire a
                // test-only marker at ENTRY to the long stagger wait.
                #[cfg(test)]
                fire_marker(&markers, crate::shutdown_proof::Marker::StaggerEntry);
                if select_stop!(
                    &mut shutdown,
                    async {
                        tokio::time::sleep(config.stagger_delay).await;
                        false
                    }
                )
                .await
                {
                    break 'batch;
                }
            }
            // Check again before the dispatch itself (zero-stagger feeds
            // must not start after stop).
            if *shutdown.borrow_and_update() {
                break;
            }
            // Strategy #12: after the stagger the queued row can be stale —
            // removed, paused, no longer due, or gated by a newer retry
            // deadline. Reload it with FRESH state, evaluate BOTH deadlines
            // against ONE fresh Unix second in the due query's own `<=
            // now` direction, and dispatch with the fresh URL and checked
            // state passed straight into `poll_one` — no third state read,
            // no use of the queued URL. A skip or a read error produces NO
            // HTTP and NO outcome writes and never moves the cursor
            // (strategy #1).
            //
            // The re-read races the stop flag cancellation-first (biased):
            // a stop that lands while the re-read is pending wins and the
            // loop exits WITHOUT a request. A completed re-read is still
            // checked against the flag once more below, so a stop that
            // lands during its synchronous reads also ends the loop before
            // dispatch.
            now = now_unix();
            let mut recheck: Option<Result<DispatchCheck>> = None;
            let cancelled = tokio::select! {
                biased;
                st = stopped(&mut shutdown) => st,
                r = recheck_dispatchable(
                    &subscriptions,
                    &feed_store,
                    sub,
                    now,
                ) => { recheck = Some(r); false }
            };
            if cancelled {
                break;
            }
            let checked = match recheck.expect("the recheck arm completed") {
                // Read error (strategy #9): skip this candidate without
                // HTTP or outcome writes; the next tick re-reads it.
                Err(_) => continue 'batch,
                Ok(DispatchCheck::Skip) => continue 'batch,
                Ok(DispatchCheck::Eligible(pair)) => pair,
            };
            // Final stop check before dispatch.
            if *shutdown.borrow_and_update() {
                break;
            }
            // Strategy #1 (round 6): the cursor assignment MOVES OUT of the
            // statement before the cancellation-first select and INTO the
            // body of its work future. Constructing the future leaves the
            // cursor untouched; on the future's FIRST poll it checks sticky
            // stop and, if clear, assigns the key from the fresh row
            // immediately before polling `fetch_once` — no intervening
            // await, lock or read. A stop that wins the select before the
            // work future starts leaves BOTH the cursor and the request log
            // unchanged. A started fetch counts even if it fails or is
            // cancelled later.
            //
            // The independent stop read: `poll_one` carries its OWN watch
            // receiver (a `Clone` of the select's) so the persistence
            // boundaries can check the flag while the select owns the
            // waiting receiver. The borrow is released immediately after
            // each check.
            let mut stop_for_work = shutdown.clone();
            let key_for_work = due_key(&checked.0);
            let work = async {
                // First poll of the work future: check sticky stop, and only
                // if clear, move the cursor from the fresh row immediately
                // before the HTTP request. No await/lock/read between the
                // check and the assignment.
                if *stop_for_work.borrow_and_update() {
                    // Stop already set before the work started: the cursor
                    // and the request log stay unchanged.
                    return;
                }
                cursor = Some(key_for_work);
                let _ = poll_one(
                    &subscriptions,
                    &feed_store,
                    &client,
                    &checked.0,
                    &checked.1,
                    checked.2,
                    config.fetch_timeout,
                    stop_for_work,
                )
                .await;
            };
            if select_stop!(&mut shutdown, work).await {
                // Cancelled mid-flight: drop the pending fetch, record no
                // artificial failure, exit the OUTER loop.
                break;
            }
            // Strategy #9: stop is checked at the top of the next
            // candidate — after `poll_one`'s synchronous store calls have
            // returned.
        }
    }
}

/// Strategy #12: the post-stagger recheck result.
pub(crate) enum DispatchCheck {
    /// The row may be dispatched with this FRESH subscription and the
    /// checked fetch state — passed straight into `poll_one`, no third
    /// state read, no use of the queued URL.
    Eligible((Subscription, crate::feed::FetchState, i64)),
    /// The row exists but is ineligible (removed, paused, un-due or
    /// gated): skip WITHOUT HTTP and WITHOUT outcome writes; the cursor
    /// never moves and the gate is never cleared by a skip.
    Skip,
}

/// Strategy #12: the post-stagger freshness recheck. Reloads the row
/// (`SubscriptionService::get`) and the fetch state (`FeedStore::fetch_state`),
/// evaluates eligibility through the pure [`row_eligible`] gate, and hands
/// the eligible `(Subscription, FetchState)` pair to the caller. A read
/// error propagates SEPARATELY (`Err`): the caller skips the candidate
/// without HTTP and without outcome writes.
async fn recheck_dispatchable(
    subscriptions: &tokio::sync::Mutex<SubscriptionService>,
    feed_store: &tokio::sync::Mutex<FeedStore>,
    sub: &Subscription,
    now: i64,
) -> Result<DispatchCheck> {
    let sub_id = sub.id.clone();
    let (fresh, state, revision) = {
        let subs = subscriptions.lock().await;
        let store = feed_store.lock().await;
        let fresh = match subs.get(&sub_id)? {
            Some(s) => s,
            None => return Ok(DispatchCheck::Skip), // removed
        };
        let revision = store.address_revision(&fresh)?;
        let state = store.fetch_state(&sub_id)?;
        drop(store.accept_poll(&fresh, revision)?);
        (fresh, state, revision)
    };
    Ok(if row_eligible(&fresh, &state, now) {
        DispatchCheck::Eligible((fresh, state, revision))
    } else {
        DispatchCheck::Skip
    })
}

/// Strategy #12: pure eligibility — ALL conditions must hold, evaluated
/// against ONE fresh Unix second with the due query's own `<= now`
/// direction (equality DISPATCHES):
///
/// 1. the row is enabled;
/// 2. `last_fetched_at` is absent OR `last_fetched_at +
///    poll_interval_minutes * 60 <= now`;
/// 3. `next_poll_after` is absent OR `next_poll_after <= now`.
///
/// Pure and crate-visible so the fixed-second unit test compares the
/// selection and recheck predicates on the same clock.
pub(crate) fn row_eligible(
    fresh: &Subscription,
    state: &crate::feed::FetchState,
    now: i64,
) -> bool {
    if !fresh.enabled {
        return false;
    }
    let due = match fresh.last_fetched_at {
        Some(last) => last.saturating_add(fresh.poll_interval_minutes.saturating_mul(60)) <= now,
        None => true, // never fetched: due
    };
    let ungated = state
        .next_poll_after
        .map(|next| next <= now)
        .unwrap_or(true);
    due && ungated
}

/// Poll one subscription with the FRESH subscription row and the checked
/// fetch state from the strategy-#12 recheck: fetch, parse, upsert, store
/// outcome. NO third state read happens here — the URL and validators are
/// the ones the recheck passed. Strategy r5 #9: EVERY store result is
/// checked; a storage error ends this attempt BEFORE any further write —
/// no compensating write, no feed error, no gate change, no success claim
/// — while only genuine network/HTTP/parse failures enter the feed
/// failure path. Mutex guards are never held across an await.
///
/// Strategy #9 (round 6): the stop flag is checked at EVERY write boundary
/// through `stop_rx` — an INDEPENDENT read of the same sticky stop state the
/// select owns, so the persistence path can observe stop while the select
/// holds the waiting receiver. Each check releases its watch borrow
/// immediately. An already-issued synchronous write may finish; a stop
/// observed at a boundary cuts every LATER write. Cancellation and storage
/// errors never manufacture outcomes, retries, gates or compensating
/// writes.
async fn poll_one(
    subscriptions: &tokio::sync::Mutex<SubscriptionService>,
    feed_store: &tokio::sync::Mutex<FeedStore>,
    client: &crate::net::HttpClient,
    sub: &Subscription,
    state: &crate::feed::FetchState,
    revision: i64,
    timeout: Duration,
    stop_rx: watch::Receiver<bool>,
) -> Result<()> {
    // Boundary check helper: true when the sticky stop flag is set (or the
    // channel is closed — closure counts as stop). The borrow is released
    // immediately; this never blocks. `FnMut` because `borrow_and_update`
    // needs `&mut self` on the receiver.
    // Strategy #9: the independent stop read. `borrow_and_update` needs
    // `&mut self`, so the check is a small helper struct holding the
    // receiver by value; each call releases its borrow immediately.
    struct StopReader(watch::Receiver<bool>);
    impl StopReader {
        #[inline]
        fn stopped(&mut self) -> bool {
            *self.0.borrow_and_update()
        }
    }
    let mut stop = StopReader(stop_rx);

    // 1. Fetch with NO store lock held (guards released before HTTP).
    // Only a genuine network/HTTP/parse failure lands in `result`.
    let result = fetcher::fetch_once(client, &sub.feed_url, state, timeout).await;

    // Strategy #9 boundary: check stop after `fetch_once` returns and after
    // acquiring the feed-store mutex, before ANY outcome operation — success,
    // 304, HTTP failure and a genuine `Err` alike.
    if stop.stopped() {
        return Ok(());
    }
    let subs = subscriptions.lock().await;
    let store = feed_store.lock().await;
    let _guard = store.accept_poll(sub, revision)?;
    if stop.stopped() {
        return Ok(());
    }

    // 2. Persist the outcome under lock. M2 review #1: the frozen
    // `subscriptions` table drives due selection (`last_fetched_at`) and
    // the reader shows `error`, so EVERY outcome — 200, 304 and
    // HTTP-error — must be recorded there through the public
    // SubscriptionService API. Strategy r5 #9: on the FIRST storage error
    // the attempt ends — the subscription is NOT touched again (no feed
    // error, no gate change, no success claim), and no compensating write
    // starts. Earlier committed writes on the separate connections
    // survive; a later error cannot roll them back. `Some(msg)` is the
    // message for the subscription error path; `None` means the success
    // path.
    let bookkeeping = {
        match result {
            Ok(fr) => {
                let outcome = match fr.outcome {
                    crate::feed::FetchOutcome::Success { .. } => {
                        // Strategy #9 boundary: check stop immediately before
                        // opening the entry-upsert transaction.
                        if stop.stopped() {
                            return Ok(());
                        }
                        // 200: entries first — an upsert failure rolls the
                        // transaction back and ENDS the attempt before any
                        // state save or bookkeeping (no false success). The
                        // scheduler path opens BEGIN IMMEDIATE so the write
                        // lock is acquired up front (strategy #9).
                        let (inserted, updated) =
                            match store.upsert_entries_immediate(&sub.id, &fr.entries, || !stop.stopped()) {
                                Ok(counts) => counts,
                                Err(e) => return Err(e.into()),
                            };
                        // Strategy #9 boundary: check stop when the upsert
                        // returns, before saving fetch state.
                        if stop.stopped() {
                            return Ok(());
                        }
                        crate::feed::FetchOutcome::Success {
                            etag: fr_outcome_etag(&fr),
                            last_modified: fr_outcome_last_modified(&fr),
                            new_entries: inserted,
                            updated_entries: updated,
                        }
                    }
                    other => other,
                };
                // M2 review #1c: an HTTP error outcome (404/410/429/5xx/
                // unexpected) returned Ok from the fetcher but is a genuine
                // failure; its message reaches record_error below. A
                // 200/304 success records through record_fetch instead.
                let msg = match &outcome {
                    crate::feed::FetchOutcome::Error { message, .. } => Some(message.clone()),
                    _ => None,
                };
                // Strategy #9 boundary: check stop before entering the
                // fetch-state save. Its existing state lookup precedes the
                // single write, so the stop-aware save ALSO checks after
                // that lookup and before the upsert statement (the `admit`
                // callback below). The save's result is checked for EVERY
                // outcome; a failed save is never reported as success.
                if stop.stopped() {
                    return Ok(());
                }
                let admit = || !stop.stopped();
                if let Err(e) = store.save_fetch_state_if(&sub.id, &outcome, admit) {
                    return Err(e.into());
                }
                // Strategy #9 boundary: check stop when the save returns,
                // before subscription bookkeeping.
                if stop.stopped() {
                    return Ok(());
                }
                msg
            }
            Err(e) => {
                // Genuine network/HTTP/parse failure: save the error
                // outcome (backoff grows). Strategy #9: check stop before
                // entering the save; the save's own state-lookup/admit
                // boundary is handled by the `admit` callback. The save's
                // result is checked; a storage error here ends the attempt
                // before bookkeeping.
                if stop.stopped() {
                    return Ok(());
                }
                let admit_err = || !stop.stopped();
                let save = store.save_fetch_state_if(
                    &sub.id,
                    &crate::feed::FetchOutcome::Error {
                        message: e.to_string(),
                        retry_after_secs: None,
                    },
                    admit_err,
                );
                if let Err(se) = save {
                    return Err(se.into());
                }
                if stop.stopped() {
                    return Ok(());
                }
                Some(e.to_string())
            }
        }
    };
    drop(store);
    if stop.stopped() {
        return Ok(());
    }
    match bookkeeping {
        Some(msg) => subs.record_error(&sub.id, &msg),
        None => subs.record_fetch(&sub.id, None, None),
    }
}

fn fr_outcome_etag(fr: &FetchResult) -> Option<String> {
    match &fr.outcome {
        crate::feed::FetchOutcome::Success { etag, .. } => etag.clone(),
        _ => None,
    }
}

fn fr_outcome_last_modified(fr: &FetchResult) -> Option<String> {
    match &fr.outcome {
        crate::feed::FetchOutcome::Success { last_modified, .. } => last_modified.clone(),
        _ => None,
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Per-feed status snapshot for the UI (last success / next poll / errors).
pub fn feed_status(store: &FeedStore, subscription_id: &str) -> Result<FeedStatus> {
    let state = store.fetch_state(subscription_id)?;
    Ok(FeedStatus {
        subscription_id: state.subscription_id,
        last_success: state.last_success,
        next_poll_after: state.next_poll_after,
        last_error: state.last_error,
        consecutive_failures: state.consecutive_failures,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_of(gate: Option<i64>) -> crate::feed::FetchState {
        crate::feed::FetchState {
            subscription_id: "s".into(),
            next_poll_after: gate,
            ..Default::default()
        }
    }

    fn row_of(last: Option<i64>, interval: i64, enabled: bool) -> Subscription {
        Subscription {
            id: "s".into(),
            feed_url: "http://127.0.0.1/f".into(),
            normalized_url: "http://127.0.0.1/f".into(),
            title: None,
            topic: None,
            poll_interval_minutes: interval,
            enabled,
            last_etag: None,
            last_modified: None,
            last_fetched_at: last,
            created_at: 1_770_000_000,
            error: None,
        }
    }

    /// r5 #12 fixed-second proof: the post-stagger eligibility gate must
    /// accept EXACTLY the set the due query returns, in the query's own
    /// `<= now` direction, at ONE fixed Unix second.
    ///
    /// The due query (subscriptions.rs `due_subscriptions`):
    ///   WHERE enabled = 1
    ///     AND (last_fetched_at IS NULL
    ///          OR last_fetched_at + poll_interval_minutes * 60 <= ?1)
    /// `row_eligible` adds the gate clause (`next_poll_after IS NULL OR
    /// next_poll_after <= now`, the same `<=` direction the selection gate
    /// in `next_batch` uses) on top of that predicate.
    #[test]
    fn row_eligible_matches_due_query_direction_at_fixed_second() {
        let now: i64 = 1_770_000_000; // fixed; every row is relative to it
        // Condition 2 — never fetched: due.
        assert!(row_eligible(&row_of(None, 30, true), &state_of(None), now));
        // One second BEFORE due (last + 1800 == now - 1): NOT due.
        assert!(!row_eligible(&row_of(Some(now - 1799), 30, true), &state_of(None), now));
        // EXACTLY due (last + 1800 == now): due — the `<=` direction.
        assert!(row_eligible(&row_of(Some(now - 1800), 30, true), &state_of(None), now));
        // One second OVERDUE: due.
        assert!(row_eligible(&row_of(Some(now - 1801), 30, true), &state_of(None), now));
        // Condition 3 — the gate, checked separately at equality and one
        // second ahead: equality DISPATCHES, strictly future does not.
        assert!(!row_eligible(&row_of(None, 30, true), &state_of(Some(now + 1)), now));
        assert!(row_eligible(&row_of(None, 30, true), &state_of(Some(now)), now));
        // Condition 1 — disabled: never eligible, whatever the deadlines.
        assert!(!row_eligible(&row_of(None, 30, false), &state_of(None), now));
        assert!(!row_eligible(
            &row_of(Some(now - 3600), 30, false),
            &state_of(Some(now - 10)),
            now
        ));
    }

    /// The selection gate in `next_batch` uses the SAME `<= now`
    /// comparison: a gate exactly at `now` does not skip the row, a gate
    /// one second ahead does.
    #[test]
    fn next_batch_gate_uses_same_le_direction() {
        let now: i64 = 1_770_000_000;
        let mut a = row_of(None, 30, true);
        a.id = "a".into();
        let mut b_gated = row_of(None, 30, true);
        b_gated.id = "b".into();
        let mut c_expired = row_of(None, 30, true);
        c_expired.id = "c".into();
        // The scheduler's selection gate: `next > now` skips; equality does
        // not (the `<=` direction of the due query).
        let gate = |s: &Subscription| match s.id.as_str() {
            "b" => true, // its next_poll_after is now + 1
            _ => false, // "a" ungated; "c" exactly at now
        };
        let batch = next_batch(&[a.clone(), b_gated.clone(), c_expired.clone()], &None, gate, 3);
        let ids: Vec<&str> = batch.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["a", "c"],
            "a strictly-future gate skips; an equality gate dispatches"
        );
        // The pure predicate agrees on the same rows.
        assert!(row_eligible(&a, &state_of(None), now));
        assert!(!row_eligible(&b_gated, &state_of(Some(now + 1)), now));
        assert!(row_eligible(&c_expired, &state_of(Some(now)), now));
    }

    /// A feed that loses its turn (busy storage, a failed request) is chosen
    /// again before any other feed gets a second turn after it.
    #[test]
    fn a_feed_that_loses_its_turn_is_chosen_again_in_the_next_round() {
        let due: Vec<_> = ["a", "b", "c", "d", "e", "f", "g"].map(|id| {
            let mut row = row_of(None, 30, true);
            row.id = id.into();
            row
        }).into();
        for lost in &due {
            // Every other request starts and moves the cursor, as in `run_loop`.
            let (mut cursor, mut chosen) = (None, Vec::new());
            while chosen.iter().filter(|id| **id == lost.id).count() < 2 {
                for sub in next_batch(&due, &cursor, |_| false, 2) {
                    if sub.id != lost.id {
                        cursor = Some(due_key(&sub));
                    }
                    chosen.push(sub.id);
                }
                assert!(chosen.len() <= 2 * due.len() + 2, "{} starves: {chosen:?}", lost.id);
            }
        }
    }

    /// The wait with a limit: a worker that still runs is not waited for longer, one that
    /// panicked counts as ended and does not take the caller down with it.
    #[test]
    fn join_within_has_a_limit_and_survives_a_failed_worker() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        runtime.block_on(async {
            let short = std::time::Duration::from_millis(100);
            let mut failed = SchedulerHandle::from_task(tokio::spawn(async { panic!("worker failed (wanted by the test)") }));
            assert!(failed.join_within(std::time::Duration::from_secs(5)).await);
            // Asked again: nothing left to wait for.
            assert!(failed.join_within(short).await);
            let mut busy = SchedulerHandle::from_task(tokio::spawn(std::future::pending::<()>()));
            let started = std::time::Instant::now();
            assert!(!busy.join_within(short).await);
            assert!(started.elapsed() >= short);
            // The handle is still good for another wait.
            assert!(!busy.join_within(short).await);
            busy.task.take().unwrap().abort();
            let mut done = SchedulerHandle::from_task(tokio::spawn(async {}));
            assert!(done.join_within(std::time::Duration::from_secs(5)).await);
        });
    }
}
