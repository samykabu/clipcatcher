//! F10 Home recommendation integration tests.

#[path = "common/home_scoring.rs"]
mod fixture;

use clipperfeed_core::{
    classifier_store::ClassifierStore,
    home::{
        self, EmptyState, HomeSnapshotInput, ItemKind, Score, VaultStatus, FRESHNESS_HORIZON_S,
    },
    home_store::HomeStore,
    subscriptions::UpdateSubscription,
    VaultService, WriteClipInput,
};
use fixture::*;
use rusqlite::params;
use uuid::Uuid;

#[test]
fn ranked_scores_keep_live_confirmations_independent_of_eligibility() {
    let (_dir, conn, subs) = database();
    let store = HomeStore::new(&conn).unwrap();
    let classifier = ClassifierStore::new(&conn);
    let confirmed = classifier.create_category("Science").unwrap().id;
    let manual = classifier.create_category("Travel").unwrap().id;
    let science = subscription(&subs, "science");
    let travel = subscription(&subs, "travel");
    for (sub, topic) in [(&science, confirmed), (&travel, manual)] {
        classifier
            .set_feed_topic(Uuid::parse_str(&sub.id).unwrap(), topic, None)
            .unwrap();
        store.add_interest(topic).unwrap();
    }
    let future = entry(&science, "future", Some(NOW + 300), NOW - 1);
    let mid = entry(&travel, "mid", None, NOW - FRESHNESS_HORIZON_S / 2);
    let old = entry(&travel, "old", Some(NOW - FRESHNESS_HORIZON_S), NOW);
    let mut clips = [
        clip("dismissed", Some(confirmed), Some(NOW)),
        clip("opened", Some(confirmed), Some(NOW)),
    ];
    store.dismiss(ItemKind::Clip, "dismissed").unwrap();
    store.record_clip_opened("vault-a", "opened").unwrap();

    let mut feeds = [feed(&old), feed(&future), feed(&mid)];
    let subscriptions = [travel, science];
    let result = snapshot(&store, &subscriptions, &feeds, &clips);
    let cards = &result.recommended;
    assert_eq!(
        cards
            .iter()
            .map(|card| card.item_id.as_str())
            .collect::<Vec<_>>(),
        ["future", "mid", "old"]
    );
    assert_eq!(
        cards[0].score,
        Score {
            topic: 60,
            interest: 15,
            freshness: 10,
            activity: 0
        }
    );
    assert_eq!(
        cards[1].score,
        Score {
            topic: 25,
            interest: 15,
            freshness: 5,
            activity: 0
        }
    );
    assert_eq!(cards[2].score.freshness, 0);
    assert_eq!(cards[0].reason, "Confirmed topic \u{2014} Science");
    assert_eq!(cards[1].reason, "Your interest \u{2014} Travel");
    assert_eq!(result.new_from_feeds[0].published_at, Some(NOW));
    assert_eq!(
        result.new_from_feeds[1].published_at,
        Some(NOW - FRESHNESS_HORIZON_S / 2)
    );
    assert_eq!(result.evidence_epoch, 19);
    feeds.reverse();
    clips.reverse();
    let reversed = snapshot(&store, &subscriptions, &feeds, &clips);
    assert_eq!(
        reversed
            .recommended
            .iter()
            .map(|card| &card.item_id)
            .collect::<Vec<_>>(),
        cards.iter().map(|card| &card.item_id).collect::<Vec<_>>()
    );
    for excluded in 0..clips.len() {
        clips[excluded].readable = false;
        assert_eq!(
            snapshot(&store, &subscriptions, &feeds, &clips).recommended[0]
                .score
                .topic,
            60
        );
        clips[excluded].readable = true;
    }
    assert_eq!(
        snapshot(&store, &subscriptions, &feeds, &[]).recommended[0]
            .score
            .topic,
        25
    );
    assert_eq!(result.recent_clips.len(), 2);
}

