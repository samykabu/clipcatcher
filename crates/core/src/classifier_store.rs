//! F09 local classifier — label store (SQLite, app-data DB).
//!
//! Persists the classifier evidence: reader-defined categories, confirmed
//! clip labels, feed topics, derived training records, the activity-retention
//! setting, and (only when retention is enabled) activity rows. The schema is
//! maintained by migrations v4 and v5 in `subscriptions.rs`; this module owns the CRUD.
//!
//! Invariants (tested, not just documented):
//! - One confirmed label per clip (`clip_labels.clip_path` UNIQUE); a second
//!   confirm REPLACES the prior one (UPDATE), never duplicates (FR-004).
//! - Training records are written ONLY through label/feed-topic entry points;
//!   inference never writes a training row (FR-002 safety invariant).
//! - `classifier_settings.activity_retention` defaults to 0 (disabled) and
//!   persists across restarts (research.md R7).
//!
//! Constitution Principle IV: the hub owns all DB writes; this module is a
//! service API over the shared app-data connection. No network capability.

use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};
use uuid::Uuid;

use crate::error::{Error, Result};

/// Source kind of a derived training record (data-model.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrainingSourceKind {
    /// A reader-confirmed clip label (weight 1.0).
    ClipLabel,
    /// A reader-assigned feed topic (weight 0.25, capped — research.md R4).
    FeedTopic,
}

impl TrainingSourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TrainingSourceKind::ClipLabel => "clip_label",
            TrainingSourceKind::FeedTopic => "feed_topic",
        }
    }
}

/// Pinned evidence weight for a confirmed clip label (research.md R4).
pub const CLIP_LABEL_WEIGHT: f64 = 1.0;
/// Pinned evidence weight per feed-topic item (research.md R4).
pub const FEED_TOPIC_WEIGHT: f64 = 0.25;

/// A reader-defined category.
#[derive(Debug, Clone, PartialEq)]
pub struct Category {
    pub id: Uuid,
    pub name: String,
    pub created_at: i64,
}

/// A confirmed clip <-> category label.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfirmedLabel {
    pub id: Uuid,
    pub clip_path: String,
    pub category_id: Uuid,
    pub confirmed_at: i64,
}

/// A reader-assigned feed topic.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedTopic {
    pub id: Uuid,
    pub subscription_id: Uuid,
    pub category_id: Uuid,
    pub created_at: i64,
}

/// The activity-retention setting (research.md R7).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetentionSetting {
    pub activity_retention: bool,
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}


/// Which classifier model serves suggestions (RS-9 / F20).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveModel {
    /// The F09 v1 TF-IDF/centroid/kNN engine (the pinned baseline).
    V1,
    /// The tuned classical variant benchmarked against v1 (RS-9 T007).
    TunedV2,
}

impl ActiveModel {
    pub fn as_str(&self) -> &'static str {
        match self {
            ActiveModel::V1 => "v1",
            ActiveModel::TunedV2 => "tuned-v2",
        }
    }

    /// Parse a stored value, failing safe to `V1` on an unknown value (a
    /// corrupt row must never select an unrecognised model).
    fn parse(s: &str) -> Self {
        match s {
            "tuned-v2" => ActiveModel::TunedV2,
            _ => ActiveModel::V1,
        }
    }
}

/// The active-model selection recorded by the benchmark (RS-9 / F20).
#[derive(Debug, Clone, PartialEq)]
pub struct ClassifierModelState {
    pub active_model: ActiveModel,
    /// The benchmark report JSON that justified the selection, if any.
    pub metrics_json: Option<String>,
    pub selected_at: i64,
}

/// The classifier label store over the shared app-data SQLite connection.
pub struct ClassifierStore<'a> {
    conn: &'a Connection,
    vault_scope: Option<&'a str>,
}

