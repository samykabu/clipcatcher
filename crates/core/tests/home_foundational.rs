use clipperfeed_core::{
    classifier_store::ClassifierStore,
    feed::{FeedEntry, FeedStore, StoredEntry},
    home::{
        assemble_candidate_pool, estimate_minutes, CandidatePool, ClipInput, FeedInput, HomeError,
        ItemKind, ReadingEstimate, ReadingWindow,
    },
    home_store::HomeStore,
    subscriptions::{AddSubscriptionInput, Subscription, SubscriptionService},
};
use rusqlite::Connection;
use uuid::Uuid;

fn app_data() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clipperfeed.db");
    SubscriptionService::open(&path).unwrap();
    let conn = Connection::open(path).unwrap();
    (dir, conn)
}

#[test]
fn interests_are_idempotent_and_cascade_with_categories() {
    let (_dir, conn) = app_data();
    conn.pragma_update(None, "foreign_keys", false).unwrap();
    let home = HomeStore::new(&conn).unwrap();
    let classifier = ClassifierStore::new(&conn);
    let first = classifier.create_category("Science").unwrap().id;
    let second = classifier.create_category("Travel").unwrap().id;
    assert!(home.list_interests().unwrap().is_empty());
    assert!(matches!(
        home.add_interest(Uuid::nil()),
        Err(HomeError::CategoryUnavailable)
    ));

    home.add_interest(first).unwrap();
    home.add_interest(first).unwrap();
    home.add_interest(second).unwrap();
    let mut expected = vec![first, second];
    expected.sort();
    assert_eq!(home.list_interests().unwrap(), expected);

    home.remove_interest(second).unwrap();
    home.remove_interest(second).unwrap();
    assert_eq!(home.list_interests().unwrap(), [first]);
    classifier.delete_category(first).unwrap();
    assert!(home.list_interests().unwrap().is_empty());
}

