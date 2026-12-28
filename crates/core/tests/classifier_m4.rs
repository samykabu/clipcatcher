//! F09 local classifier fixture harness (M4).
//!
//! The acceptance authority for the four RS-3 acceptance rows — learning,
//! abstention, correction, reset — plus the no-prediction-training invariant
//! and offline enforcement. Uses the committed fixture set under
//! `crates/core/tests/fixtures/classifier/` as the single source of truth for
//! the pinned precision floor (research.md R5). Runs fully offline.
//!
//! Each acceptance row is a named `#[test]`; the harness exits non-zero on any
//! failure (never-commit-red rule).

use std::path::Path;

use clipperfeed_core::classifier::{
    self, AbstainReason, MIN_LABELS,
};
use clipperfeed_core::classifier_store::ClassifierStore;
use clipperfeed_core::{ClassifierService, SubscriptionService};
use serde::Deserialize;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Fixture loading
// ---------------------------------------------------------------------------

fn fixture_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("classifier")
}

fn load_fixture<T: for<'de> Deserialize<'de>>(name: &str) -> T {
    let path = fixture_dir().join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("fixture {name} unreadable: {e}"));
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("fixture {name} invalid JSON: {e}"))
}

#[derive(Deserialize)]
struct CategoriesFile {
    categories: Vec<CategoryFixture>,
}
#[derive(Deserialize)]
struct CategoryFixture {
    id: String,
    #[allow(dead_code)]
    name: String,
}
#[derive(Deserialize)]
struct LabelsFile {
    labels: Vec<LabelFixture>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LabelFixture {
    clip_path: String,
    category_id: String,
    text: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FeedTopicsFile {
    feed_topics: Vec<FeedTopicFixture>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FeedTopicFixture {
    subscription_id: String,
    category_id: String,
    text: String,
}
#[derive(Deserialize)]
struct QueriesFile {
    queries: Vec<QueryFixture>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueryFixture {
    clip_path: String,
    text: String,
    expect: String,
    #[serde(default)]
    expect_category: Option<String>,
    #[serde(default)]
    expect_reason: Option<String>,
}

// The store borrows the connection, so we keep both alive together via a
// small helper struct instead of returning a borrowed store.
struct Harness {
    _dir: tempfile::TempDir,
    conn: rusqlite::Connection,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("clipperfeed.db");
        // Opening via SubscriptionService runs the migration chain (incl. v4).
        let _service = SubscriptionService::open(&db).unwrap();
        // Reopen the raw connection for the classifier store.
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        Self { _dir: dir, conn }
    }
    fn store(&self) -> ClassifierStore<'_> {
        ClassifierStore::new(&self.conn)
    }
}

fn cache_title(conn: &rusqlite::Connection, subscription_id: Uuid, title: &str) -> String {
    let id = Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO feed_entries (id, subscription_id, entry_id, title, fetched_at)
         VALUES (?1, ?2, ?1, ?3, 0)",
        rusqlite::params![id, subscription_id.to_string(), title],
    ).unwrap();
    id
}

/// Seed categories + train-split labels + feed topics from the fixtures.
fn seed(h: &Harness) {
    let store = h.store();
    let cats = load_fixture::<CategoriesFile>("categories.json");
    for c in &cats.categories {
        // create_category trims + validates; id is regenerated, so we map by
        // name back to the fixture id where needed. For seeding we just create.
        let _ = store.create_category(&c.name).unwrap();
    }
    // Map fixture category name -> created category id (by name).
    let labels = load_fixture::<LabelsFile>("labels.json");
    let split: serde_json::Value = load_fixture("split.json");
    let train: Vec<String> = serde_json::from_value(split["train"].clone()).unwrap();
    let train_set: std::collections::HashSet<String> = train.into_iter().collect();
    // Build name->id from fixture, then resolve to created ids by name.
    let created = store.list_categories().unwrap();
    let name_to_id: std::collections::HashMap<String, Uuid> = created
        .into_iter()
        .map(|c| (c.name.clone(), c.id))
        .collect();
    let fixture_id_to_name: std::collections::HashMap<String, String> = cats
        .categories
        .iter()
        .map(|c| (c.id.clone(), c.name.clone()))
        .collect();
    for l in &labels.labels {
        if !train_set.contains(&l.clip_path) {
            continue; // held-out labels are NOT seeded as evidence
        }
        let name = &fixture_id_to_name[&l.category_id];
        let cat_id = name_to_id[name];
        store
            .set_clip_label(&l.clip_path, cat_id, &l.text)
            .unwrap();
    }
    // Feed topics (only for the cap test; seeded here so learning rows can use
    // them, but the cap row inspects them specifically).
    let feeds = load_fixture::<FeedTopicsFile>("feed_topics.json");
    for f in &feeds.feed_topics {
        let name = &fixture_id_to_name[&f.category_id];
        let cat_id = name_to_id[name];
        let sub_id = Uuid::parse_str(&f.subscription_id).unwrap();
        let url = format!("https://example.test/{sub_id}");
        h.conn.execute(
            "INSERT INTO subscriptions (id, feed_url, normalized_url, created_at) VALUES (?1, ?2, ?2, 0)",
            rusqlite::params![sub_id.to_string(), url],
        ).unwrap();
        cache_title(&h.conn, sub_id, &f.text);
        store.set_feed_topic(sub_id, cat_id, None).unwrap();
    }
}

// ---------------------------------------------------------------------------
// Row 1: LEARNING — precision floor on held-out queries
// ---------------------------------------------------------------------------

#[test]
fn learning_heldout_precision_meets_floor() {
    let h = Harness::new();
    let store = h.store();
    seed(&h);
    // F09-06: score the ACTUAL held-out label rows (not hand-picked queries).
    // The held-out split is the set of labels NOT seeded as evidence. Each is
    // classified against its true category; top-1 precision is the sample-
    // weighted mean over covered categories (>= coverageMinHeldOut held-outs).
    let labels = load_fixture::<LabelsFile>("labels.json");
    let split: serde_json::Value = load_fixture("split.json");
    let held_out: Vec<String> = serde_json::from_value(split["heldOut"].clone()).unwrap();
    let held_set: std::collections::HashSet<String> = held_out.into_iter().collect();
    let expected = load_fixture::<serde_json::Value>("expected.json");
    let floor = expected["precisionFloor"].as_f64().unwrap();
    let coverage_min = expected["coverageMinHeldOut"].as_u64().unwrap() as usize;
    // Map fixture category id -> created category name, and held-out labels by
    // fixture category for the coverage check.
    let cats = load_fixture::<CategoriesFile>("categories.json");
    let id_to_name: std::collections::HashMap<String, String> = cats
        .categories
        .iter()
        .map(|c| (c.id.clone(), c.name.clone()))
        .collect();
    let created = store.list_categories().unwrap();
    let name_to_id: std::collections::HashMap<String, uuid::Uuid> = created
        .into_iter()
        .map(|c| (c.name.clone(), c.id))
        .collect();
    // Held-out labels grouped by category.
    let mut held_by_cat: std::collections::HashMap<String, Vec<&LabelFixture>> =
        std::collections::HashMap::new();
    for l in &labels.labels {
        if held_set.contains(&l.clip_path) {
            held_by_cat
                .entry(l.category_id.clone())
                .or_default()
                .push(l);
        }
    }
    let mut total_correct = 0usize;
    let mut total_scored = 0usize;
    let mut total_suggested = 0usize;
    let mut covered_categories = 0usize;
    let mut languages = std::collections::BTreeMap::<&str, (usize, usize, usize)>::new();
    for (fixture_cat_id, held) in &held_by_cat {
        // Coverage gate (R5): a category is scored only with >= coverage_min
        // held-out samples.
        if held.len() < coverage_min {
            println!("{}: {} held out, below coverage", id_to_name[fixture_cat_id], held.len());
            continue;
        }
        covered_categories += 1;
        let want_name = &id_to_name[fixture_cat_id];
        let want_id = name_to_id[want_name];
        let (mut correct, mut suggested) = (0, 0);
        for l in held {
            let suggestion = classifier::classify_clip(&store, &l.clip_path, &l.text).unwrap();
            let arabic = l.text.chars().any(|ch| ('\u{0600}'..='\u{06ff}').contains(&ch));
            let language = languages.entry(if arabic { "Arabic" } else { "English" }).or_default();
            total_scored += 1;
            language.2 += 1;
            if let Some(category) = suggestion.category {
                suggested += 1;
                language.1 += 1;
                if category.category_id == want_id {
                    correct += 1;
                    language.0 += 1;
                }
            }
        }
        println!("{want_name}: {correct}/{suggested} correct suggestions, {}/{} abstentions",
            held.len() - suggested, held.len());
        total_correct += correct;
        total_suggested += suggested;
    }
    for (name, (correct, suggested, total)) in &languages {
        println!("{name}: {correct}/{suggested} correct suggestions, {}/{total} abstentions", total - suggested);
    }
    assert_eq!(covered_categories, cats.categories.len(), "all fixture categories must meet coverage");
    assert_eq!(total_scored, held_set.len(), "all held-out rows must be scored");
    assert_eq!(languages.len(), 2);
    assert!(total_scored > 0, "no held-out samples were scored");
    assert!(total_suggested > 0, "no held-out suggestions");
    println!("top-1 precision {:.2}, suggestion rate {:.2}, {} abstentions",
        total_correct as f64 / total_suggested as f64,
        total_suggested as f64 / total_scored as f64, total_scored - total_suggested);
    let precision = total_correct as f64 / total_scored as f64;
    println!(
        "held-out correct per sample {precision:.2} ({total_correct}/{total_scored}) over {covered_categories} covered categories (floor {floor:.2}, coverage min {coverage_min})"
    );
    assert!(
        precision >= floor,
        "top-1 precision {precision:.2} below floor {floor:.2} ({total_correct}/{total_scored})"
    );
}

fn category_name(store: &ClassifierStore, id: &str) -> String {
    let id = Uuid::parse_str(id).unwrap();
    store
        .list_categories()
        .unwrap()
        .into_iter()
        .find(|c| c.id == id)
        .map(|c| c.name)
        .unwrap_or_default()
}

fn fixture_category_name(fixture_id: &str) -> String {
    let cats = load_fixture::<CategoriesFile>("categories.json");
    cats.categories
        .iter()
        .find(|c| c.id == fixture_id)
        .map(|c| c.name.clone())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Row 2: ABSTENTION — sparse / ambiguous / unsupported
// ---------------------------------------------------------------------------

#[test]
fn abstention_sparse_and_unsupported() {
    let h = Harness::new();
    let store = h.store();
    seed(&h);
    let before = evidence(&h.conn);
    let queries = load_fixture::<QueriesFile>("queries.json");
    // Sparse + unsupported rows from the fixture set (the ambiguous row is
    // verified deterministically in `abstention_ambiguous_near_tie` below,
    // because a natural <0.05 top-2 gap cannot be relied on from text alone).
    for q in queries
        .queries
        .iter()
        .filter(|q| q.expect == "abstain" && q.expect_reason.as_deref() != Some("ambiguous"))
    {
        let sugg = classifier::classify_clip(&store, &q.clip_path, &q.text).unwrap();
        assert!(sugg.abstain, "query {} should abstain", q.clip_path);
        let reason = sugg.reason.expect("abstain must carry a reason");
        let want = q.expect_reason.as_deref().unwrap();
        let got = match reason {
            AbstainReason::InsufficientEvidence => "insufficient_evidence",
            AbstainReason::Ambiguous => "ambiguous",
        };
        assert_eq!(got, want, "query {} reason mismatch", q.clip_path);
    }
    assert_eq!(evidence(&h.conn), before);
}

/// Deterministic ambiguity check (research.md R4): two categories with
/// identical overlapping vocabulary and >= MIN_LABELS labels each, queried with
/// text that scores them within AMBIGUITY_GAP, MUST abstain as ambiguous.
#[test]
fn abstention_ambiguous_near_tie() {
    let h = Harness::new();
    let store = h.store();
    // Two categories sharing the SAME vocabulary, each with >= MIN_LABELS
    // labels, so both are eligible and score near-identically.
    let cat_a = store.create_category("TieAlpha").unwrap();
    let cat_b = store.create_category("TieBeta").unwrap();
    let shared = "alpha beta gamma delta epsilon zeta";
    for i in 0..MIN_LABELS {
        store
            .set_clip_label(&format!("clips/tie/a{i}.md"), cat_a.id, shared)
            .unwrap();
        store
            .set_clip_label(&format!("clips/tie/b{i}.md"), cat_b.id, shared)
            .unwrap();
    }
    // A query using the shared vocabulary scores both categories equally ->
    // top-2 gap ~ 0 < AMBIGUITY_GAP -> abstain ambiguous.
    let sugg = classifier::classify_clip(
        &store,
        "clips/tie/query.md",
        "alpha and beta with gamma delta epsilon zeta",
    )
    .unwrap();
    assert!(
        sugg.abstain,
        "near-tie between two eligible categories must abstain"
    );
    assert_eq!(
        sugg.reason,
        Some(AbstainReason::Ambiguous),
        "near-tie reason must be ambiguous"
    );
}

// ---------------------------------------------------------------------------
// Row 3: CORRECTION — editing a label changes the suggestion
// ---------------------------------------------------------------------------

#[test]
fn correction_label_edit_changes_suggestion() {
    let h = Harness::new();
    let store = h.store();
    let original = store.create_category("Original").unwrap();
    let corrected = store.create_category("Corrected").unwrap();
    for index in 0..MIN_LABELS {
        store.set_clip_label(&format!("clips/old-{index}.md"), original.id, "rust cargo ownership compiler").unwrap();
        store.set_clip_label(&format!("clips/new-{index}.md"), corrected.id, "flowers gardening soil seeds").unwrap();
    }
    let query = || classifier::classify_clip(
        &store, "clips/query.md", "rust and cargo with ownership compiler",
    ).unwrap();
    assert_eq!(query().category.unwrap().category_id, original.id);
    let saved = store.get_clip_label("clips/old-0.md").unwrap().unwrap();
    let edited = store.set_clip_label(&saved.clip_path, corrected.id, "rust cargo ownership compiler").unwrap();
    assert_eq!(saved.id, edited.id);
    assert_eq!(query().category.unwrap().category_id, corrected.id);
    store.remove_clip_label(&edited.clip_path).unwrap();
    assert!(query().abstain);
}

#[test]
fn retention_is_atomic_and_persists_through_service_reopen() {
    let h = Harness::new();
    let db = h._dir.path().join("clipperfeed.db");
    let service = ClassifierService::open(&db).unwrap();
    let category = service.create_category("Technology").unwrap();
    assert!(!service.get_activity_retention().unwrap().activity_retention);
    assert!(!service.record_activity_if_enabled(category.id, "open").unwrap());
    service.set_activity_retention(true).unwrap();
    drop(service);
    let service = ClassifierService::open(&db).unwrap();
    assert!(service.get_activity_retention().unwrap().activity_retention);
    assert!(service.record_activity_if_enabled(category.id, "open").unwrap());
    assert_eq!(h.store().activity_row_count().unwrap(), 1);

    // Hold a disabling transaction open while the second connection tries to
    // record. It must see the committed flag at the point the insert can run.
    let tx = h.conn.unchecked_transaction().unwrap();
    tx.execute("UPDATE classifier_settings SET activity_retention = 0", []).unwrap();
    std::thread::scope(|scope| {
        let (started, waiting) = std::sync::mpsc::channel();
        let reader = scope.spawn(move || {
            started.send(()).unwrap();
            service.record_activity_if_enabled(category.id, "open").unwrap()
        });
        waiting.recv().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(60));
        tx.commit().unwrap();
        assert!(!reader.join().unwrap());
    });

    let service = ClassifierService::open(&db).unwrap();
    assert!(!service.get_activity_retention().unwrap().activity_retention);
    assert!(!service.record_activity_if_enabled(category.id, "open").unwrap());
    assert_eq!(service.clear_activity().unwrap(), 1);
    assert_eq!(h.store().activity_row_count().unwrap(), 0);
    h.conn.execute("DELETE FROM classifier_settings", []).unwrap();
    assert!(service.get_activity_retention().is_err());
}

#[test]
fn reset_returns_to_abstention() {
    let h = Harness::new();
    let store = h.store();
    seed(&h);
    let query = load_fixture::<QueriesFile>("queries.json").queries.remove(0);
    let classify = || classifier::classify_clip(&store, &query.clip_path, &query.text).unwrap();
    assert_eq!(
        category_name(&store, &classify().category.unwrap().category_id.to_string()),
        fixture_category_name(query.expect_category.as_deref().unwrap()),
    );
    store.reset_evidence().unwrap();
    assert!(classify().abstain);
    assert_eq!(evidence(&h.conn), (Vec::new(), Vec::new()));
}

fn evidence(conn: &rusqlite::Connection) -> (Vec<String>, Vec<String>) {
    let all = |sql| {
        conn.prepare(sql).unwrap().query_map([], |row| row.get::<_, String>(0))
            .unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap()
    };
    (
        all("SELECT json_array(id, clip_path, category_id, confirmed_at, vault_category, verified, verified_hash)
             FROM clip_labels ORDER BY id"),
        evidence_rows(conn),
    )
}

#[test]
fn classification_never_changes_confirmed_labels_or_training() {
    let h = Harness::new();
    let store = h.store();
    seed(&h);
    let before = evidence(&h.conn);
    assert!(!before.0.is_empty() && !before.1.is_empty());
    h.conn.execute_batch("PRAGMA query_only = ON").unwrap();
    let queries = load_fixture::<QueriesFile>("queries.json");
    let mut proposed = 0;
    for q in &queries.queries {
        if !classifier::classify_clip(&store, &q.clip_path, &q.text).unwrap().abstain {
            proposed += 1;
        }
    }
    assert!(proposed > 0);
    assert_eq!(evidence(&h.conn), before);
}

#[test]
fn language_gate_checks_context_and_tokenizes_punctuation_and_arabic_marks() {
    let h = Harness::new();
    let store = h.store();
    let cat = store.create_category("Technology").unwrap();
    for index in 0..MIN_LABELS {
        store.set_clip_label(&format!("english-{index}"), cat.id, "rust cargo ownership").unwrap();
        store.set_clip_label(&format!("arabic-{index}"), cat.id, "البرمجة الخوارزميات").unwrap();
    }
    let classify = |text| classifier::classify_clip(&store, "new", text).unwrap();
    assert!(!classify("rust/cargo with ownership").abstain);
    assert!(classify("rust with a telescope").abstain);
    for text in [
        "Dans les logiciels rust cargo et ownership", "Rust cargo ownership",
        "пример текста rust cargo and ownership", "ελληνικό κείμενο rust cargo and ownership",
        "این است برنامه البرمجة الخوارزميات", "یہ البرمجة الخوارزميات ہے",
    ] {
        assert!(classify(text).abstain, "unexpected eligibility for {text}");
    }
    assert!(!classify("إِلَى البَرْمَجَةِ/الخَوَارِزْمِيَّاتِ، أَنْ").abstain);
    assert_eq!(
        classifier::tokenize("إِلَى البَرْمَجَةِ/الخَوَارِزْمِيَّاتِ، أَنْ").0,
        ["البرمجه", "الخوارزميات"],
    );
    assert_eq!(classifier::tokenize("alpha/beta").0, ["alpha", "beta"]);
}

#[test]
fn clip_evidence_uses_only_bounded_title_and_explicit_snippet() {
    let title = "أ".repeat(300);
    let snippet = "ش".repeat(600);
    let yaml = format!("snippet: {snippet}\nurl: PRIVATE_URL\ndescription: OTHER_FIELD");
    let snapshot = clipperfeed_core::VaultService::classifier_snapshot(&title, &yaml);
    assert_eq!(snapshot, format!("{} {}", "أ".repeat(256), "ش".repeat(512)));
    assert_eq!(snapshot.len(), 1537);
    assert!(!snapshot.contains("PRIVATE_URL") && !snapshot.contains("OTHER_FIELD"));
}

#[test]
fn classifier_modules_have_no_network_imports_or_calls() {
    // Guard the classifier's local dependency boundary in the fixture gate.
    for source in [include_str!("../src/classifier.rs"), include_str!("../src/classifier_store.rs")] {
        for indicator in ["reqwest", "ureq", "std::net", "tokio::net", "TcpStream", "UdpSocket",
            "fetcher", "Command::new", "https://", "http://"] {
            assert!(!source.contains(indicator), "network capability in classifier: {indicator}");
        }
    }
}

// ---------------------------------------------------------------------------
// Minimum-evidence gate (research.md R4)
// ---------------------------------------------------------------------------

#[test]
fn minimum_evidence_gate_blocks_young_categories() {
    let h = Harness::new();
    let store = h.store();
    // Create a category with fewer than MIN_LABELS labels; it must be ineligible.
    let cat = store.create_category("Young Category").unwrap();
    for i in 0..(MIN_LABELS - 1) {
        store
            .set_clip_label(
                &format!("clips/young/{i}.md"),
                cat.id,
                &format!("unique token alpha{i} beta{i} gamma{i}"),
            )
            .unwrap();
    }
    assert_eq!(store.clip_label_count(cat.id).unwrap(), MIN_LABELS - 1);
    // A clip matching those tokens must abstain (category below the gate).
    let sugg = classifier::classify_clip(
        &store,
        "clips/young/query.md",
        "unique token alpha0 and beta0 with gamma0 alpha1 beta1 gamma1",
    )
    .unwrap();
    assert!(
        sugg.abstain,
        "category below MIN_LABELS must be ineligible (abstain)"
    );
}

// ---------------------------------------------------------------------------
// Convergence T056: per-feed evidence cap (FR-003 / research.md R4)
// ---------------------------------------------------------------------------

fn close_score(actual: f64, expected: f64, case: &str) {
    assert!((actual - expected).abs() < 1e-10, "{case}: expected {expected}, got {actual}");
}

fn public_score(store: &ClassifierStore, query: &str) -> f64 {
    classifier::classify_clip(store, "query", query).unwrap().category.unwrap().score
}

#[test]
fn m1_m2_exact_feed_cap_and_empty_documents() {
    for (feeds, masses) in [
        (vec![20], vec![9.0 / 7.0]),
        (vec![80, 80, 80], vec![9.0, 9.0, 9.0]),
        (vec![80, 80, 4], vec![3.0, 3.0, 1.0]),
        (vec![4, 80, 80], vec![1.0, 3.0, 3.0]),
    ] {
        let h = Harness::new();
        let store = h.store();
        let category = seed_confirmations(&store, "Cap", "rust cargo");
        let names = ["telescope orbit", "lunar crater", "saturn comet"];
        let mut assignments = Vec::new();
        for (index, entries) in feeds.into_iter().enumerate() {
            let feed = cache_feed(&h);
            for _ in 0..entries {
                cache_title(&h.conn, feed, names[index]);
            }
            assignments.push(store.set_feed_topic(feed, category, None).unwrap());
        }
        let unseen = 1.0 + 4.0_f64.ln();
        let weighted_norm = (3.0_f64.powi(2) + masses.iter().map(|m| (m * unseen).powi(2)).sum::<f64>()).sqrt();
        let query = "the rust and cargo";
        close_score(public_score(&store, query), 3.0 / weighted_norm, "exact final-total cap");
        for (name, mass) in names.iter().zip(&masses) {
            close_score(public_score(&store, &format!("the {name} and")), mass * unseen / weighted_norm, "effective mass by source");
        }
        for index in 0..4 {
            store.set_clip_label(&format!("empty-{index}"), category, "and the").unwrap();
            cache_title(&h.conn, assignments[0].subscription_id, "the and");
        }
        let first = &assignments[0];
        store.set_feed_topic(first.subscription_id, category, Some(first.id)).unwrap();
        close_score(public_score(&store, query), 3.0 / weighted_norm, "empty documents carry no mass");
    }
}

#[test]
fn m3_feed_evidence_votes_in_centroid_and_stays_out_of_neighbors() {
    let h = Harness::new();
    let store = h.store();
    let category = seed_confirmations(&store, "Feed-only overlap", "rust cargo");
    let feed = cache_feed(&h);
    cache_title(&h.conn, feed, "telescope orbit");
    store.set_feed_topic(feed, category, None).unwrap();
    let unknown = 1.0 + 4.0_f64.ln();
    let constellation = 0.25 * unknown;
    let centroid = constellation / 3.0_f64.hypot(constellation);
    close_score(public_score(&store, "the telescope and orbit"), centroid, "full coverage uses centroid");
    close_score(public_score(&store, "the telescope and orbit capsule"), centroid * (2.0_f64 / 3.0).sqrt(),
        "partial coverage cannot use a feed neighbor");
}

#[test]
fn m4_confirmed_true_document_idf_weights_public_scores() {
    let h = Harness::new();
    let store = h.store();
    let category = store.create_category("A").unwrap().id;
    let other = store.create_category("B").unwrap().id;
    for (index, text) in ["orbit telescope", "orbit telescope", "orbit orbit telescope", "the and"].iter().enumerate() {
        store.set_clip_label(&format!("idf-{index}"), category, text).unwrap();
    }
    store.set_clip_label("ineligible", other, "orbit").unwrap();
    let feed = cache_feed(&h);
    for _ in 0..5 { cache_title(&h.conn, feed, "orbit telescope"); }
    store.set_feed_topic(feed, other, None).unwrap();
    let telescope = 1.0 + (5.0_f64 / 4.0).ln();
    let query_norm = 1.0_f64.hypot(telescope);
    let centroid = (5.0 + 4.0 * telescope.powi(2)) / (query_norm * 5.0_f64.hypot(4.0 * telescope));
    close_score(public_score(&store, "the orbit and telescope"), centroid, "four confirmed documents, df orbit=4 and telescope=3");
    let unseen = 1.0 + 5.0_f64.ln();
    close_score(public_score(&store, "the orbit and telescope capsule"),
        query_norm / query_norm.hypot(unseen), "confirmed neighbor uses the same IDF");
}

#[test]
fn m5_fallback_requires_partial_coverage_and_two_shared_neighbor_terms() {
    let h = Harness::new();
    let store = h.store();
    let category = store.create_category("Coverage").unwrap().id;
    for (index, text) in ["orbit telescope", "galaxy", "galaxy"].iter().enumerate() {
        store.set_clip_label(&format!("coverage-{index}"), category, text).unwrap();
    }
    let query_term = 1.0 + 2.0_f64.ln();
    let galaxy = 1.0 + (4.0_f64 / 3.0).ln();
    let aligned = query_term / 2.0_f64.sqrt();
    close_score(public_score(&store, "the orbit and telescope"), aligned / aligned.hypot(2.0 * galaxy),
        "full coverage excludes a better neighbor");
    let query_norm = query_term * 2.0_f64.sqrt();
    let unknown = 1.0 + 4.0_f64.ln();
    close_score(public_score(&store, "the orbit and telescope capsule"),
        query_norm / query_norm.hypot(unknown), "partial coverage improves via confirmed neighbor");

    store.set_clip_label("coverage-0", category, "orbit").unwrap();
    store.set_clip_label("coverage-1", category, "telescope").unwrap();
    store.set_clip_label("coverage-2", category, "galaxy comet").unwrap();
    let query_norm = (2.0 * query_term.powi(2) + unknown.powi(2)).sqrt();
    let profile_norm = (2.5_f64).sqrt() * query_term;
    // Make the one-token neighbor stronger than the split-profile candidate.
    close_score(public_score(&store, "the orbit orbit orbit and telescope capsule"),
        4.0 * query_term.powi(2) / ((query_norm.powi(2) + 8.0 * query_term.powi(2)).sqrt() * profile_norm),
        "one-term neighbor cannot override a profile");
}

/// F09-03 / F09-08: repeat feed-topic assignment is idempotent (does NOT
/// append another evidence record), and removal withdraws the evidence.
#[test]
fn feed_topic_assignment_is_idempotent_and_removable() {
    let h = Harness::new();
    let store = h.store();
    let cat = store.create_category("IdemTest").unwrap();
    // A real subscription for the FK.
    let sub = Uuid::new_v4();
    h.conn.execute(
        "INSERT INTO subscriptions (id, feed_url, normalized_url, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![sub.to_string(), "https://example.com/idem.xml", "https://example.com/idem.xml", 0i64],
    ).unwrap();
    cache_title(&h.conn, sub, "rust cargo tokens");
    let assignment = store.set_feed_topic(sub, cat.id, None).unwrap();
    for _ in 0..5 {
        assert_eq!(store.set_feed_topic(sub, cat.id, None).unwrap(), assignment);
    }
    // Exactly ONE feed_topic training record must exist (idempotent upsert).
    let feed_records: i64 = h.conn.query_row(
        "SELECT COUNT(*) FROM classifier_training_records
         WHERE source_kind = 'feed_topic' AND source_ref = ?1 AND category_id = ?2",
        rusqlite::params![sub.to_string(), cat.id.to_string()],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(feed_records, 1, "repeat assignment must not append evidence records");
    // Removal withdraws the evidence.
    store.remove_feed_topic(sub, assignment.id).unwrap();
    let after: i64 = h.conn.query_row(
        "SELECT COUNT(*) FROM classifier_training_records
         WHERE source_kind = 'feed_topic' AND source_ref = ?1",
        rusqlite::params![sub.to_string()],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(after, 0, "removal must withdraw the feed evidence");
}

// ---------------------------------------------------------------------------
// Convergence T057: latency budget soft gate (research.md R6)
// ---------------------------------------------------------------------------

/// Single-clip suggestion latency stays under 2 * LATENCY_BUDGET_MS (500 ms)
/// on the fixture corpus. The budget (< 250 ms p95) is a soft gate: this test
/// asserts the 2x ceiling and logs the measured p95.
#[test]
fn suggestion_latency_within_soft_budget() {
    let h = Harness::new();
    let store = h.store();
    seed(&h);
    let rows = load_fixture::<LabelsFile>("labels.json").labels;
    let categories = store.list_categories().unwrap();
    for (i, row) in rows.iter().cycle().take(300).enumerate() {
        let category = fixture_category_name(&row.category_id);
        let id = categories.iter().find(|entry| entry.name == category).unwrap().id;
        store.set_clip_label(&format!("clips/scale-{i}.md"), id, &row.text).unwrap();
    }
    assert!(store.training_record_count().unwrap() >= 300);
    let service = ClassifierService::open(&h._dir.path().join("clipperfeed.db")).unwrap();
    let query = load_fixture::<QueriesFile>("queries.json").queries.remove(0);
    assert!(!service.classify_clip(&query.clip_path, &query.text).unwrap().abstain);
    let mut durations = Vec::new();
    for _ in 0..40 {
        let start = std::time::Instant::now();
        assert!(!service.classify_clip(&query.clip_path, &query.text).unwrap().abstain);
        durations.push(start.elapsed());
    }
    durations.sort();
    let p95 = durations[(durations.len() * 95).div_ceil(100) - 1];
    let p95_ms = p95.as_millis();
    println!("classifier suggestion latency p95: {p95_ms} ms");
    assert!(p95 < std::time::Duration::from_millis(2 * classifier::LATENCY_BUDGET_MS as u64),
        "p95 latency {p95_ms} ms exceeds the 2x soft budget");
}

fn cache_feed(h: &Harness) -> Uuid {
    let id = Uuid::new_v4();
    let url = format!("https://example.test/{id}/urlsentinel");
    h.conn.execute(
        "INSERT INTO subscriptions (id, feed_url, normalized_url, title, created_at)
         VALUES (?1, ?2, ?2, 'feedtitlesentinel', 0)",
        rusqlite::params![id.to_string(), url],
    ).unwrap();
    id
}

fn evidence_rows(conn: &rusqlite::Connection) -> Vec<String> {
    conn.prepare(
        "SELECT json_array(id, category_id, source_kind, source_ref, text_snapshot, weight, created_at,
                          clip_label_id, feed_topic_id, feed_entry_id)
         FROM classifier_training_records ORDER BY id",
    ).unwrap().query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

fn generation(conn: &rusqlite::Connection) -> i64 {
    conn.query_row("SELECT generation FROM classifier_evidence_revision", [], |r| r.get(0)).unwrap()
}

fn seed_confirmations(store: &ClassifierStore, label: &str, text: &str) -> Uuid {
    let category = store.create_category(label).unwrap().id;
    for index in 0..3 {
        store.set_clip_label(&format!("{label}-{index}"), category, text).unwrap();
    }
    category
}

#[test]
fn e1_e2_cached_feed_assignment_replaces_and_withdraws_owned_evidence() {
    for removal in ["explicit", "unsubscribe", "item", "category"] {
        let h = Harness::new();
        let store = h.store();
        let a = seed_confirmations(&store, "A", "rust cargo");
        let b = seed_confirmations(&store, "B", "ceramic pottery");
        let feed = cache_feed(&h);
        let telescope = cache_title(&h.conn, feed, "telescope orbit");
        cache_title(&h.conn, feed, "lunar crater");
        let _feed_store = clipperfeed_core::FeedStore::open(&h._dir.path().join("clipperfeed.db")).unwrap();
        h.conn.execute("UPDATE feed_entries SET content = 'bodycontentsentinel', permalink = 'https://example.test/itemsentinel' WHERE subscription_id = ?1",
            [feed.to_string()]).unwrap();
        let other_feed = cache_feed(&h);
        cache_title(&h.conn, other_feed, "continental drift");
        let other = store.set_feed_topic(other_feed, a, None).unwrap();
        let other_rows = evidence_rows(&h.conn);
        let first = store.set_feed_topic(feed, a, None).unwrap();
        let stored = store.training_records_for(a).unwrap();
        let titles: std::collections::BTreeSet<_> = stored.iter()
            .filter(|(_, source, _, _)| source == &feed.to_string()).map(|(_, _, title, weight)| {
                assert_eq!(*weight, 0.25);
                title.as_str()
            }).collect();
        assert_eq!(titles, ["lunar crater", "telescope orbit"].into_iter().collect());
        let query = || classifier::classify_clip(&store, "query", "the telescope and orbit").unwrap();
        assert_eq!(query().category.unwrap().category_id, a);
        let original = evidence_rows(&h.conn);
        let revision = generation(&h.conn);
        assert_eq!(first, store.set_feed_topic(feed, a, Some(first.id)).unwrap());
        assert_eq!(first, store.set_feed_topic(feed, a, None).unwrap());
        assert_eq!(original, evidence_rows(&h.conn), "matching retry changed persisted rows");
        assert_eq!(revision, generation(&h.conn));
        let second = store.set_feed_topic(feed, b, Some(first.id)).unwrap();
        assert_ne!(first.id, second.id);
        assert_eq!(store.list_feed_topics().unwrap().len(), 2);
        assert!(store.remove_feed_topic(feed, first.id).is_err());
        assert!(store.set_feed_topic(feed, a, Some(first.id)).is_err());
        assert_eq!(query().category.unwrap().category_id, b);
        assert_eq!(store.training_records_for(a).unwrap().len(), 4, "replacement left evidence in A");

        match removal {
            "explicit" => store.remove_feed_topic(feed, second.id).unwrap(),
            "unsubscribe" => {
                let service = SubscriptionService::open(&h._dir.path().join("clipperfeed.db")).unwrap();
                service.remove(&feed.to_string()).unwrap();
            }
            "item" => {
                h.conn.execute("DELETE FROM feed_entries WHERE id = ?1", [&telescope]).unwrap();
                let records = store.training_records_for(b).unwrap();
                assert!(records.iter().any(|(_, _, title, _)| title == "lunar crater"));
                assert!(!records.iter().any(|(_, _, title, _)| title == "telescope orbit"));
            }
            "category" => store.delete_category(b).unwrap(),
            _ => unreachable!(),
        }
        assert_eq!(query().reason, Some(AbstainReason::InsufficientEvidence), "{removal}");
        let current = store.list_feed_topics().unwrap();
        assert!(current.contains(&other));
        assert_eq!(current.len(), if removal == "item" { 2 } else { 1 }, "{removal} left a stale assignment");
        assert!(other_rows.iter().filter(|row| row.contains(&a.to_string()))
            .all(|row| evidence_rows(&h.conn).contains(row)), "{removal} touched unrelated evidence");
    }
}

#[test]
fn e3_constraints_enforce_clip_and_feed_owners_across_connections() {
    let h = Harness::new();
    let store = h.store();
    let a = seed_confirmations(&store, "A", "rust cargo");
    let b = store.create_category("B").unwrap().id;
    let label = store.set_clip_label("owned", b, "telescope orbit").unwrap();
    let feed = cache_feed(&h);
    let entry = cache_title(&h.conn, feed, "telescope orbit");
    cache_title(&h.conn, feed, "lunar crater");
    let other = cache_feed(&h);
    let wrong_entry = cache_title(&h.conn, other, "telescope orbit");
    let assignment = store.set_feed_topic(feed, b, None).unwrap();
    let conn = rusqlite::Connection::open(h._dir.path().join("clipperfeed.db")).unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    assert!(conn.execute("INSERT INTO feed_topics (id,subscription_id,category_id,created_at) VALUES (?1,?2,?3,0)",
        rusqlite::params![Uuid::new_v4().to_string(), feed.to_string(), a.to_string()]).is_err(), "duplicate current feed assignment");
    let insert = |category: Uuid, kind: &str, source: &str, weight: f64, clip: Option<Uuid>, topic: Option<Uuid>, item: Option<&str>| {
        conn.execute(
            "INSERT INTO classifier_training_records
              (id,category_id,source_kind,source_ref,text_snapshot,weight,created_at,clip_label_id,feed_topic_id,feed_entry_id)
             VALUES (?1,?2,?3,?4,'forbidden',?5,0,?6,?7,?8)",
            rusqlite::params![Uuid::new_v4().to_string(), category.to_string(), kind, source, weight,
                clip.map(|id| id.to_string()), topic.map(|id| id.to_string()), item],
        )
    };
    assert!(insert(b, "clip_label", "owned", 1.0, Some(label.id), None, None).is_err());
    conn.execute("DELETE FROM classifier_training_records WHERE clip_label_id = ?1",
        [label.id.to_string()]).unwrap();
    for (category, kind, source, weight, owner) in [
        (b, "unknown", "owned", 1.0, Some(label.id)),
        (b, "clip_label", "owned", 0.25, Some(label.id)),
        (b, "clip_label", "owned", 1.0, None),
        (a, "clip_label", "owned", 1.0, Some(label.id)),
        (b, "clip_label", "wrong", 1.0, Some(label.id)),
        (b, "clip_label", "owned", 1.0, Some(Uuid::new_v4())),
    ] {
        assert!(insert(category, kind, source, weight, owner, None, None).is_err(), "{kind} {source} {weight}");
    }
    assert!(insert(b, "feed_topic", &feed.to_string(), 0.25, None, Some(assignment.id), Some(&entry)).is_err());
    conn.execute("DELETE FROM classifier_training_records WHERE feed_entry_id = ?1", [&entry]).unwrap();
    for (category, source, weight, topic, item) in [
        (b, feed, 0.25, Some(assignment.id), wrong_entry.as_str()),
        (a, feed, 0.25, Some(assignment.id), entry.as_str()),
        (b, other, 0.25, Some(assignment.id), wrong_entry.as_str()),
        (b, feed, 1.0, Some(assignment.id), entry.as_str()),
        (b, feed, 0.25, Some(Uuid::new_v4()), entry.as_str()),
    ] {
        assert!(insert(category, "feed_topic", &source.to_string(), weight, None, topic, Some(item)).is_err());
    }
    assert_eq!(store.clip_label_count(b).unwrap(), 1);
    store.set_clip_label("owned", b, "telescope orbit").unwrap();
    store.set_feed_topic(feed, b, Some(assignment.id)).unwrap();
    assert_eq!(classifier::classify_clip(&store, "query", "the telescope and orbit").unwrap().reason,
        Some(AbstainReason::InsufficientEvidence));

    let owned_record = |id: Uuid| conn.query_row(
        "SELECT id FROM classifier_training_records WHERE clip_label_id = ?1", [id.to_string()], |r| r.get::<_, String>(0),
    ).unwrap();
    let record = owned_record(label.id);
    assert_eq!(store.set_clip_label("owned", a, "new vocabulary").unwrap().id, label.id);
    assert_eq!(owned_record(label.id), record);
    conn.execute("DELETE FROM classifier_training_records WHERE source_ref = 'A-0'", []).unwrap();
    store.remove_clip_label("owned").unwrap();
    assert_eq!(store.clip_label_count(a).unwrap(), 3, "count must come from authoritative labels");
    assert_eq!(classifier::classify_clip(&store, "query", "the rust and cargo").unwrap()
        .category.unwrap().category_id, a);
    assert_eq!(conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}

#[test]
fn e4_stamped_v4_rebuilds_only_provable_evidence_and_reopens_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(include_str!("fixtures/classifier/legacy-v4.sql")).unwrap();
    let service = ClassifierService::open(&db).unwrap();
    let store = ClassifierStore::new(&conn);
    let cat = store.list_categories().unwrap()[0].id;
    assert!(store.get_clip_label("legacy.md").unwrap().is_none());
    assert!(store.get_clip_label("5:vault:clip").unwrap().is_some());
    assert_eq!(store.clip_label_count(cat).unwrap(), 0, "unverified migrated labels must not vote");
    assert_eq!(store.list_feed_topics().unwrap().len(), 1);
    let repaired = evidence_rows(&conn);
    assert_eq!(repaired.len(), 1);
    assert!(repaired[0].contains("Telescope orbit"));
    assert_eq!(store.list_categories().unwrap().len(), 2);
    assert_eq!(store.activity_row_count().unwrap(), 1);
    assert!(service.get_activity_retention().unwrap().activity_retention);
    assert_eq!(conn.query_row("SELECT count(*) FROM feed_entries", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    assert_eq!(conn.query_row("SELECT count(*) FROM schema_migrations WHERE version=5", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    drop(service);
    let service = ClassifierService::open(&db).unwrap();
    assert_eq!(evidence_rows(&conn), repaired, "migration and rebuilt IDs must survive reopen");
    assert_eq!(service.reconcile_clip("5:vault:clip", Some("A"), "the valid title").unwrap(), Some(cat));
    assert_eq!(store.clip_label_count(cat).unwrap(), 1);
    assert_eq!(conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}

#[test]
fn e5_aborted_mutations_preserve_evidence_generation_and_source_rows() {
    let h = Harness::new();
    let observer = rusqlite::Connection::open(h._dir.path().join("clipperfeed.db")).unwrap();
    let store = h.store();
    let a = store.create_category("A").unwrap().id;
    let b = store.create_category("B").unwrap().id;
    let label = store.set_clip_label("confirmed", a, "rust cargo").unwrap();
    let feed = cache_feed(&h);
    cache_title(&h.conn, feed, "telescope orbit");
    let assignment = store.set_feed_topic(feed, a, None).unwrap();
    store.set_activity_retention(true).unwrap();
    store.record_activity_if_enabled(a, "open").unwrap();
    let baseline = evidence_rows(&observer);
    let revision = generation(&observer);
    let observed = ClassifierStore::new(&observer);
    struct Observation<'a> {
        conn: &'a rusqlite::Connection,
        rows: &'a [String],
        generation: i64,
        label: &'a clipperfeed_core::ClassifierConfirmedLabel,
        assignment: &'a clipperfeed_core::ClassifierFeedTopic,
        saw_old: std::cell::Cell<Option<bool>>,
    }

    unsafe extern "C" fn observe_old(
        ctx: *mut rusqlite::ffi::sqlite3_context, _: i32, _: *mut *mut rusqlite::ffi::sqlite3_value,
    ) {
        // SQLite calls this during the write transaction. The observation
        // only reads the separate WAL connection and never unwinds into C.
        let sample = unsafe { &*rusqlite::ffi::sqlite3_user_data(ctx).cast::<Observation<'_>>() };
        let old = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let observer = ClassifierStore::new(sample.conn);
            generation(sample.conn) == sample.generation && evidence_rows(sample.conn) == sample.rows
                && observer.get_clip_label("confirmed").unwrap().as_ref() == Some(sample.label)
                && observer.list_feed_topics().unwrap() == [sample.assignment.clone()]
                && observer.activity_row_count().unwrap() == 1
        })).unwrap_or(false);
        sample.saw_old.set(Some(old));
        unsafe { rusqlite::ffi::sqlite3_result_int(ctx, i32::from(old)) };
    }

    let observation = Observation {
        conn: &observer, rows: &baseline, generation: revision, label: &label, assignment: &assignment,
        saw_old: std::cell::Cell::new(None),
    };
    let function = c"observe_classifier_rollback";
    let registration = unsafe {
        rusqlite::ffi::sqlite3_create_function_v2(
            h.conn.handle(), function.as_ptr(), 0, rusqlite::ffi::SQLITE_UTF8,
            std::ptr::from_ref(&observation).cast_mut().cast(),
            Some(observe_old), None, None, None,
        )
    };
    assert_eq!(registration, rusqlite::ffi::SQLITE_OK);

    for (kind, operation, fault) in [
        ("edit", "INSERT ON classifier_training_records", "NEW.source_kind = 'clip_label'"),
        ("remove", "DELETE ON classifier_training_records", "OLD.source_kind = 'clip_label'"),
        ("replace", "INSERT ON classifier_training_records", "NEW.source_kind = 'feed_topic'"),
        ("remove-feed", "DELETE ON classifier_training_records", "OLD.source_kind = 'feed_topic'"),
        ("reset", "DELETE ON classifier_activity", "1"),
    ] {
        h.conn.execute_batch(&format!(
            "CREATE TRIGGER inject_fault BEFORE {operation} WHEN {fault}
             BEGIN SELECT observe_classifier_rollback(); SELECT RAISE(ABORT,'evidence fault'); END;"
        )).unwrap();
        let failed = match kind {
            "edit" => store.set_clip_label("confirmed", b, "new clip words").is_err(),
            "remove" => store.remove_clip_label("confirmed").is_err(),
            "replace" => store.set_feed_topic(feed, b, Some(assignment.id)).is_err(),
            "remove-feed" => store.remove_feed_topic(feed, assignment.id).is_err(),
            "reset" => store.reset_evidence().is_err(),
            _ => unreachable!(),
        };
        assert!(failed, "{kind} did not exercise injected fault");
        assert_eq!(observation.saw_old.replace(None), Some(true), "observer saw partial {kind}");
        assert_eq!(generation(&observer), revision, "{kind} advanced generation despite rollback");
        assert_eq!(evidence_rows(&observer), baseline, "{kind} left partial evidence");
        assert_eq!(observed.get_clip_label("confirmed").unwrap(), Some(label.clone()));
        assert_eq!(observed.list_feed_topics().unwrap(), [assignment.clone()]);
        assert_eq!(observed.activity_row_count().unwrap(), 1);
        h.conn.execute_batch("DROP TRIGGER inject_fault").unwrap();
    }
    let removed = unsafe {
        rusqlite::ffi::sqlite3_create_function_v2(
            h.conn.handle(), function.as_ptr(), 0, rusqlite::ffi::SQLITE_UTF8,
            std::ptr::null_mut(), None, None, None, None,
        )
    };
    assert_eq!(removed, rusqlite::ffi::SQLITE_OK);
    let edited = store.set_clip_label("confirmed", b, "new clip words").unwrap();
    assert_eq!(edited.id, label.id);
    assert_eq!(observed.get_clip_label("confirmed").unwrap(), Some(edited));
    store.remove_clip_label("confirmed").unwrap();
    assert!(observed.get_clip_label("confirmed").unwrap().is_none());
    let replaced = store.set_feed_topic(feed, b, Some(assignment.id)).unwrap();
    assert_eq!(observed.list_feed_topics().unwrap(), [replaced.clone()]);
    store.remove_feed_topic(feed, replaced.id).unwrap();
    assert!(observed.list_feed_topics().unwrap().is_empty());
    store.set_clip_label("confirmed", a, "rust cargo").unwrap();
    store.set_feed_topic(feed, a, None).unwrap();
    store.reset_evidence().unwrap();
    assert!(evidence_rows(&observer).is_empty());
    assert!(observed.get_clip_label("confirmed").unwrap().is_none());
    assert!(observed.list_feed_topics().unwrap().is_empty());
    assert_eq!(observed.activity_row_count().unwrap(), 0);
    assert!(observed.get_activity_retention().unwrap().activity_retention);
    assert_eq!(observed.list_categories().unwrap().len(), 2);
    assert!(generation(&observer) > revision);
}

#[test]
fn l1_l2_l3_corroborate_supported_language_even_with_shared_topic_words() {
    let h = Harness::new();
    let store = h.store();
    let en = seed_confirmations(&store, "English", "the compiler uses ownership in rust and cargo");
    let ar = seed_confirmations(&store, "Arabic", "كيف يعمل المترجم مع نظام الذاكرة في رست");
    let classify = |text| classifier::classify_clip(&store, "language", text).unwrap();
    for text in [
        "ce guide explique rust cargo avec the compiler",
        "ce guide explique rust cargo via the compiler",
        "ce guide explique rust cargo via the compiler and build tools",
        "Rust cargo compiler", "and and rust cargo compiler",
        "در مورد المترجم الذاكرة صحبت شود",
        "در این راهنما از المترجم و الذاكرة استفاده میکنیم",
        "the Rust compiler and المترجم الذاكرة",
        "Πώς λειτουργεί rust cargo", "как работает rust cargo", "怎么编译 rust cargo",
    ] {
        assert_eq!(classify(text).reason, Some(AbstainReason::InsufficientEvidence), "{text}");
    }
    for (text, expected) in [
        ("How the compiler uses ownership in Rust", en),
        ("How the compiler uses ownership in Rust!", en),
        ("كيف يعمل المترجم مع نظام الذاكرة في رست", ar),
        ("كَيف يَعمل المُترجِم، مع نظام الذّاكرة في رست؟", ar),
    ] {
        assert_eq!(classify(text).category.unwrap().category_id, expected, "{text}");
    }
}

#[test]
fn e3_unique_derived_owners_reject_duplicate_sql_publications() {
    let h = Harness::new();
    let store = h.store();
    let category = store.create_category("Owners").unwrap().id.to_string();
    let feed = cache_feed(&h);
    let item = cache_title(&h.conn, feed, "telescope orbit");
    let assignment = Uuid::new_v4().to_string();
    let label = Uuid::new_v4().to_string();
    h.conn.execute("INSERT INTO clip_labels (id,clip_path,category_id,confirmed_at) VALUES (?1,'clip',?2,0)",
        rusqlite::params![label, category]).unwrap();
    h.conn.execute("INSERT INTO feed_topics (id,subscription_id,category_id,created_at) VALUES (?1,?2,?3,0)",
        rusqlite::params![assignment, feed.to_string(), category]).unwrap();
    let conn = rusqlite::Connection::open(h._dir.path().join("clipperfeed.db")).unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    let clip_insert = |id| conn.execute(
        "INSERT INTO classifier_training_records
          (id,category_id,source_kind,source_ref,text_snapshot,weight,created_at,clip_label_id)
         VALUES (?1,?2,'clip_label','clip','snapshot',1,0,?3)",
        rusqlite::params![id, category, label],
    );
    let feed_insert = |id| conn.execute(
        "INSERT INTO classifier_training_records
          (id,category_id,source_kind,source_ref,text_snapshot,weight,created_at,feed_topic_id,feed_entry_id)
         VALUES (?1,?2,'feed_topic',?3,'snapshot',0.25,0,?4,?5)",
        rusqlite::params![id, category, feed.to_string(), assignment, item],
    );
    clip_insert("valid-clip").unwrap();
    feed_insert("valid-feed").unwrap();
    assert!(clip_insert("duplicate-clip").is_err(), "duplicate SQL derived clip owner");
    assert!(feed_insert("duplicate-feed").is_err(), "duplicate SQL assignment/item owner");
}
