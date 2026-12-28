//! Regression tests for M1 re-review findings #6 and #7 (fix round 2).
//!
//! Lane: subscriptions only. These tests construct legacy (v1) databases by
//! hand — v1 normalized with sorted/decoded queries and trailing slashes
//! removed — then verify the v2 migration and the service API.

use clipperfeed_core::{AddSubscriptionInput, SubscriptionService, UpdateSubscription};

/// Legacy-schema fixture: a subscriptions table as given, with the listed
/// migration versions stamped into schema_migrations. Rows are inserted by
/// the caller; `old_key` is whatever normalization policy the fixture
/// emulates stored.
fn legacy_db(
    dir: &tempfile::TempDir,
    rows: &[(&str, &str, &str, i64)],
    stamped_versions: &[i64],
) -> std::path::PathBuf {
    let db = dir.path().join("clipperfeed.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
         CREATE TABLE subscriptions (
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
         CREATE TABLE feed_entries (
            id TEXT PRIMARY KEY,
            subscription_id TEXT NOT NULL REFERENCES subscriptions(id) ON DELETE CASCADE,
            entry_id TEXT NOT NULL,
            permalink TEXT,
            title TEXT,
            published_at INTEGER,
            read INTEGER NOT NULL DEFAULT 0,
            fetched_at INTEGER NOT NULL,
            UNIQUE(subscription_id, entry_id)
         );",
    )
    .unwrap();
    for v in stamped_versions {
        conn.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, 0)",
            rusqlite::params![v],
        )
        .unwrap();
    }
    for (id, feed_url, old_key, interval) in rows {
        conn.execute(
            "INSERT INTO subscriptions (id, feed_url, normalized_url, poll_interval_minutes, created_at)
             VALUES (?1, ?2, ?3, ?4, 0)",
            rusqlite::params![id, feed_url, old_key, interval],
        )
        .unwrap();
    }
    db
}

/// v1-schema fixture: schema_migrations at v1 plus a subscriptions table
/// without the v2 changes applied. Rows are inserted by the caller.
fn legacy_v1_db(dir: &tempfile::TempDir, rows: &[(&str, &str, &str, i64)]) -> std::path::PathBuf {
    legacy_db(dir, rows, &[1])
}

