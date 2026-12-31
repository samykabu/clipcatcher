use super::*;
use clipperfeed_core::AddSubscriptionInput;
use documents::hub::answer;
use serde_json::json;

struct Hub {
    dir: tempfile::TempDir,
    state: AppState,
    feed: String,
}

fn hub() -> Hub {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("Notes");
    std::fs::create_dir(&vault).unwrap();
    let state = crate::build_state(dir.path().join("clipperfeed.db"), Some(dir.path().join("config.json"))).unwrap();
    state.vault.lock().unwrap().choose_vault(&vault, None).unwrap();
    let feed = state.subscriptions.lock().unwrap().add(&AddSubscriptionInput {
        feed_url: "https://notes.example/feed".into(), title: Some("Field Notes".into()),
        topic: Some("Rust".into()), poll_interval_minutes: None,
    }).unwrap().id;
    let db = rusqlite::Connection::open(dir.path().join("clipperfeed.db")).unwrap();
    for n in 0..30 {
        db.execute(
            "INSERT INTO feed_entries (id, subscription_id, entry_id, permalink, title, published_at, explicit_published_at, read, fetched_at, content)
             VALUES (?1, ?2, ?1, 'https://notes.example/' || ?1, 'Article ' || ?1, ?3, ?3, 0, 0, '<p>Read <b>me</b></p>')",
            rusqlite::params![format!("e{n:02}"), feed, 1000 - n]).unwrap();
    }
    Hub { dir, state, feed }
}

fn clip(hub: &Hub, title: &str, folder: Option<&str>) -> String {
    let id = hub.state.vault.lock().unwrap().write_clip(&clipperfeed_core::WriteClipInput {
        title: title.into(), url: format!("https://web.example/{title}"), body: format!("Words about {title}\n\n![](img/a.png)"),
        subdir: folder.map(Into::into), tags: vec!["kept".into()], category: Some("Design".into()), ..Default::default()
    }).unwrap().id;
    hub.state.library.vault_changed();
    id
}

/// The ids on the first page of the clips list for this query.
fn clip_ids(hub: &Hub, query: serde_json::Value) -> Vec<String> {
    let page = answer(&hub.state, "clips_page", &json!({ "query": query })).unwrap();
    page["items"].as_array().unwrap().iter().map(|card| card["id"].as_str().unwrap().to_owned()).collect()
}

#[test]
fn a_list_counts_every_article_and_holds_the_first_cards() {
    let hub = hub();
    let page = |scope: serde_json::Value| {
        answer(&hub.state, "articles_page", &json!({ "limit": 12, "query": { "scope": scope, "status": "unread" } })).unwrap()
    };
    let list = page(json!({ "kind": "feed", "id": hub.feed }));
    assert_eq!((list["total"].as_u64(), list["items"].as_array().unwrap().len()), (Some(30), 12));
    assert_eq!(list["items"][0]["id"], "e00");
    assert!(list["nextCursor"].is_string());
    assert_eq!(page(json!({ "kind": "later" }))["total"], 0);
    crate::update_bookmark(&hub.dir.path().join("read-later.json"), "e07".into(), true).unwrap();
    let later = page(json!({ "kind": "later" }));
    assert_eq!((later["total"].as_u64(), later["items"][0]["id"].as_str()), (Some(1), Some("e07")));
}

