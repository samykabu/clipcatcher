//! RS-9 migration v7 tests (T002): the classifier_model + home_window_dismissals
//! tables, the v1 default, ledger idempotency, and existing-row survival
//! (including an existing manual home_settings window).

use clipperfeed_core::SubscriptionService;
use rusqlite::Connection;

fn open_db() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let _service = SubscriptionService::open(&db).unwrap();
    (dir, db)
}

#[test]
fn v7_tables_exist_and_classifier_model_defaults_to_v1() {
    let (_dir, db) = open_db();
    let conn = Connection::open(&db).unwrap();

    let has_classifier_model: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'classifier_model')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(has_classifier_model, "classifier_model table must exist after v7");

    let has_dismissals: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'home_window_dismissals')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(has_dismissals, "home_window_dismissals table must exist after v7");

    // The single-row table defaults to v1 with no metrics yet.
    let (active_model, metrics_json): (String, Option<String>) = conn
        .query_row(
            "SELECT active_model, metrics_json FROM classifier_model WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(active_model, "v1");
    assert_eq!(metrics_json, None);

    // The schema ledger records v7.
    let version: i64 = conn
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(version, 7);
}

#[test]
fn v7_is_idempotent_on_reopen() {
    let (_dir, db) = open_db();
    // Reopening runs the migration chain again; v7 must be a no-op.
    let _service = SubscriptionService::open(&db).unwrap();
    let conn = Connection::open(&db).unwrap();
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM classifier_model", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1, "classifier_model must hold exactly one row");
    let versions: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version = 7",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(versions, 1, "v7 must be recorded exactly once");
}

#[test]
fn v7_preserves_existing_rows_including_manual_window() {
    let (_dir, db) = open_db();
    let conn = Connection::open(&db).unwrap();
    // Seed a manual window (migration v6) and a category (v4).
    conn.execute(
        "UPDATE home_settings SET window_start_minute = 1200, window_end_minute = 1320 WHERE id = 1",
        [],
    )
    .unwrap();
    let category_id = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO classifier_categories (id, name, created_at) VALUES (?1, 'Tech', 0)",
        rusqlite::params![category_id],
    )
    .unwrap();
    drop(conn);

    // Reopening at v7 must keep the manual window and the category.
    let _service = SubscriptionService::open(&db).unwrap();
    let conn = Connection::open(&db).unwrap();
    let (start, end): (i64, i64) = conn
        .query_row(
            "SELECT window_start_minute, window_end_minute FROM home_settings WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((start, end), (1200, 1320), "manual window must survive v7");
    let cat_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM classifier_categories", [], |row| row.get(0))
        .unwrap();
    assert_eq!(cat_count, 1, "existing categories must survive v7");
}

#[test]
fn classifier_model_check_constraint_rejects_unknown_model() {
    let (_dir, db) = open_db();
    let conn = Connection::open(&db).unwrap();
    let result = conn.execute(
        "UPDATE classifier_model SET active_model = 'neural-v3' WHERE id = 1",
        [],
    );
    assert!(result.is_err(), "an unknown active_model must be rejected by the CHECK");
}

#[test]
fn home_window_dismissals_check_constraint_rejects_out_of_range_hour() {
    let (_dir, db) = open_db();
    let conn = Connection::open(&db).unwrap();
    let result = conn.execute(
        "INSERT INTO home_window_dismissals (hour, dismissed_at) VALUES (24, 0)",
        [],
    );
    assert!(result.is_err(), "hour 24 must be rejected by the CHECK");
}