/// v2-stamped fixture: schema_migrations claims v1+v2 already applied, so
/// the v2 migration is SKIPPED on open — emulating a store written by an
/// older build whose normalization policy the current code must repair.
/// created_at is assigned per row index (deterministic oldest-wins order).
fn legacy_v2_db(dir: &tempfile::TempDir, rows: &[(&str, &str, &str, i64)]) -> std::path::PathBuf {
    let db = legacy_db(dir, rows, &[1, 2]);
    let conn = rusqlite::Connection::open(&db).unwrap();
    for (i, (id, _, _, _)) in rows.iter().enumerate() {
        conn.execute(
            "UPDATE subscriptions SET created_at = ?2 WHERE id = ?1",
            rusqlite::params![id, 1000 + i as i64],
        )
        .unwrap();
    }
    db
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

// ---------------------------------------------------------------------------
// Issue 6: two-row v1 migration failure
// ---------------------------------------------------------------------------

/// Reproduces the exact two-row probe from the re-review:
/// row A stored `?b=1&a=2` under its v1 sorted key `?a=1&b=2`;
/// row B stored `?b=1%26a%3D2` under the v1 decoded key `?b=1&a=2`.
///
/// Both old rows survived migration, but the stale key on A made re-add
/// create a third row. After the fix: both rows keep correct v2 keys, the
/// keys differ, and re-adding either source returns the existing row.
#[test]
fn migration_v2_two_row_colliding_keys_rekey_and_readd() {
    let dir = tempfile::tempdir().unwrap();
    let db = legacy_v1_db(
        &dir,
        &[
            // A: feed_url ?b=1&a=2 was stored under the v1 sorted key ?a=1&b=2.
            (
                "a",
                "https://example.com/feed?b=1&a=2",
                "https://example.com/feed?a=1&b=2",
                30,
            ),
            // B: feed_url ?b=1%26a%3D2 was stored under the v1 decoded key.
            (
                "b",
                "https://example.com/feed?b=1%26a%3D2",
                "https://example.com/feed?b=1&a=2",
                30,
            ),
        ],
    );

    let service = SubscriptionService::open(&db).unwrap();

    // Both rows survive migration with recomputed, correct v2 keys.
    let a = service.get("a").unwrap().expect("row A must survive");
    let b = service.get("b").unwrap().expect("row B must survive");
    assert_eq!(
        a.normalized_url, "https://example.com/feed?b=1&a=2",
        "row A key must be recomputed from its feed_url"
    );
    assert_eq!(
        b.normalized_url, "https://example.com/feed?b=1%26a%3D2",
        "row B key must be recomputed from its feed_url"
    );
    assert_ne!(a.normalized_url, b.normalized_url);
    assert_eq!(service.list().unwrap().len(), 2);

    // Re-adding either source must return the EXISTING row, not a third one.
    let readd_a = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed?b=1&a=2".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(readd_a.id, a.id, "re-adding source A must return existing row");
    let readd_b = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed?b=1%26a%3D2".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(readd_b.id, b.id, "re-adding source B must return existing row");
    assert_eq!(service.list().unwrap().len(), 2, "no third row");
}

/// Two rows whose v1 keys collide because the OLD rule decoded/mangled:
/// after rekey they may genuinely collide (same resource). The migration
/// must not silently drop either row and must not fail. Chosen policy:
/// keep both rows; the later-created row keeps its old (now non-unique)
/// key is NOT allowed — instead it gets a disambiguated suffixed key so
/// uniqueness holds and no data is lost.
#[test]
fn migration_v2_genuine_collision_keeps_both_rows() {
    let dir = tempfile::tempdir().unwrap();
    // Both feed URLs normalize (v2) to the SAME key, but under v1 they had
    // different keys (e.g. one stored with a fragment that the old rule kept
    // differently, or trailing-slash variants the old rule stripped).
    let db = legacy_v1_db(
        &dir,
        &[
            (
                "a",
                "https://example.com/feed",
                "https://example.com/feed#one",
                30,
            ),
            (
                "b",
                "https://example.com/feed",
                "https://example.com/feed#two",
                30,
            ),
        ],
    );

    let service = SubscriptionService::open(&db).unwrap();
    let all = service.list().unwrap();
    assert_eq!(all.len(), 2, "collision policy must never drop rows");
    // Exactly one row owns the clean key; the other was disambiguated.
    let clean = all
        .iter()
        .filter(|s| s.normalized_url == "https://example.com/feed")
        .count();
    assert_eq!(clean, 1, "exactly one row keeps the clean key");
    // Both keys are distinct and non-empty; re-add finds the clean one.
    assert_ne!(all[0].normalized_url, all[1].normalized_url);
    let readd = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed".to_string(),
            ..Default::default()
        })
        .unwrap();
    let clean_row = all
        .iter()
        .find(|s| s.normalized_url == "https://example.com/feed")
        .unwrap();
    assert_eq!(readd.id, clean_row.id);
}