impl<'a> ClassifierStore<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn, vault_scope: None }
    }

    // -- active model (RS-9 / F20) ------------------------------------------

    /// The currently active classifier model, fail-safe to `V1` when the
    /// single-row table is absent (pre-v7) or holds an unrecognised value.
    pub fn get_active_model(&self) -> Result<ActiveModel> {
        match self.conn.query_row(
            "SELECT active_model FROM classifier_model WHERE id = 1",
            [],
            |row| row.get::<_, String>(0),
        ) {
            Ok(value) => Ok(ActiveModel::parse(&value)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(ActiveModel::V1),
            Err(e) => Err(e.into()),
        }
    }

    /// Read the full model-selection state, if a row exists.
    pub fn get_classifier_model(&self) -> Result<Option<ClassifierModelState>> {
        match self.conn.query_row(
            "SELECT active_model, metrics_json, selected_at FROM classifier_model WHERE id = 1",
            [],
            |row| {
                Ok(ClassifierModelState {
                    active_model: ActiveModel::parse(&row.get::<_, String>(0)?),
                    metrics_json: row.get(1)?,
                    selected_at: row.get(2)?,
                })
            },
        ) {
            Ok(state) => Ok(Some(state)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Record the active model + the benchmark metrics that justified it.
    pub fn set_active_model(
        &self,
        model: ActiveModel,
        metrics_json: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO classifier_model (id, active_model, metrics_json, selected_at)
             VALUES (1, ?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET active_model = ?1, metrics_json = ?2, selected_at = ?3",
            params![model.as_str(), metrics_json, now_unix()],
        )?;
        Ok(())
    }

    // -- categories ---------------------------------------------------------

    /// Create a category. `name` is trimmed, non-empty, <= 120 chars, unique.
    pub fn create_category(&self, name: &str) -> Result<Category> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 120 {
            return Err(Error::Classifier {
                reason: "category name must be 1..120 chars after trimming".into(),
            });
        }
        let id = Uuid::new_v4();
        let created_at = now_unix();
        self.conn.execute(
            "INSERT INTO classifier_categories (id, name, created_at) VALUES (?1, ?2, ?3)",
            params![id.to_string(), name, created_at],
        )?;
        Ok(Category {
            id,
            name: name.to_string(),
            created_at,
        })
    }

    /// Rename a category (same validation as create).
    pub fn rename_category(&self, id: Uuid, name: &str) -> Result<Category> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 120 {
            return Err(Error::Classifier {
                reason: "category name must be 1..120 chars after trimming".into(),
            });
        }
        let changed = self.conn.execute(
            "UPDATE classifier_categories SET name = ?2 WHERE id = ?1",
            params![id.to_string(), name],
        )?;
        if changed == 0 {
            return Err(Error::Classifier {
                reason: format!("category not found: {id}"),
            });
        }
        Ok(Category {
            id,
            name: name.to_string(),
            created_at: self.category_created_at(id)?,
        })
    }

    fn category_created_at(&self, id: Uuid) -> Result<i64> {
        self.conn.query_row(
            "SELECT created_at FROM classifier_categories WHERE id = ?1",
            params![id.to_string()],
            |row| row.get(0),
        )
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Error::Classifier {
                reason: format!("category not found: {id}"),
            },
            other => other.into(),
        })
    }

    /// Delete a category; cascades labels, topics, training records, activity.
    pub fn delete_category(&self, id: Uuid) -> Result<()> {
        let changed = self.conn.execute(
            "DELETE FROM classifier_categories WHERE id = ?1",
            params![id.to_string()],
        )?;
        if changed == 0 {
            return Err(Error::Classifier { reason: "category not found".into() });
        }
        Ok(())
    }

    pub fn list_categories(&self) -> Result<Vec<Category>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, created_at FROM classifier_categories ORDER BY name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Category {
                id: Uuid::parse_str(&row.get::<_, String>(0)?)
                    .map_err(|_| rusqlite::Error::InvalidQuery)?,
                name: row.get(1)?,
                created_at: row.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    fn category_exists(&self, id: Uuid) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM classifier_categories WHERE id = ?1",
            params![id.to_string()],
            |row| row.get(0),
        )?;
        Ok(n > 0)
    }

    // -- clip labels --------------------------------------------------------

    /// Confirm and update the source-owned snapshot atomically.
    pub fn set_clip_label(
        &self,
        clip_path: &str,
        category_id: Uuid,
        text_snapshot: &str,
    ) -> Result<ConfirmedLabel> {
        if clip_path.trim().is_empty() || text_snapshot.len() > 1537 {
            return Err(Error::Classifier {
                reason: "invalid clip evidence".into(),
            });
        }
        let tx = Transaction::new_unchecked(self.conn, TransactionBehavior::Immediate)?;
        if !ClassifierStore::new(&tx).category_exists(category_id)? {
            return Err(Error::Classifier { reason: "category not found".into() });
        }
        tx.execute(
            "INSERT INTO clip_labels (id, clip_path, category_id, confirmed_at, vault_category)
             VALUES (?1, ?2, ?3, ?4, (SELECT name FROM classifier_categories WHERE id = ?3))
             ON CONFLICT(clip_path) DO UPDATE SET category_id = excluded.category_id,
                 confirmed_at = excluded.confirmed_at, vault_category = excluded.vault_category, verified = 1, verified_hash = NULL
             WHERE clip_labels.category_id IS NOT excluded.category_id
                OR clip_labels.vault_category IS NOT excluded.vault_category OR clip_labels.verified = 0",
            params![Uuid::new_v4().to_string(), clip_path, category_id.to_string(), now_unix()],
        )?;
        let label = ClassifierStore::new(&tx).get_clip_label(clip_path)?
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        upsert_clip_evidence(&tx, &label, text_snapshot)?;
        tx.commit()?;
        Ok(label)
    }

    pub fn remove_clip_label(&self, clip_path: &str) -> Result<()> {
        self.conn.execute("DELETE FROM clip_labels WHERE clip_path = ?1", [clip_path])?;
        Ok(())
    }

    pub fn get_clip_label(&self, clip_path: &str) -> Result<Option<ConfirmedLabel>> {
        let row = self.conn.query_row(
            "SELECT id, clip_path, category_id, confirmed_at FROM clip_labels WHERE clip_path = ?1",
            params![clip_path],
            |row| {
                Ok(ConfirmedLabel {
                    id: Uuid::parse_str(&row.get::<_, String>(0)?)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    clip_path: row.get(1)?,
                    category_id: Uuid::parse_str(&row.get::<_, String>(2)?)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    confirmed_at: row.get(3)?,
                })
            },
        );
        match row {
            Ok(l) => Ok(Some(l)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    // -- feed topics --------------------------------------------------------

    pub fn list_feed_topics(&self) -> Result<Vec<FeedTopic>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, subscription_id, category_id, created_at FROM feed_topics ORDER BY subscription_id",
        )?;
        let rows = stmt.query_map([], read_feed_topic)?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn set_feed_topic(
        &self,
        subscription_id: Uuid,
        category_id: Uuid,
        expected_assignment_id: Option<Uuid>,
    ) -> Result<FeedTopic> {
        let tx = Transaction::new_unchecked(self.conn, TransactionBehavior::Immediate)?;
        let store = ClassifierStore::new(&tx);
        if !store.category_exists(category_id)? {
            return Err(Error::Classifier { reason: "category not found".into() });
        }
        let feed = subscription_id.to_string();
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM subscriptions WHERE id = ?1)", [&feed], |row| row.get(0),
        )?;
        if !exists {
            return Err(Error::Classifier { reason: "subscription not found".into() });
        }
        let current = store.feed_topic(&feed)?;
        let same_category = current.as_ref().filter(|topic| topic.category_id == category_id);
        if current.as_ref().map(|topic| topic.id) != expected_assignment_id {
            return same_category.cloned().ok_or_else(stale_assignment);
        }
        let topic = if let Some(current) = same_category {
            current.clone()
        } else {
            tx.execute("DELETE FROM feed_topics WHERE subscription_id = ?1", [&feed])?;
            let topic = FeedTopic {
                id: Uuid::new_v4(), subscription_id, category_id, created_at: now_unix(),
            };
            tx.execute(
                "INSERT INTO feed_topics (id, subscription_id, category_id, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![topic.id.to_string(), feed, category_id.to_string(), topic.created_at],
            )?;
            topic
        };
        refresh_feed_evidence(&tx, &topic)?;
        tx.commit()?;
        Ok(topic)
    }

    pub fn remove_feed_topic(&self, subscription_id: Uuid, expected_assignment_id: Uuid) -> Result<()> {
        let tx = Transaction::new_unchecked(self.conn, TransactionBehavior::Immediate)?;
        let feed = subscription_id.to_string();
        if let Some(current) = ClassifierStore::new(&tx).feed_topic(&feed)? {
            if current.id != expected_assignment_id {
                return Err(stale_assignment());
            }
            tx.execute("DELETE FROM feed_topics WHERE id = ?1", [current.id.to_string()])?;
        }
        tx.commit()?;
        Ok(())
    }

    fn feed_topic(&self, subscription_id: &str) -> Result<Option<FeedTopic>> {
        Ok(self.conn.query_row(
            "SELECT id, subscription_id, category_id, created_at FROM feed_topics WHERE subscription_id = ?1",
            [subscription_id], read_feed_topic,
        ).optional()?)
    }

    // -- training records ---------------------------------------------------

    /// Count authoritative, verified source labels, including empty documents.
    pub fn clip_label_count(&self, category_id: Uuid) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM clip_labels WHERE category_id = ?1 AND verified = 1
               AND (?2 IS NULL OR substr(clip_path, 1, length(?2)) = ?2)",
            params![category_id.to_string(), self.vault_scope],
            |row| row.get(0),
        )?)
    }

    /// All training records for a category (text snapshots + weights), used by
    /// the profile builder.
    /// Training records for a category: (source_kind, source_ref, snapshot,
    /// weight). `source_ref` is the clip path (clip_label) or subscription id
    /// (feed_topic); the classifier uses it to attribute feed weight per feed
    /// for the per-feed cap (research.md R4).
    pub fn training_records_for(
        &self,
        category_id: Uuid,
    ) -> Result<Vec<(TrainingSourceKind, String, String, f64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT source_kind, source_ref, text_snapshot, weight FROM classifier_training_records
             WHERE category_id = ?1 AND (source_kind <> 'clip_label' OR EXISTS (
                 SELECT 1 FROM clip_labels l WHERE l.id = clip_label_id AND l.verified = 1
                   AND (?2 IS NULL OR substr(l.clip_path, 1, length(?2)) = ?2)
             )) ORDER BY source_kind, source_ref, feed_entry_id, id",
        )?;
        let rows = stmt.query_map(params![category_id.to_string(), self.vault_scope], |row| {
            let kind = match row.get::<_, String>(0)?.as_str() {
                "feed_topic" => TrainingSourceKind::FeedTopic,
                "clip_label" => TrainingSourceKind::ClipLabel,
                _ => return Err(rusqlite::Error::InvalidQuery),
            };
            Ok((kind, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn training_record_count(&self) -> Result<i64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM classifier_training_records",
            [],
            |row| row.get(0),
        )?;
        Ok(n)
    }

    // -- retention ----------------------------------------------------------

    pub fn get_activity_retention(&self) -> Result<RetentionSetting> {
        let enabled: i64 = self.conn.query_row(
            "SELECT activity_retention FROM classifier_settings WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        match enabled {
            0 | 1 => Ok(RetentionSetting { activity_retention: enabled == 1 }),
            _ => Err(Error::Classifier { reason: "invalid activity retention setting".into() }),
        }
    }

    pub fn set_activity_retention(&self, enabled: bool) -> Result<RetentionSetting> {
        self.conn.execute(
            "INSERT INTO classifier_settings (id, activity_retention, updated_at)
             VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET activity_retention = ?1, updated_at = ?2",
            params![enabled as i64, now_unix()],
        )?;
        Ok(RetentionSetting {
            activity_retention: enabled,
        })
    }

    /// Delete all stored activity rows; returns how many were removed.
    pub fn clear_activity(&self) -> Result<u64> {
        let n = self.conn.execute("DELETE FROM classifier_activity", [])?;
        Ok(n as u64)
    }

    pub fn activity_row_count(&self) -> Result<i64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM classifier_activity",
            [],
            |row| row.get(0),
        )?;
        Ok(n)
    }

    /// Record an activity row ONLY when retention is enabled (FR-006). When
    /// disabled this is a no-op returning false.
    pub fn record_activity_if_enabled(
        &self,
        category_id: Uuid,
        kind: &str,
    ) -> Result<bool> {
        let changed = self.conn.execute(
            "INSERT INTO classifier_activity (id, category_id, observed_at, kind)
             SELECT ?1, ?2, ?3, ?4 FROM classifier_settings
             WHERE id = 1 AND activity_retention = 1",
            params![Uuid::new_v4().to_string(), category_id.to_string(), now_unix(), kind],
        )?;
        Ok(changed == 1)
    }

    /// Reset: clear all labels, topics, training records and activity in ONE
    /// transaction, returning the profile to the sparse-data state (spec edge
    /// case "Reset", SC-004 / F09-08). Categories are preserved (the reader
    /// keeps their taxonomy). A failure rolls back all deletions.
    pub fn reset_evidence(&self) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute_batch(
            "DELETE FROM clip_labels;
             DELETE FROM feed_topics;
             DELETE FROM classifier_activity;",
        )?;
        tx.commit()?;
        Ok(())
    }
}

