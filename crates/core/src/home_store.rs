//! Persistence for Home interests, dismissals, reading windows, and clip opens.
//!
//! The subscription store's app-data migration chain owns the Home tables.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    time::Instant,
};

use rusqlite::{params, Connection, TransactionBehavior};
use uuid::Uuid;

use crate::home::{HomeError, ItemKind, ReadingWindow, DISMISS_BATCH_MAX};
use crate::subscriptions::{now_unix, retry_transaction, retry_transaction_with_deadline};

pub(crate) struct Exclusions {
    pub feed_entries: HashSet<String>,
    pub clips: HashSet<String>,
    pub opened_clips: HashSet<String>,
}

/// Home eligibility state on the hub's migrated app-data connection.
pub struct HomeStore<'a> {
    pub(crate) conn: &'a Connection,
    admit_write: &'a dyn Fn() -> bool,
    deadline: Option<Instant>,
}

impl<'a> HomeStore<'a> {
    pub fn new(conn: &'a Connection) -> Result<Self, HomeError> {
        conn.pragma_update(None, "foreign_keys", true)?;
        Ok(Self { conn, admit_write: &|| true, deadline: None })
    }

    /// Check the caller's deadline once SQLite has admitted the transaction.
    pub fn with_write_admission(mut self, admit_write: &'a dyn Fn() -> bool) -> Self {
        self.admit_write = admit_write;
        self
    }

    /// Cap write-path busy waits at the caller's deadline (F-02).
    pub fn with_deadline(mut self, deadline: Instant) -> Self {
        self.deadline = Some(deadline);
        self
    }

