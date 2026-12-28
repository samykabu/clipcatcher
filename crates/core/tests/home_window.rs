//! RS-9 / F20 Home window-proposal tests (T012).
//!
//! The proposal is computed at snapshot time from retained 'open' activity:
//! >= 20 opens within the 30-day horizon, modal hour of day, earlier hour on
//! ties, dismissed hours suppressed, manual window wins, retention off -> no
//! proposal and no new activity rows.

use clipperfeed_core::classifier_store::ClassifierStore;
use clipperfeed_core::home::{build_snapshot, CoreSnapshot, HomeSnapshotInput, VaultStatus};
use clipperfeed_core::home_store::HomeStore;
use clipperfeed_core::SubscriptionService;
use rusqlite::Connection;
use uuid::Uuid;

struct Harness {
    _dir: tempfile::TempDir,
    conn: Connection,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("clipperfeed.db");
        // Run the full migration chain (incl. v7) once, then drop the service
        // so the raw connection below is the only one live.
        {
            let _service = SubscriptionService::open(&db).unwrap();
        }
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        // Guard: fail loudly here (not later) if v7 did not run.
        let has_v7: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 7)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(has_v7, "migration v7 must have applied in the harness");
        Self { _dir: dir, conn }
    }
    fn home(&self) -> HomeStore<'_> {
        HomeStore::new(&self.conn).unwrap()
    }
    fn seed_category(&self, name: &str) -> Uuid {
        ClassifierStore::new(&self.conn)
            .create_category(name)
            .unwrap()
            .id
    }
    /// Insert one retained 'open' observation at `observed_at` for `category_id`.
    fn seed_open(&self, category_id: Uuid, observed_at: i64) {
        self.conn
            .execute(
                "INSERT INTO classifier_activity (id, category_id, observed_at, kind) VALUES (?1, ?2, ?3, 'open')",
                rusqlite::params![Uuid::new_v4().to_string(), category_id.to_string(), observed_at],
            )
            .unwrap();
    }
    fn enable_retention(&self) {
        ClassifierStore::new(&self.conn)
            .set_activity_retention(true)
            .unwrap();
    }
    /// Build a snapshot with no feeds/clips at `now`.
    fn snapshot(&self, now: i64) -> CoreSnapshot {
        build_snapshot(
            &self.home(),
            &[],
            &[],
            HomeSnapshotInput {
                now_unix: now,
                subscriptions: &[],
                vault_id: None,
                vault_status: VaultStatus::ReadWrite,
                evidence_epoch: 0,
            },
        )
        .unwrap()
    }
}

/// A fixed "now": 2026-12-21T12:00:00Z, so hour-of-day bucketing is stable.
const NOW: i64 = 1_797_854_400; // 2026-12-21 12:00:00 UTC
/// A timestamp for hour-of-day `h` on 2026-12-21, in the hub's local timezone
/// (the proposal buckets by LOCAL hour, so the test must use local time).
fn at_hour(h: i64) -> i64 {
    use chrono::{Local, TimeZone};
    Local
        .with_ymd_and_hms(2026, 12, 21, h as u32, 0, 0)
        .single()
        .expect("valid local time")
        .timestamp()
}

#[test]
fn nineteen_opens_propose_no_window() {
    let h = Harness::new();
    h.enable_retention();
    let cat = h.seed_category("Tech");
    for _ in 0..19 {
        h.seed_open(cat, at_hour(20));
    }
    let snapshot = h.snapshot(NOW);
    assert_eq!(
        snapshot.suggested_window, None,
        "below the 20-open floor there must be no proposal"
    );
}

#[test]
fn twenty_opens_propose_the_modal_hour() {
    let h = Harness::new();
    h.enable_retention();
    let cat = h.seed_category("Tech");
    // 15 opens at hour 20, 5 at hour 9: modal hour is 20.
    for _ in 0..15 {
        h.seed_open(cat, at_hour(20));
    }
    for _ in 0..5 {
        h.seed_open(cat, at_hour(9));
    }
    let snapshot = h.snapshot(NOW);
    let proposed = snapshot.suggested_window.expect("20 opens must propose a window");
    assert_eq!(proposed.start_minute, 20 * 60);
    assert_eq!(proposed.end_minute, 21 * 60);
    assert_eq!(proposed.evidence_count, 20);
}

#[test]
fn tie_between_hours_proposes_the_earlier_hour() {
    let h = Harness::new();
    h.enable_retention();
    let cat = h.seed_category("Tech");
    for _ in 0..10 {
        h.seed_open(cat, at_hour(8));
    }
    for _ in 0..10 {
        h.seed_open(cat, at_hour(20));
    }
    let snapshot = h.snapshot(NOW);
    let proposed = snapshot.suggested_window.expect("tie must still propose");
    assert_eq!(proposed.start_minute, 8 * 60, "earlier hour wins on a tie");
}

#[test]
fn dismissed_hour_is_not_reproposed() {
    let h = Harness::new();
    h.enable_retention();
    let cat = h.seed_category("Tech");
    for _ in 0..15 {
        h.seed_open(cat, at_hour(20));
    }
    for _ in 0..5 {
        h.seed_open(cat, at_hour(9));
    }
    h.home().dismiss_suggested_window(20).unwrap();
    let snapshot = h.snapshot(NOW);
    let proposed = snapshot.suggested_window.expect("another hour still proposes");
    assert_eq!(proposed.start_minute, 9 * 60, "dismissed hour 20 must not be proposed");
}

#[test]
fn manual_window_wins_over_a_proposal() {
    let h = Harness::new();
    h.enable_retention();
    let cat = h.seed_category("Tech");
    for _ in 0..20 {
        h.seed_open(cat, at_hour(20));
    }
    h.home().set_window(Some(480), Some(600)).unwrap();
    let snapshot = h.snapshot(NOW);
    assert_eq!(
        snapshot.window.map(|w| w.endpoints()),
        Some((480, 600)),
        "the manual window must be reported, not the proposal"
    );
    // The proposal is still reported for display, but never applied.
    let proposed = snapshot.suggested_window.expect("proposal is still reported");
    assert_eq!(proposed.start_minute, 20 * 60);
}

#[test]
fn retention_disabled_proposes_nothing_and_records_nothing() {
    let h = Harness::new();
    // Retention stays OFF (the default).
    let cat = h.seed_category("Tech");
    // record_activity_if_enabled must be a no-op when disabled.
    let recorded = ClassifierStore::new(&h.conn)
        .record_activity_if_enabled(cat, "open")
        .unwrap();
    assert!(!recorded, "no activity row is written when retention is disabled");
    // Even with directly-seeded rows, the proposal is gated on retention.
    for _ in 0..20 {
        h.seed_open(cat, at_hour(20));
    }
    let snapshot = h.snapshot(NOW);
    assert_eq!(
        snapshot.suggested_window, None,
        "retention disabled -> no proposal even with rows present"
    );
}

#[test]
fn opens_outside_the_30_day_horizon_do_not_count() {
    let h = Harness::new();
    h.enable_retention();
    let cat = h.seed_category("Tech");
    // 19 recent + 10 stale (31 days old) = 19 within the horizon.
    for _ in 0..19 {
        h.seed_open(cat, at_hour(20));
    }
    for _ in 0..10 {
        h.seed_open(cat, at_hour(20) - 31 * 24 * 3600);
    }
    let snapshot = h.snapshot(NOW);
    assert_eq!(
        snapshot.suggested_window, None,
        "stale opens must not count toward the 20-open floor"
    );
}