fn read_feed_topic(row: &Row<'_>) -> rusqlite::Result<FeedTopic> {
    let uuid = |column| Uuid::parse_str(&row.get::<_, String>(column)?)
        .map_err(|_| rusqlite::Error::InvalidQuery);
    Ok(FeedTopic {
        id: uuid(0)?,
        subscription_id: uuid(1)?,
        category_id: uuid(2)?,
        created_at: row.get(3)?,
    })
}

fn stale_assignment() -> Error {
    Error::Classifier { reason: "stale feed assignment".into() }
}

fn upsert_clip_evidence(conn: &Connection, label: &ConfirmedLabel, snapshot: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO classifier_training_records
          (id, category_id, source_kind, source_ref, text_snapshot, weight, created_at, clip_label_id)
         VALUES (?1, ?2, 'clip_label', ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(clip_label_id) DO UPDATE SET text_snapshot = excluded.text_snapshot
         WHERE classifier_training_records.text_snapshot IS NOT excluded.text_snapshot",
        params![Uuid::new_v4().to_string(), label.category_id.to_string(), label.clip_path, snapshot,
                CLIP_LABEL_WEIGHT, label.confirmed_at, label.id.to_string()],
    )?;
    Ok(())
}

pub(crate) fn refresh_feed_evidence(conn: &Connection, topic: &FeedTopic) -> Result<()> {
    let feed = topic.subscription_id.to_string();
    let assignment = topic.id.to_string();
    let category = topic.category_id.to_string();
    let mut stmt = conn.prepare("SELECT id, title FROM feed_entries WHERE subscription_id = ?1")?;
    let items = stmt.query_map([&feed], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
    })?;
    let mut upsert = conn.prepare(
        "INSERT INTO classifier_training_records
          (id, category_id, source_kind, source_ref, text_snapshot, weight, created_at, feed_topic_id, feed_entry_id)
         VALUES (?1, ?2, 'feed_topic', ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(feed_topic_id, feed_entry_id) DO UPDATE SET text_snapshot = excluded.text_snapshot
         WHERE classifier_training_records.text_snapshot IS NOT excluded.text_snapshot",
    )?;
    let mut delete = conn.prepare(
        "DELETE FROM classifier_training_records WHERE feed_topic_id = ?1 AND feed_entry_id = ?2",
    )?;
    for item in items {
        let (id, title) = item?;
        let title = title.as_deref().unwrap_or_default().trim();
        if title.is_empty() {
            delete.execute(params![assignment, id])?;
        } else {
            upsert.execute(params![Uuid::new_v4().to_string(), category, feed, bounded(title, 512),
                FEED_TOPIC_WEIGHT, topic.created_at, assignment, id])?;
        }
    }
    Ok(())
}

