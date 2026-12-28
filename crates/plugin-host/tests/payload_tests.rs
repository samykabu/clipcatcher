//! Unified payload-contract tests (RS-8 / F11 T043).
//! Covers FR-012: hub-emitted payloads are built from ONE typed struct per
//! event with ONE id scheme (`itemId`) and ONE timestamp unit (unix millis),
//! and validate against the shared contract fixtures' shape (camelCase keys).
//! Closes the R8/R9 defects: clipId scheme divergence between clip.saved /
//! clip.classified, and the savedAt/publishedAt unit inconsistencies.

use clipperfeed_plugin_host::{
    ClipClassification, ClipClassifiedPayload, ClipSavedPayload, FeedItemUpsertedPayload,
};

/// The clip.saved payload serialises to the shared contract fixture's shape:
/// camelCase keys, ONE itemId scheme, unix-millis savedAt.
#[test]
fn clip_saved_payload_matches_contract_shape() {
    let payload = ClipSavedPayload {
        item_id: "clip-01JZ0040".to_string(),
        vault_id: "vault-default".to_string(),
        title: "Understanding Rust lifetimes".to_string(),
        url: "https://example.com/blog/rust-lifetimes".to_string(),
        category: Some("Programming".to_string()),
        feed_source: Some("https://example.com/feed.xml".to_string()),
        tags: Some(vec!["rust".to_string(), "programming".to_string()]),
        capture_mode: Some("article".to_string()),
        saved_at: 1_733_928_660_000,
    };
    let json = serde_json::to_value(&payload).unwrap();
    // camelCase keys matching packages/contracts/fixtures/events/clip-saved.valid.json.
    assert_eq!(json["itemId"], "clip-01JZ0040");
    assert_eq!(json["vaultId"], "vault-default");
    assert_eq!(json["title"], "Understanding Rust lifetimes");
    assert_eq!(json["url"], "https://example.com/blog/rust-lifetimes");
    assert_eq!(json["category"], "Programming");
    assert_eq!(json["feedSource"], "https://example.com/feed.xml");
    assert_eq!(json["captureMode"], "article");
    // unix millis (NOT an ISO string) — the T043 unit unification.
    assert!(json["savedAt"].as_i64().is_some(), "savedAt must be unix millis int");
    assert_eq!(json["savedAt"].as_i64().unwrap(), 1_733_928_660_000);
    // No body text (Principle II).
    assert!(json.get("body").is_none());
    assert!(json.get("content").is_none());
}

/// The clip.classified payload uses the SAME itemId scheme as clip.saved and
/// unix-millis classifiedAt (closes the R8 id-scheme divergence).
#[test]
fn clip_classified_payload_shares_item_id_scheme() {
    let saved = ClipSavedPayload {
        item_id: "clip-01JZ0040".to_string(),
        vault_id: "vault-default".to_string(),
        title: "t".to_string(),
        url: "https://example.com/a".to_string(),
        category: None,
        feed_source: None,
        tags: None,
        capture_mode: None,
        saved_at: 1_733_928_660_000,
    };
    let classified = ClipClassifiedPayload {
        item_id: saved.item_id.clone(),
        vault_id: saved.vault_id.clone(),
        classification: ClipClassification {
            source: "user".to_string(),
            category_id: Some("cat-1".to_string()),
            category_name: Some("Programming".to_string()),
            confidence: Some(1.0),
        },
        classified_at: 1_733_928_700_000,
    };
    let saved_json = serde_json::to_value(&saved).unwrap();
    let classified_json = serde_json::to_value(&classified).unwrap();
    // ONE id scheme: the same itemId value across both events.
    assert_eq!(saved_json["itemId"], classified_json["itemId"]);
    assert_eq!(classified_json["itemId"], "clip-01JZ0040");
    // unix millis classifiedAt (int, not ISO).
    assert!(classified_json["classifiedAt"].as_i64().is_some());
    // classification sub-object camelCase.
    assert_eq!(classified_json["classification"]["source"], "user");
    assert_eq!(classified_json["classification"]["categoryId"], "cat-1");
    assert_eq!(classified_json["classification"]["categoryName"], "Programming");
    // No body text.
    assert!(classified_json.get("body").is_none());
}

/// The feed.item.upserted payload uses unix-millis publishedAt and carries no
/// body text (the core hook already emits only inserted/changed entries).
#[test]
fn feed_item_upserted_payload_shape() {
    let payload = FeedItemUpsertedPayload {
        entry_id: "entry-1".to_string(),
        feed_id: "feed-1".to_string(),
        title: "Post".to_string(),
        url: "https://example.com/post".to_string(),
        published_at: Some(1_733_928_600_000),
    };
    let json = serde_json::to_value(&payload).unwrap();
    assert_eq!(json["entryId"], "entry-1");
    assert_eq!(json["feedId"], "feed-1");
    assert_eq!(json["title"], "Post");
    assert_eq!(json["url"], "https://example.com/post");
    assert!(json["publishedAt"].as_i64().is_some(), "publishedAt must be unix millis int");
    assert_eq!(json["publishedAt"].as_i64().unwrap(), 1_733_928_600_000);
    // No body text (Principle II).
    assert!(json.get("body").is_none());
    assert!(json.get("content").is_none());
}

/// Optional fields are omitted when absent (skip_serializing_if), so a minimal
/// payload stays lean and still matches the contract's optional-field rules.
#[test]
fn optional_fields_omitted_when_absent() {
    let payload = ClipSavedPayload {
        item_id: "clip-min".to_string(),
        vault_id: "vault-default".to_string(),
        title: "t".to_string(),
        url: "https://example.com/a".to_string(),
        category: None,
        feed_source: None,
        tags: None,
        capture_mode: None,
        saved_at: 0,
    };
    let json = serde_json::to_value(&payload).unwrap();
    assert!(json.get("category").is_none());
    assert!(json.get("feedSource").is_none());
    assert!(json.get("tags").is_none());
    assert!(json.get("captureMode").is_none());
    // Required fields present.
    assert_eq!(json["itemId"], "clip-min");
    assert_eq!(json["savedAt"], 0);
}

/// Round-trips: a payload serialises then deserialises identically (the SDK /
/// hub agree on the shape).
#[test]
fn payloads_round_trip() {
    let original = FeedItemUpsertedPayload {
        entry_id: "e1".to_string(),
        feed_id: "f1".to_string(),
        title: "t".to_string(),
        url: "https://example.com/x".to_string(),
        published_at: None,
    };
    let json = serde_json::to_string(&original).unwrap();
    let back: FeedItemUpsertedPayload = serde_json::from_str(&json).unwrap();
    assert_eq!(back, original);
}