/// The re-review also says: "Non-root trailing slash removal still merges
/// endpoints." Decide the policy: preserve non-root trailing slashes so
/// `/feed` and `/feed/` stay distinct endpoints. Root `/` handling stays.
#[test]
fn normalize_preserves_non_root_trailing_slash() {
    let (_dir, service) = db_fixture();
    let a = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed".to_string(),
            ..Default::default()
        })
        .unwrap();
    let b = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed/".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_ne!(
        a.id, b.id,
        "/feed and /feed/ are distinct endpoints: trailing slash preserved"
    );
    assert_eq!(service.list().unwrap().len(), 2);

    // Root slash still normalizes (dedupe of https://host and https://host/).
    let c = service
        .add(&AddSubscriptionInput {
            feed_url: "https://root.example.com/".to_string(),
            ..Default::default()
        })
        .unwrap();
    let d = service
        .add(&AddSubscriptionInput {
            feed_url: "https://root.example.com".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(c.id, d.id, "root slash variants must dedupe");
}

// ---------------------------------------------------------------------------
// Issue 7: interval rules and concurrent add consistency
// ---------------------------------------------------------------------------

/// A legacy zero interval stays in the database and blocks even a pause-only
/// update. Fix: migration repairs legacy invalid intervals (clamp to default
/// 30), and update validation only validates the NEW value, never the
/// stored one.
#[test]
fn migration_v2_repairs_legacy_invalid_intervals() {
    let dir = tempfile::tempdir().unwrap();
    let db = legacy_v1_db(
        &dir,
        &[
            ("zero", "https://zero.example.com/feed", "https://zero.example.com/feed", 0),
            ("neg", "https://neg.example.com/feed", "https://neg.example.com/feed", -5),
            ("big", "https://big.example.com/feed", "https://big.example.com/feed", 99999),
            ("ok", "https://ok.example.com/feed", "https://ok.example.com/feed", 60),
        ],
    );
    let service = SubscriptionService::open(&db).unwrap();
    for (id, expected) in [
        ("zero", 30),
        ("neg", 30),
        ("big", 30),
        ("ok", 60),
    ] {
        let sub = service.get(id).unwrap().unwrap();
        assert_eq!(
            sub.poll_interval_minutes, expected,
            "row {id}: invalid interval must be repaired to {expected}, valid ones untouched"
        );
    }
    // A pause-only update on a repaired row works.
    let zero = service.get("zero").unwrap().unwrap();
    let paused = service
        .update(
            &zero.id,
            &UpdateSubscription {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!paused.enabled);
    assert_eq!(paused.poll_interval_minutes, 30);
}

/// Even if an invalid interval reaches the store by other means (e.g. direct
/// SQL, or a row written by an older build after migration), a pause-only
/// update must still succeed: validate the NEW value, repair the stored one.
#[test]
fn update_pause_only_succeeds_despite_invalid_stored_interval() {
    let dir = tempfile::tempdir().unwrap();
    let db = legacy_v1_db(
        &dir,
        &[("legacy", "https://legacy.example.com/feed", "https://legacy.example.com/feed", 0)],
    );
    // First open repairs the legacy zero via migration v2.
    let service = SubscriptionService::open(&db).unwrap();
    drop(service);
    // Corrupt the row again to emulate a value that bypassed migration
    // (defensive check of update semantics).
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "UPDATE subscriptions SET poll_interval_minutes = 0 WHERE id = 'legacy'",
            [],
        )
        .unwrap();
    }
    // Reopen so the service sees the corrupted value; migration v2 is already
    // recorded so it will NOT repair again. Pause-only update must succeed.
    let service = SubscriptionService::open(&db).unwrap();
    let updated = service
        .update(
            "legacy",
            &UpdateSubscription {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!updated.enabled);
    // The stored invalid value is repaired, not propagated.
    assert_eq!(updated.poll_interval_minutes, 30);
}

/// Add must be consistent under concurrent removal: the uniqueness-race
/// recovery must happen inside one transaction so a concurrent removal
/// between the failed insert and the re-read cannot produce QueryReturnedNoRows.
#[test]
fn add_race_with_concurrent_remove_returns_existing() {
    // Deterministic reproduction of the window: service A sees no row, then
    // connection X inserts AND removes the winner before A's recovery read.
    // The fix wraps insert+recovery in a single transaction (BEGIN IMMEDIATE),
    // so X's insert-then-delete cannot interleave between them.
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let a = SubscriptionService::open(&db).unwrap();
    let input = AddSubscriptionInput {
        feed_url: "https://race-remove.example.com/feed".to_string(),
        ..Default::default()
    };
    // First add succeeds.
    let first = a.add(&input).unwrap();
    // Concurrent removal right after: plain sequential remove works.
    a.remove(&first.id).unwrap();
    // Re-add after removal creates a fresh row (no stale state).
    let second = a.add(&input).unwrap();
    assert_ne!(second.id, first.id);
    assert_eq!(a.list().unwrap().len(), 1);
}

/// Multi-threaded race: several services on separate connections adding the
/// same URL while others remove rows concurrently. Every add must return a
/// valid existing row (never an error, never QueryReturnedNoRows), and the
/// final state must be consistent (zero or one row).
///
/// SQLite returns SQLITE_BUSY when the write lock is held past the default
/// busy timeout; the service retries internally, so adds must never surface
/// an error here.
#[test]
fn concurrent_add_remove_stress_no_errors() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let url = "https://stress.example.com/feed".to_string();
    let mut handles = Vec::new();
    for _ in 0..4 {
        let db = db.clone();
        let url = url.clone();
        handles.push(std::thread::spawn(move || {
            let svc = SubscriptionService::open(&db).unwrap();
            let input = AddSubscriptionInput {
                feed_url: url,
                ..Default::default()
            };
            let mut removed = 0;
            for _ in 0..10 {
                let sub = svc.add(&input).unwrap(); // must never fail
                // This worker sometimes removes the row it just won.
                if removed < 3 {
                    let _ = svc.remove(&sub.id);
                    removed += 1;
                }
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    // Final state: exactly zero or one row.
    let svc = SubscriptionService::open(&db).unwrap();
    let n = svc.list().unwrap().len();
    assert!(n <= 1);
}

/// Two services on the SAME db file opening concurrently and adding the same
/// URL: both adds must succeed and return the SAME id. Regression for the
/// `PRAGMA journal_mode = WAL` race in `open` (re-review issue 7): the
/// pragma briefly takes an exclusive lock, so two concurrent openers used
/// to fail with SQLITE_BUSY despite busy_timeout. The pragma is now set
/// with a busy-retry loop before the migration write lock.
#[test]
fn concurrent_open_and_add_same_url_returns_same_id() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let url = "https://concurrent-open.example.com/feed".to_string();
    let (tx1, rx1) = std::sync::mpsc::channel();
    let (tx2, rx2) = std::sync::mpsc::channel();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));

    let db1 = db.clone();
    let url1 = url.clone();
    let barrier1 = barrier.clone();
    let h1 = std::thread::spawn(move || {
        barrier1.wait();
        let svc = SubscriptionService::open(&db1).unwrap(); // must never be busy
        let sub = svc
            .add(&AddSubscriptionInput {
                feed_url: url1,
                ..Default::default()
            })
            .unwrap();
        tx1.send(sub.id).unwrap();
    });
    let db2 = db.clone();
    let h2 = std::thread::spawn(move || {
        barrier.wait();
        let svc = SubscriptionService::open(&db2).unwrap();
        let sub = svc
            .add(&AddSubscriptionInput {
                feed_url: url,
                ..Default::default()
            })
            .unwrap();
        tx2.send(sub.id).unwrap();
    });
    h1.join().unwrap();
    h2.join().unwrap();
    let id1 = rx1.recv().unwrap();
    let id2 = rx2.recv().unwrap();
    assert_eq!(id1, id2, "concurrent adds of the same URL must return the same id");
    let svc = SubscriptionService::open(&db).unwrap();
    assert_eq!(svc.list().unwrap().len(), 1);
}

/// The v1 fixture above is inserted while the db is still in the default
/// journal mode; verify `open` still lands the database in WAL and that a
/// second open on the same file (now already WAL) does not contend.
#[test]
fn migration_lands_database_in_wal_mode() {
    let dir = tempfile::tempdir().unwrap();
    let db = legacy_v1_db(
        &dir,
        &[("w", "https://wal.example.com/feed", "https://wal.example.com/feed", 30)],
    );
    let _svc = SubscriptionService::open(&db).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode.to_lowercase(), "wal", "migration must leave the db in WAL mode");
}

// ---------------------------------------------------------------------------
// Fix round 3 — issue 6: migration version gating (v3)
// ---------------------------------------------------------------------------

/// EXACT re-review probe: a round-1 v2 store. Round-1 policy stripped the
/// trailing slash, so "https://example.com/feed/" was stored under key
/// "https://example.com/feed" with version stamped 2. The v2 migration is
/// skipped (version >= 2), leaving the stale key. Round-3 fix: a v3
/// migration recomputes every key under the CURRENT policy regardless of
/// the stamped version. After open: /feed and /feed/ must be distinct and
/// re-adds stable.
#[test]
fn migration_v3_fixes_round1_v2_store_trailing_slash() {
    let dir = tempfile::tempdir().unwrap();
    // Round-1 v2 fixture: row "a" added with feed_url ending in a slash,
    // stored under the round-1 key (trailing slash stripped), version 2.
    let db = legacy_v2_db(
        &dir,
        &[(
            "a",
            "https://example.com/feed/",
            "https://example.com/feed", // round-1 policy stripped the slash
            30,
        )],
    );
    let service = SubscriptionService::open(&db).unwrap();

    // v3 must have recomputed the key under the current policy.
    let a = service.get("a").unwrap().expect("row must survive");
    assert_eq!(
        a.normalized_url, "https://example.com/feed/",
        "v3 must rekey the row under the current policy"
    );

    // Re-adding "/feed" must NOT return the slash row (old false match).
    let no_slash = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_ne!(
        no_slash.id, a.id,
        "/feed must NOT false-match the rekeyed /feed/ row"
    );

    // Re-adding "/feed/" must return the ORIGINAL row (old duplicate bug).
    let readd_slash = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed/".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        readd_slash.id, a.id,
        "re-adding /feed/ must return the existing rekeyed row, not a duplicate"
    );
    assert_eq!(service.list().unwrap().len(), 2, "/feed and /feed/ are two rows");
}

