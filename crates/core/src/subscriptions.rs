//! Subscription store (F02): SQLite-backed persistence of feed subscriptions.
//!
//! Tables:
//! - `subscriptions`: one row per subscribed feed, keyed by a UUID and
//!   deduplicated by normalized URL.
//! - `feed_entries`: schema created now (M2), used later for polled entries.
//! - `schema_migrations`: simple versioned migration ledger.

use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{Error, Result};

/// TOTAL elapsed-time budget for one lock-contention sequence (issue 7,
/// round 4): open/migrate and add each get ONE deadline covering every
/// per-statement wait (busy timeout), journal setup, WAL transition and
/// migration. Per-statement busy waits are capped to the remaining time,
/// so retries can never compound into 21 x 30 s waits.
const TOTAL_WAIT_BUDGET: Duration = Duration::from_secs(30);

/// Normal per-statement busy timeout used OUTSIDE the contended budget.
const NORMAL_BUSY_TIMEOUT: Duration = Duration::from_secs(30);

/// Default polling interval when the user does not override it (minutes).
pub const DEFAULT_POLL_INTERVAL_MINUTES: i64 = 30;

/// Accepted polling interval bounds (minutes). Matches the bridge contract
/// `feed-subscribe.json` (`pollIntervalMinutes`: 1–1440).
pub const MIN_POLL_INTERVAL_MINUTES: i64 = 1;
pub const MAX_POLL_INTERVAL_MINUTES: i64 = 1440;

fn validate_interval(minutes: i64) -> Result<()> {
    if !(MIN_POLL_INTERVAL_MINUTES..=MAX_POLL_INTERVAL_MINUTES).contains(&minutes) {
        return Err(Error::InvalidPollInterval { minutes });
    }
    Ok(())
}

/// A feed subscription row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscription {
    /// Stable logical id (UUID v4).
    pub id: String,
    /// Feed URL as the user/extension provided it.
    pub feed_url: String,
    /// Normalized URL (dedup key).
    pub normalized_url: String,
    /// Optional user-assigned title.
    pub title: Option<String>,
    /// Optional topic/category label.
    pub topic: Option<String>,
    /// Polling interval in minutes.
    pub poll_interval_minutes: i64,
    /// Whether polling is enabled.
    pub enabled: bool,
    /// Last HTTP ETag seen (conditional requests, M2).
    pub last_etag: Option<String>,
    /// Last HTTP Last-Modified seen (conditional requests, M2).
    pub last_modified: Option<String>,
    /// Unix seconds of the last successful fetch.
    pub last_fetched_at: Option<i64>,
    /// Unix seconds of creation.
    pub created_at: i64,
    /// Last error message, if any.
    pub error: Option<String>,
}

/// Fields accepted when adding a subscription.
#[derive(Debug, Clone, Default)]
pub struct AddSubscriptionInput {
    /// Feed URL (required, must be http/https).
    pub feed_url: String,
    /// Optional user title.
    pub title: Option<String>,
    /// Optional topic/category.
    pub topic: Option<String>,
    /// Poll interval override; defaults to 30 minutes.
    pub poll_interval_minutes: Option<i64>,
}

/// Fields accepted when updating a subscription. `None` leaves the field
/// unchanged; `Some(None)` clears an optional field.
#[derive(Debug, Clone, Default)]
pub struct UpdateSubscription {
    pub title: Option<Option<String>>,
    pub topic: Option<Option<String>>,
    pub poll_interval_minutes: Option<i64>,
    pub enabled: Option<bool>,
}

/// Manages subscriptions in SQLite.
pub struct SubscriptionService {
    // Interior mutability: `add` runs a BEGIN IMMEDIATE write transaction
    // through a shared reference (rusqlite transactions need &mut Connection,
    // and the service is shared across the app). SQLite locking + the busy
    // retry loop keep concurrent access safe; only `add` takes the write lock.
    conn: std::cell::RefCell<Connection>,
}

