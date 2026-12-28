//! Caller-carried content revision for vault notes (round-4 strategy #3).
//!
//! A [`VaultRevision`] is the complete identity of one on-disk version of a
//! note: size, modification time and a SHA-256 hash of the EXACT bytes. It
//! is serializable, comparable and safe to hand between processes/services:
//! a scan or `find_by_id` may return a revision to its caller, but only the
//! caller can authorize a later write with it. There is no in-memory
//! baseline and no size/time-only fallback: a replacement requires the
//! caller's complete revision to match, hash included.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// Complete revision token for one on-disk version of a vault note.
///
/// - `size_bytes`: exact file length in bytes.
/// - `modified_ms`: last write time in unix milliseconds.
/// - `content_hash`: SHA-256 (lowercase hex, 64 chars) of the exact
///   on-disk bytes. Catches same-length external edits even when the mtime
///   is restored.
///
/// Constructed only by the vault service (from a guarded read) or by
/// deserialization of a token previously handed out. [`VaultRevision::parse`]
/// rejects incomplete or malformed tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultRevision {
    pub size_bytes: u64,
    pub modified_ms: i64,
    /// SHA-256 hex digest (lowercase, 64 characters) of the exact bytes.
    pub content_hash: String,
}

impl VaultRevision {
    /// Build a revision from exact bytes and their filesystem metadata.
    pub fn from_bytes_and_meta(bytes: &[u8], meta: &std::fs::Metadata) -> Self {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        Self {
            size_bytes: meta.len(),
            modified_ms: crate::vault::mtime_ms_of(meta),
            content_hash: hasher.finalize().iter().map(|b| format!("{b:02x}")).collect(),
        }
    }

    /// Parse and validate a token. Rejects a hash that is not exactly 64
    /// lowercase hex characters, a negative mtime and a size that does not
    /// match a u64 (serde handles the last two).
    pub fn parse(token: &VaultRevision) -> Result<()> {
        if token.content_hash.len() != 64
            || !token
                .content_hash
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        {
            return Err(Error::SerializeError(format!(
                "malformed vault revision token: content_hash must be 64 lowercase hex characters, got {:?}",
                token.content_hash
            )));
        }
        if token.modified_ms < 0 {
            return Err(Error::SerializeError(format!(
                "malformed vault revision token: modified_ms must not be negative, got {}",
                token.modified_ms
            )));
        }
        Ok(())
    }

    /// Read `path` and compute its revision. Fallible: a missing or
    /// unreadable file is an error, never a zero sentinel (round-4
    /// strategy #3: "No zero sentinel on I/O failure").
    pub fn of_path(path: &Path) -> Result<Self> {
        let mut file = std::fs::File::open(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::FileNotFound(path.to_path_buf())
            } else {
                Error::io(path, e)
            }
        })?;
        let meta = file.metadata().map_err(|e| Error::io(path, e))?;
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        use std::io::Read;
        file.read_to_end(&mut bytes)
            .map_err(|e| Error::io(path, e))?;
        // Re-stat to catch a write racing the read (unstable read detection).
        let meta2 = file.metadata().map_err(|e| Error::io(path, e))?;
        if meta.len() != meta2.len() || meta.modified().ok() != meta2.modified().ok() {
            return Err(Error::io(
                path,
                std::io::Error::other("file changed while being read (unstable revision)"),
            ));
        }
        Ok(Self::from_bytes_and_meta(&bytes, &meta2))
    }

    /// Full equality against a current on-disk revision.
    pub fn matches_path(&self, path: &Path) -> Result<bool> {
        let current = Self::of_path(path)?;
        Ok(*self == current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_valid_and_rejects_malformed() {
        let ok = VaultRevision {
            size_bytes: 3,
            modified_ms: 1700000000000,
            content_hash: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_string(),
        };
        // Note: that digest is not the empty string's; parse only checks shape.
        assert!(VaultRevision::parse(&ok).is_ok());
        let bad = VaultRevision {
            size_bytes: 3,
            modified_ms: 0,
            content_hash: "abc".into(),
        };
        assert!(VaultRevision::parse(&bad).is_err());
        let upper = VaultRevision {
            size_bytes: 3,
            modified_ms: 0,
            content_hash: "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855".into(),
        };
        assert!(VaultRevision::parse(&upper).is_err(), "uppercase hex is malformed");
    }

    #[test]
    fn of_path_hashes_exact_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f.txt");
        std::fs::write(&p, b"abc").unwrap();
        let rev = VaultRevision::of_path(&p).unwrap();
        assert_eq!(rev.size_bytes, 3);
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(b"abc");
        let expect: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(rev.content_hash, expect);
        assert!(rev.matches_path(&p).unwrap());
    }

    #[test]
    fn of_path_missing_is_error_not_sentinel() {
        let dir = tempfile::tempdir().unwrap();
        let err = VaultRevision::of_path(&dir.path().join("nope.txt")).unwrap_err();
        assert!(matches!(err, Error::FileNotFound(_)), "{err:?}");
    }
}