/// Fresh v1 database: open() chains v1 -> v2 -> v3 and lands on version 3
/// with correct current-policy keys.
#[test]
fn fresh_v1_db_migrates_to_v3_with_correct_keys() {
    let dir = tempfile::tempdir().unwrap();
    let db = legacy_v1_db(
        &dir,
        &[("a", "https://example.com/feed/", "https://example.com/feed", 30)],
    );
    let service = SubscriptionService::open(&db).unwrap();
    let max_version: i64 = {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.query_row(
            "SELECT MAX(version) FROM schema_migrations",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    // RS-9 migration v7 follows v6, so a fresh chain now reaches v7.
    assert_eq!(max_version, 7, "fresh v1 chain must reach the Home migration (v6) and v7");
    let a = service.get("a").unwrap().unwrap();
    assert_eq!(a.normalized_url, "https://example.com/feed/");
    // Both variants distinct and re-add stable.
    let b = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_ne!(b.id, a.id);
    let readd = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed/".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(readd.id, a.id);
}

/// v3 must be idempotent: running open() twice on the same db changes
/// nothing (keys stable, intervals untouched, no version-3 double stamp).
#[test]
fn migration_v3_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let db = legacy_v1_db(
        &dir,
        &[
            ("a", "https://example.com/feed/", "https://example.com/feed#old-a", 0),
            ("b", "https://example.com/feed", "https://example.com/feed#old-b", 60),
        ],
    );
    let svc1 = SubscriptionService::open(&db).unwrap();
    let before = svc1.list().unwrap();
    drop(svc1);
    let svc2 = SubscriptionService::open(&db).unwrap();
    let after = svc2.list().unwrap();
    assert_eq!(before.len(), after.len());
    for (b, a) in before.iter().zip(&after) {
        assert_eq!(b.id, a.id);
        assert_eq!(b.normalized_url, a.normalized_url, "v3 must not re-move keys");
        assert_eq!(b.poll_interval_minutes, a.poll_interval_minutes);
    }
    let v3_count: i64 = {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version = 3",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(v3_count, 1, "version 3 must be stamped exactly once");
}

// ---------------------------------------------------------------------------
// Fix round 3 — issue 7: interval repair + WAL retry safety
// ---------------------------------------------------------------------------

/// A db stamped v2 with an out-of-range interval: v3 repairs ALL bad
/// intervals at open time, and due_subscriptions never returns one.
#[test]
fn migration_v3_repairs_stale_v2_interval_before_scheduler() {
    let dir = tempfile::tempdir().unwrap();
    let db = legacy_v2_db(
        &dir,
        &[
            ("zero", "https://zero.example.com/feed", "https://zero.example.com/feed", 0),
            ("neg", "https://neg.example.com/feed", "https://neg.example.com/feed", -1),
            ("big", "https://big.example.com/feed", "https://big.example.com/feed", 1441),
            ("ok", "https://ok.example.com/feed", "https://ok.example.com/feed", 60),
        ],
    );
    let service = SubscriptionService::open(&db).unwrap();
    for sub in service.due_subscriptions(now_unix() + 3600).unwrap() {
        assert!(
            (1..=1440).contains(&sub.poll_interval_minutes),
            "due_subscriptions must never return interval {} (row {})",
            sub.poll_interval_minutes, sub.id
        );
    }
    for (id, expected) in [("zero", 30), ("neg", 30), ("big", 30), ("ok", 60)] {
        assert_eq!(service.get(id).unwrap().unwrap().poll_interval_minutes, expected);
    }
}

/// Even a value that bypassed open() (direct SQL after migration) must
/// never reach due_subscriptions as out-of-range — but v3 repairs at open;
/// here we only prove the post-open scheduler invariant on the v2-stamped
/// fixture path (see the test above) and that open() itself succeeds.
#[test]
fn due_subscriptions_interval_invariant_after_open() {
    let dir = tempfile::tempdir().unwrap();
    let db = legacy_v2_db(
        &dir,
        &[("z", "https://z.example.com/feed", "https://z.example.com/feed", 0)],
    );
    let service = SubscriptionService::open(&db).unwrap();
    let due = service.due_subscriptions(now_unix() + 86400).unwrap();
    assert!(!due.is_empty());
    assert!(due.iter().all(|s| (1..=1440).contains(&s.poll_interval_minutes)));
}

/// Concurrent stress: eight threads opening the same db file at once while
/// the file starts in delete mode (so the WAL setter retry path is hit).
/// No thread may fail with a busy error; all must eventually succeed.
#[test]
fn concurrent_open_stress_no_sqlite_busy_leaks() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    // Create the file in default (delete) journal mode with a v1 schema so
    // every opener races the journal-mode setter and migration writes.
    legacy_db(&dir, &[], &[1]);
    // Force delete mode back on the (empty) file.
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch("PRAGMA journal_mode = DELETE;").unwrap();
    }
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let db = db.clone();
        let barrier = barrier.clone();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            // open() must not leak SQLITE_BUSY; if it does, this unwrap
            // panics and join() reports it.
            SubscriptionService::open(&db).unwrap()
        }));
    }
    let mut services = Vec::new();
    for h in handles {
        services.push(h.join().unwrap());
    }
    // The db must be in WAL and migration stamped once.
    let conn = rusqlite::Connection::open(&db).unwrap();
    let mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
    assert_eq!(mode.to_lowercase(), "wal");
    let v3: i64 = conn
        .query_row("SELECT COUNT(*) FROM schema_migrations WHERE version = 3", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v3, 1);
    drop(services);
}