fn bounded(text: &str, limit: usize) -> &str {
    let text = text.trim();
    &text[..text.floor_char_boundary(limit.min(text.len()))]
}

pub(crate) fn is_scoped_clip_key(key: &str) -> bool {
    key.split_once(':').is_some_and(|(length, rest)| {
        length.parse::<usize>().ok().filter(|len| *len > 0).is_some_and(|len| {
            rest.get(len..).and_then(|suffix| suffix.strip_prefix(':'))
                .is_some_and(|id| !id.trim().is_empty() && id.len() <= 1024 && !id.contains('\0'))
        })
    })
}

fn reconcile_clip(conn: &Connection, key: &str, category: Option<&str>, snapshot: &str) -> Result<Option<Uuid>> {
    let Some(label) = ClassifierStore::new(conn).get_clip_label(key)? else { return Ok(None) };
    let (stored, verified, text): (Option<String>, bool, Option<String>) = conn.query_row(
        "SELECT l.vault_category, l.verified, t.text_snapshot FROM clip_labels l
         LEFT JOIN classifier_training_records t ON t.clip_label_id = l.id WHERE l.id = ?1",
        [label.id.to_string()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    if stored.as_deref() != category || category.is_none() {
        conn.execute("DELETE FROM clip_labels WHERE id = ?1", [label.id.to_string()])?;
        return Ok(None);
    }
    if text.as_deref() != Some(snapshot) {
        upsert_clip_evidence(conn, &label, snapshot)?;
        conn.execute("UPDATE clip_labels SET verified_hash = NULL WHERE id = ?1", [label.id.to_string()])?;
    }
    if !verified {
        conn.execute("UPDATE clip_labels SET verified = 1 WHERE id = ?1", [label.id.to_string()])?;
    }
    Ok(Some(label.category_id))
}

/// A classifier service owning its SQLite connection on the shared app-data DB.
pub struct ClassifierService {
    conn: Connection,
}

impl ClassifierService {
    /// Open (creating if needed) the database at `db_path`, running the
    /// subscription migration chain so the classifier tables (v5) exist.
    pub fn open(db_path: &std::path::Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
        }
        // Ensure the migration chain (incl. v5) has run by opening via the
        // subscription service first; it owns the ledger and is idempotent.
        let _subscriptions = crate::subscriptions::SubscriptionService::open(db_path)?;
        let conn = crate::storage::open(db_path)?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        Ok(Self { conn })
    }

    fn store(&self) -> ClassifierStore<'_> {
        ClassifierStore::new(&self.conn)
    }

    pub fn create_category(&self, name: &str) -> Result<Category> {
        self.store().create_category(name)
    }
    pub fn rename_category(&self, id: Uuid, name: &str) -> Result<Category> {
        self.store().rename_category(id, name)
    }
    pub fn delete_category(&self, id: Uuid) -> Result<()> {
        self.store().delete_category(id)
    }
    pub fn list_categories(&self) -> Result<Vec<Category>> {
        self.store().list_categories()
    }
    pub fn set_clip_label(
        &self,
        clip_path: &str,
        category_id: Uuid,
        text_snapshot: &str,
    ) -> Result<ConfirmedLabel> {
        self.store().set_clip_label(clip_path, category_id, text_snapshot)
    }
    pub fn remove_clip_label(&self, clip_path: &str) -> Result<()> {
        self.store().remove_clip_label(clip_path)
    }
    pub fn get_clip_label(&self, clip_path: &str) -> Result<Option<ConfirmedLabel>> {
        self.store().get_clip_label(clip_path)
    }
    pub fn set_feed_topic(
        &self,
        subscription_id: Uuid,
        category_id: Uuid,
        expected_assignment_id: Option<Uuid>,
    ) -> Result<FeedTopic> {
        self.store().set_feed_topic(subscription_id, category_id, expected_assignment_id)
    }
    pub fn remove_feed_topic(&self, subscription_id: Uuid, expected_assignment_id: Uuid) -> Result<()> {
        self.store().remove_feed_topic(subscription_id, expected_assignment_id)
    }
    pub fn list_feed_topics(&self) -> Result<Vec<FeedTopic>> {
        self.store().list_feed_topics()
    }
    pub fn get_activity_retention(&self) -> Result<RetentionSetting> {
        self.store().get_activity_retention()
    }
    pub fn set_activity_retention(&self, enabled: bool) -> Result<RetentionSetting> {
        self.store().set_activity_retention(enabled)
    }
    pub fn record_activity_if_enabled(&self, category_id: Uuid, kind: &str) -> Result<bool> {
        self.store().record_activity_if_enabled(category_id, kind)
    }

    /// The currently active classifier model (RS-9 / F20; fail-safe to v1).
    pub fn get_active_model(&self) -> Result<ActiveModel> {
        self.store().get_active_model()
    }

    /// The full model-selection state, if a row exists.
    pub fn get_classifier_model(&self) -> Result<Option<ClassifierModelState>> {
        self.store().get_classifier_model()
    }

    /// Record the active model + the benchmark metrics that justified it.
    pub fn set_active_model(
        &self,
        model: ActiveModel,
        metrics_json: Option<&str>,
    ) -> Result<()> {
        self.store().set_active_model(model, metrics_json)
    }

    /// Only existing confirmations can be reconciled.
    pub fn reconcile_clip(&self, key: &str, category: Option<&str>, snapshot: &str) -> Result<Option<Uuid>> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let category_id = reconcile_clip(&tx, key, category, snapshot)?;
        tx.commit()?;
        Ok(category_id)
    }

    /// Predict the confirmation produced by reconciliation without changing evidence.
    pub fn preview_clip_confirmation(&self, key: &str, category: Option<&str>) -> Result<Option<Uuid>> {
        let Some(category) = category else { return Ok(None) };
        Ok(self.conn.query_row(
            "SELECT category_id FROM clip_labels WHERE clip_path = ?1 AND vault_category = ?2",
            params![key, category],
            |row| row.get::<_, String>(0),
        ).optional()?.and_then(|id| Uuid::parse_str(&id).ok()))
    }

    /// Commit all side effects of one viewer-confirmed Home open.
    pub fn commit_home_clip_open<T>(
        &self, key: Option<&str>, category: Option<&str>, snapshot: &str, expected: Option<Uuid>,
        receipt: &str, vault: &str, item: &str, batch: &str, authorize: impl FnOnce() -> Option<T>,
    ) -> Result<bool> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let Some(_source_guard) = authorize() else { return Ok(false) };
        let category_id = match key {
            Some(key) => reconcile_clip(&tx, key, category, snapshot)?,
            None => None,
        };
        if category_id != expected {
            return Ok(false);
        }
        if let Some(category) = category_id {
            ClassifierStore::new(&tx).record_activity_if_enabled(category, "open")?;
        }
        // Receipts belong to this running hub and share the F09 transaction.
        tx.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS home_open_receipts (
                token TEXT PRIMARY KEY, vault_id TEXT NOT NULL, item_id TEXT NOT NULL,
                batch_token TEXT NOT NULL, expires_at INTEGER NOT NULL
            );
            DELETE FROM temp.home_open_receipts WHERE expires_at <= unixepoch();",
        )?;
        tx.execute(
            "INSERT INTO temp.home_open_receipts VALUES (?1, ?2, ?3, ?4, unixepoch() + 60)",
            params![receipt, vault, item, batch],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// The receipt and the eligibility marker change together or both roll back.
    pub fn redeem_home_clip_open(&self, receipt: &str, vault: &str, item: &str, admit: impl FnOnce() -> bool) -> Result<bool> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        crate::home_store::require_write_admission(admit)?;
        let has_receipts = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_temp_master WHERE name = 'home_open_receipts')",
            [], |row| row.get::<_, bool>(0),
        )?;
        if !has_receipts || tx.execute(
            "DELETE FROM temp.home_open_receipts
             WHERE token = ?1 AND vault_id = ?2 AND item_id = ?3 AND expires_at > unixepoch()",
            params![receipt, vault, item],
        )? != 1 {
            return Ok(false);
        }
        crate::home_store::insert_clip_opened(&tx, vault, item)?;
        tx.commit()?;
        Ok(true)
    }

    pub fn reconcile_vault<'a>(
        &self,
        observed: impl IntoIterator<Item = (&'a str, Option<&'a str>, &'a str, &'a str)>,
        missing: &[String],
        uncertain: &[String],
    ) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        for (key, category, snapshot, hash) in observed {
            if reconcile_clip(&tx, key, category, snapshot)?.is_some() {
                tx.execute("UPDATE clip_labels SET verified_hash = ?2 WHERE clip_path = ?1 AND verified_hash IS NOT ?2", [key, hash])?;
            }
        }
        for key in missing {
            tx.execute("DELETE FROM clip_labels WHERE clip_path = ?1", [key])?;
        }
        for key in uncertain {
            tx.execute("UPDATE clip_labels SET verified = 0, verified_hash = NULL WHERE clip_path = ?1 AND verified = 1", [key])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn clip_verifications(&self, vault_scope: &str) -> Result<Vec<(String, Option<String>)>> {
        let mut stmt = self.conn.prepare(
            "SELECT l.clip_path, CASE WHEN l.verified = 1 AND t.id IS NOT NULL THEN l.verified_hash END
             FROM clip_labels l LEFT JOIN classifier_training_records t ON t.clip_label_id = l.id
             WHERE substr(l.clip_path, 1, length(?1)) = ?1",
        )?;
        let labels = stmt.query_map([vault_scope], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(labels)
    }

    pub fn clear_activity(&self) -> Result<u64> {
        self.store().clear_activity()
    }

    pub fn evidence_revision(&self) -> Result<i64> {
        Ok(self.conn.query_row("SELECT generation FROM classifier_evidence_revision WHERE id = 1", [], |row| row.get(0))?)
    }

    /// Score using a single read snapshot of verified evidence in the current vault.
    pub fn classify_scoped(&self, scope: &str, clip_path: &str, clip_text: &str)
        -> Result<(i64, crate::classifier::Suggestion)>
    {
        let tx = self.conn.unchecked_transaction()?;
        let revision = tx.query_row("SELECT generation FROM classifier_evidence_revision WHERE id = 1", [], |row| row.get(0))?;
        let store = ClassifierStore { conn: &tx, vault_scope: Some(scope) };
        let suggestion = crate::classifier::classify_clip(&store, clip_path, clip_text)?;
        tx.commit()?;
        Ok((revision, suggestion))
    }

    pub fn classify_clip(&self, clip_path: &str, clip_text: &str) -> Result<crate::classifier::Suggestion> {
        crate::classifier::classify_clip(&self.store(), clip_path, clip_text)
    }

    /// Reset all evidence (labels, topics, training, activity).
    pub fn reset_evidence(&self) -> Result<()> {
        self.store().reset_evidence()
    }
}
impl crate::VaultService {
    /// Scope classifier evidence to the guarded vault identity, even across moves.
    pub fn classifier_scope(&self) -> Option<String> {
        self.configured_vault_id().map(|id| format!("{}:{id}:", id.len()))
    }

    /// Only explicitly allowlisted metadata contributes.
    pub fn classifier_snapshot(title: &str, frontmatter_yaml: &str) -> String {
        #[derive(serde::Deserialize)]
        struct Snippet {
            #[serde(default)]
            snippet: Option<String>,
        }
        fn bounded(text: &str, limit: usize) -> &str {
            let text = text.trim();
            &text[..text.floor_char_boundary(limit.min(text.len()))]
        }
        let snippet = (frontmatter_yaml.len() <= 16_384)
            .then(|| serde_yaml::from_str::<Snippet>(frontmatter_yaml).ok())
            .flatten()
            .and_then(|metadata| metadata.snippet)
            .unwrap_or_default();
        format!("{} {}", bounded(title, 512), bounded(&snippet, 1024))
            .trim()
            .to_owned()
    }
}
