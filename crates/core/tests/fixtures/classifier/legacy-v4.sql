CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
INSERT INTO schema_migrations VALUES (1,0), (2,0), (3,0), (4,123);
CREATE TABLE subscriptions (id TEXT PRIMARY KEY, feed_url TEXT NOT NULL, normalized_url TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE feed_entries (
    id TEXT PRIMARY KEY, subscription_id TEXT NOT NULL REFERENCES subscriptions(id) ON DELETE CASCADE,
    entry_id TEXT NOT NULL, title TEXT, UNIQUE(subscription_id, entry_id)
);
CREATE TABLE classifier_categories (id TEXT PRIMARY KEY, name TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE clip_labels (
    id TEXT PRIMARY KEY, clip_path TEXT NOT NULL UNIQUE, category_id TEXT NOT NULL
      REFERENCES classifier_categories(id) ON DELETE CASCADE, confirmed_at INTEGER NOT NULL, vault_category TEXT
);
CREATE TABLE feed_topics (
    id TEXT PRIMARY KEY, subscription_id TEXT NOT NULL REFERENCES subscriptions(id) ON DELETE CASCADE,
    category_id TEXT NOT NULL REFERENCES classifier_categories(id) ON DELETE CASCADE, created_at INTEGER NOT NULL,
    UNIQUE(subscription_id, category_id)
);
CREATE TABLE classifier_training_records (
    id TEXT PRIMARY KEY, category_id TEXT NOT NULL REFERENCES classifier_categories(id) ON DELETE CASCADE,
    source_kind TEXT NOT NULL, source_ref TEXT NOT NULL, text_snapshot TEXT NOT NULL, weight REAL NOT NULL, created_at INTEGER NOT NULL
);
CREATE TABLE classifier_settings (id INTEGER PRIMARY KEY, activity_retention INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE classifier_activity (id TEXT PRIMARY KEY, category_id TEXT NOT NULL
    REFERENCES classifier_categories(id) ON DELETE CASCADE, observed_at INTEGER NOT NULL, kind TEXT NOT NULL
);
INSERT INTO classifier_categories VALUES ('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa','A',1), ('bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb','B',2);
INSERT INTO classifier_settings VALUES (1,1,21);
INSERT INTO classifier_activity VALUES ('activity','aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',3,'open');
INSERT INTO subscriptions VALUES
 ('11111111-1111-4111-8111-111111111111','https://test/one','https://test/one',0),
 ('22222222-2222-4222-8222-222222222222','https://test/two','https://test/two',0);
INSERT INTO feed_entries VALUES
 ('single','11111111-1111-4111-8111-111111111111','single','Telescope orbit'),
 ('multiple','22222222-2222-4222-8222-222222222222','multiple','Ambiguous orbit');
INSERT INTO feed_topics VALUES
 ('e1111111-1111-4111-8111-111111111111','11111111-1111-4111-8111-111111111111','aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',4),
 ('e2222222-2222-4222-8222-222222222222','22222222-2222-4222-8222-222222222222','aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',5),
 ('e3333333-3333-4333-8333-333333333333','22222222-2222-4222-8222-222222222222','bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb',6);
INSERT INTO clip_labels VALUES
 ('c1111111-1111-4111-8111-111111111111','5:vault:clip','aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',7,'A'),
 ('c2222222-2222-4222-8222-222222222222','legacy.md','aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',8,'A');
INSERT INTO classifier_training_records VALUES
 ('derived-1','aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa','clip_label','5:vault:clip','stale',1,1),
 ('derived-2','aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa','clip_label','5:vault:clip','duplicated',1,2),
 ('derived-3','aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa','clip_label','legacy.md','badsource',1,3),
 ('derived-4','aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa','feed_topic','11111111-1111-4111-8111-111111111111','synthetic',0.25,4),
 ('derived-5','bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb','feed_topic','absent','orphan',0.25,5);