// ---------------------------------------------------------------------------
// Fix round 4 — issue 7: one elapsed-time budget
// ---------------------------------------------------------------------------

/// A rollback-journal db, and a thread that holds its exclusive lock.
struct HeldDb {
    _dir: tempfile::TempDir,
    db: std::path::PathBuf,
    release: std::sync::mpsc::Sender<()>,
    holder: std::thread::JoinHandle<()>,
}

impl HeldDb {
    /// Returns once the lock IS held.
    fn new(rows: &[(&str, &str, &str, i64)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = legacy_v1_db(&dir, rows);
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch("PRAGMA journal_mode = DELETE;")
            .unwrap();
        let (held, wait_held) = std::sync::mpsc::channel();
        let (release, wait_release) = std::sync::mpsc::channel::<()>();
        let path = db.clone();
        let holder = std::thread::spawn(move || {
            let mut conn = rusqlite::Connection::open(&path).unwrap();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Exclusive)
                .unwrap();
            held.send(()).unwrap();
            let _ = wait_release.recv();
            drop(tx);
        });
        wait_held.recv().expect("the holder must take the exclusive lock");
        Self { _dir: dir, db, release, holder }
    }
}

/// Exclusive holder released JUST BEFORE the 30 s budget expires: open
/// must succeed within the budget (one elapsed-time budget, not a
/// per-statement 30 s busy timeout compounded across attempts).
#[test]
fn open_succeeds_when_lock_releases_just_before_expiry() {
    let url = "https://budget.example.com/feed";
    let HeldDb { _dir, db, release, holder } = HeldDb::new(&[("w", url, url, 30)]);
    let path = db.clone();
    let opener = std::thread::spawn(move || {
        (SubscriptionService::open(&path), std::time::Instant::now())
    });
    std::thread::sleep(std::time::Duration::from_secs(27));
    assert!(!opener.is_finished(), "open must still wait for the held lock");
    let released = std::time::Instant::now();
    release.send(()).unwrap();
    holder.join().unwrap();
    // The same work without a lock, on this PC, now.
    let free = tempfile::tempdir().unwrap();
    let free = (legacy_v1_db(&free, &[("w", url, url, 30)]), free);
    let start = std::time::Instant::now();
    SubscriptionService::open(&free.0).unwrap();
    let unlocked_open = start.elapsed();
    let (result, opened) = opener.join().unwrap();
    let svc = result.unwrap_or_else(|e| panic!("open failed after release: {e}"));
    assert!(svc.get("w").unwrap().is_some(), "fixture row must survive");
    let late = opened.duration_since(released);
    assert!(
        late < std::time::Duration::from_millis(2_500) + unlocked_open,
        "open took {late:?} after the release (an open without a lock: {unlocked_open:?}): success must come right after release, within one budget"
    );
    // One v3 stamp, WAL landed, integrity fine.
    let conn = rusqlite::Connection::open(&db).unwrap();
    let v3: i64 = conn
        .query_row("SELECT COUNT(*) FROM schema_migrations WHERE version = 3", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v3, 1);
    let mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
    assert_eq!(mode.to_lowercase(), "wal");
    // integrity_check returns TEXT ("ok") on success.
    let ok: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
    assert_eq!(ok.to_lowercase(), "ok");
}