impl SubscriptionService {
    /// Open (creating if needed) the database at `db_path`, run migrations.
    ///
    /// Issue 7 (round 4): ONE elapsed-time budget (`TOTAL_WAIT_BUDGET`) covers
    /// the whole contended sequence — lock contention through journal setup,
    /// the WAL transition and the migration. Every per-statement busy wait is
    /// capped to the remaining time, so open() can never compound 30 s waits
    /// across retries; it fails with SQLITE_BUSY once the budget is spent.
    pub fn open(db_path: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
        }
        let deadline = Instant::now() + TOTAL_WAIT_BUDGET;
        let conn = crate::storage::open(db_path)?;
        // Issue 7 (round 4): the per-statement busy wait is capped to the
        // time remaining until the deadline BEFORE every statement that can
        // contend (journal setup, WAL set, migration). The initial value is
        // the remaining budget, re-capped by `migrate` before each retry and
        // restored to the normal value afterwards. A full 30 s set here
        // would let the first statement under contention outwait the whole
        // budget (round-4 probe: open pending 41.5 s against a 30 s budget).
        // `PRAGMA foreign_keys` cannot contend (no lock needed), but cap it
        // anyway so NO statement outside the budgeted loop can outwait the
        // deadline.
        conn.busy_timeout(TOTAL_WAIT_BUDGET)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        // journal_mode is NOT set here: the pragma briefly takes an exclusive
        // lock and races concurrent openers with SQLITE_BUSY. `migrate` sets
        // it under the shared budget; the mode is a persistent database
        // property, so existing databases stay in WAL.
        let service = Self {
            conn: std::cell::RefCell::new(conn),
        };
        service.migrate(deadline)?;
        Ok(service)
    }

    /// Run all pending migrations in order. `deadline` is the shared
    /// elapsed-time budget from `open`: every busy wait inside is capped to
    /// the time remaining until it.
    fn migrate(&self, deadline: Instant) -> Result<()> {
        // The RefCell guard is held for the whole migration; `open` is the only
        // caller and holds no other borrow.
        let mut guard = self
            .conn
            .try_borrow_mut()
            .map_err(|_| Error::DbError(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_MISUSE),
                Some("connection already borrowed".into()),
            )))?;
        // Issue 7 (round 4): pre-transaction setup (migration ledger creation,
        // journal-mode read, conditional WAL set) AND the migration write
        // transaction all run under ONE deadline. On busy the per-statement
        // busy timeout is re-capped to the remaining time before each retry;
        // backoff stays capped; a failed attempt rolls back with its dropped
        // transaction and is retried only for busy/locked errors.
        // The connection lives in a RefCell so the busy-timeout cap closure
        // and the attempt closure can both reach it (one at a time).
        let conn_cell: std::cell::RefCell<&mut Connection> = std::cell::RefCell::new(&mut guard);
        // Cap the busy timeout to the remaining budget before EVERY attempt,
        // including the first: `open` may have set the full budget before
        // any time was spent, and a contended first statement must not
        // outwait the deadline.
        {
            if let Ok(conn) = conn_cell.try_borrow_mut() {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let _ = (*conn).busy_timeout(remaining);
            }
        }
        let setup_result = retry_under_budget(
            deadline,
            |remaining: Duration| {
                if let Ok(conn) = conn_cell.try_borrow_mut() {
                    let _ = (*conn).busy_timeout(remaining);
                }
            },
            || {
                let mut guard = conn_cell.try_borrow_mut().map_err(|_| {
                    TryOutcome::Db(rusqlite::Error::SqliteFailure(
                        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_MISUSE),
                        Some("connection already borrowed".into()),
                    ))
                })?;
                journal_setup(&mut guard).map_err(TryOutcome::from_db)
            },
        );
        match setup_result {
            Ok(()) => {}
            Err(TryOutcome::Retry(e)) => return Err(Error::DbError(e)),
            Err(TryOutcome::Db(e)) => return Err(Error::DbError(e)),
        }
        let tx_result = retry_under_budget(
            deadline,
            |remaining: Duration| {
                if let Ok(conn) = conn_cell.try_borrow_mut() {
                    let _ = (*conn).busy_timeout(remaining);
                }
            },
            || {
                let mut guard = conn_cell.try_borrow_mut().map_err(|_| {
                    TryOutcome::Db(rusqlite::Error::SqliteFailure(
                        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_MISUSE),
                        Some("connection already borrowed".into()),
                    ))
                })?;
                let tx = guard
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .map_err(TryOutcome::from_db)?;
                run_migrations(&tx).map_err(|e| match e {
                    Error::DbError(sqlite_err) => TryOutcome::from_db(sqlite_err),
                    // Non-SQLite migration errors are fatal, not retryable.
                    other => fatal_migration_error(other),
                })?;
                tx.commit().map_err(TryOutcome::from_db)?;
                Ok(())
            },
        );
        match tx_result {
            Ok(()) => {}
            Err(TryOutcome::Retry(e)) => return Err(Error::DbError(e)),
            Err(TryOutcome::Db(e)) => return Err(Error::DbError(e)),
        }
        // Done under budget: restore the normal connection settings.
        guard.busy_timeout(NORMAL_BUSY_TIMEOUT)?;
        Ok(())
    }

    /// Add a subscription. If a subscription with the same normalized URL
    /// already exists, the existing row is returned (no duplicate, no error).
    ///
    /// Insert-and-return-existing runs inside a single `BEGIN IMMEDIATE`
    /// transaction (retried on `SQLITE_BUSY`): the uniqueness check, insert
    /// and recovery read are all in one write lock, so a concurrent removal
    /// cannot interleave between a failed insert and the recovery read
    /// (re-review issue 7: the old two-statement recovery had a window where
    /// the competitor's row could be removed before the recovery read,
    /// producing `QueryReturnedNoRows`).
    ///
    /// Takes `&self`: the connection is behind a RefCell. One `add` at a time
    /// may hold the write borrow; a second concurrent `add` on the SAME
    /// service instance fails fast (retried as busy), while other services on
    /// other connections to the same db file are serialized by SQLite's own
    /// locking plus the busy retry loop. `BEGIN IMMEDIATE` acquires the
    /// database write lock up front, which is what closes the race window.
    pub fn add(&self, input: &AddSubscriptionInput) -> Result<Subscription> {
        validate_interval(input.poll_interval_minutes.unwrap_or(DEFAULT_POLL_INTERVAL_MINUTES))?;
        let normalized = normalize_feed_url(&input.feed_url)?;
        // Issue 7 (round 4): the same one-budget principle as `open` — one
        // 30 s elapsed-time deadline for the whole retry sequence. Each
        // attempt re-caps the per-statement busy timeout to the remaining
        // time before running, so waits cannot compound past the budget.
        let deadline = Instant::now() + TOTAL_WAIT_BUDGET;
        let attempt_result = retry_under_budget(deadline, |remaining: Duration| {
            // The connection may be borrowed by another add on this service;
            // the cap is best-effort there — the busy error below retries.
            if let Ok(conn) = self.conn.try_borrow() {
                let _ = conn.busy_timeout(remaining);
            }
        }, || {
            // One attempt: borrow the connection mutably for the duration of
            // the transaction only; the guard drops when the attempt ends so
            // a retry can re-borrow. A failed attempt rolls back with its
            // dropped transaction.
            let mut guard = self.conn.try_borrow_mut().map_err(|_| {
                TryOutcome::Retry(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                    Some("subscription connection busy".into()),
                ))
            })?;
            let tx = guard
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(TryOutcome::from_db)?;
            let outcome = add_in_tx(&tx, input, &normalized)?;
            tx.commit().map_err(TryOutcome::from_db)?;
            Ok(outcome)
        });
        match attempt_result {
            Ok(sub) => Ok(sub),
            Err(TryOutcome::Retry(e)) => Err(Error::DbError(e)),
            Err(TryOutcome::Db(e)) => Err(Error::DbError(e)),
        }
    }

    /// List all subscriptions, newest first.
    pub fn list(&self) -> Result<Vec<Subscription>> {
        let conn = self.conn.borrow();
        let mut stmt = conn.prepare(
            "SELECT id, feed_url, normalized_url, title, topic, poll_interval_minutes,
                    enabled, last_etag, last_modified, last_fetched_at, created_at, error
             FROM subscriptions ORDER BY created_at DESC, id ASC",
        )?;
        let rows = stmt.query_map([], row_to_subscription)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Get one subscription by id.
    pub fn get(&self, id: &str) -> Result<Option<Subscription>> {
        self.conn
            .borrow()
            .query_row(
                "SELECT id, feed_url, normalized_url, title, topic, poll_interval_minutes,
                        enabled, last_etag, last_modified, last_fetched_at, created_at, error
                 FROM subscriptions WHERE id = ?1",
                params![id],
                row_to_subscription,
            )
            .optional_or_none()
    }

    /// Get one subscription by normalized URL.
    pub fn get_by_normalized_url(&self, normalized_url: &str) -> Result<Option<Subscription>> {
        self.conn
            .borrow()
            .query_row(
                "SELECT id, feed_url, normalized_url, title, topic, poll_interval_minutes,
                        enabled, last_etag, last_modified, last_fetched_at, created_at, error
                 FROM subscriptions WHERE normalized_url = ?1",
                params![normalized_url],
                row_to_subscription,
            )
            .optional_or_none()
    }

    /// Update mutable fields of a subscription. Returns the updated row.
    ///
    /// Validation applies only to the NEW interval value (re-review issue 7):
    /// a pause-only update must not be rejected by a stored legacy value
    /// outside 1..=1440. If the update leaves the interval unchanged and the
    /// stored value is invalid, it is repaired to the default in the same
    /// write.
    pub fn update(&self, id: &str, update: &UpdateSubscription) -> Result<Subscription> {
        let current = self
            .get(id)?
            .ok_or_else(|| Error::FileNotFound(format!("subscription {id}").into()))?;
        let title = match &update.title {
            Some(t) => t.clone().filter(|s| !s.trim().is_empty()),
            None => current.title.clone(),
        };
        let topic = match &update.topic {
            Some(t) => t.clone().filter(|s| !s.trim().is_empty()),
            None => current.topic.clone(),
        };
        let interval = match update.poll_interval_minutes {
            Some(new) => {
                validate_interval(new)?;
                new
            }
            // No new value supplied: keep stored value, repairing a legacy
            // invalid one so the scheduler never sees out-of-range intervals.
            None => repair_interval(current.poll_interval_minutes),
        };
        let enabled = update.enabled.unwrap_or(current.enabled);
        self.conn.borrow().execute(
            "UPDATE subscriptions
                SET title = ?2, topic = ?3, poll_interval_minutes = ?4, enabled = ?5
              WHERE id = ?1",
            params![id, title, topic, interval, enabled as i64],
        )?;
        self.get(id)?.ok_or_else(|| Error::FileNotFound(format!("subscription {id}").into()))
    }

    /// Point a subscription at a new address. Its articles, title and settings
    /// stay. The next poll starts fresh, without the old address's validators.
    pub fn change_url(&self, id: &str, feed_url: &str) -> Result<()> {
        let _guard = crate::feed::ADDRESSES.write().unwrap_or_else(|e| e.into_inner());
        let normalized = normalize_feed_url(feed_url)?;
        let mut conn = self.conn.borrow_mut();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let taken: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM subscriptions WHERE normalized_url = ?1 AND id <> ?2)",
            params![normalized, id],
            |row| row.get(0),
        )?;
        if taken {
            return Err(Error::InvalidFeedUrl("You already follow this address.".into()));
        }
        let changed = tx.execute(
            "UPDATE subscriptions SET feed_url = ?2, normalized_url = ?3, last_etag = NULL,
                last_modified = NULL, last_fetched_at = NULL, error = NULL WHERE id = ?1",
            params![id, feed_url.trim(), normalized],
        )?;
        if changed == 0 {
            return Err(Error::FileNotFound(format!("subscription {id}").into()));
        }
        let polled: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'feed_fetch_state')",
            [],
            |row| row.get(0),
        )?;
        if polled {
            tx.execute("DELETE FROM feed_fetch_state WHERE subscription_id = ?1", [id])?;
        }
        // Older databases may have validators but no revision table until the first poll.
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='feed_addresses')", [], |r| r.get::<_,bool>(0))? {
            tx.execute("INSERT INTO feed_addresses VALUES (?,1) ON CONFLICT(subscription_id)
                DO UPDATE SET revision=revision+1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Remove a subscription row. Markdown files in the vault are preserved
    /// (this store never touches them). `feed_entries` cascade-delete.
    ///
    /// Issue 7 / F02 gap (round 4): when the removed row is a collision
    /// winner — it kept the CLEAN normalized key while a later row was
    /// suffixed (`#migrated-<uuid>`) during migration — the delete
    /// transaction also PROMOTES the oldest surviving row whose feed_url
    /// normalizes to the removed row's key: it takes the clean key in the
    /// same transaction. Re-adding the URL afterwards therefore returns
    /// the surviving row instead of creating a brand-new id while another
    /// matching row is still enabled and due.
    pub fn remove(&self, id: &str) -> Result<()> {
        let deadline = Instant::now() + TOTAL_WAIT_BUDGET;
        let attempt_result = retry_under_budget(deadline, |remaining: Duration| {
            if let Ok(conn) = self.conn.try_borrow() {
                let _ = conn.busy_timeout(remaining);
            }
        }, || {
            let mut guard = self.conn.try_borrow_mut().map_err(|_| {
                TryOutcome::Retry(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                    Some("subscription connection busy".into()),
                ))
            })?;
            let tx = guard
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(TryOutcome::from_db)?;
            let removed = remove_in_tx(&tx, id).map_err(|e| match e {
                Error::DbError(sqlite_err) => TryOutcome::from_db(sqlite_err),
                // Non-SQLite removal errors are fatal, not retryable.
                other => fatal_migration_error(other),
            })?;
            tx.commit().map_err(TryOutcome::from_db)?;
            Ok(removed)
        });
        match attempt_result {
            Ok(_) => Ok(()),
            Err(TryOutcome::Retry(e)) => Err(Error::DbError(e)),
            Err(TryOutcome::Db(e)) => Err(Error::DbError(e)),
        }
    }

    /// Record fetch outcome metadata (M2 will call this; exposed now).
    pub fn record_fetch(&self, id: &str, etag: Option<&str>, last_modified: Option<&str>) -> Result<()> {
        // M2 round-8 strategy #9: named-op instrumentation. ENTER fires
        // IMMEDIATELY BEFORE the UPDATE (no pause) into BOTH the boundary
        // stream and the consulted result log — an attempt that would fail
        // under a held lock still counts for forbidden-call checks. The
        // emitted attempt id is used exactly once, through every phase and
        // the terminal result appended BEFORE propagation.
        #[cfg(test)]
        let attempt = {
            let (a, _) = crate::feed::named_op_enter("record_fetch", Some(id));
            crate::feed::record_named_enter("record_fetch", Some(id), a);
            a
        };
        let res = self.conn.borrow().execute(
            "UPDATE subscriptions
                SET last_etag = ?2, last_modified = ?3, last_fetched_at = ?4, error = NULL
              WHERE id = ?1",
            params![id, etag, last_modified, now_unix()],
        );
        #[cfg(test)]
        {
            crate::feed::named_op_return("record_fetch", id, attempt, &res);
            crate::feed::record_named_result(
                "record_fetch",
                Some(id),
                attempt,
                match &res {
                    Ok(_) => "ok",
                    Err(e) => crate::feed::sqlite_error_class(&e),
                },
            );
        }
        res?;
        Ok(())
    }

    /// Record a fetch error.
    pub fn record_error(&self, id: &str, error: &str) -> Result<()> {
        // M2 round-8 strategy #9: named-op instrumentation (see record_fetch):
        // ENTER into stream + consulted log at the boundary, terminal result
        // appended BEFORE propagation.
        #[cfg(test)]
        let attempt = {
            let (a, _) = crate::feed::named_op_enter("record_error", Some(id));
            crate::feed::record_named_enter("record_error", Some(id), a);
            a
        };
        let res = self.conn.borrow().execute(
            "UPDATE subscriptions SET error = ?2 WHERE id = ?1",
            params![id, error],
        );
        #[cfg(test)]
        {
            crate::feed::named_op_return("record_error", id, attempt, &res);
            crate::feed::record_named_result(
                "record_error",
                Some(id),
                attempt,
                match &res {
                    Ok(_) => "ok",
                    Err(e) => crate::feed::sqlite_error_class(&e),
                },
            );
        }
        res?;
        Ok(())
    }

    /// Cap this service's per-statement busy timeout (M2-R4 strategy #9:
    /// the scheduler bounds BOTH of its owned connections to 50 ms so a
    /// held external writer can never delay `stop` -> `join` past the
    /// acceptance window). Crate-private: normal callers, migrations and
    /// their wait budgets are untouched.
    pub(crate) fn set_busy_timeout(&self, d: Duration) -> Result<()> {
        self.conn.borrow().busy_timeout(d)?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn set_busy_handler(&self, handler: fn(i32) -> bool) -> Result<()> {
        self.conn.borrow_mut().busy_handler(Some(handler))?;
        Ok(())
    }

    /// List subscriptions that are due for polling at `now_unix`, respecting
    /// per-feed intervals. Used by the M2 scheduler.
    ///
    /// Issue 7 (round 4): a stored interval outside 1..=1440 that bypassed
    /// migration (direct SQL, an older build writing after the v3 stamp) is
    /// REPAIRED to the default in the same write before the list is
    /// returned: due_subscriptions must never hand the scheduler an
    /// out-of-range interval.
    pub fn due_subscriptions(&self, now: i64) -> Result<Vec<Subscription>> {
        // Repair any invalid stored interval first (same connection, one
        // write; no-op when every row is already in range).
        // M2 round-7 strategy #9: named-op instrumentation. The entry event
        // fires IMMEDIATELY BEFORE the repair UPDATE (no pause); the matched
        // return records OK/BUSY/LOCKED/other AND appends to the store's
        // named call log (the fixture reads the log for the contended
        // result). Test-only: the normal build compiles the markers away
        // entirely. The marker fires on EVERY due check (the repair UPDATE
        // runs on every iteration, even when it matches zero rows), so the
        // fixture can observe the stall.
        #[cfg(test)]
        let attempt = {
            let (a, _) = crate::feed::named_op_enter("repair", None);
            crate::feed::record_named_enter("repair", None, a);
            a
        };
        let repair = self.conn.borrow().execute(
            "UPDATE subscriptions
                SET poll_interval_minutes = ?1
              WHERE poll_interval_minutes NOT BETWEEN ?2 AND ?3",
            params![DEFAULT_POLL_INTERVAL_MINUTES, MIN_POLL_INTERVAL_MINUTES, MAX_POLL_INTERVAL_MINUTES],
        );
        #[cfg(test)]
        {
            crate::feed::named_op_return("repair", "(none)", attempt, &repair);
            crate::feed::record_named_result(
                "repair",
                None,
                attempt,
                match &repair {
                    Ok(_) => "ok",
                    Err(e) => crate::feed::sqlite_error_class(&e),
                },
            );
        }
        repair?;
        let conn = self.conn.borrow();
        let mut stmt = conn.prepare(
            "SELECT id, feed_url, normalized_url, title, topic, poll_interval_minutes,
                    enabled, last_etag, last_modified, last_fetched_at, created_at, error
             FROM subscriptions
             WHERE enabled = 1
               AND (last_fetched_at IS NULL
                    OR last_fetched_at + poll_interval_minutes * 60 <= ?1)
             ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map(params![now], row_to_subscription)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }
}

/// Error side of one attempt inside a budgeted retry loop. Success is the
/// plain `Ok` of the enclosing `Result`, so the loop's match arms never
/// have to cover a success variant.
enum TryOutcome {
    /// Retryable contention (SQLITE_BUSY/SQLITE_LOCKED). The loop retries
    /// with capped backoff until the elapsed-time budget is spent, then
    /// surfaces the last error.
    Retry(rusqlite::Error),
    /// A real database error: give up without retry.
    Db(rusqlite::Error),
}

impl TryOutcome {
    /// Classify a rusqlite error: busy/locked is retryable, anything else
    /// is fatal for the attempt sequence.
    fn from_db(e: rusqlite::Error) -> TryOutcome {
        if is_busy(&e) {
            TryOutcome::Retry(e)
        } else {
            TryOutcome::Db(e)
        }
    }
}

/// Map a non-SQLite crate error into the fatal retry-loop outcome.
fn fatal_migration_error(e: Error) -> TryOutcome {
    TryOutcome::Db(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_MISUSE),
        Some(e.to_string()),
    ))
}

