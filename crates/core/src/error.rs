//! Crate-wide error type.

use std::path::PathBuf;

/// Result alias used across the crate.
pub type Result<T> = std::result::Result<T, Error>;

/// All errors the core crate produces.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The configured vault path does not exist or is not a directory.
    #[error("vault not found: {path}")]
    VaultNotFound { path: PathBuf },

    /// The vault or a target file cannot be written (read-only, permissions).
    #[error("vault is read-only: {path}")]
    VaultReadOnly { path: PathBuf },

    /// A path inside the vault could not be read or written.
    #[error("io error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// The file was not found where expected.
    #[error("file not found: {0}")]
    FileNotFound(PathBuf),

    /// Frontmatter block missing or malformed.
    #[error("invalid frontmatter in {path}: {reason}")]
    InvalidFrontmatter { path: PathBuf, reason: String },

    /// A value could not be serialized (YAML/JSON).
    #[error("serialization error: {0}")]
    SerializeError(String),

    /// SQLite error.
    #[error("database error: {0}")]
    DbError(#[from] rusqlite::Error),

    /// A subscription could not be normalized or is invalid.
    #[error("invalid feed url: {0}")]
    InvalidFeedUrl(String),

    /// A poll interval outside the accepted range was supplied.
    #[error("invalid poll interval: {minutes} minutes (accepted: 1–1440)")]
    InvalidPollInterval { minutes: i64 },

    /// The folder has a key of its own and is locked. Nothing in it is read or written.
    #[error("folder is locked: {0}")]
    FolderLocked(PathBuf),

    /// The folder's key files are missing or do not fit, or it holds clips
    /// sealed with a key this app does not have. It takes no clip.
    #[error("folder key files are missing or damaged: {0}")]
    FolderDamaged(PathBuf),

    /// The password, recovery key or key does not open the folder.
    #[error("wrong password or key")]
    WrongSecret,

    /// The move would take a clip out of a folder with its own key into a
    /// place without one, and the caller did not say that the owner agreed.
    #[error("the clip would leave its protected folder: {0}")]
    FolderLeave(PathBuf),

    /// The folder with its own key that a deleted clip came from is not
    /// there, or is not that folder any more. Its key files are put back
    /// first.
    #[error("the protected folder of this clip is gone: {0}")]
    FolderGone(PathBuf),

    #[error("Save the draft before moving this clip so its pictures move with it.")]
    DraftNeedsSave,

    /// The operation is not supported in this build.
    #[error("not supported: {0}")]
    NotSupported(String),

    /// A path escaped the vault root (lexical or via a symlink/junction).
    #[error("path escapes the vault: {0}")]
    VaultPathOutside(PathBuf),

    /// A destination path component is a symlink or Windows junction (reparse
    /// point); writes refuse to follow it.
    #[error("refusing to write through reparse point: {0}")]
    VaultReparsePoint(PathBuf),

    /// A write destination is not writable even though the vault is readable
    /// (e.g. `clips/` denies creation while the root does not).
    #[error("destination is not writable: {path}")]
    VaultDestinationReadOnly { path: PathBuf },

    /// A file with the same logical id was modified outside the vault since
    /// it was indexed; refusing to overwrite the external edit.
    #[error("conflict: {path} changed outside the vault since it was indexed")]
    VaultRevisionConflict { path: PathBuf },

    /// Two vault files declare the same logical id; id-based operations are
    /// ambiguous and rejected.
    #[error("ambiguous vault id {id:?}: claimed by {} files", .paths.len())]
    AmbiguousVaultId { id: String, paths: Vec<PathBuf> },

    /// The remembered vault root is no longer the directory that was chosen
    /// (a different folder now sits at the path, or the persisted root
    /// identity cannot be verified — e.g. a legacy path-only config, or a
    /// path that is a reparse point substituting for the original). Writes
    /// require explicit reselection (`choose_vault`); validated read-only
    /// inspection of the path is still permitted only when the directory
    /// type is verifiable.
    #[error("vault root identity no longer matches the chosen directory: {path} (re-select the vault)")]
    VaultIdentityMismatch { path: PathBuf },

    /// A note claiming a logical id could not be read or its identity
    /// cannot be proven (broken frontmatter, sharing violation, partial
    /// scan). The operation refused instead of treating uncertainty as
    /// absence (round-4 strategy #5).
    #[error("cannot prove the state of vault id {id:?}: {reason}")]
    VaultLookupUncertain { id: String, reason: String },

    /// Another cooperating ClipCatcher writer holds this vault's
    /// serialization lock beyond the bounded contention wait (round-4 #3
    /// step 1). Retry later; the vault state is unchanged.
    #[error("vault writer busy: {detail}")]
    VaultBusy { detail: String },

    /// A protected replacement partially completed: the displaced original
    /// may now live under a recovery name, or the published file could not
    /// be verified. ALL potentially authoritative bytes are preserved; the
    /// error names the live path and every surviving recovery path. Never
    /// blindly retry: resolve the reported paths first (round-4 strategy
    /// #3, step 7).
    #[error(
        "protected replacement did not complete cleanly: live {}; recovery paths: [{}]",
        live.display(),
        recoveries.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
    )]
    VaultRecoveryRequired {
        live: PathBuf,
        recoveries: Vec<PathBuf>,
        detail: String,
    },
    /// The addressed logical clip has moved to a different relative path.
    #[error("vault clip {id:?} does not match the expected relative path")]
    VaultEditPathMismatch { id: String },

    /// The property cannot be edited without changing other source metadata.
    #[error("cannot edit clip property {property:?}: {reason:?}")]
    VaultEditUnsupported {
        property: crate::vault::ClipProperty,
        reason: crate::vault::ClipEditRefusal,
    },

    /// The edit has an invalid field value or invalid addressing input.
    #[error("invalid clip edit for {property:?}: {reason}")]
    InvalidClipEdit {
        property: Option<crate::vault::ClipProperty>,
        reason: String,
    },

    /// A classifier operation was refused (invalid label, missing category or
    /// subscription, malformed identifier). F09 local classifier.
    #[error("classifier error: {reason}")]
    Classifier { reason: String },
}

impl Error {
    /// Wrap an io error with the path that caused it.
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Error::Io {
            path: path.into(),
            source,
        }
    }
}