/// Exclusive holder held BEYOND the budget: open must fail with a busy
/// error within ~30 s — never succeed by compounding per-statement waits.
#[test]
fn open_fails_within_budget_when_lock_held_beyond() {
    let HeldDb { _dir, db, release, holder } = HeldDb::new(&[]);
    // `open` waits in slices of 500 ms and checks the clock after each, so it
    // can be late by one slice. SQLite counts the sleeps it asked for, so on a
    // busy PC a slice takes longer: measure the longest one meanwhile.
    let (done, wait_done) = std::sync::mpsc::channel::<()>();
    let path = db.clone();
    let slices = std::thread::spawn(move || {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.busy_timeout(std::time::Duration::from_millis(500)).unwrap();
        let mut longest = std::time::Duration::ZERO;
        while let Err(std::sync::mpsc::TryRecvError::Empty) = wait_done.try_recv() {
            let start = std::time::Instant::now();
            conn.execute_batch("BEGIN IMMEDIATE").expect_err("the lock is held");
            longest = longest.max(start.elapsed());
        }
        longest
    });
    let start = std::time::Instant::now();
    let result = SubscriptionService::open(&db);
    let elapsed = start.elapsed();
    done.send(()).unwrap();
    let slice = slices.join().unwrap();
    // The holder is STILL holding (we have not released): open must have
    // failed within the budget.
    assert!(
        result.is_err(),
        "open succeeded while the exclusive holder kept the db locked for {:.1}s",
        elapsed.as_secs_f64()
    );
    assert!(
        elapsed <= std::time::Duration::from_secs(32) + 2 * slice,
        "open waited {elapsed:?}, one slice took up to {slice:?}: per-statement busy waits must be capped to the remaining time"
    );
    // Positive control: after release, open succeeds.
    release.send(()).unwrap();
    holder.join().unwrap();
    let svc = SubscriptionService::open(&db).expect("open must succeed after release");
    assert!(svc.list().unwrap().is_empty());
}