/// Run one attempt under the shared elapsed-time budget. Before each
/// attempt `cap` re-caps the connection's per-statement busy timeout to a
/// slice of the time remaining until `deadline`, so no statement can
/// outwait the budget. Retryable (busy/locked) attempts are retried with
/// capped backoff until the budget is spent; real errors surface at once.
/// A failed attempt's transaction rolls back when its guard drops.
///
/// Every attempt uses the SAME short slice: SQLite's busy handler can keep
/// blocking far past the requested busy_timeout under an exclusive
/// rollback-journal lock (round-4 probe: one statement blocked ~11 s past
/// a 30 s cap), so a per-attempt slice bounds the overshoot to one slice
/// per attempt while the deadline check still ends the sequence at the
/// budget.
fn retry_under_budget<T, F, C>(
    deadline: Instant,
    mut cap: C,
    mut attempt: F,
) -> std::result::Result<T, TryOutcome>
where
    F: FnMut() -> std::result::Result<T, TryOutcome>,
    C: FnMut(Duration),
{
    const SLICE: Duration = Duration::from_millis(500);
    let mut attempt_no = 0u32;
    loop {
        // Per-statement busy wait capped to a slice of the remaining
        // budget: one contended statement can overshoot by at most one
        // slice, and the deadline check ends the sequence at the budget.
        let remaining = deadline.saturating_duration_since(Instant::now());
        cap(remaining.min(SLICE));
        match attempt() {
            Ok(v) => return Ok(v),
            Err(TryOutcome::Retry(e)) => {
                if Instant::now() >= deadline {
                    // Budget spent: surface the last busy error.
                    return Err(TryOutcome::Retry(e));
                }
                attempt_no += 1;
                // Sleep no longer than the remaining budget.
                let remaining = deadline.saturating_duration_since(Instant::now());
                std::thread::sleep(busy_backoff(attempt_no - 1).min(remaining));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Run an app-data transaction with the same contention policy as subscription writes.
pub(crate) fn retry_transaction<T>(
    conn: &Connection,
    behavior: rusqlite::TransactionBehavior,
    operation: impl Fn(&rusqlite::Transaction<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    retry_transaction_with_deadline(
        conn,
        behavior,
        Instant::now() + TOTAL_WAIT_BUDGET,
        operation,
    )
}

/// Like [`retry_transaction`], but the busy wait is capped at the caller's
/// deadline (F-02): a Home mutation that holds `state.home` must not wait
/// up to 30 s past its own admission deadline for SQLite lock contention.
pub(crate) fn retry_transaction_with_deadline<T>(
    conn: &Connection,
    behavior: rusqlite::TransactionBehavior,
    deadline: Instant,
    operation: impl Fn(&rusqlite::Transaction<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    let previous_timeout: u32 = conn.query_row("PRAGMA busy_timeout", [], |row| row.get(0))?;
    let result = retry_under_budget(
        deadline,
        |remaining| {
            let _ = conn.busy_timeout(remaining);
        },
        || {
            let tx = rusqlite::Transaction::new_unchecked(conn, behavior)
                .map_err(TryOutcome::from_db)?;
            let value = operation(&tx).map_err(TryOutcome::from_db)?;
            tx.commit().map_err(TryOutcome::from_db)?;
            Ok(value)
        },
    );
    let restored = conn.busy_timeout(Duration::from_millis(previous_timeout.into()));
    match result {
        Ok(value) => restored.map(|()| value),
        Err(TryOutcome::Retry(error) | TryOutcome::Db(error)) => Err(error),
    }
}

/// Apply all pending schema migrations inside one write transaction.
/// Kept separate from the retry loop so a busy attempt rolls back with its
/// dropped transaction and the next attempt re-reads the version ledger.
fn run_migrations(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    let current: i64 = tx.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    )?;
    if current < 1 {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS subscriptions (
                id TEXT PRIMARY KEY,
                feed_url TEXT NOT NULL,
                normalized_url TEXT NOT NULL UNIQUE,
                title TEXT,
                topic TEXT,
                poll_interval_minutes INTEGER NOT NULL DEFAULT 30,
                enabled INTEGER NOT NULL DEFAULT 1,
                last_etag TEXT,
                last_modified TEXT,
                last_fetched_at INTEGER,
                created_at INTEGER NOT NULL,
                error TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_subscriptions_enabled
                ON subscriptions(enabled);
            CREATE TABLE IF NOT EXISTS feed_entries (
                id TEXT PRIMARY KEY,
                subscription_id TEXT NOT NULL REFERENCES subscriptions(id) ON DELETE CASCADE,
                entry_id TEXT NOT NULL,
                permalink TEXT,
                title TEXT,
                published_at INTEGER,
                read INTEGER NOT NULL DEFAULT 0,
                fetched_at INTEGER NOT NULL,
                UNIQUE(subscription_id, entry_id)
            );
            CREATE INDEX IF NOT EXISTS idx_feed_entries_subscription
                ON feed_entries(subscription_id, read);",
        )?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (1, ?)",
            params![now_unix()],
        )?;
    }
    if current < 2 {
        // Issue 6 (re-review round 2): the URL identity rule changed
        // (query preserved byte-for-byte, non-root trailing slashes kept).
        // Recompute normalized_url from feed_url for every row in TWO
        // phases so multi-row rekeying cannot leave stale keys behind.
        // This path stays for history; v3 below is what guarantees
        // correctness for stores already stamped at version 2 under the
        // OLD normalization policy.
        rekey_all_rows(tx, 2)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (2, ?)",
            params![now_unix()],
        )?;
    }
    if current < 3 {
        // Issue 6 (re-review round 3): the v2 rekey above only runs when
        // the stamped version is below 2, so a store already upgraded by
        // round-1 code (version stamped 2 under the OLD normalization
        // policy, e.g. trailing slashes stripped) never gets rekeyed:
        // re-adding "/feed" false-matches the stale slash key and
        // re-adding "/feed/" duplicates the row. v3 runs for ALL
        // databases regardless of the stamped version and recomputes
        // normalized_url under the CURRENT policy with the same
        // collision-safe algorithm as v2, plus repairs any
        // poll_interval_minutes outside 1..=1440. Idempotent: it runs at
        // most once (guarded by its own ledger row) and a second open
        // finds the keys already correct.
        rekey_all_rows(tx, 3)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (3, ?)",
            params![now_unix()],
        )?;
    }
    if current < 4 {
        // F09 local classifier (M4): the classifier label store. Six tables
        // following the v1-v3 conventions (uuid TEXT PKs, unix-second
        // created_at, FK + ON DELETE CASCADE where ownership implies deletion,
        // CREATE TABLE IF NOT EXISTS inside this single write transaction).
        // classifier_settings is a single row (id = 1) holding the
        // activity-retention flag, default 0 (disabled) per research.md R7.
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS classifier_categories (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_classifier_categories_name
                ON classifier_categories(name);
            CREATE TABLE IF NOT EXISTS clip_labels (
                id TEXT PRIMARY KEY,
                clip_path TEXT NOT NULL UNIQUE,
                category_id TEXT NOT NULL
                    REFERENCES classifier_categories(id) ON DELETE CASCADE,
                confirmed_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_clip_labels_category
                ON clip_labels(category_id);
            CREATE TABLE IF NOT EXISTS feed_topics (
                id TEXT PRIMARY KEY,
                subscription_id TEXT NOT NULL
                    REFERENCES subscriptions(id) ON DELETE CASCADE,
                category_id TEXT NOT NULL
                    REFERENCES classifier_categories(id) ON DELETE CASCADE,
                created_at INTEGER NOT NULL,
                UNIQUE(subscription_id, category_id)
            );
            CREATE INDEX IF NOT EXISTS idx_feed_topics_category
                ON feed_topics(category_id);
            CREATE TABLE IF NOT EXISTS classifier_training_records (
                id TEXT PRIMARY KEY,
                category_id TEXT NOT NULL
                    REFERENCES classifier_categories(id) ON DELETE CASCADE,
                source_kind TEXT NOT NULL,
                source_ref TEXT NOT NULL,
                text_snapshot TEXT NOT NULL,
                weight REAL NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_training_category
                ON classifier_training_records(category_id);
            CREATE TABLE IF NOT EXISTS classifier_settings (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                activity_retention INTEGER NOT NULL DEFAULT 0,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS classifier_activity (
                id TEXT PRIMARY KEY,
                category_id TEXT NOT NULL
                    REFERENCES classifier_categories(id) ON DELETE CASCADE,
                observed_at INTEGER NOT NULL,
                kind TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_activity_category
                ON classifier_activity(category_id);",
        )?;
        // Seed the single settings row (retention default OFF) if absent.
        tx.execute(
            "INSERT OR IGNORE INTO classifier_settings (id, activity_retention, updated_at)
             VALUES (1, 0, ?)",
            params![now_unix()],
        )?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (4, ?)",
            params![now_unix()],
        )?;
    }

    if current < 5 {
        repair_classifier_ownership(tx)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (5, ?)",
            params![now_unix()],
        )?;
    }
    if current < 6 {
        // Migration v4 creates classifier_categories in this same chain.
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS home_interests (
                category_id TEXT PRIMARY KEY NOT NULL
                    REFERENCES classifier_categories(id) ON DELETE CASCADE
            );
            CREATE TABLE IF NOT EXISTS home_dismissals (
                kind TEXT NOT NULL CHECK (kind IN ('feed_entry', 'clip')),
                item_id TEXT NOT NULL,
                dismissed_at INTEGER NOT NULL,
                PRIMARY KEY (kind, item_id)
            );
            CREATE TABLE IF NOT EXISTS home_settings (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                window_start_minute INTEGER,
                window_end_minute INTEGER,
                updated_at INTEGER NOT NULL,
                CHECK (
                    (window_start_minute IS NULL AND window_end_minute IS NULL)
                    OR (typeof(window_start_minute) = 'integer'
                        AND typeof(window_end_minute) = 'integer'
                        AND window_start_minute BETWEEN 0 AND 1439
                        AND window_end_minute BETWEEN 0 AND 1439
                        AND window_start_minute <> window_end_minute)
                )
            );
            CREATE TABLE IF NOT EXISTS home_clip_opens (
                vault_id TEXT NOT NULL,
                clip_id TEXT NOT NULL,
                PRIMARY KEY (vault_id, clip_id)
            );",
        )?;
        let applied_at = now_unix();
        tx.execute(
            "INSERT OR IGNORE INTO home_settings
                (id, window_start_minute, window_end_minute, updated_at)
             VALUES (1, NULL, NULL, ?)",
            params![applied_at],
        )?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (6, ?)",
            params![applied_at],
        )?;
    }
    // RS-9 (F20): classifier model selection + Home window dismissals. Runs
    // only when v6 has been applied in this chain (or was already stamped),
    // so a rolled-back v6 (the migration rollback probe) never stamps v7
    // ahead of it. `current < 7` alone is not enough: a database whose v6
    // stamp was deleted still reports current = 5 while v6's DDL is pending.
    // Check the v6 stamp in the ledger (not `current` alone): the v6 block
    // above stamps it in this same transaction when it runs, and a database
    // that already holds it is ready.
    let v6_ready: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 6)",
        [],
        |row| row.get(0),
    )?;
    if v6_ready {
        // classifier_model is a single-row table (id = 1) holding the active
        // model and the benchmark metrics that justified it. Labels live in
        // clip_labels / feed_topics / classifier_training_records and are
        // never tied to a model, so a switch carries them over by construction.
        // Window proposals are computed at snapshot time (not stored); only
        // dismissals persist, keyed by the proposed start hour.
        let already_v7: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 7)",
            [],
            |row| row.get(0),
        )?;
        if !already_v7 {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS classifier_model (
                    id INTEGER PRIMARY KEY CHECK (id = 1),
                    active_model TEXT NOT NULL DEFAULT 'v1'
                        CHECK (active_model IN ('v1', 'tuned-v2')),
                    metrics_json TEXT,
                    selected_at INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS home_window_dismissals (
                    hour INTEGER PRIMARY KEY
                        CHECK (typeof(hour) = 'integer' AND hour BETWEEN 0 AND 23),
                    dismissed_at INTEGER NOT NULL
                );",
            )?;
            let applied_at = now_unix();
            tx.execute(
                "INSERT OR IGNORE INTO classifier_model (id, active_model, selected_at)
                 VALUES (1, 'v1', ?)",
                params![applied_at],
            )?;
            tx.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (7, ?)",
                params![applied_at],
            )?;
        }
    }
    if !v6_ready {
        // v6 is pending in this chain: do nothing for v7 (the v6 block above
        // will stamp it on this same open, and the next open applies v7).
    }
    Ok(())
}

