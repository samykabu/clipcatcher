//! Plugin namespaced state CRUD (F11, T018).
//!
//! Stores per-plugin key-value state in the `plugin_state` table, namespaced by
//! pluginId. Enforces the research R5 quotas: ≤64 KB per key, ≤10 MB total per
//! plugin. State survives hub restart (persisted in SQLite); uninstall deletes
//! the namespace, disable preserves it.

use rusqlite::{params, Connection};

use crate::types::HostError;

/// Max bytes per state key (research R5).
pub const MAX_KEY_BYTES: usize = 64 * 1024; // 64 KB
/// Max total bytes per plugin namespace (research R5).
pub const MAX_PLUGIN_TOTAL_BYTES: usize = 10 * 1024 * 1024; // 10 MB
/// Max key length (data-model.md §PluginStateEntry).
pub const MAX_KEY_LEN: usize = 256;

/// The plugin state store, operating on a SQLite connection.
pub struct StateStore<'a> {
    conn: &'a Connection,
}

impl<'a> StateStore<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        StateStore { conn }
    }

    /// Read a state value. Returns an empty vec if the key does not exist.
    pub fn get(&self, plugin_id: &str, key: &str) -> Result<Vec<u8>, HostError> {
        let mut stmt = self
            .conn
            .prepare("SELECT value FROM plugin_state WHERE plugin_id = ?1 AND key = ?2")
            .map_err(|_| HostError::StateCorrupt)?;
        let mut rows = stmt
            .query(params![plugin_id, key])
            .map_err(|_| HostError::StateCorrupt)?;
        match rows.next().map_err(|_| HostError::StateCorrupt)? {
            Some(row) => row.get::<_, Vec<u8>>(0).map_err(|_| HostError::StateCorrupt),
            None => Ok(Vec::new()),
        }
    }

    /// Write a state value, enforcing per-key and per-plugin quotas.
    ///
    /// Review R16 fixes:
    /// - the per-plugin quota counts `LENGTH(key) + LENGTH(value)` (bytes), not
    ///   value bytes alone, so many small keys cannot bypass the total;
    /// - a key must be non-empty and within `MAX_KEY_LEN` (bytes);
    /// - the quota check and the write run in one transaction, so a concurrent
    ///   writer cannot slip past the check;
    /// - quota-query errors propagate as `StateCorrupt` instead of failing open
    ///   via `unwrap_or(0)`.
    pub fn set(&self, plugin_id: &str, key: &str, value: &[u8]) -> Result<(), HostError> {
        // A key must be non-empty and within the byte cap. (The data model says
        // characters; SQLite LENGTH on a TEXT key counts characters, and the
        // host boundary carries the key as UTF-8 bytes, so we bound bytes here
        // — the stricter of the two readings — and document the choice.)
        if key.is_empty() {
            return Err(HostError::QuotaExceeded);
        }
        if key.len() > MAX_KEY_LEN {
            return Err(HostError::QuotaExceeded);
        }
        if value.len() > MAX_KEY_BYTES {
            return Err(HostError::QuotaExceeded);
        }

        // Run the quota check and the write in one transaction (review R16) so
        // the check cannot be raced by a concurrent writer. The write lock is
        // taken first: a transaction that has read cannot wait for it.
        let tx = rusqlite::Transaction::new_unchecked(self.conn, rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| HostError::StateCorrupt)?;

        // Per-plugin total quota: current total (key + value bytes) minus the
        // old entry for this key (if any), plus the new key + value, must stay
        // <= MAX_PLUGIN_TOTAL_BYTES. Query errors propagate (no fail-open).
        let old_len: i64 = tx
            .query_row(
                "SELECT COALESCE(SUM(LENGTH(key) + LENGTH(value)), 0)
                 FROM plugin_state WHERE plugin_id = ?1",
                params![plugin_id],
                |row| row.get(0),
            )
            .map_err(|_| HostError::StateCorrupt)?;
        // The old entry for this key, if any. A non-aggregate SELECT returns no
        // rows when the key is absent, so treat "no rows" as 0 (not an error).
        let old_this_key: i64 = tx
            .query_row(
                "SELECT LENGTH(key) + LENGTH(value) FROM plugin_state
                 WHERE plugin_id = ?1 AND key = ?2",
                params![plugin_id, key],
                |row| row.get(0),
            )
            .unwrap_or(0);
        let projected =
            (old_len - old_this_key + key.len() as i64 + value.len() as i64).max(0) as usize;
        if projected > MAX_PLUGIN_TOTAL_BYTES {
            return Err(HostError::QuotaExceeded);
        }

        tx.execute(
            "INSERT INTO plugin_state (plugin_id, key, value) VALUES (?1, ?2, ?3)
             ON CONFLICT(plugin_id, key) DO UPDATE SET value = excluded.value",
            params![plugin_id, key, value],
        )
        .map_err(|_| HostError::StateCorrupt)?;

        tx.commit().map_err(|_| HostError::StateCorrupt)?;
        Ok(())
    }

    /// Delete a single state key.
    pub fn delete(&self, plugin_id: &str, key: &str) -> Result<(), HostError> {
        self.conn
            .execute(
                "DELETE FROM plugin_state WHERE plugin_id = ?1 AND key = ?2",
                params![plugin_id, key],
            )
            .map_err(|_| HostError::StateCorrupt)?;
        Ok(())
    }

    /// Delete the entire state namespace for a plugin (used by uninstall).
    pub fn delete_namespace(&self, plugin_id: &str) -> Result<(), HostError> {
        self.conn
            .execute(
                "DELETE FROM plugin_state WHERE plugin_id = ?1",
                params![plugin_id],
            )
            .map_err(|_| HostError::StateCorrupt)?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::ffi;
    use std::os::raw::{c_char, c_int, c_void};
    use std::{cell::RefCell, rc::Rc};

    type Hook = Option<Box<dyn FnOnce()>>;

    unsafe extern "C" fn fire(
        state: *mut c_void, action: c_int,
        _: *const c_char, _: *const c_char, _: *const c_char, _: *const c_char,
    ) -> c_int {
        if matches!(action, ffi::SQLITE_INSERT | ffi::SQLITE_UPDATE | ffi::SQLITE_DELETE) {
            if let Some(run) = unsafe { (*state.cast::<Hook>()).take() } {
                run();
            }
        }
        ffi::SQLITE_OK
    }

    // No timing: the other connection runs when SQLite compiles the write,
    // after the quota was read in the same transaction.
    #[test]
    fn set_survives_a_commit_between_the_quota_check_and_the_write() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("vault.db");
        let conn = clipperfeed_core::storage::open(&db).unwrap();
        // The vault database is in WAL mode, like every plugin's own connection to it.
        conn.execute_batch("PRAGMA journal_mode=WAL;
            CREATE TABLE plugin_state(plugin_id TEXT NOT NULL, key TEXT NOT NULL, value BLOB NOT NULL, PRIMARY KEY(plugin_id, key));").unwrap();
        let other = Connection::open(&db).unwrap();
        other.busy_timeout(std::time::Duration::ZERO).unwrap();
        let outcome = Rc::new(RefCell::new(None));
        let seen = outcome.clone();
        let hook: Hook = Some(Box::new(move || {
            *seen.borrow_mut() = Some(other.execute("INSERT INTO plugin_state VALUES('other','k',x'00')", []));
        }));
        // Leaked: the connection may call it for as long as it lives.
        let state = Box::into_raw(Box::new(hook));
        unsafe { ffi::sqlite3_set_authorizer(conn.handle(), Some(fire), state.cast()) };

        StateStore::new(&conn).set("plugin", "k", b"value").unwrap();
        let outcome = outcome.borrow();
        let refused = outcome.as_ref().expect("the other connection must have tried").as_ref().unwrap_err();
        assert_eq!(refused.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseBusy), "{refused:?}");
    }
}
