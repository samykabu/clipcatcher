//! Label carry-over across the model switch (RS-9 / F20, T010/T011).
//!
//! Labels confirmed under v1 are evidence for the tuned variant too: the
//! `clip_labels` store is model-independent, and switching the active
//! model must neither drop nor reinterpret them. This test seeds labels
//! under v1, switches the active model to `tuned-v2`, and asserts the
//! labels are still listed and a held-out suggestion still reflects them
//! (or abstains per the pinned rules when the evidence is insufficient).

use clipperfeed_core::classifier::{self, MIN_LABELS};
use clipperfeed_core::classifier_store::ClassifierStore;
use clipperfeed_core::ClassifierActiveModel as ActiveModel;
use clipperfeed_core::{ClassifierService, SubscriptionService};
use serde::Deserialize;
use uuid::Uuid;

fn fixture_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("classifier")
}

fn load_fixture<T: for<'de> Deserialize<'de>>(name: &str) -> T {
    let path = fixture_dir().join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("fixture {name} unreadable: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("fixture {name} invalid JSON: {e}"))
}

#[derive(Deserialize)]
struct CategoriesFile {
    categories: Vec<CategoryFixture>,
}
#[derive(Deserialize)]
struct CategoryFixture {
    id: String,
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

struct Harness {
    _dir: tempfile::TempDir,
    db: std::path::PathBuf,
    conn: rusqlite::Connection,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("clipperfeed.db");
        let _service = SubscriptionService::open(&db).unwrap();
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        Self { _dir: dir, db, conn }
    }
    fn store(&self) -> ClassifierStore<'_> {
        ClassifierStore::new(&self.conn)
    }
    fn service(&self) -> ClassifierService {
        ClassifierService::open(&self.db).unwrap()
    }

    /// Read the confirmed labels straight from the model-independent store.
    fn labels(&self) -> Vec<(String, String)> {
        self.conn
            .prepare("SELECT clip_path, category_id FROM clip_labels ORDER BY clip_path")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

fn seed_train_labels(h: &Harness) -> (std::collections::HashMap<String, Uuid>, std::collections::HashMap<String, String>) {
    let store = h.store();
    let cats = load_fixture::<CategoriesFile>("categories.json");
    for c in &cats.categories {
        let _ = store.create_category(&c.name).unwrap();
    }
    let labels = load_fixture::<LabelsFile>("labels.json");
    let split: serde_json::Value = load_fixture("split.json");
    let train: Vec<String> = serde_json::from_value(split["train"].clone()).unwrap();
    let train_set: std::collections::HashSet<String> = train.into_iter().collect();
    let created = store.list_categories().unwrap();
    let name_to_id: std::collections::HashMap<String, Uuid> =
        created.into_iter().map(|c| (c.name.clone(), c.id)).collect();
    let fixture_id_to_name: std::collections::HashMap<String, String> = cats
        .categories
        .iter()
        .map(|c| (c.id.clone(), c.name.clone()))
        .collect();
    for l in &labels.labels {
        if !train_set.contains(&l.clip_path) {
            continue;
        }
        let name = &fixture_id_to_name[&l.category_id];
        store.set_clip_label(&l.clip_path, name_to_id[name], &l.text).unwrap();
    }
    (name_to_id, fixture_id_to_name)
}

#[test]
fn labels_seeded_under_v1_survive_the_switch_to_tuned_v2() {
    let h = Harness::new();
    let _ = seed_train_labels(&h);

    // The default active model is v1.
    assert_eq!(h.store().get_active_model().unwrap(), ActiveModel::V1);

    let before = h.labels();
    assert!(!before.is_empty(), "train labels were seeded");
    assert_eq!(before.len(), 18, "the 18 train labels from split.json are stored");

    // Switch to the tuned variant.
    h.store().set_active_model(ActiveModel::TunedV2, None).unwrap();
    assert_eq!(h.store().get_active_model().unwrap(), ActiveModel::TunedV2);

    // Every label is still listed, unchanged.
    let after = h.labels();
    assert_eq!(after, before, "label set is identical after the switch");
}

#[test]
fn held_out_suggestion_still_reflects_v1_labels_under_tuned_v2() {
    let h = Harness::new();
    let (name_to_id, fixture_id_to_name) = seed_train_labels(&h);
    let labels = load_fixture::<LabelsFile>("labels.json");
    let split: serde_json::Value = load_fixture("split.json");
    let train: Vec<String> = serde_json::from_value(split["train"].clone()).unwrap();
    let train_set: std::collections::HashSet<String> = train.into_iter().collect();

    // A held-out clip with a true category. Find one whose category has at
    // least MIN_LABELS train labels, so a suggestion is possible at all.
    let mut held: Vec<&LabelFixture> = labels
        .labels
        .iter()
        .filter(|l| !train_set.contains(&l.clip_path))
        .collect();
    held.sort_by(|a, b| a.clip_path.cmp(&b.clip_path));
    let mut train_counts: std::collections::HashMap<String, i64> =
        std::collections::HashMap::new();
    for l in &labels.labels {
        if train_set.contains(&l.clip_path) {
            *train_counts.entry(l.category_id.clone()).or_default() += 1;
        }
    }
    let target = held
        .iter()
        .find(|l| train_counts.get(&l.category_id).copied().unwrap_or(0) >= MIN_LABELS)
        .copied()
        .expect("a held-out clip whose category has enough train labels");
    let want_id = name_to_id[&fixture_id_to_name[&target.category_id]];

    // Switch to tuned-v2 and score the held-out clip.
    h.store().set_active_model(ActiveModel::TunedV2, None).unwrap();
    let suggestion = classifier::classify_clip_with_model(
        &h.store(),
        ActiveModel::TunedV2,
        &target.clip_path,
        &target.text,
    )
    .unwrap();
    // The suggestion may abstain (pinned rules) but must never be wrong:
    // when it suggests, it must be the true category learned from the v1
    // labels.
    if let Some(category) = suggestion.category {
        assert_eq!(
            category.category_id, want_id,
            "tuned suggestion for {} must reflect the v1 labels (true category)",
            target.clip_path
        );
    }
    let _ = h.service();
}

#[test]
fn switching_back_to_v1_keeps_the_labels_too() {
    let h = Harness::new();
    let _ = seed_train_labels(&h);
    let before = h.labels();

    h.store().set_active_model(ActiveModel::TunedV2, None).unwrap();
    h.store().set_active_model(ActiveModel::V1, None).unwrap();
    assert_eq!(h.store().get_active_model().unwrap(), ActiveModel::V1);
    assert_eq!(h.labels(), before);
}