/// Derived data without a provable owner is rebuilt through the regular
/// evidence paths. Scoped clip labels must be verified against Markdown first.
fn repair_classifier_ownership(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    let scoped_labels: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('clip_labels') WHERE name = 'vault_category')",
        [],
        |row| row.get(0),
    )?;
    if !scoped_labels {
        tx.execute_batch("ALTER TABLE clip_labels ADD COLUMN vault_category TEXT;")?;
    }
    tx.execute_batch(
        "DROP TABLE classifier_training_records;
         ALTER TABLE clip_labels ADD COLUMN verified INTEGER NOT NULL DEFAULT 1 CHECK (verified IN (0, 1));
         ALTER TABLE clip_labels ADD COLUMN verified_hash TEXT;
         CREATE UNIQUE INDEX idx_clip_labels_owner ON clip_labels(id, category_id, clip_path);
         DELETE FROM feed_topics
         WHERE subscription_id IN (
            SELECT subscription_id FROM feed_topics GROUP BY subscription_id HAVING count(*) > 1
         ) OR NOT EXISTS (
            SELECT 1 FROM feed_entries WHERE subscription_id = feed_topics.subscription_id
              AND title IS NOT NULL AND trim(title) <> ''
         ) OR NOT EXISTS (SELECT 1 FROM subscriptions WHERE id = feed_topics.subscription_id)
           OR NOT EXISTS (SELECT 1 FROM classifier_categories WHERE id = feed_topics.category_id);
         CREATE UNIQUE INDEX idx_feed_topics_subscription ON feed_topics(subscription_id);
         CREATE UNIQUE INDEX idx_feed_topics_owner ON feed_topics(id, category_id, subscription_id);
         CREATE UNIQUE INDEX idx_feed_entries_owner ON feed_entries(id, subscription_id);
         CREATE TABLE classifier_training_records (
            id TEXT PRIMARY KEY NOT NULL,
            category_id TEXT NOT NULL,
            source_kind TEXT NOT NULL,
            source_ref TEXT NOT NULL,
            text_snapshot TEXT NOT NULL,
            weight REAL NOT NULL,
            created_at INTEGER NOT NULL,
            clip_label_id TEXT UNIQUE,
            feed_topic_id TEXT,
            feed_entry_id TEXT,
            UNIQUE (feed_topic_id, feed_entry_id),
            CHECK (
              (source_kind = 'clip_label' AND weight = 1.0
                AND clip_label_id IS NOT NULL AND feed_topic_id IS NULL AND feed_entry_id IS NULL)
              OR
              (source_kind = 'feed_topic' AND weight = 0.25
                AND clip_label_id IS NULL AND feed_topic_id IS NOT NULL AND feed_entry_id IS NOT NULL)
            ),
            FOREIGN KEY (clip_label_id, category_id, source_ref)
              REFERENCES clip_labels(id, category_id, clip_path) ON DELETE CASCADE ON UPDATE CASCADE,
            FOREIGN KEY (feed_topic_id, category_id, source_ref)
              REFERENCES feed_topics(id, category_id, subscription_id) ON DELETE CASCADE,
            FOREIGN KEY (feed_entry_id, source_ref)
              REFERENCES feed_entries(id, subscription_id) ON DELETE CASCADE
         );
         CREATE INDEX idx_training_category ON classifier_training_records(category_id);
         CREATE INDEX idx_training_entry ON classifier_training_records(feed_entry_id, source_ref);
         CREATE TABLE classifier_evidence_revision (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            generation INTEGER NOT NULL CHECK (typeof(generation) = 'integer' AND generation >= 0)
         );
         INSERT INTO classifier_evidence_revision VALUES (1, 0);
         DELETE FROM clip_labels WHERE vault_category IS NULL OR trim(vault_category) = ''
           OR NOT EXISTS (SELECT 1 FROM classifier_categories WHERE id = clip_labels.category_id);",
    )?;

    let keys = tx.prepare("SELECT clip_path FROM clip_labels")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for key in keys {
        if !crate::classifier_store::is_scoped_clip_key(&key) {
            tx.execute("DELETE FROM clip_labels WHERE clip_path = ?1", [&key])?;
        }
    }
    tx.execute("UPDATE clip_labels SET verified = 0", [])?;
    let topics = crate::classifier_store::ClassifierStore::new(tx).list_feed_topics()?;
    for topic in topics {
        crate::classifier_store::refresh_feed_evidence(tx, &topic)?;
    }

    // Cascades from subscription and cache writers share the same revision
    // transaction as explicit classifier commands.
    for (table, changes) in [
        ("classifier_categories", "OLD.name IS NOT NEW.name"),
        ("clip_labels", "OLD.category_id IS NOT NEW.category_id OR OLD.verified IS NOT NEW.verified"),
        ("feed_topics", "OLD.category_id IS NOT NEW.category_id"),
        ("classifier_training_records",
         "OLD.category_id IS NOT NEW.category_id OR OLD.text_snapshot IS NOT NEW.text_snapshot"),
    ] {
        for (event, suffix, condition) in [
            ("INSERT", "insert", ""),
            ("DELETE", "delete", ""),
            ("UPDATE", "update", changes),
        ] {
            let condition = if condition.is_empty() { String::new() } else { format!(" WHEN {condition}") };
            tx.execute_batch(&format!(
                "CREATE TRIGGER {table}_revision_{suffix} AFTER {event} ON {table}{condition}
                 BEGIN UPDATE classifier_evidence_revision SET generation = generation + 1 WHERE id = 1; END;"
            ))?;
        }
    }
    Ok(())
}

