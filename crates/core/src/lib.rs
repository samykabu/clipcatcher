//! ClipCatcher core crate.
//!
//! Owns the vault (F01), frontmatter, and the subscription store (F02).
//! M2 adds the feed fetcher/scheduler (F03); M4 adds the classifier (F09).
//! Keep it independent of the UI and the browser transport.

pub mod agent_access;
pub mod agent_scope;
pub mod classifier;
pub mod classifier_store;
pub mod clip_save;
pub mod config;
pub mod discovery;
pub mod error;
pub mod feed;
pub mod feed_engine;
pub mod folder_keys;
pub mod fetcher;
pub mod frontmatter;
pub mod home;
pub mod home_store;
pub mod home_wire;
pub mod library;
pub mod obsidian;
pub mod opml;
pub mod paths;
pub mod pictures;
pub mod revision;
pub mod scheduler;
pub mod subscriptions;
pub mod net;
pub mod text;
pub mod vault;
pub mod web_page;

#[cfg(windows)]
pub(crate) mod winfs;

/// M2 round-7 strategy #9: the private shutdown-proof test module. Test-only
/// and crate-private: the normal library build does not compile it, and it
/// is the sole consumer of the `#[cfg(test)]`-gated instrumentation
/// (`FeedHooks`, `set_hooks`, the named-op markers, the test-only scheduler
/// markers). Plain `cargo test --workspace` runs its `scheduler_r6_shutdown_`
/// and lifecycle-control rows.
#[cfg(test)]
mod shutdown_proof;

pub use classifier_store::{
    ActiveModel as ClassifierActiveModel, Category as ClassifierCategory,
    ClassifierModelState, ClassifierService, ConfirmedLabel as ClassifierConfirmedLabel,
    FeedTopic as ClassifierFeedTopic, RetentionSetting as ClassifierRetentionSetting,
};
pub use config::AppConfig;
pub use error::{Error, Result};
pub use feed::{
    FetchOutcome, FetchState, FeedEntry, FeedEntryUpsertedEvent, FeedStore, ParseFeedReport,
    StoredEntry,
};
pub use feed_engine::{
    EntryView, FeedEngine, PollRecorder, PollStatus, SharedFetcher, real_fetcher, recorder_from,
};
pub use frontmatter::Frontmatter;
pub use revision::VaultRevision;
pub use scheduler::{feed_status, FeedStatus, SchedulerConfig, SchedulerHandle};
pub use subscriptions::{
    AddSubscriptionInput, Subscription, SubscriptionService, UpdateSubscription,
    DEFAULT_POLL_INTERVAL_MINUTES,
};
pub use vault::{
    index_by_id, slugify, to_iso8601, ClipEditRefusal, ClipProperty, ClipPropertyEdit,
    ClipPropertyEdits, MovedClip, RemovedClip, ScanIssue, ScanIssueKind, ScanMemo, ScanReport, ValidatedDirectory,
    VaultItem, VaultService, VaultState, WriteClipInput, WriteClipResult, CLIPS_DIR, FEEDS_DIR,
};

pub mod storage;

pub use vault::migrate;