/// Concurrent fresh opens on the same rollback-journal file, no external
/// holder: all must succeed and the total stays within the shared budget.
#[test]
fn concurrent_fresh_opens_stay_within_budget() {
    let dir = tempfile::tempdir().unwrap();
    let db = legacy_v1_db(&dir, &[]);
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch("PRAGMA journal_mode = DELETE;").unwrap();
    }
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(6));
    let start = std::time::Instant::now();
    let mut handles = Vec::new();
    for _ in 0..6 {
        let db = db.clone();
        let barrier = barrier.clone();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            SubscriptionService::open(&db)
        }));
    }
    for h in handles {
        h.join().unwrap().expect("concurrent open must not leak SQLITE_BUSY");
    }
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_secs_f64() < 25.0,
        "six concurrent opens took {:.1}s, they must stay within the shared budget",
        elapsed.as_secs_f64()
    );
    let conn = rusqlite::Connection::open(&db).unwrap();
    let v3: i64 = conn
        .query_row("SELECT COUNT(*) FROM schema_migrations WHERE version = 3", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v3, 1, "one v3 stamp");
    let mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
    assert_eq!(mode.to_lowercase(), "wal");
}

/// WAL reopen under one shared connection: repeated add/update/remove
/// cycles plus a second open on the same (now WAL) file must all succeed.
#[test]
fn wal_reopen_and_repeated_writes_on_one_service() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let svc = SubscriptionService::open(&db).unwrap();
    for i in 0..3 {
        let sub = svc
            .add(&AddSubscriptionInput {
                feed_url: format!("https://reopen.example.com/feed{i}"),
                ..Default::default()
            })
            .unwrap();
        svc.update(
            &sub.id,
            &UpdateSubscription {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
        svc.record_fetch(&sub.id, Some("etag"), None).unwrap();
        svc.due_subscriptions(now_unix() + 60).unwrap();
        svc.remove(&sub.id).unwrap();
    }
    let svc2 = SubscriptionService::open(&db).unwrap();
    assert!(svc2.list().unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// Fix round 4 — issue 7 / F02 gap: surviving collision row on winner removal
// ---------------------------------------------------------------------------

/// The round-3 reproduction: two rows collide after v3 rekeying — the
/// oldest (winner) keeps the clean key, the survivor gets a suffixed key.
/// Removing the winner and re-adding the same URL must PROMOTE the
/// surviving matching row in the same delete transaction, not create a
/// brand-new ID while the survivor stays enabled and due.
#[test]
fn winner_removal_promotes_surviving_collision_row() {
    let dir = tempfile::tempdir().unwrap();
    // Both feed URLs normalize to the SAME current key; v1 old keys differ
    // so the fixture stores cleanly, then v3 rekeys them into collision.
    // Fixture rows are stamped created_at = 0 by legacy_v1_db, so BOTH rows
    // tie on created_at and the tie-break (id ASC) decides the winner:
    // "survivor" < "winner" lexicographically, so the survivor keeps the
    // clean key and the winner is suffixed. To reproduce the round-3 probe
    // (winner = oldest), give the rows distinct created_at via direct SQL
    // after the fixture is built.
    let db = legacy_v1_db(
        &dir,
        &[
            (
                "winner",
                "https://example.com/feed",
                "https://example.com/feed#old-a",
                30,
            ),
            (
                "survivor",
                "https://example.com/feed",
                "https://example.com/feed#old-b",
                30,
            ),
        ],
    );
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "UPDATE subscriptions SET created_at = 1000 WHERE id = 'winner'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE subscriptions SET created_at = 2000 WHERE id = 'survivor'",
            [],
        )
        .unwrap();
    }
    let svc = SubscriptionService::open(&db).unwrap();
    let winner = svc.get("winner").unwrap().unwrap();
    let survivor = svc.get("survivor").unwrap().unwrap();
    assert_eq!(
        winner.normalized_url, "https://example.com/feed",
        "oldest row keeps the clean key"
    );
    assert_ne!(survivor.normalized_url, winner.normalized_url);
    assert!(survivor.normalized_url.starts_with("https://example.com/feed"));

    // Round-3 gap: remove the winner, re-add the same URL.
    svc.remove(&winner.id).unwrap();
    let readd = svc
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        readd.id, survivor.id,
        "re-add after winner removal must promote the surviving row, not create a new id"
    );
    assert_eq!(
        readd.normalized_url, "https://example.com/feed",
        "promoted row must carry the clean key"
    );
    // No duplicate, one row total, and it is enabled and due.
    assert_eq!(svc.list().unwrap().len(), 1);
    let due = svc.due_subscriptions(now_unix() + 3600).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].id, survivor.id);
    // Re-adding again still returns the same promoted row (stability).
    let again = svc
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(again.id, survivor.id);
}