#[test]
fn browse_cutoffs_are_stable_and_keep_paused_and_dismissed_items() {
    let (_dir, conn, subs) = database();
    let store = HomeStore::new(&conn).unwrap();
    let active = subscription(&subs, "active");
    let paused = subscription(&subs, "paused");
    let paused = subs
        .update(
            &paused.id,
            &UpdateSubscription {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
    let mut categories = ["Science", "Sports", "Travel", "History", "Architecture"].map(|name| {
        ClassifierStore::new(&conn)
            .create_category(name)
            .unwrap()
            .id
    });
    categories.sort_unstable();
    let mut entries = vec![
        entry(&active, "f5", Some(-3), NOW),
        entry(&active, "f4", Some(-2), NOW),
        entry(&paused, "f3", None, -1),
        entry(&active, "f2", Some(NOW), NOW),
        entry(&active, "f1", Some(NOW), NOW),
    ];
    entries
        .extend((0..2_000).map(|index| entry(&active, &format!("older-{index}"), Some(-4), NOW)));
    let feeds: Vec<_> = entries.iter().map(feed).collect();
    let mut clips = [
        clip("a4", Some(categories[3]), Some(-1)),
        clip("a3", Some(categories[2]), Some(-1)),
        clip("a2", Some(categories[1]), Some(-1)),
        clip("a1", Some(categories[0]), Some(-1)),
        clip("a0", Some(categories[4]), Some(-5)),
        clip("unknown", None, None),
    ];
    clips[1].captured_date = Some("invalid");
    clips[3].captured_date = Some("1969-12-31T23:59:59Z");
    clips[3].modified_unix = Some(2);
    let subscriptions = [active, paused];
    let before = snapshot(&store, &subscriptions, &feeds, &clips);
    assert_eq!(before.recommended.len(), 3);
    assert!(before
        .recommended
        .iter()
        .all(|card| card.kind == ItemKind::Clip));
    assert!(before.recommended.iter().any(|card| card.item_id == "a2"));

    store.dismiss(ItemKind::Clip, "a2").unwrap();
    store.dismiss(ItemKind::FeedEntry, "f2").unwrap();
    let result = snapshot(&store, &subscriptions, &feeds, &clips);
    assert_eq!(
        result
            .new_from_feeds
            .iter()
            .map(|card| card.item_id.as_str())
            .collect::<Vec<_>>(),
        ["f1", "f2", "f3", "f4"]
    );
    assert_eq!(
        result
            .recent_clips
            .iter()
            .map(|card| (card.item_id.as_str(), card.captured_at))
            .collect::<Vec<_>>(),
        [("a1", Some(-1)), ("a2", Some(-1)), ("a3", Some(-1))]
    );
    assert_eq!(
        result
            .by_category
            .iter()
            .map(|group| group.category_id.unwrap())
            .collect::<Vec<_>>(),
        categories
    );
    assert!(result
        .recommended
        .iter()
        .all(|card| card.kind == ItemKind::Clip));
    assert_eq!(result.recommended.len(), 3);
    assert!(result.recommended.iter().all(|card| card.item_id != "a2"));

    let mut clips_with_four_categories = clips;
    clips_with_four_categories[4].live = false;
    let result = snapshot(&store, &subscriptions, &feeds, &clips_with_four_categories);
    assert_eq!(
        result
            .by_category
            .iter()
            .map(|group| (group.category_id, group.clip_count))
            .collect::<Vec<_>>(),
        [
            Some(categories[0]),
            Some(categories[1]),
            Some(categories[2]),
            Some(categories[3]),
            None
        ]
        .map(|id| (id, 1))
    );
    assert_eq!(result.by_category.last().unwrap().name, "Unclassified");

    let ranked = [
        clip("match", Some(categories[0]), Some(-1)),
        clip("a", None, Some(-1)),
        clip("b", None, None),
    ];
    let sub = subscription(&subs, "tie");
    let feed_tie = entry(&sub, "z", Some(-1), NOW);
    let result = snapshot(&store, &[sub], &[feed(&feed_tie)], &ranked);
    assert_eq!(
        result
            .recommended
            .iter()
            .map(|card| (card.kind, card.item_id.as_str()))
            .collect::<Vec<_>>(),
        [
            (ItemKind::Clip, "match"),
            (ItemKind::FeedEntry, "z"),
            (ItemKind::Clip, "a")
        ]
    );
    assert_eq!(result.recommended[1].reason, "Recent unread item");
    assert_eq!(result.recommended[2].reason, "Recently saved clip");
}

#[test]
fn budget_scans_ranked_order_once_and_reports_empty_states() {
    let (_dir, conn, subs) = database();
    let store = HomeStore::new(&conn).unwrap();
    assert_eq!(
        snapshot(&store, &[], &[], &[]).empty_state,
        EmptyState::AddFeed
    );
    let sub = subscription(&subs, "window");
    assert_eq!(
        snapshot(&store, std::slice::from_ref(&sub), &[], &[]).empty_state,
        EmptyState::AllCaughtUp
    );
    let classifier = ClassifierStore::new(&conn);
    let topic = classifier.create_category("Science").unwrap().id;
    classifier
        .set_feed_topic(Uuid::parse_str(&sub.id).unwrap(), topic, None)
        .unwrap();
    let times = [6, 5, 4, 3];
    let entries: Vec<_> = times
        .iter()
        .enumerate()
        .map(|(i, min)| {
            let mut row = entry(&sub, &min.to_string(), Some(NOW - i as i64), NOW);
            row.content = Some("word ".repeat(min * 200));
            row
        })
        .collect();
    let feeds: Vec<_> = entries.iter().map(feed).collect();
    let subscriptions = std::slice::from_ref(&sub);
    let unset = snapshot(&store, subscriptions, &feeds, &[]);
    assert_eq!(unset.window, None);
    assert_eq!(unset.recommended.len(), 3);

    store.set_window(Some(1435), Some(5)).unwrap();
    for (start, end) in [(Some(5), Some(5)), (None, Some(5)), (Some(5), None)] {
        assert!(matches!(
            store.set_window(start, end),
            Err(home::HomeError::InvalidWindow)
        ));
    }
    let result = snapshot(&store, subscriptions, &feeds, &[]);
    assert_eq!(
        result
            .recommended
            .iter()
            .map(|card| card.estimate.minutes)
            .collect::<Vec<_>>(),
        [6, 4]
    );
    assert_eq!(result.window.unwrap().endpoints(), (1435, 5));
    store.set_window(Some(0), Some(1)).unwrap();
    let result = snapshot(&store, &[sub], &feeds, &[]);
    assert_eq!(result.empty_state, EmptyState::NothingFitsWindow);
    assert!(result.recommended.is_empty());
    assert_eq!(result.new_from_feeds.len(), 4);
    store.set_window(None, None).unwrap();
    assert_eq!(store.get_window().unwrap(), None);
}

#[test]
fn reading_time_counts_only_the_projected_body_and_charges_unknown_two_minutes() {
    use home::{estimate_minutes, ReadingEstimate};

    for (words, minutes) in [(1, 1), (200, 1), (201, 2), (400, 2)] {
        assert_eq!(
            estimate_minutes(Some(&"word ".repeat(words))),
            ReadingEstimate {
                minutes,
                known: true
            }
        );
    }
    let arabic = "\u{0643}\u{062a}\u{0627}\u{0628}\u{2003}".repeat(201);
    assert_eq!(
        estimate_minutes(Some(&arabic)),
        ReadingEstimate {
            minutes: 2,
            known: true
        }
    );
    // ASCII-only splitting must still match Unicode whitespace semantics.
    let ascii = "...word\u{000b}".repeat(201);
    assert_eq!(
        estimate_minutes(Some(&ascii)),
        estimate_minutes(Some(&(ascii.clone() + "\u{061f}")))
    );
    assert_eq!(estimate_minutes(Some(&ascii)).minutes, 2);

    let unknown = ReadingEstimate {
        minutes: 2,
        known: false,
    };
    let markup_only =
        home::project_reading_text("<div><img src='https://example.test/private'></div>");
    for text in [
        None,
        Some(""),
        Some("... !? \u{060c} \u{061f}"),
        Some(markup_only.as_ref()),
    ] {
        assert_eq!(estimate_minutes(text), unknown);
    }

    let (_dir, conn, subs) = database();
    let store = HomeStore::new(&conn).unwrap();
    let subscriptions = [subscription(&subs, "reading-time")];
    let mut title_only = entry(&subscriptions[0], "title-only", Some(NOW), NOW);
    let title = "title ".repeat(401);
    title_only.title = Some(title.clone());
    let mut short = entry(&subscriptions[0], "short", Some(NOW - 1), NOW);
    short.content = Some("body".into());
    let document = format!("---\ntitle: {title}\n---\n");
    let (frontmatter, _, body) =
        clipperfeed_core::Frontmatter::parse_preserving_body(&document).unwrap();
    let mut saved = clip("frontmatter-only", None, Some(NOW));
    saved.title = &frontmatter.title;
    saved.projected_text = Some(body);
    let feeds = [feed(&title_only), feed(&short)];
    let clips = [saved];

    store.set_window(Some(0), Some(2)).unwrap();
    let result = snapshot(&store, &subscriptions, &feeds, &clips);
    assert_eq!(result.recommended.len(), 1);
    assert_eq!(result.recommended[0].item_id, "title-only");
    assert_eq!(result.recommended[0].estimate, unknown);
    assert_eq!(result.new_from_feeds[0].estimate, unknown);
    assert_eq!(result.recent_clips[0].estimate, unknown);

    store.set_window(Some(0), Some(1)).unwrap();
    let result = snapshot(&store, &subscriptions, &feeds, &clips);
    assert_eq!(result.recommended.len(), 1);
    assert_eq!(result.recommended[0].item_id, "short");
}

#[test]
fn cold_start_distinguishes_no_sources_from_an_empty_feed_cache() {
    let (_dir, conn, subs) = database();
    let store = HomeStore::new(&conn).unwrap();

    let empty = snapshot(&store, &[], &[], &[]);
    assert_eq!(empty.empty_state, EmptyState::AddFeed);
    assert!(empty.recommended.is_empty());

    let configured = snapshot(&store, &[subscription(&subs, "new")], &[], &[]);
    // HomeView uses this discriminator to offer the link to Feeds.
    assert_eq!(configured.empty_state, EmptyState::AllCaughtUp);
    assert_eq!(
        serde_json::to_value(configured.empty_state).unwrap(),
        "AllCaughtUp"
    );
    assert!(configured.recommended.is_empty());
    assert!(configured.new_from_feeds.is_empty());
}

#[test]
fn cold_start_orders_unread_feeds_with_signed_timestamps_and_stable_ties() {
    let (_dir, conn, subs) = database();
    let store = HomeStore::new(&conn).unwrap();
    let sub = subscription(&subs, "feed");
    let mut read = entry(&sub, "read", Some(NOW), NOW);
    read.read = true;
    let entries = [
        entry(&sub, "unknown", None, i64::MIN),
        entry(&sub, "pre-epoch", Some(-1), NOW),
        entry(&sub, "b", Some(NOW - 1), NOW),
        entry(&sub, "a", None, NOW - 1),
        read,
    ];
    let feeds: Vec<_> = entries.iter().map(feed).collect();
    let result = snapshot(&store, &[sub], &feeds, &[]);
    assert_eq!(result.empty_state, EmptyState::None);
    assert_eq!(
        result
            .recommended
            .iter()
            .map(|card| (card.item_id.as_str(), card.reason.as_str()))
            .collect::<Vec<_>>(),
        [
            ("a", "Recent unread item"),
            ("b", "Recent unread item"),
            ("pre-epoch", "Recent unread item"),
        ]
    );
    assert_eq!(result.new_from_feeds[2].published_at, Some(-1));
    assert_eq!(result.new_from_feeds[3].item_id, "unknown");
    assert_eq!(result.new_from_feeds[3].published_at, None);
}

#[test]
fn fallback_uses_clips_only_after_feed_eligibility_and_window_filtering() {
    let (_dir, conn, subs) = database();
    let store = HomeStore::new(&conn).unwrap();
    let classifier = ClassifierStore::new(&conn);
    let topic = classifier.create_category("Science").unwrap().id;
    let tagged = subscription(&subs, "tagged");
    let untagged = subscription(&subs, "untagged");
    classifier
        .set_feed_topic(Uuid::parse_str(&tagged.id).unwrap(), topic, None)
        .unwrap();
    store.add_interest(topic).unwrap();
    let mut oversized = entry(&tagged, "oversized", Some(NOW), NOW);
    let long_text = "word ".repeat(601);
    oversized.content = Some(long_text.clone());
    let mut short = entry(&untagged, "short", Some(NOW - 1), NOW);
    let mut clips = [
        clip("b", None, Some(NOW)),
        clip("a", None, Some(NOW)),
        clip("c", None, None),
        clip("d", None, None),
    ];
    for clip in &mut clips {
        clip.projected_text = Some("word");
    }
    let subscriptions = [tagged, untagged];
    let unset = snapshot(
        &store,
        &subscriptions,
        &[feed(&oversized), feed(&short)],
        &clips,
    );
    assert_eq!(unset.recommended[0].item_id, "oversized");
    assert_eq!(unset.recommended[0].score.interest, 15);

    store.set_window(Some(0), Some(3)).unwrap();
    let result = snapshot(
        &store,
        &subscriptions,
        &[feed(&oversized), feed(&short)],
        &clips,
    );
    assert_eq!(result.recommended.len(), 1);
    assert_eq!(result.recommended[0].item_id, "short");
    // Ranked mode would include the newer, individually fitting clips.
    assert_eq!(result.new_from_feeds[0].item_id, "oversized");
    assert_eq!(result.recent_clips.len(), 3);

    short.content = Some(long_text);
    let result = snapshot(
        &store,
        &subscriptions,
        &[feed(&oversized), feed(&short)],
        &clips,
    );
    assert_eq!(result.empty_state, EmptyState::None);
    assert_eq!(
        result
            .recommended
            .iter()
            .map(|card| (card.item_id.as_str(), card.reason.as_str()))
            .collect::<Vec<_>>(),
        [
            ("a", "Recently saved clip"),
            ("b", "Recently saved clip"),
            ("c", "Recently saved clip"),
        ]
    );
}

#[test]
fn sparse_history_requires_evidence_matching_an_eligible_item() {
    let (_dir, conn, subs) = database();
    let store = HomeStore::new(&conn).unwrap();
    let classifier = ClassifierStore::new(&conn);
    let topic = classifier.create_category("Science").unwrap().id;
    let tagged = subscription(&subs, "later-tagged");
    let untagged = subscription(&subs, "untagged");
    let older = entry(&tagged, "older", Some(NOW - 1), NOW);
    let newer = entry(&untagged, "newer", Some(NOW), NOW);
    classifier.set_activity_retention(true).unwrap();
    conn.execute(
        "INSERT INTO classifier_activity VALUES ('open', ?1, ?2, 'open')",
        params![topic.to_string(), NOW],
    )
    .unwrap();
    store.record_clip_opened("vault-a", "labeled").unwrap();
    let feeds = [feed(&older), feed(&newer)];
    let fresh_clip = clip("fresh", None, Some(NOW));
    let subscriptions = [tagged, untagged];
    let result = snapshot(
        &store,
        &subscriptions,
        &feeds,
        &[
            clip("labeled", Some(topic), Some(NOW)),
            clip("fresh", None, Some(NOW)),
        ],
    );
    assert_eq!(
        result
            .recommended
            .iter()
            .map(|card| (card.item_id.as_str(), card.score.activity))
            .collect::<Vec<_>>(),
        [("newer", 0), ("older", 0)]
    );

    classifier
        .set_feed_topic(Uuid::parse_str(&subscriptions[0].id).unwrap(), topic, None)
        .unwrap();
    let result = snapshot(&store, &subscriptions, &feeds, &[fresh_clip]);
    assert_eq!(result.recommended[0].item_id, "older");
    assert_eq!(result.recommended[0].score.topic, 25);
    assert_eq!(result.recommended.len(), 3);
    assert!(result
        .recommended
        .iter()
        .any(|card| card.item_id == "fresh"));
}

#[test]
fn vault_unavailable_drops_live_labels_but_keeps_activity_and_its_epoch() {
    let (_dir, conn, subs) = database();
    let store = HomeStore::new(&conn).unwrap();
    let classifier = ClassifierStore::new(&conn);
    let topic = classifier.create_category("Science").unwrap().id;
    let sub = subscription(&subs, "science");
    classifier
        .set_feed_topic(Uuid::parse_str(&sub.id).unwrap(), topic, None)
        .unwrap();
    classifier.set_activity_retention(true).unwrap();
    conn.execute(
        "INSERT INTO classifier_activity VALUES ('earlier', ?1, ?2, 'open'), ('latest', ?1, ?3, 'open')",
        params![topic.to_string(), NOW - FRESHNESS_HORIZON_S, NOW],
    )
    .unwrap();
    let entry = entry(&sub, "cached", Some(NOW), NOW);
    let read_vault = |vault_status, evidence_epoch| {
        home::build_snapshot(
            &store,
            &[feed(&entry)],
            &[clip("saved", Some(topic), Some(NOW))],
            HomeSnapshotInput {
                now_unix: NOW,
                subscriptions: std::slice::from_ref(&sub),
                vault_id: Some("vault-a"),
                vault_status,
                evidence_epoch,
            },
        )
        .unwrap()
    };

    let read_only = read_vault(VaultStatus::ReadOnly, 42);
    assert_eq!(read_only.vault_status, VaultStatus::ReadOnly);
    assert_eq!(read_only.recommended[0].score.topic, 60);
    assert_eq!(read_only.recommended[1].item_id, "saved");
    assert_eq!(read_only.recent_clips[0].item_id, "saved");
    assert_eq!(read_only.evidence_epoch, 42);

    let unavailable = read_vault(VaultStatus::Unavailable, 43);
    assert_eq!(unavailable.vault_status, VaultStatus::Unavailable);
    assert_eq!(unavailable.empty_state, EmptyState::None);
    assert!(unavailable.by_category.is_empty());
    assert!(unavailable.recent_clips.is_empty());
    assert_eq!(unavailable.recommended.len(), 1);
    let card = &unavailable.recommended[0];
    assert_eq!(card.item_id, "cached");
    assert_eq!(
        card.score,
        Score {
            topic: 25,
            interest: 0,
            freshness: 10,
            activity: 2,
        }
    );
    assert_eq!(
        card.reason,
        "Feed topic \u{2014} Science \u{b7} Opened clips in Science"
    );
    assert_eq!(unavailable.evidence_epoch, 43);
}

#[test]
fn caught_up_keeps_browse_panels_and_drops_stale_sources() {
    let (_dir, conn, subs) = database();
    let store = HomeStore::new(&conn).unwrap();
    let sub = subscription(&subs, "active");
    let removed = subscription(&subs, "removed");
    let mut read = entry(&sub, "read", None, NOW);
    read.read = true;
    let dismissed = entry(&sub, "dismissed", None, NOW);
    let stale = entry(&removed, "stale", None, NOW);
    store.dismiss(ItemKind::FeedEntry, "dismissed").unwrap();
    store.record_clip_opened("vault-a", "opened").unwrap();
    let mut missing = clip("missing", None, Some(NOW));
    missing.live = false;

    let result = snapshot(
        &store,
        &[sub],
        &[feed(&read), feed(&dismissed), feed(&stale)],
        &[missing, clip("opened", None, Some(NOW))],
    );
    assert_eq!(result.empty_state, EmptyState::AllCaughtUp);
    assert!(result.recommended.is_empty());
    assert_eq!(result.new_from_feeds.len(), 1);
    assert_eq!(result.new_from_feeds[0].item_id, "dismissed");
    assert_eq!(result.recent_clips.len(), 1);
    assert_eq!(result.recent_clips[0].item_id, "opened");
}

#[test]
fn activity_is_inclusive_capped_and_fails_closed() {
    let (_dir, conn, subs) = database();
    let store = HomeStore::new(&conn).unwrap();
    let classifier = ClassifierStore::new(&conn);
    let topic = classifier.create_category("Science").unwrap().id;
    let sub = subscription(&subs, "activity");
    classifier
        .set_feed_topic(Uuid::parse_str(&sub.id).unwrap(), topic, None)
        .unwrap();
    let entry = entry(&sub, "activity", None, NOW);
    let sub = [sub];
    let score = || {
        snapshot(&store, &sub, &[feed(&entry)], &[])
            .recommended
            .remove(0)
    };
    let add = |id: &str, time, kind| {
        conn.execute(
            "INSERT INTO classifier_activity VALUES (?1, ?2, ?3, ?4)",
            params![id, topic.to_string(), time, kind],
        )
        .unwrap();
    };
    add("left", NOW - FRESHNESS_HORIZON_S, "open");
    add("right", NOW, "open");
    add("expired", NOW - FRESHNESS_HORIZON_S - 1, "open");
    add("future", NOW + 1, "open");
    add("other", NOW, "confirm");
    assert_eq!(score().score.activity, 0);
    classifier.set_activity_retention(true).unwrap();
    assert_eq!(score().score.activity, 2);
    assert_eq!(
        score().reason,
        "Feed topic \u{2014} Science \u{b7} Opened clips in Science"
    );
    for i in 0..10 {
        add(&i.to_string(), NOW, "open");
    }
    assert_eq!(score().score.activity, 5);
    classifier.set_activity_retention(false).unwrap();
    assert_eq!(score().score.activity, 0);
    assert_eq!(score().reason, "Feed topic \u{2014} Science");
    assert_eq!(classifier.activity_row_count().unwrap(), 15);
    classifier.set_activity_retention(true).unwrap();
    assert_eq!(classifier.clear_activity().unwrap(), 15);
    assert_eq!(classifier.activity_row_count().unwrap(), 0);
    assert!(
        classifier
            .get_activity_retention()
            .unwrap()
            .activity_retention
    );
    assert_eq!(score().score.activity, 0);
    conn.execute_batch("DROP TABLE classifier_settings")
        .unwrap();
    assert_eq!(score().score.activity, 0);
}

#[test]
fn maximum_width_reason_uses_production_scoring() {
    assert!(
        maximum_width_case()["result"]["recommended"][0]["reason"]
            .as_str()
            .unwrap()
            .len()
            <= 1024
    );
}

#[test]
fn explicit_interest_changes_rank_then_category_delete_cascades() {
    let (_dir, conn, subs) = database();
    let store = HomeStore::new(&conn).unwrap();
    let classifier = ClassifierStore::new(&conn);
    let target = classifier.create_category("Target").unwrap().id;
    let other = classifier.create_category("Other").unwrap().id;
    let subscriptions = [subscription(&subs, "target"), subscription(&subs, "other")];
    for (sub, category) in subscriptions.iter().zip([target, other]) {
        classifier
            .set_feed_topic(Uuid::parse_str(&sub.id).unwrap(), category, None)
            .unwrap();
    }
    let target_feed = entry(&subscriptions[0], "z-target", Some(NOW), NOW);
    let other_feed = entry(&subscriptions[1], "a-other", Some(NOW), NOW);
    let inputs = [feed(&target_feed), feed(&other_feed)];
    let rank = || snapshot(&store, &subscriptions, &inputs, &[]).recommended;
    let before = rank();
    assert_eq!(before[0].item_id, "a-other");
    store.add_interest(target).unwrap();
    let selected = rank();
    assert_eq!(selected[0].item_id, "z-target");
    assert_eq!(selected[0].score.total(), before[1].score.total() + 15);
    assert!(selected[0].reason.starts_with("Your interest"));
    store.remove_interest(target).unwrap();
    assert_eq!(rank()[1].score.total(), before[1].score.total());
    store.add_interest(target).unwrap();
    classifier.delete_category(target).unwrap();
    assert!(store.list_interests().unwrap().is_empty());
    let after = rank();
    assert_eq!(after[0].item_id, "a-other");
    assert_eq!(after[1].score.interest, 0);
}

#[test]
fn activity_changes_order_and_clear_restores_the_snapshot_while_enabled() {
    let (_dir, conn, subs) = database();
    let store = HomeStore::new(&conn).unwrap();
    let classifier = ClassifierStore::new(&conn);
    let inactive = classifier.create_category("Inactive").unwrap().id;
    let active = classifier.create_category("Active").unwrap().id;
    let subscriptions = [
        subscription(&subs, "inactive"),
        subscription(&subs, "active"),
    ];
    for (sub, category) in subscriptions.iter().zip([inactive, active]) {
        classifier
            .set_feed_topic(Uuid::parse_str(&sub.id).unwrap(), category, None)
            .unwrap();
    }
    let left = entry(&subscriptions[0], "a-inactive", Some(NOW), NOW);
    let right = entry(&subscriptions[1], "z-active", Some(NOW), NOW);
    let inputs = [feed(&left), feed(&right)];
    let rank = || snapshot(&store, &subscriptions, &inputs, &[]).recommended;
    assert_eq!(rank()[0].item_id, "a-inactive");
    assert_eq!(classifier.activity_row_count().unwrap(), 0);
    conn.execute(
        "INSERT INTO classifier_activity VALUES ('inclusive', ?1, ?2, 'open')",
        params![active.to_string(), NOW - FRESHNESS_HORIZON_S],
    )
    .unwrap();
    assert_eq!(rank()[0].item_id, "a-inactive");
    classifier.set_activity_retention(true).unwrap();
    assert_eq!(rank()[0].item_id, "z-active");
    assert_eq!(rank()[0].score.activity, 1);
    assert_eq!(classifier.activity_row_count().unwrap(), 1);
    classifier.set_activity_retention(false).unwrap();
    assert_eq!(rank()[0].item_id, "a-inactive");
    classifier.set_activity_retention(true).unwrap();
    assert_eq!(rank()[0].item_id, "z-active");
    assert_eq!(classifier.clear_activity().unwrap(), 1);
    assert_eq!(classifier.activity_row_count().unwrap(), 0);
    assert!(
        classifier
            .get_activity_retention()
            .unwrap()
            .activity_retention
    );
    let cleared = rank();
    assert_eq!(cleared[0].item_id, "a-inactive");
    assert_eq!(cleared[1].score.activity, 0);
    assert!(!cleared[1].reason.contains("Opened clips"));
}

#[test]
fn feed_read_and_clip_receipt_change_only_the_selected_eligibility() {
    use clipperfeed_core::{feed::parse_feed, ClassifierService, FeedStore};
    let (dir, conn, subs) = database();
    let path = dir.path().join("home.db");
    let store = HomeStore::new(&conn).unwrap();
    let sub = subscription(&subs, "eligibility");
    let feeds = FeedStore::open(&path).unwrap();
    let parsed = parse_feed(
        br#"<rss version="2.0"><channel><title>Local</title>
        <link>https://example.test/</link><description>Local</description>
        <item><guid>one</guid><title>One</title></item>
        <item><guid>two</guid><title>Two</title></item></channel></rss>"#,
    )
    .unwrap();
    feeds.upsert_entries(&sub.id, &parsed.entries).unwrap();
    let rows = feeds.list_entries(&sub.id, false).unwrap();
    let selected = &rows[0].id;
    let adjacent = &rows[1].id;
    let capture = |with_feeds| {
        let rows = feeds.list_entries(&sub.id, false).unwrap();
        let inputs: Vec<_> = if with_feeds {
            rows.iter().map(feed).collect()
        } else {
            Vec::new()
        };
        snapshot(
            &store,
            std::slice::from_ref(&sub),
            &inputs,
            &[clip(selected, None, Some(NOW))],
        )
    };
    assert!(!feeds
        .set_read_in_source(selected, true, Some("stale"))
        .unwrap());
    assert_eq!(capture(true).new_from_feeds.len(), 2);
    assert!(feeds
        .set_read_in_source(selected, true, Some(&sub.id))
        .unwrap());
    assert_eq!(capture(true).new_from_feeds[0].item_id, *adjacent);
    assert!(feeds.set_read(selected, false).unwrap());
    assert_eq!(capture(true).new_from_feeds.len(), 2);

    let classifier = ClassifierService::open(&path).unwrap();
    assert!(!classifier
        .redeem_home_clip_open("invalid", "vault-a", selected, || true)
        .unwrap());
    assert_eq!(capture(false).recommended[0].item_id, *selected);
    assert!(classifier
        .commit_home_clip_open(
            Some(selected),
            None,
            "Local body",
            None,
            "original",
            "vault-a",
            selected,
            "displayed",
            || Some(())
        )
        .unwrap());
    assert!(!classifier
        .redeem_home_clip_open("original", "vault-b", selected, || true)
        .unwrap());
    assert!(classifier
        .redeem_home_clip_open("original", "vault-a", selected, || true)
        .unwrap());
    assert!(capture(false).recommended.is_empty());
    assert!(!store.is_clip_opened("vault-b", selected).unwrap());

    let mut vault = VaultService::new(Some(&dir.path().join("config.json"))).unwrap();
    let root = dir.path().join("unchanged");
    std::fs::create_dir(&root).unwrap();
    vault.choose_vault(&root, None).unwrap();
    let saved = vault
        .write_clip(&WriteClipInput {
            title: "Local clip".into(),
            url: "https://example.test/clip".into(),
            body: "Authoritative".into(),
            ..Default::default()
        })
        .unwrap();
    let bytes = std::fs::read(&saved.path).unwrap();
    store.dismiss(ItemKind::FeedEntry, selected).unwrap();
    let displayed = [
        (ItemKind::FeedEntry, selected.as_str()),
        (ItemKind::Clip, selected.as_str()),
    ];
    store.dismiss_batch(&displayed).unwrap();
    store.dismiss_batch(&displayed).unwrap();
    let readback = HomeStore::open_read_connection(&path).unwrap();
    let reopened = HomeStore::new(&readback).unwrap();
    for kind in [ItemKind::FeedEntry, ItemKind::Clip] {
        assert!(reopened.is_dismissed(kind, selected).unwrap());
        assert!(!reopened.is_dismissed(kind, adjacent).unwrap());
    }
    assert_eq!(capture(true).recommended[0].item_id, *adjacent);
    assert!(feeds
        .list_entries(&sub.id, true)
        .unwrap()
        .iter()
        .any(|row| row.id == *selected));
    assert_eq!(std::fs::read(saved.path).unwrap(), bytes);
}

#[test]
fn saving_and_confirming_first_clip_moves_matching_feed_ahead() {
    let (dir, conn, subscriptions) = database();
    let mut vault = VaultService::new(Some(&dir.path().join("config.json"))).unwrap();
    let root = dir.path().join("vault");
    std::fs::create_dir(&root).unwrap();
    vault.choose_vault(&root, None).unwrap();
    let classifier = ClassifierStore::new(&conn);
    let home = HomeStore::new(&conn).unwrap();
    let target = classifier.create_category("Science").unwrap();
    let competitor = classifier.create_category("Travel").unwrap();
    let matching = subscription(&subscriptions, "target");
    let unrelated = subscription(&subscriptions, "competitor");
    for (sub, topic) in [(&matching, target.id), (&unrelated, competitor.id)] {
        classifier
            .set_feed_topic(Uuid::parse_str(&sub.id).unwrap(), topic, None)
            .unwrap();
    }
    home.add_interest(competitor.id).unwrap();
    let target_feed = entry(&matching, "target", Some(-1), NOW);
    let competitor_feed = entry(&unrelated, "competitor", Some(-1), NOW);
    let subs = [matching, unrelated];
    let entries = [feed(&target_feed), feed(&competitor_feed)];
    let saved = vault
        .write_clip(&WriteClipInput {
            title: "A local science article".into(),
            url: "https://example.test/science".into(),
            body: "Science observations".into(),
            category: Some(target.name.clone()),
            ..Default::default()
        })
        .unwrap();
    let scope = vault.classifier_scope().unwrap();
    let clip_id = format!("{scope}{}", saved.id);
    let capture = || {
        let path = vault.find_by_id(&saved.id).unwrap().unwrap().path;
        let (frontmatter, body) = clipperfeed_core::Frontmatter::parse_file(&path).unwrap();
        let labels = home.confirmed_clip_topics(&scope).unwrap();
        let id = labels
            .get(&saved.id)
            .filter(|(_, category)| Some(category) == frontmatter.category.as_ref())
            .map(|(id, _)| *id);
        let mut input = clip(&clip_id, id, Some(-1));
        input.projected_text = Some(&body);
        snapshot(&home, &subs, &entries, &[input])
    };
    let before = capture();
    assert_eq!(before.recommended[0].item_id, "competitor");
    assert_eq!(before.recommended[0].score.total(), 40);
    assert_eq!(before.recommended[1].item_id, "target");
    assert_eq!(before.recommended[1].score.topic, 25);
    assert_eq!(before.recommended[1].reason, "Feed topic \u{2014} Science");
    classifier
        .set_clip_label(&clip_id, target.id, "Science observations")
        .unwrap();
    let after = capture();
    assert_eq!(after.recommended[0].item_id, "target");
    assert_eq!(after.recommended[0].score.total(), 60);
    assert_eq!(
        after.recommended[0].reason,
        "Confirmed topic \u{2014} Science"
    );
    assert!(
        after
            .recommended
            .iter()
            .position(|card| card.item_id == "competitor")
            .unwrap()
            > 0
    );
}

#[test]
fn representative_home_snapshot_fills_every_panel() {
    representative_home_snapshot(false);
}

#[test]
#[ignore = "speed limit: run on a quiet PC"]
fn representative_home_snapshot_latency() {
    representative_home_snapshot(true);
}

fn representative_home_snapshot(measure: bool) {
    use clipperfeed_core::{feed::StoredEntry, subscriptions::Subscription};
    use serde_json::Value;
    use std::time::{Duration, Instant};

    const SUBSCRIPTIONS: &str = include_str!("fixtures/home/subscriptions.json");
    const LABELS: &str = include_str!("fixtures/home/labels.json");
    let (_dir, conn, _subs) = database();
    let store = HomeStore::new(&conn).unwrap();
    conn.execute(
        "INSERT INTO subscriptions (id, feed_url, normalized_url, created_at)
         SELECT value->>'id', value->>'feed_url', value->>'normalized_url', value->>'created_at'
         FROM json_each(?1)",
        [SUBSCRIPTIONS],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO classifier_categories (id, name, created_at)
         SELECT value->>'id', value->>'name', value->>'created_at'
         FROM json_each(?1, '$.classifier_categories')",
        [LABELS],
    )
    .unwrap();
    assert_eq!(conn.execute(
        "INSERT INTO clip_labels (id, clip_path, category_id, confirmed_at, verified, vault_category)
         SELECT value->>'id', value->>'clip_path', category.id, value->>'confirmed_at',
                value->>'verified', category.name
         FROM json_each(?1, '$.clip_labels')
         JOIN classifier_categories AS category ON category.id = value->>'category_id'",
        [LABELS],
    ).unwrap(), 500);
    conn.execute(
        "INSERT INTO feed_topics (id, subscription_id, category_id, created_at)
         SELECT value->>'id', value->>'subscription_id', value->>'category_id', value->>'created_at'
         FROM json_each(?1)",
        [include_str!("fixtures/home/feed_topics.json")],
    )
    .unwrap();
    ClassifierStore::new(&conn)
        .set_activity_retention(true)
        .unwrap();
    assert_eq!(
        conn.execute(
            "INSERT INTO classifier_activity (id, category_id, observed_at, kind)
         SELECT value->>'id', value->>'category_id', value->>'observed_at', value->>'kind'
         FROM json_each(?1, '$.classifier_activity')",
            [include_str!("fixtures/home/activity.json")],
        )
        .unwrap(),
        50
    );

    let subscriptions: Vec<Subscription> = serde_json::from_str(SUBSCRIPTIONS).unwrap();
    assert_eq!(subscriptions.len(), 50);
    let rows: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/home/entries.json")).unwrap();
    let entries: Vec<_> = rows
        .iter()
        .map(|row| {
            let row = &row["entry"];
            StoredEntry {
                id: row["id"].as_str().unwrap().into(),
                subscription_id: row["subscription_id"].as_str().unwrap().into(),
                entry_id: row["entry_id"].as_str().unwrap().into(),
                title: row["title"].as_str().map(str::to_owned),
                explicit_published_at: None,
                published_at: row["published_at"].as_i64(),
                fetched_at: row["fetched_at"].as_i64().unwrap(),
                read: row["read"].as_bool().unwrap(),
                content: row["content"].as_str().map(str::to_owned),
                permalink: None,
                authors: Vec::new(),
                image_url: None,
            }
        })
        .collect();
    assert_eq!(entries.iter().filter(|entry| !entry.read).count(), 2_050);
    assert!(entries
        .iter()
        .any(|entry| !entry.read && entry.content.is_none()));
    assert!(entries.iter().any(|entry| !entry.read
        && entry
            .content
            .as_deref()
            .is_some_and(|body| body.starts_with('<'))));
    let projected: Vec<_> = entries
        .iter()
        .map(|row| row.content.as_deref().map(home::project_reading_text))
        .collect();
    let feeds: Vec<_> = entries
        .iter()
        .zip(&projected)
        .map(|(entry, text)| home::FeedInput {
            entry,
            projected_text: text.as_deref(),
        })
        .collect();

    let labels = store.confirmed_clip_topics("7:vault-a:").unwrap();
    let rows: Vec<Value> = serde_json::from_str(include_str!("fixtures/home/clips.json")).unwrap();
    let clips: Vec<_> = rows
        .iter()
        .map(|row| {
            let id = row["clip_id"].as_str().unwrap();
            let category_id = labels.get(id).map(|(id, _)| *id).filter(|id| {
                row["category_id"]
                    .as_str()
                    .and_then(|category| Uuid::parse_str(category).ok())
                    == Some(*id)
            });
            home::ClipInput {
                clip_id: id,
                vault_id: row["vault_id"].as_str().unwrap(),
                relative_path: row["relative_path"].as_str().unwrap(),
                title: row["title"].as_str().unwrap(),
                captured_date: row["captured_date"].as_str(),
                modified_unix: row["modified_unix"].as_i64(),
                category_id,
                live: row["live"].as_bool().unwrap(),
                readable: row["readable"].as_bool().unwrap(),
                projected_text: row["projected_text"].as_str(),
                cached_estimate: None,
            }
        })
        .collect();
    assert_eq!(
        clips
            .iter()
            .filter(|clip| clip.vault_id == "vault-a" && clip.live && clip.readable)
            .count(),
        303
    );

    let sample = snapshot(&store, &subscriptions, &feeds, &clips);
    assert_eq!(sample.recommended[0].score.topic, 60);
    assert_eq!(
        (
            sample.recommended.len(),
            sample.new_from_feeds.len(),
            sample.by_category.len(),
            sample.recent_clips.len()
        ),
        (3, 4, 5, 3)
    );
    if !measure {
        return;
    }
    let mut timings = [Duration::ZERO; 200];
    for elapsed in &mut timings {
        let start = Instant::now();
        std::hint::black_box(snapshot(&store, &subscriptions, &feeds, &clips));
        *elapsed = start.elapsed();
    }
    timings.sort_unstable();
    let p95 = timings[(timings.len() * 95).div_ceil(100) - 1];
    let target = Duration::from_millis(home::SNAPSHOT_LATENCY_BUDGET_MS);
    println!(
        "Home snapshot p95 {:.3} ms over {} calls (50 ms soft target {}, 100 ms blocking threshold)",
        p95.as_secs_f64() * 1_000.0,
        timings.len(),
        if p95 < target { "met" } else { "missed" }
    );
    assert!(
        p95 <= target * 2,
        "Home snapshot p95 {p95:?} exceeded the blocking threshold"
    );
}

#[test]
fn home_diagnostics_are_allowlisted() {
    for (source, allowed) in [
        (include_str!("../src/home.rs"), &[] as &[&str]),
        (include_str!("../src/home_store.rs"), &[][..]),
        (include_str!("../src/home_wire.rs"), &[][..]),
        (
            include_str!("../../../apps/desktop/src/views/home/HomePage.tsx"),
            &[][..],
        ),
        (
            include_str!("../../../apps/desktop/src-tauri/src/library/documents/hub/search.rs"),
            &[][..],
        ),
    ] {
        let diagnostics: Vec<_> = source
            .lines()
            .map(str::trim)
            .filter(|line| {
                [
                    "print!",
                    "println!",
                    "dbg!",
                    "tracing::",
                    "log::",
                    "trace!",
                    "debug!",
                    "info!",
                    "warn!",
                    "error!",
                    "console.",
                ]
                .iter()
                .any(|sink| line.contains(sink))
            })
            .collect();
        assert_eq!(diagnostics, allowed);
    }

    let (_dir, conn, _subs) = database();
    let store = HomeStore::new(&conn).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER deny_dismiss BEFORE INSERT ON home_dismissals BEGIN
         SELECT RAISE(ABORT, 'private article https://user:secret@example.test/private?token=hidden#fragment');
         END;",
    ).unwrap();
    let storage_error = store.dismiss(ItemKind::FeedEntry, "sensitive").unwrap_err();
    assert!(matches!(storage_error, home::HomeError::StorageFailure(_)));
    for (error, allowed) in [
        (storage_error, "Home storage failed"),
        (home::HomeError::InvalidInput, "invalid Home input"),
        (home::HomeError::InvalidWindow, "invalid reading window"),
        (home::HomeError::CategoryUnavailable, "category unavailable"),
    ] {
        assert_eq!(error.to_string(), allowed);
    }
}

// Run the worker directly only as a child of the OS network spy.
#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
#[ignore = "launched under the Windows network spy"]
fn offline_home_worker() {
    if std::env::var_os("CLIPPERFEED_HOME_SPY_LOOPBACK").is_some() {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 9));
        let _ = std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(1));
        panic!("The network spy did not deny the loopback connection");
    }

    let (_dir, conn, subs) = database();
    let store = HomeStore::new(&conn).unwrap();
    let sub = subscription(&subs, "offline");
    let topic = ClassifierStore::new(&conn)
        .create_category("Science")
        .unwrap()
        .id;
    let rows: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/home/entries.json")).unwrap();
    let entries = rows.as_array().unwrap();
    let fixture_text = |id: &str| {
        entries.iter().find(|row| row["entry"]["id"] == id).unwrap()["entry"]["content"].as_str()
    };
    let no_body = entry(&sub, "missing", Some(NOW), NOW);
    let mut summary = entry(&sub, "summary", Some(NOW - 1), NOW);
    summary.content = fixture_text("feed-00-27").map(str::to_owned);
    let mut html = entry(&sub, "html", Some(NOW - 2), NOW);
    html.content = fixture_text("feed-00-29").map(str::to_owned);
    let html_body = format!(
        "<p>{}</p><script>{}</script><iframe src='http://127.0.0.1:9'></iframe>",
        "visible ".repeat(401),
        "ignore ".repeat(800)
    );
    let projected = home::project_reading_text(&html_body);
    let inert = home::project_reading_text(html.content.as_deref().unwrap());
    let visible_html = entry(&sub, "visible-html", Some(NOW - 3), NOW);
    let saved = clip("saved", Some(topic), Some(NOW));
    let result = snapshot(
        &store,
        &[sub],
        &[
            feed(&no_body),
            feed(&summary),
            home::FeedInput {
                entry: &html,
                projected_text: Some(&inert),
            },
            home::FeedInput {
                entry: &visible_html,
                projected_text: Some(&projected),
            },
        ],
        &[saved],
    );
    assert_eq!(
        result.recommended[0].reason,
        "Confirmed topic \u{2014} Science"
    );
    assert_eq!(result.recommended[0].estimate.minutes, 2);
    assert_eq!(result.by_category[0].name, "Science");
    assert_eq!(result.recent_clips[0].estimate.minutes, 2);
    assert_eq!(result.new_from_feeds[3].estimate.minutes, 3);
    assert_eq!(
        result
            .new_from_feeds
            .iter()
            .map(|card| card.estimate.known)
            .collect::<Vec<_>>(),
        [false, true, false, true]
    );
    assert_eq!(result.new_from_feeds[0].estimate.minutes, 2);
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn full_core_snapshot_stays_offline_and_spy_denies_loopback() {
    let executable = std::env::current_exe().unwrap();
    let spy = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/classifier/offline-win64.py"
    );
    let run = |positive: bool| {
        let mut command = std::process::Command::new("python");
        command.arg(spy).arg(&executable).args([
            "--exact",
            "offline_home_worker",
            "--ignored",
            "--nocapture",
        ]);
        command.env_remove("CLIPPERFEED_HOME_SPY_LOOPBACK");
        if positive {
            command.env("CLIPPERFEED_HOME_SPY_LOOPBACK", "1");
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let expected = if positive {
            "NETWORK_ATTEMPTS=1 TARGET_EXIT=99"
        } else {
            "NETWORK_ATTEMPTS=0 TARGET_EXIT=0"
        };
        assert!(stdout.contains(expected), "{stdout}\n{stderr}");
        assert_eq!(
            output.status.code(),
            Some(if positive { 99 } else { 0 }),
            "{stdout}\n{stderr}"
        );
        println!("{expected}");
    };
    run(false);
    run(true);
}