/// Delete one subscription row inside a write transaction and, when the
/// removed row held the CLEAN collision key, promote the oldest surviving
/// row that normalizes to the same key (issue 7 / F02 gap, round 4).
/// Returns false when the id did not exist.
fn remove_in_tx(tx: &rusqlite::Transaction<'_>, id: &str) -> Result<bool> {
    let removed_key: Option<String> = tx
        .query_row(
            "SELECT normalized_url FROM subscriptions WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .optional_or_none()?;
    let Some(removed_key) = removed_key else {
        return Ok(false);
    };
    tx.execute("DELETE FROM subscriptions WHERE id = ?1", params![id])?;
    // Promotion: a surviving row whose feed_url normalizes to the removed
    // row's key (the migration-suffixed collision survivor) takes the clean
    // key IN THIS TRANSACTION, so a later re-add finds it instead of
    // creating a new id. The clean key was just vacated by the delete; if
    // another row already owns it, there is nothing to promote.
    // Candidates: suffixed keys derived from the removed row's clean key
    // ("<clean>#migrated-<uuid>"), oldest first. The '#' separator is not a
    // LIKE wildcard, so no escaping is needed.
    let like_pattern = format!("{}#migrated-%", removed_key);
    let candidates: Vec<(String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, feed_url FROM subscriptions
              WHERE normalized_url LIKE ?1
              ORDER BY created_at ASC, id ASC",
        )?;
        let mapped = stmt.query_map(params![like_pattern], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for row in mapped {
            out.push(row?);
        }
        out
    };
    // Oldest survivor whose feed_url normalizes to the removed key wins.
    let promoted = candidates
        .into_iter()
        .find(|(_, feed_url)| {
            normalize_feed_url(feed_url).map(|k| k == removed_key).unwrap_or(false)
        })
        .map(|(id, _)| id);
    if let Some(candidate_id) = promoted {
        tx.execute(
            "UPDATE subscriptions SET normalized_url = ?1 WHERE id = ?2",
            params![removed_key, candidate_id],
        )?;
    }
    Ok(true)
}

/// Pre-transaction setup, run INSIDE the budgeted retry loop in `migrate`:
/// create the migration ledger, then read the journal mode and conditionally
/// set WAL. Every statement here can fail with SQLITE_BUSY while a
/// concurrent opener holds a lock, so the caller retries the whole function
/// on busy errors within the shared budget.
fn journal_setup(conn: &mut Connection) -> std::result::Result<(), rusqlite::Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at INTEGER NOT NULL
        );",
    )?;
    let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        // `PRAGMA journal_mode` cannot run inside a transaction; the caller
        // runs this before opening one.
        conn.execute_batch("PRAGMA journal_mode = WAL;")?;
    }
    Ok(())
}