#[test]
fn dismissals_are_kind_scoped_idempotent_and_batch_atomic() {
    let (dir, conn) = app_data();
    let home = HomeStore::new(&conn).unwrap();
    home.dismiss(ItemKind::FeedEntry, "shared").unwrap();
    let first_dismissed_at: i64 = conn
        .query_row("SELECT dismissed_at FROM home_dismissals", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert!(first_dismissed_at > 0);
    assert!(!home.is_dismissed(ItemKind::Clip, "shared").unwrap());
    home.dismiss_batch(&[
        (ItemKind::FeedEntry, "shared"),
        (ItemKind::Clip, "shared"),
        (ItemKind::FeedEntry, "other"),
    ])
    .unwrap();
    let count: i64 = conn
        .query_row("SELECT count(*) FROM home_dismissals", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 3);
    assert!(matches!(
        home.dismiss_batch(&[]),
        Err(HomeError::InvalidInput)
    ));
    assert!(matches!(
        home.dismiss_batch(&vec![(ItemKind::Clip, "extra"); 201]),
        Err(HomeError::InvalidInput)
    ));

    conn.execute_batch(
        "CREATE TEMP TRIGGER reject_dismissal BEFORE INSERT ON home_dismissals
         WHEN NEW.item_id = 'fail' BEGIN SELECT RAISE(ABORT, 'test failure'); END;",
    )
    .unwrap();
    assert!(matches!(
        home.dismiss_batch(&[(ItemKind::Clip, "rollback"), (ItemKind::Clip, "fail")]),
        Err(HomeError::StorageFailure(_))
    ));
    assert!(!home.is_dismissed(ItemKind::Clip, "rollback").unwrap());

    let reopened = Connection::open(dir.path().join("clipperfeed.db")).unwrap();
    let home = HomeStore::new(&reopened).unwrap();
    assert!(home.is_dismissed(ItemKind::Clip, "shared").unwrap());
    assert!(home.is_dismissed(ItemKind::FeedEntry, "shared").unwrap());
    assert!(home.is_dismissed(ItemKind::FeedEntry, "other").unwrap());
}

#[test]
fn window_has_one_unset_form_and_rejects_invalid_pairs() {
    let (_dir, conn) = app_data();
    let home = HomeStore::new(&conn).unwrap();
    assert_eq!(home.get_window().unwrap(), None);
    let window = home.set_window(Some(1439), Some(0)).unwrap().unwrap();
    assert_eq!(window.endpoints(), (1439, 0));
    for pair in [
        (Some(1), Some(1)),
        (Some(1), None),
        (None, Some(1)),
        (Some(1440), Some(0)),
        (Some(0), Some(1440)),
    ] {
        assert!(matches!(
            home.set_window(pair.0, pair.1),
            Err(HomeError::InvalidWindow)
        ));
        assert_eq!(home.get_window().unwrap(), Some(window));
    }
    assert_eq!(home.set_window(None, None).unwrap(), None);
    assert_eq!(home.get_window().unwrap(), None);
    let pair: (Option<u16>, Option<u16>) = conn
        .query_row(
            "SELECT window_start_minute, window_end_minute FROM home_settings WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(pair, (None, None));
}

#[test]
fn opened_clip_markers_are_idempotent_and_vault_scoped() {
    let (dir, conn) = app_data();
    let home = HomeStore::new(&conn).unwrap();
    assert!(!home.is_clip_opened("vault-a", "same-clip").unwrap());
    home.record_clip_opened("vault-a", "same-clip").unwrap();
    home.record_clip_opened("vault-a", "same-clip").unwrap();
    let count: i64 = conn
        .query_row("SELECT count(*) FROM home_clip_opens", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1);

    let reopened = Connection::open(dir.path().join("clipperfeed.db")).unwrap();
    let home = HomeStore::new(&reopened).unwrap();
    assert!(home.is_clip_opened("vault-a", "same-clip").unwrap());
    assert!(!home.is_clip_opened("vault-b", "same-clip").unwrap());
    assert!(!home.is_clip_opened("vault-a", "other-clip").unwrap());
}

#[test]
fn reading_estimates_round_up_at_200_words_per_minute() {
    for (words, minutes) in [(1, 1), (200, 1), (201, 2), (400, 2)] {
        assert_eq!(
            estimate_minutes(Some(&"word ".repeat(words))),
            ReadingEstimate {
                minutes,
                known: true
            }
        );
    }

    let mixed = "قِراءة\u{2003}".repeat(199) + "٣\u{00a0}Ⅳ";
    assert_eq!(
        estimate_minutes(Some(&mixed)),
        ReadingEstimate {
            minutes: 2,
            known: true
        }
    );
}

#[test]
fn reading_estimate_uses_unknown_for_absent_or_zero_word_projections() {
    // The caller supplies no body for a title-only item and an empty projection
    // for HTML with no visible text. Titles and raw tags never reach the estimator.
    let unknown = ReadingEstimate {
        minutes: 2,
        known: false,
    };
    for text in [
        None,
        Some(""),
        Some(" \u{2003}\t"),
        Some("!!! — ? 💬"),
        Some("\u{064b}"),
    ] {
        assert_eq!(estimate_minutes(text), unknown);
    }
}

fn subscribe(service: &SubscriptionService, name: &str) -> Subscription {
    service
        .add(&AddSubscriptionInput {
            feed_url: format!("https://example.test/{name}"),
            title: None,
            topic: None,
            poll_interval_minutes: None,
        })
        .unwrap()
}

fn cached_entry(
    store: &FeedStore,
    sub: &Subscription,
    name: &str,
    body: Option<String>,
) -> StoredEntry {
    store
        .upsert_entries(
            &sub.id,
            &[FeedEntry {
                entry_id: name.into(),
                permalink: None,
                title: Some(name.into()),
                published_at: None,
                updated_at: None,
                content: body,
                authors: Vec::new(),
                image_url: None,
            }],
        )
        .unwrap();
    store
        .list_entries(&sub.id, false)
        .unwrap()
        .into_iter()
        .find(|entry| entry.entry_id == name)
        .unwrap()
}

fn feed_input(entry: &StoredEntry) -> FeedInput<'_> {
    FeedInput {
        entry,
        projected_text: entry.content.as_deref(),
    }
}

fn clip_input<'a>(clip_id: &'a str, vault_id: &'a str, text: Option<&'a str>) -> ClipInput<'a> {
    ClipInput {
        clip_id,
        vault_id,
        relative_path: "clips/sample.md",
        title: "A locally saved clip",
        captured_date: None,
        modified_unix: None,
        category_id: None,
        live: true,
        readable: true,
        projected_text: text,
        cached_estimate: None,
    }
}

fn keys<'a>(pool: &CandidatePool<'a>) -> Vec<(ItemKind, &'a str)> {
    pool.candidates
        .iter()
        .map(|candidate| candidate.item_key())
        .collect()
}

