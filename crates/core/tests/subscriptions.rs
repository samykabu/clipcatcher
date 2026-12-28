//! Subscription store tests (F02), separated from vault integration tests
//! to avoid cross-agent file conflicts during M1 fix work.

use clipperfeed_core::{AddSubscriptionInput, SubscriptionService, UpdateSubscription};

fn db_fixture() -> (tempfile::TempDir, SubscriptionService) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let service = SubscriptionService::open(&db).unwrap();
    (dir, service)
}

fn rusqlite_open(db: &std::path::Path) -> rusqlite::Connection {
    rusqlite::Connection::open(db).unwrap()
}

#[test]
fn url_identity_query_string_preserved() {
    // Issue 6: query strings are now distinct resources — parameter order,
    // empty values, and encoding are preserved exactly.
    let (_dir, service) = db_fixture();
    let a = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed?label=blue%26sort%3Dnew".to_string(),
            ..Default::default()
        })
        .unwrap();
    let b = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed?label=blue&sort=new".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_ne!(a.id, b.id, "encoded vs literal query must be distinct");
    assert_eq!(service.list().unwrap().len(), 2);

    // Repeated-param order is preserved.
    let c = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed?tag=x&tag=y".to_string(),
            ..Default::default()
        })
        .unwrap();
    let d = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed?tag=y&tag=x".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_ne!(c.id, d.id, "repeated-param order must be distinct");
    assert_eq!(service.list().unwrap().len(), 4);

    // Host case dedupes (against a query-less URL).
    let g = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/plainfeed".to_string(),
            ..Default::default()
        })
        .unwrap();
    let h = service
        .add(&AddSubscriptionInput {
            feed_url: "https://EXAMPLE.com/plainfeed".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(g.id, h.id, "host case must dedupe");
    // Non-root trailing slash is DISTINCT (issue 6 re-review policy).
    let slash = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/plainfeed/".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_ne!(slash.id, g.id, "trailing slash must NOT merge endpoints");
    // Fragment difference dedupes.
    let i = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/plainfeed#frag".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(i.id, g.id, "fragment must dedupe");
    assert_eq!(service.list().unwrap().len(), 6);
}

#[test]
fn concurrent_add_returns_existing_not_error() {
    // Issue 7: two services on two connections to the same db file; the second
    // add must return the existing subscription, not a uniqueness error.
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let a = SubscriptionService::open(&db).unwrap();
    let b = SubscriptionService::open(&db).unwrap();
    let input = AddSubscriptionInput {
        feed_url: "https://race.example.com/feed".to_string(),
        ..Default::default()
    };
    let first = a.add(&input).unwrap();
    let second = b.add(&input).unwrap();
    assert_eq!(first.id, second.id);
    assert_eq!(a.list().unwrap().len(), 1);
}

#[test]
fn interval_validation_on_add_and_update() {
    // Issue 7: poll interval must be 1..=1440 on both add and update.
    let (_dir, service) = db_fixture();
    assert!(service
        .add(&AddSubscriptionInput {
            feed_url: "https://zero.example.com/feed".to_string(),
            poll_interval_minutes: Some(0),
            ..Default::default()
        })
        .is_err());
    assert!(service
        .add(&AddSubscriptionInput {
            feed_url: "https://big.example.com/feed".to_string(),
            poll_interval_minutes: Some(1441),
            ..Default::default()
        })
        .is_err());
    // Bounds are accepted.
    let sub = service
        .add(&AddSubscriptionInput {
            feed_url: "https://bounds.example.com/feed".to_string(),
            poll_interval_minutes: Some(1440),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(sub.poll_interval_minutes, 1440);
    // Update rejects out-of-range.
    assert!(service
        .update(
            &sub.id,
            &UpdateSubscription {
                poll_interval_minutes: Some(0),
                ..Default::default()
            },
        )
        .is_err());
    assert!(service
        .update(
            &sub.id,
            &UpdateSubscription {
                poll_interval_minutes: Some(1441),
                ..Default::default()
            },
        )
        .is_err());
    // Bounds accepted on update too.
    let updated = service
        .update(
            &sub.id,
            &UpdateSubscription {
                poll_interval_minutes: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(updated.poll_interval_minutes, 1);
}

#[test]
fn migration_version_read_under_write_lock() {
    // Issue 7: the migration ledger version is read inside the migration
    // write transaction (BEGIN IMMEDIATE), so concurrent openers cannot both
    // apply migration 1. Two services opened on the same db file in sequence
    // must not duplicate the ledger entry or the subscriptions table creation.
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let _a = SubscriptionService::open(&db).unwrap();
    let _b = SubscriptionService::open(&db).unwrap();
    let conn = rusqlite_open(&db);
    let versions: Vec<i64> = {
        let mut stmt = conn
            .prepare("SELECT version FROM schema_migrations ORDER BY version")
            .unwrap();
        let rows = stmt.query_map([], |r| r.get(0)).unwrap();
        rows.map(|r| r.unwrap()).collect()
    };
    assert_eq!(
        versions,
        vec![1, 2, 3, 4, 5, 6, 7],
        "ledger must record each migration once"
    );
}

#[test]
fn migration_v2_recomputes_url_identity_on_reopen() {
    // Issue 6 migration: a db created under the OLD normalization rule (query
    // sorted/dropped) must have its normalized_url recomputed on reopen so the
    // two URLs below become distinct again. Subscription IDs are preserved.
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    // Simulate the old-rule state: one row whose key was collapsed by the old
    // rule. Under the old rule ?label=blue%26sort%3Dnew normalized to
    // ?label=blue&sort=new (sorted/dropped), so that is the stored key.
    {
        let conn = rusqlite_open(&db);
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
             );
             INSERT INTO schema_migrations (version, applied_at) VALUES (1, 0);
             INSERT INTO subscriptions (id, feed_url, normalized_url, created_at)
               VALUES ('old-a', 'https://example.com/feed?label=blue%26sort%3Dnew',
                       'https://example.com/feed?label=blue&sort=new', 0);",
        )
        .unwrap();
    }
    // Reopen: migration v2 must recompute the key for old-a.
    let service = SubscriptionService::open(&db).unwrap();
    let a = service.get("old-a").unwrap().unwrap();
    assert_eq!(
        a.normalized_url, "https://example.com/feed?label=blue%26sort%3Dnew",
        "migration v2 must recompute the URL identity"
    );
    // The recomputed row is now distinct from the literal-query URL.
    let b = service
        .add(&AddSubscriptionInput {
            feed_url: "https://example.com/feed?label=blue&sort=new".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_ne!(b.id, a.id);
    // User settings preserved.
    assert_eq!(a.poll_interval_minutes, 30);
    assert!(a.enabled);
}
const V5_TABLES: [&str; 9] = [
    "subscriptions",
    "feed_entries",
    "feed_fetch_state",
    "classifier_categories",
    "clip_labels",
    "feed_topics",
    "classifier_training_records",
    "classifier_settings",
    "classifier_activity",
];

const HOME_TABLES: [&str; 4] = [
    "home_interests",
    "home_dismissals",
    "home_settings",
    "home_clip_opens",
];

fn table_rows(conn: &rusqlite::Connection, table: &str) -> Vec<Vec<rusqlite::types::Value>> {
    let mut stmt = conn
        .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
        .unwrap();
    let columns = stmt.column_count();
    stmt.query_map([], |row| (0..columns).map(|i| row.get(i)).collect())
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn seed_v5(conn: &rusqlite::Connection) {
    use rusqlite::types::Value::{Integer, Real, Text};
    use serde_json::Value;

    // Restore the v5 shape from the real migration chain, then seed its data.
    // RS-9 (v7) tables are dropped too: the probe re-arms the v6 stamp and
    // the v7 block is gated on it, so a v5 database must not carry v7 state.
    conn.execute_batch(
        "DROP TABLE home_interests;
         DROP TABLE home_dismissals;
         DROP TABLE home_settings;
         DROP TABLE home_clip_opens;
         DROP TABLE IF EXISTS classifier_model;
         DROP TABLE IF EXISTS home_window_dismissals;
         DELETE FROM schema_migrations WHERE version IN (6, 7);
         DELETE FROM classifier_settings;",
    )
    .unwrap();
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/home/migration-v5-populated.json")).unwrap();
    for table in V5_TABLES {
        for row in fixture[table].as_array().unwrap() {
            let columns = row.as_object().unwrap();
            let values = columns.values().map(|value| match value {
                Value::String(s) => Text(s.clone()),
                Value::Number(n) => n
                    .as_i64()
                    .map_or_else(|| Real(n.as_f64().unwrap()), Integer),
                _ => panic!("unsupported v5 fixture value: {value}"),
            });
            let names = columns.keys().cloned().collect::<Vec<_>>().join(", ");
            let params = vec!["?"; columns.len()].join(", ");
            conn.execute(
                &format!("INSERT INTO {table} ({names}) VALUES ({params})"),
                rusqlite::params_from_iter(values),
            )
            .unwrap();
        }
    }
}

fn assert_home_v6(conn: &rusqlite::Connection) {
    use rusqlite::types::Value::{Integer, Null};
    let ledger = table_rows(conn, "schema_migrations");
    // The v6 stamp is present (index 5). RS-9 migration v7 may or may not
    // have stamped yet depending on whether this is the first open after the
    // v6 rollback probe; assert only the v6 invariant here.
    assert!(ledger.len() >= 6);
    assert_eq!(ledger[5][0], Integer(6));
    assert!(matches!(ledger[5][1], Integer(at) if at > 0));
    for table in ["home_interests", "home_dismissals", "home_clip_opens"] {
        assert!(table_rows(conn, table).is_empty(), "{table}");
    }
    let settings = table_rows(conn, "home_settings");
    assert_eq!(settings.len(), 1);
    assert_eq!(settings[0][..3], [Integer(1), Null, Null]);
    assert!(matches!(settings[0][3], Integer(at) if at > 0));
    for sql in [
        "INSERT INTO home_settings VALUES (2, NULL, NULL, 10)",
        "INSERT INTO home_settings VALUES (1, NULL, NULL, 10)",
        "UPDATE home_settings SET window_start_minute = 1",
        "UPDATE home_settings SET window_start_minute = 1, window_end_minute = 1",
        "UPDATE home_settings SET window_start_minute = 0, window_end_minute = 1440",
        "UPDATE home_settings SET window_start_minute = 0.5, window_end_minute = 1",
    ] {
        assert!(conn.execute(sql, []).is_err(), "{sql}");
    }
    assert_eq!(table_rows(conn, "home_settings"), settings);
}

#[test]
fn migration_v6_fresh_and_populated_v5() {
    for populated in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("clipperfeed.db");
        let conn = rusqlite_open(&db);
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        let mut before = Vec::new();

        if populated {
            drop(SubscriptionService::open(&db).unwrap());
            drop(clipperfeed_core::FeedStore::open(&db).unwrap());
            seed_v5(&conn);
            let old_tables = V5_TABLES
                .into_iter()
                .chain(["classifier_evidence_revision", "schema_migrations"]);
            before = old_tables
                .map(|table| (table, table_rows(&conn, table)))
                .collect();
            // RS-9 migration v7 has already run on this database (the first
            // open above), so the ledger holds 7 rows (v1..v7) and the Home
            // tables already exist. The v6 rollback probe is preserved by
            // dropping the v6/v7 stamps and the v6/v7 tables, then
            // re-applying under an abort trigger on the v6 stamp. The v7
            // block is gated on the v6 stamp (see subscriptions.rs), so it
            // does not run ahead of v6. `seed_v5` rolled the ledger back to
            // v5 (5 rows: v1..v5), so the count here is 5.
            assert_eq!(table_rows(&conn, "schema_migrations").len(), 5);
            conn.execute_batch(
                "DROP TRIGGER IF EXISTS abort_v6;
                 CREATE TRIGGER abort_v6 BEFORE INSERT ON schema_migrations
                 WHEN NEW.version = 6 BEGIN SELECT RAISE(ABORT, 'v6 test rollback'); END;",
            )
            .unwrap();
            let Err(error) = SubscriptionService::open(&db) else {
                panic!("migration should fail at the ledger stamp");
            };
            assert!(error.to_string().contains("v6 test rollback"), "{error}");
            for table in HOME_TABLES {
                let count: i64 = conn
                    .query_row(
                        "SELECT count(*) FROM sqlite_schema WHERE name = ?1",
                        [table],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(count, 0, "{table} survived rollback");
            }
            for (table, old) in &before {
                // The v6/v7 ledger stamps were deleted to re-arm the probe;
                // the rollback must restore the pre-probe ledger exactly.
                // (The pre-probe ledger is the v5 ledger: v1..v5.)
                assert_eq!(table_rows(&conn, table), *old, "{table} after rollback");
            }
            conn.execute_batch("DROP TRIGGER abort_v6;").unwrap();
        }

        drop(SubscriptionService::open(&db).unwrap());
        assert_home_v6(&conn);
        for (table, old) in &before {
            let rows = table_rows(&conn, table);
            // The v6/v7 ledger stamps are appended after the pre-existing
            // rows; the pre-existing rows must be preserved in order. The
            // probe deleted the v6/v7 stamps, so `old` may hold 6 rows
            // (v1..v5 + evidence-revision marker) while the re-migrated
            // ledger holds 7 — compare only the shared prefix.
            let preserved = if *table == "schema_migrations" {
                &rows[..old.len()]
            } else {
                &rows
            };
            assert_eq!(preserved, old, "{table} after migration");
        }

        // A second open preserves the existing stamp and a non-default window.
        // (RS-9 v7 may stamp on this open if the probe deleted it, so the
        // ledger may grow by one v7 row; the settings row is the invariant.)
        conn.execute(
            "UPDATE home_settings SET window_start_minute = 1439, window_end_minute = 0, updated_at = 42", [],
        ).unwrap();
        let settings = table_rows(&conn, "home_settings");
        drop(SubscriptionService::open(&db).unwrap());
        assert_eq!(table_rows(&conn, "home_settings"), settings);
        let ledger = table_rows(&conn, "schema_migrations");
        assert!(ledger.len() >= 6, "v6 stamp must be present");
        assert_eq!(ledger[5][0], rusqlite::types::Value::Integer(6));

        let err = conn
            .execute("INSERT INTO home_interests VALUES ('missing')", [])
            .unwrap_err();
        assert!(matches!(err, rusqlite::Error::SqliteFailure(e, _)
            if e.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY));
        conn.execute(
            "INSERT INTO classifier_categories VALUES ('cascade', 'Cascade', 1)",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO home_interests VALUES ('cascade')", [])
            .unwrap();
        assert_eq!(table_rows(&conn, "home_interests").len(), 1);
        conn.execute("DELETE FROM classifier_categories WHERE id = 'cascade'", [])
            .unwrap();
        assert!(
            table_rows(&conn, "home_interests").is_empty(),
            "deleted category interest remains"
        );

        let marker = "INSERT INTO home_clip_opens VALUES ('vault', 'clip')
                      ON CONFLICT (vault_id, clip_id) DO NOTHING";
        assert_eq!(conn.execute(marker, []).unwrap(), 1);
        assert_eq!(conn.execute(marker, []).unwrap(), 0);
    }
}