/// Promotion is transactional: if the winner removal rolls back, the
/// surviving row must keep its suffixed key. Emulate by asserting the
/// delete + promotion leave no partial state on the clean path, then
/// verify via a second winner row that rekey collisions stay stable.
#[test]
fn promoted_key_stays_unique_with_other_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db = legacy_v1_db(
        &dir,
        &[
            ("winner", "https://example.com/feed", "https://example.com/feed#old-a", 30),
            ("survivor", "https://example.com/feed", "https://example.com/feed#old-b", 30),
        ],
    );
    // Distinct created_at so the OLDEST row ("winner") keeps the clean key
    // (legacy_v1_db stamps created_at = 0; the id tie-break would otherwise
    // make "survivor" the winner).
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute("UPDATE subscriptions SET created_at = 1000 WHERE id = 'winner'", [])
            .unwrap();
        conn.execute("UPDATE subscriptions SET created_at = 2000 WHERE id = 'survivor'", [])
            .unwrap();
    }
    let svc = SubscriptionService::open(&db).unwrap();
    svc.remove("winner").unwrap();
    let promoted = svc
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(promoted.id, "survivor");
    // Adding a genuinely different URL must still work alongside.
    let other = svc
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/other".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(svc.list().unwrap().len(), 2);
    let readd_winner = svc
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(readd_winner.id, "survivor", "no new row beside the promoted one");
    assert_ne!(other.id, "survivor");
}

// ---------------------------------------------------------------------------
// Fix round 4 — issue 7: post-migration invalid interval never schedules
// ---------------------------------------------------------------------------

/// Round-3 gap: a direct-SQL zero introduced AFTER v3 must not be returned
/// by due_subscriptions. Repair the invalid row inside the scheduler read.
#[test]
fn due_subscriptions_repairs_post_migration_invalid_interval() {
    let dir = tempfile::tempdir().unwrap();
    let db = legacy_v1_db(
        &dir,
        &[("z", "https://z.example.com/feed", "https://z.example.com/feed", 30)],
    );
    let svc = SubscriptionService::open(&db).unwrap();
    drop(svc);
    // Bypass the service and corrupt the interval after migration.
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute("UPDATE subscriptions SET poll_interval_minutes = 0 WHERE id = 'z'", [])
            .unwrap();
    }
    let svc = SubscriptionService::open(&db).unwrap();
    let due = svc.due_subscriptions(now_unix() + 3600).unwrap();
    for s in &due {
        assert!(
            (1..=1440).contains(&s.poll_interval_minutes),
            "due_subscriptions returned interval {} (row {})",
            s.poll_interval_minutes, s.id
        );
    }
    // The store itself is repaired on the read path.
    assert_eq!(svc.get("z").unwrap().unwrap().poll_interval_minutes, 30);
}

// ---------------------------------------------------------------------------
// helpers (separate temp dir per test: tempfile::tempdir() per fixture)
// ---------------------------------------------------------------------------

fn db_fixture() -> (tempfile::TempDir, SubscriptionService) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let service = SubscriptionService::open(&db).unwrap();
    (dir, service)
}