#[test]
fn pool_uses_reader_read_state_and_current_live_sources() {
    let (dir, conn) = app_data();
    let path = dir.path().join("clipperfeed.db");
    let subscriptions = SubscriptionService::open(&path).unwrap();
    let mut current = subscribe(&subscriptions, "current");
    current = subscriptions
        .update(
            &current.id,
            &clipperfeed_core::subscriptions::UpdateSubscription {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    let stale = subscribe(&subscriptions, "stale");
    let feeds = FeedStore::open(&path).unwrap();
    let keep = cached_entry(&feeds, &current, "keep", None);
    let read = cached_entry(&feeds, &current, "read", None);
    feeds.set_read(&read.id, true).unwrap();
    let dismissed = cached_entry(&feeds, &current, "dismissed", None);
    let stale_entry = cached_entry(&feeds, &stale, "stale", None);
    subscriptions.remove(&stale.id).unwrap();
    let home = HomeStore::new(&conn).unwrap();
    home.dismiss(ItemKind::FeedEntry, &dismissed.id).unwrap();
    home.dismiss(ItemKind::Clip, "dismissed-clip").unwrap();
    home.record_clip_opened("vault-a", "opened-clip").unwrap();
    home.record_clip_opened("vault-b", "keep-clip").unwrap();

    let read_row = feeds
        .list_entries(&current.id, false)
        .unwrap()
        .into_iter()
        .find(|entry| entry.id == read.id)
        .unwrap();
    assert!(read_row.read);
    assert!(feeds
        .list_entries(&current.id, true)
        .unwrap()
        .iter()
        .all(|entry| entry.id != read.id));
    let feed_inputs = [&keep, &read_row, &dismissed, &stale_entry].map(feed_input);
    let clips = [
        clip_input("keep-clip", "vault-a", None),
        clip_input("opened-clip", "vault-a", None),
        clip_input("dismissed-clip", "vault-a", None),
        clip_input("other-vault", "vault-b", None),
        ClipInput {
            live: false,
            ..clip_input("missing", "vault-a", None)
        },
        ClipInput {
            readable: false,
            ..clip_input("unreadable", "vault-a", None)
        },
    ];
    let current_subscriptions = subscriptions.list().unwrap();
    assert!(!current_subscriptions[0].enabled);
    let pool = assemble_candidate_pool(
        &home,
        &current_subscriptions,
        &feed_inputs,
        &clips,
        Some("vault-a"),
        None,
    )
    .unwrap();
    assert_eq!(
        keys(&pool),
        [
            (ItemKind::FeedEntry, keep.id.as_str()),
            (ItemKind::Clip, "keep-clip")
        ]
    );

    feeds.set_read(&read.id, false).unwrap();
    let unread = feeds.list_entries(&current.id, true).unwrap();
    let feed_inputs: Vec<_> = unread.iter().map(feed_input).collect();
    let pool = assemble_candidate_pool(
        &home,
        &current_subscriptions,
        &feed_inputs,
        &clips,
        None,
        None,
    )
    .unwrap();
    let mut actual = keys(&pool);
    actual.sort_by_key(|&(_, id)| id);
    let mut expected = [
        (ItemKind::FeedEntry, keep.id.as_str()),
        (ItemKind::FeedEntry, read.id.as_str()),
    ];
    expected.sort_by_key(|&(_, id)| id);
    assert_eq!(actual, expected);
}

#[test]
fn pool_filters_each_kind_against_the_full_window_without_spending_it() {
    let (dir, conn) = app_data();
    let path = dir.path().join("clipperfeed.db");
    let subscriptions = SubscriptionService::open(&path).unwrap();
    let short = subscribe(&subscriptions, "short");
    let long = subscribe(&subscriptions, "long");
    let feeds = FeedStore::open(&path).unwrap();
    let long_text = "word ".repeat(201);
    let short_entry = cached_entry(&feeds, &short, "short entry", Some("local".into()));
    let long_entry = cached_entry(
        &feeds,
        &long,
        "signal-bearing entry",
        Some(long_text.clone()),
    );
    let category = ClassifierStore::new(&conn)
        .create_category("Signal")
        .unwrap();
    ClassifierStore::new(&conn)
        .set_feed_topic(Uuid::parse_str(&long.id).unwrap(), category.id, None)
        .unwrap();
    let home = HomeStore::new(&conn).unwrap();
    let feed_inputs = [&long_entry, &short_entry].map(feed_input);
    let clips = [
        clip_input("long-clip", "vault", Some(&long_text)),
        clip_input("short-clip", "vault", Some("text")),
        clip_input("title-only", "vault", None),
    ];
    let window = ReadingWindow::from_minutes(Some(1439), Some(0)).unwrap();
    let pool = assemble_candidate_pool(
        &home,
        &[short, long],
        &feed_inputs,
        &clips,
        Some("vault"),
        window,
    )
    .unwrap();
    assert!(pool.has_over_budget);
    assert_eq!(
        keys(&pool),
        [
            (ItemKind::FeedEntry, short_entry.id.as_str()),
            (ItemKind::Clip, "short-clip")
        ]
    );
    assert!(pool.candidates.iter().all(|item| item.estimate
        == ReadingEstimate {
            minutes: 1,
            known: true
        }));
}

fn fixture<T: serde::de::DeserializeOwned>(name: &str) -> T {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/home")
        .join(format!("{name}.json"));
    let contents = std::fs::read_to_string(&path).unwrap();
    serde_json::from_str(&contents).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

use serde::Deserialize;

#[derive(Deserialize)]
#[serde(remote = "StoredEntry", deny_unknown_fields)]
struct EntryRow {
    id: String,
    subscription_id: String,
    entry_id: String,
    permalink: Option<String>,
    title: Option<String>,
    published_at: Option<i64>,
    explicit_published_at: Option<i64>,
    fetched_at: i64,
    read: bool,
    content: Option<String>,
    authors: Vec<String>,
    image_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryFixture {
    #[serde(with = "EntryRow")]
    entry: StoredEntry,
    projected_text: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClipFixture {
    clip_id: String,
    vault_id: String,
    relative_path: String,
    title: String,
    captured_date: Option<String>,
    modified_unix: Option<i64>,
    category_id: Option<Uuid>,
    live: bool,
    readable: bool,
    projected_text: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LabelsFixture {
    classifier_categories: Vec<CategoryRow>,
    clip_labels: Vec<LabelRow>,
}

#[derive(Deserialize)]
#[serde(
    remote = "clipperfeed_core::classifier_store::Category",
    deny_unknown_fields
)]
struct CategoryRowDef {
    id: Uuid,
    name: String,
    created_at: i64,
}

#[derive(Deserialize)]
struct CategoryRow(#[serde(with = "CategoryRowDef")] clipperfeed_core::classifier_store::Category);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LabelRow {
    id: Uuid,
    clip_path: String,
    category_id: Uuid,
    confirmed_at: i64,
    vault_scope: String,
    verified: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FeedTopicRow {
    id: Uuid,
    subscription_id: Uuid,
    category_id: Uuid,
    created_at: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActivityFixture {
    classifier_settings: Vec<RetentionRow>,
    classifier_activity: Vec<ActivityRow>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetentionRow {
    id: i64,
    activity_retention: bool,
    updated_at: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActivityRow {
    id: Uuid,
    category_id: Uuid,
    observed_at: i64,
    kind: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InterestRow {
    category_id: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClipOpenRow {
    vault_id: String,
    clip_id: String,
}

#[derive(Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct WindowRow {
    window_start_minute: Option<u16>,
    window_end_minute: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectedFixture {
    now_unix: i64,
    snapshots: std::collections::HashMap<String, ExpectedSnapshot>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectedSnapshot {
    recommended: Vec<ExpectedRecommendation>,
    new_from_feeds: Vec<String>,
    by_category: Vec<ExpectedCategory>,
    recent_clips: Vec<String>,
    empty_state: String,
    vault_status: String,
    window: WindowRow,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectedRecommendation {
    kind: ItemKind,
    item_id: String,
    reason: String,
    estimated_minutes: u32,
    estimated_minutes_known: bool,
    score: Option<i32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectedCategory {
    category_id: Option<Uuid>,
    name: String,
    clip_count: usize,
}

#[test]
fn snapshot_fixtures_load_into_the_store_estimator_and_pool() {
    use clipperfeed_core::home::{
        FRESHNESS_HORIZON_S, PANEL_CATEGORIES, PANEL_NEW_FEEDS, PANEL_RECENT_CLIPS,
        PANEL_RECOMMENDED,
    };
    use std::collections::{HashMap, HashSet};

    let subscriptions: Vec<Subscription> = fixture("subscriptions");
    let entries: Vec<EntryFixture> = fixture("entries");
    let clip_rows: Vec<ClipFixture> = fixture("clips");
    let labels: LabelsFixture = fixture("labels");
    let topics: Vec<FeedTopicRow> = fixture("feed_topics");
    let activity: ActivityFixture = fixture("activity");
    let interests: Vec<InterestRow> = fixture("interests");
    let windows: HashMap<String, WindowRow> = fixture("window");
    let opens: Vec<ClipOpenRow> = fixture("clip_opens");
    let expected: ExpectedFixture = fixture("expected");

    assert_eq!(subscriptions.len(), 50);
    assert_eq!(entries.len(), 2150);
    assert_eq!(clip_rows.len(), 307);
    assert_eq!(labels.clip_labels.len(), 500);
    assert_eq!(activity.classifier_activity.len(), 50);

    let sub_ids: HashSet<_> = subscriptions.iter().map(|sub| sub.id.as_str()).collect();
    let category_names: HashMap<_, _> = labels
        .classifier_categories
        .iter()
        .map(|CategoryRow(category)| (category.id, category.name.as_str()))
        .collect();
    let clip_labels: HashMap<_, _> = labels
        .clip_labels
        .iter()
        .map(|label| (label.clip_path.as_str(), label.category_id))
        .collect();
    assert_eq!(clip_labels.len(), labels.clip_labels.len());
    let mut evidence_ids = HashSet::new();
    for label in &labels.clip_labels {
        assert!(evidence_ids.insert(label.id));
        assert!(label.verified && label.clip_path.starts_with(&label.vault_scope));
        assert!(label.confirmed_at <= expected.now_unix);
        assert!(category_names.contains_key(&label.category_id));
    }
    for topic in &topics {
        assert!(evidence_ids.insert(topic.id));
        assert!(sub_ids.contains(topic.subscription_id.to_string().as_str()));
        assert!(category_names.contains_key(&topic.category_id));
        assert!(topic.created_at <= expected.now_unix);
    }

    let activity_rows = &activity.classifier_activity;
    assert_eq!(
        activity
            .classifier_settings
            .iter()
            .map(|row| row.activity_retention)
            .collect::<Vec<_>>(),
        [true, false]
    );
    assert!(activity
        .classifier_settings
        .iter()
        .all(|row| row.id == 1 && row.updated_at == expected.now_unix));
    for row in activity_rows {
        assert!(evidence_ids.insert(row.id));
        assert!(category_names.contains_key(&row.category_id));
    }
    assert!(activity_rows
        .iter()
        .any(|row| row.observed_at > expected.now_unix));
    assert!(activity_rows
        .iter()
        .any(|row| row.observed_at < expected.now_unix - FRESHNESS_HORIZON_S));
    assert!(activity_rows.iter().any(|row| row.kind != "open"));

    let (_dir, conn) = app_data();
    let home = HomeStore::new(&conn).unwrap();
    for CategoryRow(category) in &labels.classifier_categories {
        conn.execute(
            "INSERT INTO classifier_categories (id, name, created_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![category.id.to_string(), category.name, category.created_at],
        )
        .unwrap();
    }
    for row in &interests {
        home.add_interest(row.category_id).unwrap();
    }
    assert_eq!(
        home.list_interests().unwrap(),
        interests
            .iter()
            .map(|row| row.category_id)
            .collect::<Vec<_>>()
    );
    for row in &opens {
        home.record_clip_opened(&row.vault_id, &row.clip_id)
            .unwrap();
        assert!(home.is_clip_opened(&row.vault_id, &row.clip_id).unwrap());
    }
    for row in windows.values() {
        let window = home
            .set_window(row.window_start_minute, row.window_end_minute)
            .unwrap();
        assert_eq!(home.get_window().unwrap(), window);
    }
    let ranked = &expected.snapshots["ranked"];
    assert_eq!(ranked.window, windows["overnight"]);
    let window = home
        .set_window(
            ranked.window.window_start_minute,
            ranked.window.window_end_minute,
        )
        .unwrap();

    let feeds: Vec<_> = entries
        .iter()
        .map(|row| {
            assert!(sub_ids.contains(row.entry.subscription_id.as_str()));
            FeedInput {
                entry: &row.entry,
                projected_text: row
                    .projected_text
                    .as_deref()
                    .or(row.entry.content.as_deref()),
            }
        })
        .collect();
    let clips: Vec<_> = clip_rows
        .iter()
        .map(|row| {
            let label_key = format!("{}:{}:{}", row.vault_id.len(), row.vault_id, row.clip_id);
            assert_eq!(
                row.category_id,
                clip_labels.get(label_key.as_str()).copied()
            );
            ClipInput {
                clip_id: &row.clip_id,
                vault_id: &row.vault_id,
                relative_path: &row.relative_path,
                title: &row.title,
                captured_date: row.captured_date.as_deref(),
                modified_unix: row.modified_unix,
                category_id: row.category_id,
                live: row.live,
                readable: row.readable,
                projected_text: row.projected_text.as_deref(),
                cached_estimate: None,
            }
        })
        .collect();
    let pool = assemble_candidate_pool(
        &home,
        &subscriptions,
        &feeds,
        &clips,
        Some("vault-a"),
        window,
    )
    .unwrap();
    assert!(!pool.has_over_budget);
    let items: HashMap<_, _> = pool
        .candidates
        .iter()
        .map(|candidate| (candidate.item_key(), candidate.estimate))
        .collect();
    assert_eq!(
        items
            .keys()
            .filter(|(kind, _)| *kind == ItemKind::FeedEntry)
            .count(),
        2050
    );
    assert_eq!(
        items
            .keys()
            .filter(|(kind, _)| *kind == ItemKind::Clip)
            .count(),
        302
    );
    assert_eq!(
        items[&(ItemKind::FeedEntry, "feed-00-03")],
        ReadingEstimate {
            minutes: 2,
            known: false
        }
    );
    assert!(!items.contains_key(&(ItemKind::FeedEntry, "feed-00-00")));
    assert!(!items.contains_key(&(ItemKind::Clip, "vault-a/clip-001")));

    for snapshot in expected.snapshots.values() {
        assert!(snapshot.recommended.len() <= PANEL_RECOMMENDED);
        assert!(snapshot.new_from_feeds.len() <= PANEL_NEW_FEEDS);
        assert!(snapshot.by_category.len() <= PANEL_CATEGORIES);
        assert!(snapshot.recent_clips.len() <= PANEL_RECENT_CLIPS);
        assert!(matches!(
            snapshot.vault_status.as_str(),
            "readWrite" | "readOnly" | "unavailable"
        ));
        ReadingWindow::from_minutes(
            snapshot.window.window_start_minute,
            snapshot.window.window_end_minute,
        )
        .unwrap();
        for card in &snapshot.recommended {
            let estimate = items[&(card.kind, card.item_id.as_str())];
            assert!(!card.reason.is_empty());
            assert_eq!(estimate.minutes, card.estimated_minutes);
            assert_eq!(estimate.known, card.estimated_minutes_known);
            assert!(card.score.is_none_or(|score| (0..=90).contains(&score)));
        }
        for id in &snapshot.new_from_feeds {
            assert!(items.contains_key(&(ItemKind::FeedEntry, id.as_str())));
        }
        for id in &snapshot.recent_clips {
            assert!(clips
                .iter()
                .any(|clip| clip.clip_id == id && clip.live && clip.readable));
        }
        for group in &snapshot.by_category {
            assert!(group.clip_count > 0);
            assert_eq!(
                group
                    .category_id
                    .map(|id| category_names[&id])
                    .unwrap_or("Unclassified"),
                group.name
            );
        }
    }
    for (name, state) in [
        ("ranked", "None"),
        ("fallback", "None"),
        ("add_feed", "AddFeed"),
        ("all_caught_up", "AllCaughtUp"),
        ("empty_cache", "AllCaughtUp"),
        ("nothing_fits_window", "NothingFitsWindow"),
    ] {
        assert_eq!(expected.snapshots[name].empty_state, state);
    }

    let no_fit = &expected.snapshots["nothing_fits_window"];
    assert_eq!(no_fit.window, windows["no_fit"]);
    let window = ReadingWindow::from_minutes(
        no_fit.window.window_start_minute,
        no_fit.window.window_end_minute,
    )
    .unwrap();
    let oversized: Vec<_> = feeds
        .into_iter()
        .filter(|feed| feed.entry.id == no_fit.new_from_feeds[0])
        .collect();
    let pool =
        assemble_candidate_pool(&home, &subscriptions, &oversized, &[], None, window).unwrap();
    assert!(pool.has_over_budget && pool.candidates.is_empty());
}