#[test]
fn an_article_is_filed_as_markdown_and_can_be_taken_back() {
    let hub = hub();
    hub.state.vault.lock().unwrap().create_folder("Engineering/Rust").unwrap();
    let before = article_filing_now(&hub.state, "e01").unwrap();
    assert_eq!(before.targets, ["Engineering", "Engineering/Rust"]);
    assert_eq!(before.suggested.as_deref(), Some("Engineering/Rust"));
    assert!(before.copies.is_empty());

    rusqlite::Connection::open(hub.dir.path().join("clipperfeed.db")).unwrap()
        .execute("UPDATE feed_entries SET authors=? WHERE id='e01'", [r#"["Ada Reed","Jo Bell"]"#]).unwrap();
    let copy = file_article(&hub.state, "e01", "Engineering/Rust").unwrap();
    let path = hub.dir.path().join("Notes").join(&copy.relative_path);
    let saved = std::fs::read_to_string(&path).unwrap();
    let fm = clipperfeed_core::Frontmatter::parse(&saved).unwrap().0;
    assert_eq!(fm.author.as_deref(), Some("Ada Reed, Jo Bell"));
    assert_eq!(fm.site.as_deref(), Some("Field Notes"));
    assert_eq!(fm.published.as_deref(), Some("1970-01-01"));
    assert!(saved.ends_with("Read **me**\n") && saved.contains("https://notes.example/e01"), "{saved}");
    assert_eq!(article_filing_now(&hub.state, "e01").unwrap().copies, std::slice::from_ref(&copy));

    // A copy that was edited is no longer ours to remove.
    let revision = hub.state.library.filed.lock().unwrap()[&copy.clip_id].clone();
    std::fs::write(&path, saved.clone() + "note").unwrap();
    let vault = hub.state.vault.lock().unwrap();
    assert!(vault.remove_clip(&copy.clip_id, Some(&revision), |_| Ok(())).is_err());
    assert!(path.exists());
}

#[test]
fn reader_undo_after_background_pictures_still_protects_user_edits() {
    let hub = hub();
    let (server, _) = keep_pictures::fixture::serve();
    answer(&hub.state, "vault_settings_set", &json!({"change":{"keepPictures":true}})).unwrap();
    rusqlite::Connection::open(hub.dir.path().join("clipperfeed.db")).unwrap()
        .execute("UPDATE feed_entries SET content=? WHERE id='e00'", [format!("<img src='{server}/good.png'>")]).unwrap();
    for edit in [false, true] {
        let copy = answer(&hub.state, "article_clip", &json!({"vaultId":"test","id":"e00"})).unwrap();
        let path = hub.dir.path().join("Notes").join(copy["relativePath"].as_str().unwrap());
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let _vault = hub.state.vault.lock().unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            if !text.contains(&server) {
                assert!(text.contains(".png)"));
                if edit { std::fs::write(&path, text + "my note").unwrap(); }
                break;
            }
            drop(_vault);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(25));
        }
        let undo = answer(&hub.state, "article_clip_undo", &json!({"vaultId":"test","token":copy["undo"]["token"]}));
        assert_eq!(undo.is_err(), edit);
        assert_eq!(path.exists(), edit);
    }
}

#[test]
fn reader_capture_mode_uses_cached_html() {
    let hub = hub();
    rusqlite::Connection::open(hub.dir.path().join("clipperfeed.db")).unwrap()
        .execute("UPDATE feed_entries SET content='<nav>Menu</nav><p>Story</p>' WHERE id='e00'", []).unwrap();
    for mode in ["article", "selection", "page"] {
        answer(&hub.state, "vault_settings_set", &json!({"change":{"whatToSave":mode}})).unwrap();
        let copy = answer(&hub.state, "article_clip", &json!({"vaultId":"test","id":"e00"})).unwrap();
        let body = std::fs::read_to_string(hub.dir.path().join("Notes").join(copy["relativePath"].as_str().unwrap())).unwrap();
        assert!(body.contains("Story"));
        assert_eq!(body.contains("Menu"), mode == "page");
        answer(&hub.state, "article_clip_undo", &json!({"vaultId":"test","token":copy["undo"]["token"]})).unwrap();
    }
}

#[test]
fn number_keys_stay_put_when_folders_come_and_go() {
    let hub = hub();
    let keys = || {
        hub.state.library.vault_changed();
        article_filing_now(&hub.state, "e00").unwrap().targets
    };
    assert_eq!(keys(), [""]);
    for folder in ["B", "C"] {
        hub.state.vault.lock().unwrap().create_folder(folder).unwrap();
    }
    assert_eq!(keys(), ["", "B", "C"]);
    hub.state.vault.lock().unwrap().create_folder("A").unwrap();
    assert_eq!(keys(), ["", "B", "C", "A"]);
    hub.state.vault.lock().unwrap().remove_empty_folder("B").unwrap();
    assert_eq!(keys(), ["", "C", "A"]);
}