/// Recompute `normalized_url` from `feed_url` for every subscription row
/// under the CURRENT normalization policy, in two phases so the UNIQUE index
/// never sees a transient conflict, and repair out-of-range intervals.
/// Shared by migrations v2 and v3 (v3 is what guarantees correctness for
/// stores already stamped at version 2 under an older policy). Rows are
/// never dropped: the oldest row (by created_at, then id) keeps the clean
/// key; later rows genuinely colliding on the same new key get a
/// `#migrated-<uuid>` suffix. Rows whose feed_url no longer parses keep
/// their stored key.
fn rekey_all_rows(tx: &rusqlite::Transaction<'_>, version: i64) -> Result<()> {
    let rows: Vec<(String, String, String, i64, i64)> = {
        let mut stmt = tx.prepare(
            "SELECT id, normalized_url, feed_url, poll_interval_minutes, created_at
             FROM subscriptions",
        )?;
        let mapped = stmt.query_map([], |row| {
            let id: String = row.get(0)?;
            let old_key: String = row.get(1)?;
            let feed_url: String = row.get(2)?;
            let interval: i64 = row.get(3)?;
            let created_at: i64 = row.get(4)?;
            Ok((id, old_key, feed_url, interval, created_at))
        })?;
        let mut out = Vec::new();
        for row in mapped {
            out.push(row?);
        }
        out
    };
    // Phase 1: compute new keys and collision groups. Only NEW keys
    // participate in collision detection: the apply phase vacates every
    // stored key first, so old keys cannot conflict with new ones.
    let mut planned: Vec<(String, String, i64)> = Vec::new(); // (id, new_key, interval)
    let mut seen_new_keys: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let mut sorted = rows;
    // Deterministic order: oldest row (by created_at, then id) wins the
    // clean key; later colliding rows get disambiguated keys.
    sorted.sort_by(|a, b| a.4.cmp(&b.4).then_with(|| a.0.cmp(&b.0)));
    for (id, old_key, feed_url, interval, _created_at) in sorted {
        let repaired_interval = repair_interval(interval);
        let new_key = match normalize_feed_url(&feed_url) {
            Ok(k) => k,
            Err(_) => old_key.clone(), // unparseable: keep stored key
        };
        let final_key = if seen_new_keys.insert(new_key.clone()) {
            new_key
        } else {
            // Genuine collision: disambiguate, never drop a row.
            format!("{new_key}#migrated-{}", Uuid::new_v4())
        };
        planned.push((id, final_key, repaired_interval));
    }
    // Phase 2: vacate EVERY row's key first (unique placeholder per row),
    // then assign the final keys and repaired intervals.
    for (id, _new_key, _interval) in &planned {
        tx.execute(
            "UPDATE subscriptions
                SET normalized_url = ?1
              WHERE id = ?2",
            params![format!("#v{version}-migrating-{}", Uuid::new_v4()), id],
        )?;
    }
    for (id, new_key, interval) in planned {
        tx.execute(
            "UPDATE subscriptions
                SET normalized_url = ?1, poll_interval_minutes = ?2
              WHERE id = ?3",
            params![new_key, interval, id],
        )?;
    }
    Ok(())
}

