use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::Duration;

use clipperfeed_core::feed::{parse_feed, parse_feed_with_base, FeedStore, FetchState};
use clipperfeed_core::feed_engine::FeedEngine;
use clipperfeed_core::fetcher;
use clipperfeed_core::subscriptions::{AddSubscriptionInput, SubscriptionService};
use rusqlite::{params, Connection};

fn rss(items: &str) -> String {
    format!(
        r#"<rss version="2.0" xmlns:m="http://search.yahoo.com/mrss/"
                xmlns:atom="http://www.w3.org/2005/Atom" xmlns:foreign="urn:foreign">
            <channel><title>Media</title>{items}</channel>
        </rss>"#
    )
}

fn rss_image(markup: &str, base: Option<&str>) -> Option<String> {
    let feed = rss(&format!("<item><guid>one</guid>{markup}</item>"));
    parse_feed_with_base(feed.as_bytes(), base).unwrap().entries[0]
        .image_url
        .clone()
}

#[test]
fn review_audio_is_not_a_picture() {
    assert_eq!(rss_image(r#"<enclosure url="https://example.org/music" type="audio/mpeg"/>"#, None), None);
}

#[test]
fn rss_enclosure_with_image_type_and_escaped_query() {
    assert_eq!(
        rss_image(
            r#"<enclosure url="https://example.org/a.png?x=1&amp;y=2" type="image/png"/>"#,
            None,
        )
        .as_deref(),
        Some("https://example.org/a.png?x=1&y=2")
    );
}

#[test]
fn atom_enclosure_links_accept_type_and_media_type() {
    for type_attr in ["type", "media_type"] {
        let feed = format!(
            r#"<a:feed xmlns:a="http://www.w3.org/2005/Atom"
                       xmlns:m="http://search.yahoo.com/mrss/">
                <a:entry><a:id>tag:example.org,2026:one</a:id>
                    <a:link href="https://example.org/article" rel="alternate"/>
                    <m:content url="https://example.org/media.jpg" medium="image"/>
                    <a:link href="https://example.org/photo.jpg" rel="enclosure" {type_attr}="image/jpeg"/>
                </a:entry>
            </a:feed>"#
        );
        let report = parse_feed(feed.as_bytes()).unwrap();
        let entry = &report.entries[0];
        assert_eq!(
            entry.permalink.as_deref(),
            Some("https://example.org/article")
        );
        assert_eq!(
            entry.image_url.as_deref(),
            Some("https://example.org/photo.jpg")
        );
    }
}

#[test]
fn media_content_requires_image_medium_and_real_namespace() {
    assert_eq!(
        rss_image(
            r#"<foreign:content url="https://example.org/foreign.png" medium="image"/>
               <m:content xmlns:m="urn:spoof" url="https://example.org/spoof.png" medium="image"/>
               <m:content url="https://example.org/video.mp4" type="image/png" medium="video"/>
               <m:group>
                   <m:content url="https://example.org/image.png" medium="image"/>
                   <m:content url="https://example.org/later.png" medium="image"/>
               </m:group>"#,
            None,
        )
        .as_deref(),
        Some("https://example.org/image.png")
    );
}

#[test]
fn media_thumbnail_is_fallback_inside_media_content() {
    assert_eq!(
        rss_image(
            r#"<m:content url="https://example.org/video.mp4" medium="video">
                    <m:thumbnail url="https://example.org/preview.jpg"/>
               </m:content>"#,
            None,
        )
        .as_deref(),
        Some("https://example.org/preview.jpg")
    );
}

#[test]
fn empty_and_non_http_image_urls_are_ignored() {
    for markup in [
        "",
        r#"<enclosure url="ftp://example.org/a.png" type="image/png"/><m:thumbnail url="file:///tmp/p.png"/>"#,
        r#"<enclosure url=" " type="image/png"/><m:content url="data:image/png,abc" medium="image"/>"#,
    ] {
        assert_eq!(
            rss_image(markup, Some("https://example.org/feed.xml")),
            None
        );
    }
}

#[test]
fn relative_and_network_path_images_require_http_base() {
    for (raw, expected) in [
        ("../images/a.png", "https://example.org/images/a.png"),
        ("//cdn.example.org/a.png", "https://cdn.example.org/a.png"),
    ] {
        let markup = format!(r#"<enclosure url="{raw}" type="image/png"/>"#);
        assert_eq!(rss_image(&markup, None), None);
        assert_eq!(
            rss_image(&markup, Some("ftp://example.org/news/feed.xml")),
            None
        );
        assert_eq!(
            rss_image(&markup, Some("https://example.org/news/feed.xml")).as_deref(),
            Some(expected)
        );
    }
}

#[test]
fn image_priorities_override_document_order_and_skip_unusable_urls() {
    let candidates = [
        r#"<enclosure url="https://example.org/fallback.mp3"/>
           <enclosure url="https://example.org/second.mp3" type="audio/mpeg"/>"#,
        r#"<m:thumbnail url="https://example.org/thumb.jpg"/>"#,
        r#"<m:content url="https://example.org/media.jpg" medium="image"/>"#,
        r#"<atom:link href="https://example.org/atom.jpg" rel="enclosure" type="image/jpeg"/>"#,
        r#"<enclosure url="file:///invalid.jpg" type="image/jpeg"/>
           <enclosure url="https://example.org/rss.jpg" type="image/jpeg"/>"#,
    ];
    for (index, expected) in [
        "fallback.mp3",
        "thumb.jpg",
        "media.jpg",
        "atom.jpg",
        "rss.jpg",
    ]
    .into_iter()
    .enumerate()
    {
        let markup = candidates[..=index].concat();
        assert_eq!(
            rss_image(&markup, None).unwrap(),
            format!("https://example.org/{expected}")
        );
    }
}

#[test]
fn media_matches_raw_entry_order_before_identity_filtering() {
    let feed = rss(
        r#"<item><guid>duplicate</guid><enclosure url="https://example.org/first.jpg" type="image/jpeg"/></item>
           <item><title>No stable ID</title><m:thumbnail url="https://example.org/skipped.jpg"/></item>
           <foreign:item><m:thumbnail url="https://example.org/foreign.jpg"/></foreign:item>
           <item><guid>duplicate</guid><m:thumbnail url="https://example.org/second.jpg"/></item>
           <item><link>https://example.org/no-guid</link>
                 <foreign:block><m:thumbnail url="https://example.org/nested.jpg"/></foreign:block>
                 <m:thumbnail url="https://example.org/no-guid.jpg"/></item>"#,
    );
    let report = parse_feed(feed.as_bytes()).unwrap();
    assert_eq!(report.skipped_unidentifiable, 1);
    assert_eq!(report.entries[0].entry_id, "duplicate");
    assert_eq!(report.entries[1].entry_id, "duplicate");
    assert!(report.entries[2].entry_id.starts_with("cf-permalink:"));
    assert_eq!(
        report
            .entries
            .iter()
            .map(|entry| entry.image_url.as_deref())
            .collect::<Vec<_>>(),
        [
            Some("https://example.org/first.jpg"),
            Some("https://example.org/second.jpg"),
            Some("https://example.org/no-guid.jpg"),
        ]
    );
}

#[test]
fn migration_and_refresh_keep_existing_rows_and_surface_bylines() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let subs = SubscriptionService::open(&db).unwrap();
    let sub = subs
        .add(&AddSubscriptionInput {
            feed_url: "https://example.org/feed.xml".into(),
            ..Default::default()
        })
        .unwrap();
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "ALTER TABLE feed_entries ADD COLUMN content TEXT;
         ALTER TABLE feed_entries ADD COLUMN authors TEXT;",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO feed_entries (id, subscription_id, entry_id, permalink, title,
                                   published_at, read, fetched_at, content, authors)
         VALUES ('existing-row', ?1, 'one', 'https://example.org/one', 'Older title',
                 100, 1, 200, 'Old body', ?2)",
        params![sub.id, r#"["Previous Author"]"#],
    )
    .unwrap();

    let store = FeedStore::open(&db).unwrap();
    let before = store.list_entries(&sub.id, false).unwrap().remove(0);
    assert_eq!(before.id, "existing-row");
    assert_eq!(before.title.as_deref(), Some("Older title"));
    assert_eq!(before.permalink.as_deref(), Some("https://example.org/one"));
    assert_eq!(before.published_at, Some(100));
    assert_eq!(before.fetched_at, 200);
    assert_eq!(before.content.as_deref(), Some("Old body"));
    assert_eq!(before.authors, ["Previous Author"]);
    assert!(before.read);
    assert_eq!(before.image_url, None);

    let feed = br#"<feed xmlns="http://www.w3.org/2005/Atom">
        <entry><id>one</id><title>Updated title</title><summary>New body</summary>
               <author><name>Ada</name><email>ada@example.org</email></author>
               <author><name>Lin</name></author>
               <link rel="enclosure" href="https://example.org/one.png" type="image/png"/></entry>
        <entry><id>two</id><link rel="enclosure" href="https://example.org/two.png" type="image/png"/></entry>
        <entry><id>three</id><title>No image</title></entry>
    </feed>"#;
    let report = parse_feed(feed).unwrap();
    assert_eq!(report.entries[0].authors, ["Ada <ada@example.org>", "Lin"]);
    assert_eq!(
        store.upsert_entries(&sub.id, &report.entries).unwrap(),
        (2, 1)
    );
    drop(store);

    let store = FeedStore::open(&db).unwrap();
    let stored = store.list_entries(&sub.id, false).unwrap();
    let refreshed = stored.iter().find(|e| e.id == "existing-row").unwrap();
    assert_eq!(
        refreshed.image_url.as_deref(),
        Some("https://example.org/one.png")
    );
    assert_eq!(
        stored
            .iter()
            .find(|e| e.entry_id == "two")
            .unwrap()
            .image_url
            .as_deref(),
        Some("https://example.org/two.png")
    );
    let without_image: Option<String> = conn
        .query_row(
            "SELECT image_url FROM feed_entries WHERE entry_id = 'three'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(without_image, None);

    let engine = FeedEngine::new(
        store,
        std::sync::Arc::new(|_, _, _| panic!("listing should never fetch")),
        Duration::from_secs(1),
    );
    let views = engine.list(&sub.id, false).unwrap();
    let view = views.iter().find(|e| e.id == refreshed.id).unwrap();
    assert_eq!(view.image_url, refreshed.image_url);
    assert_eq!(view.authors, ["Ada <ada@example.org>", "Lin"]);
    assert_eq!(view.title, "Updated title");
    assert_eq!(view.summary.as_deref(), Some("New body"));
    assert!(view.read);
    assert_eq!(engine.list(&sub.id, true).unwrap().len(), 2);
}

#[tokio::test]
async fn fetch_resolves_relative_image_against_redirect_destination() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let feed = rss(r#"<item><guid>one</guid><enclosure url="photo.png" type="image/png"/></item>"#);
    let server = std::thread::spawn(move || {
        let responses = [
            (
                "GET /old/feed.xml ",
                "HTTP/1.1 302 Found\r\nLocation: /new/feed.xml\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
            ),
            (
                "GET /new/feed.xml ",
                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{feed}", feed.len()),
            ),
        ];
        for (path, response) in responses {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with(path), "{line}");
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
            }
            socket.write_all(response.as_bytes()).unwrap();
        }
    });

    let result = fetcher::fetch_once(
        &fetcher::build_client_with(clipperfeed_core::net::NetworkAccess::Any).unwrap(),
        &format!("http://{addr}/old/feed.xml"),
        &FetchState::default(),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    server.join().unwrap();
    assert_eq!(result.status_code, Some(200));
    assert_eq!(
        result.entries[0].image_url.as_deref(),
        Some(format!("http://{addr}/new/photo.png").as_str())
    );
}