#[test]
fn folders_count_what_is_inside_them_and_moves_keep_read_state() {
    let hub = hub();
    let (a, b) = (clip(&hub, "one", Some("Design/Type")), clip(&hub, "two", None));
    std::fs::write(hub.dir.path().join("Notes/loose.md"), "# Loose").unwrap();
    hub.state.library.vault_changed();
    let folders = folders_now(&hub.state).unwrap();
    assert_eq!((folders.total, folders.other), (2, 1));
    assert!(!folders.vault.starts_with(r"\\?\"));
    let counts: Vec<_> = folders.folders.iter().map(|f| (f.path.as_str(), f.count)).collect();
    assert_eq!(counts, [("Design", 1), ("Design/Type", 1)]);

    let vault_id = hub.state.vault.lock().unwrap().read_vault_id().unwrap();
    hub.state.library.store.set_clips_read(&vault_id, std::slice::from_ref(&a), true).unwrap();
    let moved = move_clips(&hub.state, &[a.clone(), "missing".into()], "", |_| true).unwrap();
    assert_eq!((moved.ids, moved.failed), (vec![a.clone()], vec!["missing".to_string()]));
    assert_eq!(clip_ids(&hub, json!({ "status": "unread" })), [b]);
    assert_eq!(clip_ids(&hub, json!({ "status": "read" })), [a]);
    let read = answer(&hub.state, "clips_page", &json!({ "query": { "status": "read" } })).unwrap();
    let card = &read["items"][0];
    assert_eq!((card["folder"].as_str(), card["picture"].as_str()),
        (Some(""), Some(if cfg!(windows) { "http://picture.localhost/vault%3Aclips%2Fimg%2Fa.png" } else { "picture://localhost/vault%3Aclips%2Fimg%2Fa.png" })));
    assert!(card["tags"] == json!(["kept"]) && card["category"] == "Design");
    assert_eq!(answer(&hub.state, "tags_list", &json!({})).unwrap(), json!([{ "tag": "kept", "clips": 2 }]));
    assert!(clip_ids(&hub, json!({ "folder": "Design" })).is_empty());
    assert_eq!(answer(&hub.state, "other_notes", &json!({})).unwrap().as_array().unwrap().len(), 1);
}

#[test]
fn deleted_clips_come_back_and_a_copy_is_kept() {
    let hub = hub();
    let ids = [clip(&hub, "one", Some("A")), clip(&hub, "two", None)];
    let gone = delete_clips(&hub.state, &ids).unwrap();
    assert_eq!((gone.deleted, gone.failed.len()), (2, 0));
    assert!(clip_ids(&hub, json!({})).is_empty());
    assert_eq!(std::fs::read_dir(hub.dir.path().join("deleted-clips")).unwrap().count(), 2);
    assert_eq!(restore_clips(&hub.state, &gone.token).unwrap(), 2);
    assert_eq!(clip_ids(&hub, json!({})).len(), 2);
    assert!(restore_clips(&hub.state, &gone.token).is_err());
}

#[test]
fn deleted_clips_only_come_back_to_their_own_vault() {
    let hub = hub();
    let gone = delete_clips(&hub.state, &[clip(&hub, "one", None)]).unwrap();
    let open = |name: &str| {
        let path = hub.dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        hub.state.vault.lock().unwrap().choose_vault(&path, None).unwrap();
        hub.state.library.vault_changed();
    };
    open("Other");
    assert!(restore_clips(&hub.state, &gone.token).is_err());
    assert!(clip_ids(&hub, json!({})).is_empty());
    open("Notes");
    assert_eq!(restore_clips(&hub.state, &gone.token).unwrap(), 1);
}

#[test]
fn search_uses_a_complete_snapshot_during_refresh_and_invalidates_on_save() {
    let hub = hub();
    clip(&hub, "First", None);
    let query = || answer(&hub.state, "search_page", &json!({"text":"words","scope":"clips"})).unwrap();
    assert_eq!(query()["total"], 1);
    let guard = hub.state.vault.lock().unwrap();
    hub.state.library.searchable.lock().unwrap().as_mut().unwrap().2 -= INDEX_AGE;
    std::thread::scope(|scope| {
        let (send, recv) = std::sync::mpsc::channel();
        scope.spawn(move || send.send(query()["total"].clone()).unwrap());
        let count = recv.recv_timeout(Duration::from_secs(5));
        drop(guard);
        assert_eq!(count.unwrap(), 1);
    });
    clip(&hub, "Second", None);
    assert_eq!(query()["total"], 2);
}

#[test]
fn search_covers_clips_and_articles() {
    let hub = hub();
    let id = clip(&hub, "Typography", Some("Design"));
    let search = |text: &str| answer(&hub.state, "search_page", &json!({ "text": text })).unwrap();
    let found = search("WORDS typog");
    assert_eq!((found["clips"].as_u64(), found["items"][0]["id"].as_str(), found["articles"].as_u64()),
        (Some(1), Some(id.as_str()), Some(0)));
    assert_eq!(search("article e05")["articles"], 1);
}

#[test]
fn a_subscription_list_is_imported_once() {
    let hub = hub();
    let file = hub.dir.path().join("feeds.opml");
    std::fs::write(&file, r#"<opml version="2.0"><body><outline text="News"><outline text="A" xmlUrl="https://a.example/rss"/></outline>
        <outline text="Known" xmlUrl="https://notes.example/feed"/><outline text="Bad" xmlUrl="ftp://x"/></body></opml>"#).unwrap();
    let import = || answer(&hub.state, "opml_import", &json!({ "path": file })).unwrap();
    assert_eq!(import(), json!({ "added": 1, "existing": 1, "refused": 1 }));
    assert_eq!(import()["added"], 0);
    let categories = categories_now(&hub.state).unwrap();
    assert_eq!(categories.iter().map(|c| (c.name.as_str(), c.feeds)).collect::<Vec<_>>(), [("News", 1), ("Rust", 1)]);
}

#[test]
fn a_feed_gets_one_category_and_keeps_its_articles_at_a_new_address() {
    let hub = hub();
    set_feed_category(&hub.state, &hub.feed, Some("Systems")).unwrap();
    let topics = hub.state.classifier.lock().unwrap().list_feed_topics().unwrap();
    assert_eq!(topics.len(), 1);
    assert!(categories_now(&hub.state).unwrap().iter().any(|c| c.name == "Systems" && c.id.is_some() && c.feeds == 1));
    set_feed_category(&hub.state, &hub.feed, None).unwrap();
    assert!(hub.state.classifier.lock().unwrap().list_feed_topics().unwrap().is_empty());

    let subs = hub.state.subscriptions.lock().unwrap();
    subs.change_url(&hub.feed, "https://moved.example/feed").unwrap();
    assert_eq!(subs.get(&hub.feed).unwrap().unwrap().feed_url, "https://moved.example/feed");
    let other = subs.add(&AddSubscriptionInput {
        feed_url: "https://other.example/feed".into(), title: None, topic: None, poll_interval_minutes: None,
    }).unwrap();
    assert!(subs.change_url(&other.id, "https://moved.example/feed").is_err());
    assert!(subs.change_url("missing", "https://x.example/").is_err());
    assert_eq!(hub.state.library.store.counts(None).unwrap()[&hub.feed].total, 30);
}

#[test]
fn settings_are_checked_before_they_are_saved() {
    let hub = hub();
    let set = |change: serde_json::Value| answer(&hub.state, "vault_settings_set", &json!({ "change": change }));
    let saved = set(json!({ "articleLayout": "magazine", "feedsUnreadOnly": false })).unwrap();
    assert!(saved["articleLayout"] == "magazine" && saved["feedsUnreadOnly"] == false && saved["showOtherNotes"] == true);
    assert!(set(json!({ "articleLayout": "pink" })).is_err());
    assert!(set(json!({ "filing": [] })).is_err());
    assert_eq!(answer(&hub.state, "vault_settings_get", &json!({})).unwrap(), saved);
    assert!(!hub.state.library.store.preferences().unwrap().unread_only);
}

#[test]
fn a_card_shows_words_and_the_linked_picture_of_a_web_article() {
    let hub = hub();
    hub.state.vault.lock().unwrap().write_clip(&clipperfeed_core::WriteClipInput {
        title: "Article".into(), url: "https://blog.example/a".into(), body: "[\n\n[Sam Writer](https://img.example/fill:40:40/1*me.png)\n\n](https://blog.example/@Sam?source=post---byline--1)\n\n\
            11 min read\n\n[1\\*old.jpeg](https://img.example/fit:875/1*old.jpeg)\n\n\
            [![A chart](https://img.example/fit:875/1*new_x.png)](https://blog.example/full)\n\n*Image: [Lab](https://lab.example/)*\n\nFirst words.".into(),
        ..Default::default()
    }).unwrap();
    hub.state.library.vault_changed();
    let card = answer(&hub.state, "clips_page", &json!({ "query": {} })).unwrap()["items"][0].take();
    assert_eq!(card["excerpt"], "Sam Writer 11 min read Image: Lab First words.");
    assert_eq!(card["picture"], if cfg!(windows) { "http://picture.localhost/clip%3Ahttps%3A%2F%2Fimg.example%2Ffit%3A875%2F1*new_x.png" } else { "picture://localhost/clip%3Ahttps%3A%2F%2Fimg.example%2Ffit%3A875%2F1*new_x.png" });
}

#[test]
fn only_real_pictures_inside_the_vault_are_served() {
    let hub = hub();
    let root = hub.dir.path().join("Notes");
    std::fs::write(root.join("a.png"), b"\x89PNG\r\n\x1a\nrest").unwrap();
    std::fs::write(root.join("b.png"), b"secret text").unwrap();
    std::fs::write(hub.dir.path().join("c.png"), b"\x89PNG\r\n\x1a\nrest").unwrap();
    let vault = hub.state.vault.lock().unwrap();
    assert_eq!(vault_picture(&vault, "a.png").unwrap().mime, "image/png");
    for bad in ["b.png", "missing.png", "../c.png", "/a.png", "C:/x.png", ""] {
        assert!(vault_picture(&vault, bad).is_none(), "{bad}");
    }
    assert_eq!(percent_decoded("https%3A%2F%2Fa.b%2F%D9%85%20x%"), "https://a.b/م x%");
    // As the window's `encodeURIComponent` writes it. An address keeps its own escapes.
    assert_eq!(percent_decoded("https%3A%2F%2Fimg.example%2Ffit%3A875%2F1*a_b.jpeg%3Fn%3D%2520x"),
        "https://img.example/fit:875/1*a_b.jpeg?n=%20x");
}

#[test]
fn regression_article_feed_name() {
    let h = hub();
    let page = answer(
        &h.state,
        "articles_page",
        &json!({"query":{"search":"field notes e00"}}),
    )
    .unwrap();
    assert_eq!(page["total"], 1);
}

#[test]
fn regression_article_html() {
    let h = hub();
    let db = rusqlite::Connection::open(&h.state.feed.db_path).unwrap();
    let get = || answer(&h.state, "article_get", &json!({"id":"e00"})).unwrap()["content"].clone();
    db.execute(
        "UPDATE feed_entries SET content=? WHERE id='e00'",
        ["<script>bad()</script><img src='https://example.org/p.png' onerror='bad()'>"],
    )
    .unwrap();
    let html = get();
    let html = html.as_str().unwrap();
    assert!(!html.contains("bad") && html.contains(if cfg!(windows) { "http://picture.localhost/" } else { "picture://localhost/" }));
    db.execute("UPDATE feed_entries SET content=NULL WHERE id='e00'", [])
        .unwrap();
    assert!(get().is_null());
}

#[test]
fn regression_filing_lock_order() {
    let h = hub();
    let state = &h.state;
    let settings = state.library.settings.lock().unwrap();
    std::thread::scope(|scope| {
        let work = scope.spawn(|| article_filing_now(state, "e00").unwrap());
        // Filing must release both locks while waiting for settings.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let free = state.vault.try_lock().is_ok();
        drop(settings);
        work.join().unwrap();
        assert!(free);
    });
}

#[tokio::test]
async fn regression_closed_worker_cannot_write() {
    let h = hub();
    let handle = AppStateHandle(Arc::new(Mutex::new(Some(h.state.clone()))));
    h.state.feed.stop.cancel();
    let result = run(&handle, |s| {
        s.vault
            .lock()
            .unwrap()
            .create_folder("Wrong")
            .map_err(ClipError::other)
    })
    .await;
    assert!(result.is_err());
    assert!(!h.dir.path().join("Notes/clips/Wrong").exists());
}