/// One add attempt inside a `BEGIN IMMEDIATE` transaction: read-existing,
/// insert, and recover-from-race all share one write lock, so a concurrent
/// removal cannot interleave between the failed insert and the recovery read.
fn add_in_tx(
    tx: &rusqlite::Transaction<'_>,
    input: &AddSubscriptionInput,
    normalized: &str,
) -> std::result::Result<Subscription, TryOutcome> {
    // optional_or_none already converts to crate Error; unwrap the DbError
    // back to rusqlite so busy-vs-real classification stays honest.
    let existing = tx
        .query_row(
            "SELECT id, feed_url, normalized_url, title, topic, poll_interval_minutes,
                    enabled, last_etag, last_modified, last_fetched_at, created_at, error
             FROM subscriptions WHERE normalized_url = ?1",
            params![normalized],
            row_to_subscription,
        )
        .optional_or_none()
        .map_err(|e| match e {
            crate::error::Error::DbError(sqlite_err) => TryOutcome::from_db(sqlite_err),
            // non-SQLite errors from row mapping are not retryable
            _ => TryOutcome::Db(rusqlite::Error::QueryReturnedNoRows),
        })?;
    if let Some(existing) = existing {
        return Ok(existing);
    }
    let sub = Subscription {
        id: Uuid::new_v4().to_string(),
        feed_url: input.feed_url.clone(),
        normalized_url: normalized.to_string(),
        title: input.title.clone().filter(|s| !s.trim().is_empty()),
        topic: input.topic.clone().filter(|s| !s.trim().is_empty()),
        poll_interval_minutes: input
            .poll_interval_minutes
            .unwrap_or(DEFAULT_POLL_INTERVAL_MINUTES),
        enabled: true,
        last_etag: None,
        last_modified: None,
        last_fetched_at: None,
        created_at: now_unix(),
        error: None,
    };
    match tx.execute(
        "INSERT INTO subscriptions
            (id, feed_url, normalized_url, title, topic, poll_interval_minutes,
             enabled, last_etag, last_modified, last_fetched_at, created_at, error)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            sub.id,
            sub.feed_url,
            sub.normalized_url,
            sub.title,
            sub.topic,
            sub.poll_interval_minutes,
            sub.enabled as i64,
            sub.last_etag,
            sub.last_modified,
            sub.last_fetched_at,
            sub.created_at,
            sub.error,
        ],
    ) {
        Ok(_) => Ok(sub),
        Err(rusqlite::Error::SqliteFailure(err, _))
            if err.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
        {
            // Lost the race under the same write lock: the competitor's row
            // is still here (its removal could not have interleaved).
            tx.query_row(
                "SELECT id, feed_url, normalized_url, title, topic, poll_interval_minutes,
                        enabled, last_etag, last_modified, last_fetched_at, created_at, error
                 FROM subscriptions WHERE normalized_url = ?1",
                params![normalized],
                row_to_subscription,
            )
            .map_err(TryOutcome::from_db)
        }
        Err(e) => Err(TryOutcome::from_db(e)),
    }
}

/// True for SQLITE_BUSY / SQLITE_LOCKED (retryable contention).
fn is_busy(e: &rusqlite::Error) -> bool {
    matches!(
        e,
        rusqlite::Error::SqliteFailure(f, _)
            if f.code == rusqlite::ffi::ErrorCode::DatabaseBusy
                || f.code == rusqlite::ffi::ErrorCode::DatabaseLocked
    )
}

/// Exponential backoff before retrying a busy transaction: 1, 2, 4, ... ms,
/// capped at 50 ms.
fn busy_backoff(attempt: u32) -> std::time::Duration {
    std::time::Duration::from_millis((1u64 << attempt.min(5)).min(50))
}