    /// Run a write transaction, bounded by the store's deadline when set.
    fn write_tx<T>(
        &self,
        operation: impl Fn(&rusqlite::Transaction<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, HomeError> {
        match self.deadline {
            Some(deadline) => Ok(retry_transaction_with_deadline(
                self.conn,
                TransactionBehavior::Immediate,
                deadline,
                operation,
            )?),
            None => Ok(retry_transaction(
                self.conn,
                TransactionBehavior::Immediate,
                operation,
            )?),
        }
    }

    /// Open the migrated app-data database for a passive Home snapshot.
    pub fn open_read_connection(path: &Path) -> Result<Connection, HomeError> {
        Ok(crate::storage::open_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?)
    }

    /// Open the migrated app-data database for a Home action.
    pub fn open_write_connection(path: &Path) -> Result<Connection, HomeError> {
        Ok(crate::storage::open(path)?)
    }

    /// Current F09 confirmations in this vault; the caller matches them against
    /// the readable clips' current frontmatter without reconciling or writing it.
    pub fn confirmed_clip_topics(
        &self,
        scope: &str,
    ) -> Result<HashMap<String, (Uuid, String)>, HomeError> {
        Ok(retry_transaction(
            self.conn,
            TransactionBehavior::Deferred,
            |tx| {
                let mut query = tx.prepare(
                    "SELECT clip_path, category_id, vault_category FROM clip_labels
                 WHERE substr(clip_path, 1, length(?1)) = ?1
                   AND verified = 1 AND vault_category IS NOT NULL",
                )?;
                let rows = query.query_map([scope], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })?;
                Ok(rows
                    .collect::<rusqlite::Result<Vec<_>>>()?
                    .into_iter()
                    .filter_map(|(key, id, category)| {
                        Some((
                            key.strip_prefix(scope)?.to_owned(),
                            (Uuid::parse_str(&id).ok()?, category),
                        ))
                    })
                    .collect())
            },
        )?)
    }

    pub fn list_interests(&self) -> Result<Vec<Uuid>, HomeError> {
        Ok(retry_transaction(
            self.conn,
            TransactionBehavior::Deferred,
            |tx| {
                let mut query =
                    tx.prepare("SELECT category_id FROM home_interests ORDER BY category_id")?;
                let rows = query.query_map([], |row| {
                    let id: String = row.get(0)?;
                    Uuid::parse_str(&id).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            0,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })
                })?;
                rows.collect()
            },
        )?)
    }

    pub fn add_interest(&self, category_id: Uuid) -> Result<(), HomeError> {
        // Keep the rusqlite error visible for the FK mapping below.
        let result = match self.deadline {
            Some(deadline) => retry_transaction_with_deadline(
                self.conn,
                TransactionBehavior::Immediate,
                deadline,
                |tx| {
                    require_write_admission(self.admit_write)?;
                    tx.execute(
                        "INSERT INTO home_interests (category_id) VALUES (?1)
                         ON CONFLICT(category_id) DO NOTHING",
                        [category_id.to_string()],
                    )?;
                    Ok(())
                },
            ),
            None => retry_transaction(
                self.conn,
                TransactionBehavior::Immediate,
                |tx| {
                    require_write_admission(self.admit_write)?;
                    tx.execute(
                        "INSERT INTO home_interests (category_id) VALUES (?1)
                         ON CONFLICT(category_id) DO NOTHING",
                        [category_id.to_string()],
                    )?;
                    Ok(())
                },
            ),
        };
        match result {
            Err(rusqlite::Error::SqliteFailure(error, _))
                if error.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY =>
            {
                Err(HomeError::CategoryUnavailable)
            }
            result => Ok(result?),
        }
    }

    pub fn remove_interest(&self, category_id: Uuid) -> Result<(), HomeError> {
        Ok(self.write_tx(
            |tx| {
                require_write_admission(self.admit_write)?;
                tx.execute(
                    "DELETE FROM home_interests WHERE category_id = ?1",
                    [category_id.to_string()],
                )?;
                Ok(())
            },
        )?)
    }

    pub fn dismiss(&self, kind: ItemKind, item_id: &str) -> Result<(), HomeError> {
        self.dismiss_batch(&[(kind, item_id)])
    }

    pub fn dismiss_batch(&self, items: &[(ItemKind, &str)]) -> Result<(), HomeError> {
        if items.is_empty() || items.len() > DISMISS_BATCH_MAX {
            return Err(HomeError::InvalidInput);
        }
        let dismissed_at = now_unix();
        Ok(self.write_tx(
            |tx| {
                require_write_admission(self.admit_write)?;
                let mut insert = tx.prepare(
                    "INSERT INTO home_dismissals (kind, item_id, dismissed_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(kind, item_id) DO NOTHING",
                )?;
                for (kind, item_id) in items {
                    insert.execute(params![kind.as_str(), item_id, dismissed_at])?;
                }
                Ok(())
            },
        )?)
    }

    pub fn is_dismissed(&self, kind: ItemKind, item_id: &str) -> Result<bool, HomeError> {
        Ok(retry_transaction(
            self.conn,
            TransactionBehavior::Deferred,
            |tx| {
                tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM home_dismissals WHERE kind = ?1 AND item_id = ?2)",
                    params![kind.as_str(), item_id],
                    |row| row.get(0),
                )
            },
        )?)
    }

    pub fn get_window(&self) -> Result<Option<ReadingWindow>, HomeError> {
        let (start, end) = retry_transaction(self.conn, TransactionBehavior::Deferred, |tx| {
            tx.query_row(
                "SELECT window_start_minute, window_end_minute FROM home_settings WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })?;
        ReadingWindow::from_minutes(start, end)
    }

    pub fn set_window(
        &self,
        start: Option<u16>,
        end: Option<u16>,
    ) -> Result<Option<ReadingWindow>, HomeError> {
        let window = ReadingWindow::from_minutes(start, end)?;
        let updated_at = now_unix();
        self.write_tx(|tx| {
            require_write_admission(self.admit_write)?;
            tx.query_row(
                "UPDATE home_settings
                 SET window_start_minute = ?1, window_end_minute = ?2, updated_at = ?3
                 WHERE id = 1 RETURNING id",
                params![start, end, updated_at],
                |_| Ok(()),
            )
        })?;
        Ok(window)
    }

    pub(crate) fn list_exclusions(&self, vault_id: Option<&str>) -> Result<Exclusions, HomeError> {
        Ok(retry_transaction(
            self.conn,
            TransactionBehavior::Deferred,
            |tx| {
                let mut dismissals =
                    tx.prepare("SELECT item_id FROM home_dismissals WHERE kind = ?1")?;
                let feed_entries = dismissals
                    .query_map([ItemKind::FeedEntry.as_str()], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                let clips = dismissals
                    .query_map([ItemKind::Clip.as_str()], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                let mut opens =
                    tx.prepare("SELECT clip_id FROM home_clip_opens WHERE vault_id = ?1")?;
                let opened_clips = opens
                    .query_map([vault_id], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                Ok(Exclusions {
                    feed_entries,
                    clips,
                    opened_clips,
                })
            },
        )?)
    }

    pub fn record_clip_opened(&self, vault_id: &str, clip_id: &str) -> Result<(), HomeError> {
        Ok(self.write_tx(
            |tx| {
                require_write_admission(self.admit_write)?;
                insert_clip_opened(tx, vault_id, clip_id)
            },
        )?)
    }

    /// Record a dismissal of a suggested reading-time window for `hour`
    /// (RS-9 / F20). Idempotent: dismissing an already-dismissed hour is a
    /// no-op success (the row is kept with its original dismissal time).
    ///
    /// The table is created by migration v7; on a database that has not run
    /// v7 yet, the dismissal is a no-op rather than a storage failure (the
    /// proposal path is fail-soft, so recording one must be too).
    pub fn dismiss_suggested_window(&self, hour: u8) -> Result<(), HomeError> {
        if hour > 23 {
            return Err(HomeError::InvalidInput);
        }
        let _ = self.write_tx(|tx| {
            require_write_admission(self.admit_write)?;
            tx.execute(
                "INSERT OR IGNORE INTO home_window_dismissals (hour, dismissed_at) VALUES (?1, ?2)",
                params![hour as i64, now_unix()],
            )?;
            Ok(())
        });
        Ok(())
    }

    /// Whether the suggested window starting at `hour` has been dismissed
    /// (RS-9 / F20). A dismissed hour is never proposed again.
    pub fn is_window_hour_dismissed(&self, hour: u8) -> Result<bool, HomeError> {
        Ok(retry_transaction(self.conn, TransactionBehavior::Deferred, |tx| {
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM home_window_dismissals WHERE hour = ?1)",
                params![hour as i64],
                |row| row.get(0),
            )
        })?)
    }

    pub fn is_clip_opened(&self, vault_id: &str, clip_id: &str) -> Result<bool, HomeError> {
        Ok(retry_transaction(
            self.conn,
            TransactionBehavior::Deferred,
            |tx| {
                tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM home_clip_opens WHERE vault_id = ?1 AND clip_id = ?2)",
                params![vault_id, clip_id],
                |row| row.get(0),
            )
            },
        )?)
    }
}

pub(crate) fn require_write_admission(admit: impl FnOnce() -> bool) -> rusqlite::Result<()> {
    if admit() {
        Ok(())
    } else {
        Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT), None,
        ))
    }
}

pub(crate) fn insert_clip_opened(conn: &Connection, vault_id: &str, clip_id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO home_clip_opens (vault_id, clip_id) VALUES (?1, ?2)
         ON CONFLICT(vault_id, clip_id) DO NOTHING",
        params![vault_id, clip_id],
    )?;
    Ok(())
}
