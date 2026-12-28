use clipperfeed_core::{
    classifier_store::ClassifierStore,
    feed::StoredEntry,
    home::{build_snapshot, ClipInput, CoreSnapshot, FeedInput, HomeSnapshotInput, VaultStatus},
    home_store::HomeStore,
    subscriptions::{AddSubscriptionInput, Subscription, SubscriptionService},
};
use rusqlite::Connection;
use uuid::Uuid;

pub const NOW: i64 = 1_797_552_000;

pub fn database() -> (tempfile::TempDir, Connection, SubscriptionService) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("home.db");
    let subscriptions = SubscriptionService::open(&path).unwrap();
    let conn = Connection::open(path).unwrap();
    (dir, conn, subscriptions)
}

pub fn subscription(store: &SubscriptionService, slug: &str) -> Subscription {
    store
        .add(&AddSubscriptionInput {
            feed_url: format!("https://example.test/{slug}"),
            title: Some(slug.into()),
            topic: None,
            poll_interval_minutes: None,
        })
        .unwrap()
}

pub fn entry(
    sub: &Subscription,
    id: &str,
    published_at: Option<i64>,
    fetched_at: i64,
) -> StoredEntry {
    StoredEntry {
        id: id.into(),
        entry_id: id.into(),
        subscription_id: sub.id.clone(),
        title: Some(id.into()),
        explicit_published_at: None,
        published_at,
        fetched_at,
        read: false,
        content: None,
        permalink: None,
        authors: Vec::new(),
        image_url: None,
    }
}

pub fn feed(entry: &StoredEntry) -> FeedInput<'_> {
    FeedInput {
        entry,
        projected_text: entry.content.as_deref(),
    }
}

pub fn clip(id: &str, topic: Option<Uuid>, time: Option<i64>) -> ClipInput<'_> {
    ClipInput {
        clip_id: id,
        vault_id: "vault-a",
        relative_path: id,
        title: id,
        captured_date: None,
        modified_unix: time,
        category_id: topic,
        live: true,
        readable: true,
        projected_text: None,
        cached_estimate: None,
    }
}

pub fn snapshot(
    store: &HomeStore<'_>,
    subscriptions: &[Subscription],
    feeds: &[FeedInput<'_>],
    clips: &[ClipInput<'_>],
) -> CoreSnapshot {
    build_snapshot(
        store,
        feeds,
        clips,
        HomeSnapshotInput {
            now_unix: NOW,
            subscriptions,
            vault_id: Some("vault-a"),
            vault_status: VaultStatus::ReadWrite,
            evidence_epoch: 19,
        },
    )
    .unwrap()
}

pub fn maximum_width_case() -> serde_json::Value {
    let (_dir, conn, subscriptions) = database();
    let store = HomeStore::new(&conn).unwrap();
    let classifier = ClassifierStore::new(&conn);
    let name = "\u{1f4da}".repeat(120);
    let topic = classifier.create_category(&name).unwrap().id;
    classifier.set_activity_retention(true).unwrap();
    conn.execute(
        "INSERT INTO classifier_activity VALUES ('open', ?1, ?2, 'open')",
        rusqlite::params![topic.to_string(), NOW],
    )
    .unwrap();
    let sub = subscription(&subscriptions, "books");
    classifier
        .set_feed_topic(Uuid::parse_str(&sub.id).unwrap(), topic, None)
        .unwrap();
    let entry = entry(&sub, "books", Some(NOW), NOW);
    let result = snapshot(
        &store,
        &[sub],
        &[feed(&entry)],
        &[clip("books", Some(topic), Some(NOW))],
    );
    let card = &result.recommended[0];
    assert_eq!(card.score.topic, 60);
    assert_eq!(card.score.activity, 1);
    assert_eq!(
        card.reason,
        format!("Confirmed topic \u{2014} {name} \u{b7} Opened clips in {name}")
    );
    assert_eq!(card.reason.len(), 1000);
    serde_json::json!({
        "version": 1,
        "result": {
            "recommended": [{
                "kind": card.kind, "itemId": card.item_id, "title": card.title, "reason": card.reason,
                "estimatedMinutes": card.estimate.minutes, "estimatedMinutesKnown": card.estimate.known
            }],
            "newFromFeeds": [], "byCategory": [], "recentClips": [],
            "emptyState": result.empty_state, "vaultStatus": result.vault_status,
            "window": {"startMinute": null, "endMinute": null}, "suggestedWindow": null, "batchToken": "production-score", "generation": 1
        }
    })
}