/// Clamp an out-of-range stored interval to the default; pass valid values.
/// Used where legacy rows may hold values outside 1..=1440 (e.g. 0).
fn repair_interval(minutes: i64) -> i64 {
    if (MIN_POLL_INTERVAL_MINUTES..=MAX_POLL_INTERVAL_MINUTES).contains(&minutes) {
        minutes
    } else {
        DEFAULT_POLL_INTERVAL_MINUTES
    }
}

/// Small helper: rusqlite's `QueryResult::optional` equivalent that maps a
/// `QueryReturnedNoRows` error to `None` and propagates other errors.
trait OptionalOrNone<T> {
    fn optional_or_none(self) -> Result<Option<T>>;
}

impl<T, E> OptionalOrNone<T> for std::result::Result<T, E>
where
    E: Into<rusqlite::Error>,
{
    fn optional_or_none(self) -> Result<Option<T>> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(e) => {
                let sql_err: rusqlite::Error = e.into();
                if matches!(sql_err, rusqlite::Error::QueryReturnedNoRows) {
                    Ok(None)
                } else {
                    Err(Error::DbError(sql_err))
                }
            }
        }
    }
}

fn row_to_subscription(row: &rusqlite::Row<'_>) -> std::result::Result<Subscription, rusqlite::Error> {
    Ok(Subscription {
        id: row.get("id")?,
        feed_url: row.get("feed_url")?,
        normalized_url: row.get("normalized_url")?,
        title: row.get("title")?,
        topic: row.get("topic")?,
        poll_interval_minutes: row.get("poll_interval_minutes")?,
        enabled: row.get::<_, i64>("enabled")? != 0,
        last_etag: row.get("last_etag")?,
        last_modified: row.get("last_modified")?,
        last_fetched_at: row.get("last_fetched_at")?,
        created_at: row.get("created_at")?,
        error: row.get("error")?,
    })
}

pub(crate) fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Normalize a feed URL for deduplication:
/// - scheme and host lowercased;
/// - default port stripped (http:80, https:443);
/// - root path reduced to `/` (a host with no path and a host with `/`
///   dedupe); non-root trailing slashes are PRESERVED — `/feed` and
///   `/feed/` can be distinct endpoints (re-review issue 6);
/// - fragment dropped.
/// Path and query preserved EXACTLY (byte-for-byte), including parameter
/// order and empty values. Only safe equivalences: host casing, default
/// ports, fragments, empty-path-vs-root.
/// Only http/https URLs are accepted.
pub fn normalize_feed_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidFeedUrl("empty url".into()));
    }
    let parsed = url::Url::parse(trimmed)
        .map_err(|e| Error::InvalidFeedUrl(format!("{trimmed}: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Error::InvalidFeedUrl(format!(
            "unsupported scheme '{}' (expected http or https)",
            parsed.scheme()
        )));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| Error::InvalidFeedUrl(format!("{trimmed}: missing host")))?
        .to_lowercase();

    // Path: keep EXACTLY, except the url crate represents an empty path as
    // "" while "https://host/" is "/"; reduce the empty path to "/" so the
    // two root forms dedupe. Non-root trailing slashes stay.
    let path = if parsed.path().is_empty() {
        "/".to_string()
    } else {
        parsed.path().to_string()
    };

    let mut out = format!("{}://{}", parsed.scheme(), host);
    if let Some(port) = parsed.port() {
        let default = match parsed.scheme() {
            "http" => 80,
            _ => 443,
        };
        if port != default {
            out.push_str(&format!(":{port}"));
        }
    }
    out.push_str(&path);
    // Query: preserve EXACTLY as parsed (parameter order, empty values, encoding).
    if let Some(query) = parsed.query() {
        if !query.is_empty() {
            out.push('?');
            out.push_str(query);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_lowercases_host_and_preserves_trailing_slash() {
        // Non-root trailing slash is PRESERVED (issue 6): /feed/ stays /feed/.
        assert_eq!(
            normalize_feed_url("https://Example.COM/Feed/").unwrap(),
            "https://example.com/Feed/"
        );
    }

    #[test]
    fn normalize_keeps_root_slash() {
        assert_eq!(normalize_feed_url("https://example.com/").unwrap(), "https://example.com/");
        // Empty path and root slash dedupe.
        assert_eq!(
            normalize_feed_url("https://example.com").unwrap(),
            normalize_feed_url("https://example.com/").unwrap()
        );
    }

    #[test]
    fn normalize_preserves_query_exactly() {
        // Query string preserved byte-for-byte: parameter order, empty values,
        // no reordering, no dropping.
        assert_eq!(
            normalize_feed_url("https://example.com/feed?b=2&a=1&c=").unwrap(),
            "https://example.com/feed?b=2&a=1&c="
        );
    }

    #[test]
    fn normalize_preserves_encoded_query_values() {
        // %26 and %3D are encoded characters; must NOT be decoded/re-encoded.
        // The two URLs below are DISTINCT resources.
        let a = normalize_feed_url("https://example.com/feed?label=blue%26sort%3Dnew").unwrap();
        let b = normalize_feed_url("https://example.com/feed?label=blue&sort=new").unwrap();
        assert_ne!(a, b);
        assert_eq!(a, "https://example.com/feed?label=blue%26sort%3Dnew");
        assert_eq!(b, "https://example.com/feed?label=blue&sort=new");
    }

    #[test]
    fn normalize_preserves_repeated_params_order() {
        // Repeated parameter order is meaningful; must be preserved.
        let a = normalize_feed_url("https://example.com/feed?tag=x&tag=y").unwrap();
        let b = normalize_feed_url("https://example.com/feed?tag=y&tag=x").unwrap();
        assert_ne!(a, b);
        assert_eq!(a, "https://example.com/feed?tag=x&tag=y");
        assert_eq!(b, "https://example.com/feed?tag=y&tag=x");
    }

    #[test]
    fn normalize_drops_fragment_and_default_port() {
        assert_eq!(
            normalize_feed_url("https://example.com:443/rss#frag").unwrap(),
            "https://example.com/rss"
        );
        assert_eq!(
            normalize_feed_url("http://example.com:80/rss").unwrap(),
            "http://example.com/rss"
        );
    }

    #[test]
    fn normalize_dedupes_safe_equivalences_only() {
        // Host casing, default port, fragment: dedupe.
        assert_eq!(
            normalize_feed_url("https://EXAMPLE.com:443/feed#x").unwrap(),
            normalize_feed_url("https://example.com/feed").unwrap()
        );
        // Non-root trailing slash: DISTINCT (issue 6 policy).
        assert_ne!(
            normalize_feed_url("https://example.com/feed/").unwrap(),
            normalize_feed_url("https://example.com/feed").unwrap()
        );
        // Query order: DISTINCT.
        assert_ne!(
            normalize_feed_url("https://example.com/feed?a=1&b=2").unwrap(),
            normalize_feed_url("https://example.com/feed?b=2&a=1").unwrap()
        );
    }

    #[test]
    fn normalize_keeps_meaningful_query() {
        assert_eq!(
            normalize_feed_url("https://example.com/feed?id=42").unwrap(),
            "https://example.com/feed?id=42"
        );
    }

    #[test]
    fn normalize_rejects_bad_urls() {
        assert!(normalize_feed_url("not a url").is_err());
        assert!(normalize_feed_url("ftp://example.com/feed").is_err());
        assert!(normalize_feed_url("").is_err());
    }

    #[test]
    fn validate_interval_bounds() {
        assert!(validate_interval(1).is_ok());
        assert!(validate_interval(1440).is_ok());
        assert!(validate_interval(0).is_err());
        assert!(validate_interval(-1).is_err());
        assert!(validate_interval(1441).is_err());
    }
}