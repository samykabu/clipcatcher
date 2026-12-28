use super::*;
use crate::build_state;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

fn app() -> (tempfile::TempDir, PathBuf, AppState) {
    let scratch = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target");
    std::fs::create_dir_all(&scratch).unwrap();
    let dir = tempfile::tempdir_in(&scratch).unwrap();
    let vault = dir.path().join("vault");
    std::fs::create_dir(&vault).unwrap();
    let state = open_state(dir.path());
    let config = dir.path().join("config.json");
    state
        .vault
        .lock()
        .unwrap()
        .choose_vault(&vault, Some(&config))
        .unwrap();
    let vault = state.vault.lock().unwrap().vault_path().unwrap().to_owned();
    (dir, vault, state)
}

fn open_state(dir: &Path) -> AppState {
    build_state(dir.join("app.sqlite"), Some(dir.join("config.json"))).unwrap()
}

async fn call(state: &AppState, kind: &str, payload: Value) -> Value {
    dispatch(state, envelope(kind, payload).to_string().as_bytes()).await
}

#[test]
fn name_and_size_match_bridge_contract() {
    let contract = include_str!("../../../../packages/contracts/src/index.ts");
    let host = include_str!("../../../../crates/native-host/src/hub.rs");
    let literal = contract
        .lines()
        .find_map(|line| line.strip_prefix("export const HUB_PIPE_NAME = "))
        .unwrap()
        .trim_end_matches(';');
    assert_eq!(
        serde_json::from_str::<String>(literal).unwrap(),
        HUB_PIPE_NAME
    );
    assert!(host.contains(&format!(
        "pub const HUB_PIPE_NAME: &str = r\"{HUB_PIPE_NAME}\";"
    )));
    assert_eq!(HUB_PIPE_NAME, clipperfeed_core::clip_save::HUB_PIPE_NAME);
    assert_eq!(MAX_MESSAGE_BYTES, 2_097_152);
    assert!(contract.contains("export const MAX_CHROME_HOST_RESPONSE_BYTES = 1 * 1024 * 1024;"));
    assert_eq!(MAX_CHROME_HOST_RESPONSE_BYTES, 1_048_576);
}

#[tokio::test]
async fn clip_ack_is_durable_and_replays_after_reopening() {
    let (dir, vault, state) = app();
    let input = json!({
        "requestId": "save-1", "mode": "page", "title": "Test Clip",
        "url": "https://example.com/clip", "capturedAt": "2026-12-12T14:00:00+03:00",
        "targetFolder": "Reading", "markdown": "The clip body."
    });
    let saved = call(&state, "clip.save", input.clone()).await;
    let payload = &saved["payload"];
    assert_eq!(saved["type"], "clip.result", "{saved}");
    assert_eq!(payload["ok"], true, "{saved}");
    assert!(payload["itemId"].as_str().is_some_and(|id| !id.is_empty()));
    let file = vault.join(payload["filePath"].as_str().unwrap());
    assert!(std::fs::read_to_string(&file)
        .unwrap()
        .contains("The clip body."));
    drop(state);

    let state = open_state(dir.path());
    let mut retried = input;
    retried["title"] = json!("Different title");
    assert_eq!(call(&state, "clip.save", retried).await, saved);
    assert_eq!(
        std::fs::read_dir(file.parent().unwrap()).unwrap().count(),
        1
    );
    let done = call(
        &state,
        "operationStatus",
        json!({"requestId": "query", "opId": "save-1"}),
    )
    .await;
    assert_eq!(
        done["payload"],
        json!({
            "requestId": "query", "opId": "save-1", "state": "done", "result": payload
        })
    );
}

#[tokio::test]
async fn status_destinations_and_pending_shapes_follow_v1() {
    let (_dir, vault, state) = app();
    let status = call(&state, "status", json!({"requestId": "status"})).await;
    assert_eq!(
        status,
        envelope(
            "hub.status",
            json!({
                "requestId": "status", "connected": true, "version": env!("CARGO_PKG_VERSION"),
                "vaultPath": vault.to_string_lossy()
            })
        )
    );
    for folder in ["Zebra", "AI", "AI/Nested", "clips"] {
        std::fs::create_dir_all(vault.join("clips").join(folder)).unwrap();
    }
    let folders = call(&state, "listDestinations", json!({"requestId": "folders"})).await;
    assert_eq!(
        folders["payload"],
        json!({"requestId": "folders", "destinations": ["AI", "AI/Nested", "Zebra"]})
    );
    state
        .bridge_operations
        .lock()
        .unwrap()
        .admit("waiting", "clip.save", "{}")
        .unwrap();
    for (op_id, expected) in [("waiting", "pending"), ("missing", "unknown")] {
        let reply = call(
            &state,
            "operationStatus",
            json!({"requestId": "query", "opId": op_id}),
        )
        .await;
        assert_eq!(
            reply["payload"],
            json!({"requestId": "query", "opId": op_id, "state": expected})
        );
    }
    let bad = call(
        &state,
        "status",
        json!({"requestId": "bad", "secret": "do not echo this"}),
    )
    .await;
    assert_eq!(bad, error_reply(Some("bad"), INVALID));
    assert_eq!(
        dispatch(&state, b"not JSON").await,
        error_reply(None, INVALID)
    );
}

const RSS: &str = "<?xml version=\"1.0\"?><rss version=\"2.0\"><channel><title>Test</title><link>http://example.com/</link><description>Feed</description></channel></rss>";

fn fixture_server(
    responses: Vec<(&'static str, &'static str, &'static str)>,
) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        for (path, status, body) in responses {
            let end = std::time::Instant::now() + Duration::from_secs(8);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(std::time::Instant::now() < end, "missing fetch for {path}");
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("{error}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            assert!(String::from_utf8_lossy(&request).starts_with(&format!("GET {path} HTTP/")));
            write!(
                socket,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (url, server)
}

#[tokio::test]
async fn fresh_feed_validation_deduplicates_and_replays_receipts() {
    let (dir, _vault, state) = app();
    let (url, server) = fixture_server(vec![
        ("/bad", "200 OK", "<html><body>Not a feed</body></html>"),
        ("/broken", "200 OK", "<rss version=\"2.0\"><channel>"),
        ("/offline", "503 Service Unavailable", "Maintenance"),
        ("/feed", "200 OK", RSS),
        ("/feed", "200 OK", RSS),
    ]);
    let none = "There is no feed at this address. Try the home page of the site.";
    for (path, code, message) in [
        ("bad", "feed_invalid", none),
        ("broken", "feed_invalid", none),
        ("offline", "feed_unreachable", "The feed could not be opened. Wait a moment, then try again."),
    ] {
        let reply = call(
            &state,
            FEED_SUBSCRIBE,
            json!({"requestId": path, "feedUrl": format!("{url}/{path}")}),
        )
        .await;
        assert_eq!(reply["type"], "feed.result");
        assert_eq!(reply["payload"]["error"], json!({"code": code, "message": message}), "{reply}");
    }
    let failure = call(
        &state,
        FEED_SUBSCRIBE,
        json!({"requestId": "bad", "feedUrl": format!("{url}/feed")}),
    )
    .await;
    assert_eq!(failure["payload"]["error"]["code"], "feed_invalid");
    let input = json!({
        "requestId": "new", "feedUrl": format!("{url}/feed"), "pollIntervalMinutes": 45.0,
        "title": "My feed", "category": "Test"
    });
    let added = call(&state, FEED_SUBSCRIBE, input.clone()).await;
    assert_eq!(added["payload"]["alreadySubscribed"], false, "{added}");
    let id = added["payload"]["subscriptionId"].as_str().unwrap();
    let sub = state
        .subscriptions
        .lock()
        .unwrap()
        .get(id)
        .unwrap()
        .unwrap();
    assert_eq!(sub.poll_interval_minutes, 45);
    assert_eq!(sub.title.as_deref(), Some("My feed"));
    assert_eq!(sub.topic.as_deref(), Some("Test"));
    let existing = call(&state, FEED_SUBSCRIBE, json!({
        "requestId": "existing", "feedUrl": format!("{url}/feed#anchor"), "pollIntervalMinutes": 60
    })).await;
    assert_eq!(existing["payload"]["subscriptionId"], id);
    assert_eq!(existing["payload"]["alreadySubscribed"], true);
    server.join().unwrap();
    drop(state);

    let state = open_state(dir.path());
    assert_eq!(call(&state, FEED_SUBSCRIBE, input).await, added);
    let done = call(
        &state,
        "operationStatus",
        json!({"requestId": "query", "opId": "new"}),
    )
    .await;
    assert_eq!(done["payload"]["result"], added["payload"]);
    let subscriptions = state.subscriptions.lock().unwrap().list().unwrap();
    assert_eq!(subscriptions.len(), 1);
    assert_eq!(subscriptions[0].poll_interval_minutes, 60);
}

#[tokio::test]
async fn pending_feed_resumes_after_subscription_commit() {
    let (dir, _vault, state) = app();
    let url = "http://127.0.0.1:1/feed";
    let input = json!({"requestId": "resume", "feedUrl": url});
    let intent = FeedIntent {
        payload: input.clone(),
        validation: FeedValidation::Valid,
        existing_id: None,
    };
    state
        .bridge_operations
        .lock()
        .unwrap()
        .admit(
            "resume",
            FEED_SUBSCRIBE,
            &serde_json::to_string(&intent).unwrap(),
        )
        .unwrap();
    let sub = state
        .subscriptions
        .lock()
        .unwrap()
        .add(&AddSubscriptionInput {
            feed_url: url.into(),
            ..Default::default()
        })
        .unwrap();
    drop(state);

    let state = open_state(dir.path());
    let reply = call(&state, FEED_SUBSCRIBE, input).await;
    assert_eq!(reply["payload"]["subscriptionId"], sub.id);
    assert_eq!(reply["payload"]["alreadySubscribed"], false);
}

#[cfg(windows)]
#[tokio::test]
async fn windows_pipe_accepts_current_user_rejects_anonymous_and_recovers() {
    use std::os::windows::io::RawHandle;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::windows::named_pipe::{ClientOptions, PipeMode};

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThread() -> RawHandle;
    }
    #[link(name = "advapi32")]
    extern "system" {
        fn ImpersonateAnonymousToken(thread: RawHandle) -> i32;
        fn RevertToSelf() -> i32;
    }

    let (_dir, _vault, state) = app();
    let name = format!("{HUB_PIPE_NAME}-test-{}", std::process::id());
    let pipe = windows::create(&name).unwrap();
    let info = pipe.info().unwrap();
    assert_eq!(info.mode, PipeMode::Message);
    assert_eq!(info.max_instances, 1);
    assert!(windows::create(&name).is_err());

    // SAFETY: impersonation is confined to this thread with no await before restoration.
    unsafe {
        assert_ne!(ImpersonateAnonymousToken(GetCurrentThread()), 0);
        let open = ClientOptions::new().write(false).open(&name);
        assert_ne!(RevertToSelf(), 0);
        assert_eq!(open.unwrap_err().raw_os_error(), Some(5));
    }

    let task = tokio::spawn(async move { windows::serve(pipe, &state).await });
    let exchange = async {
        let mut partial = ClientOptions::new().open(&name).unwrap();
        partial.write_all(&[5, 0]).await.unwrap();
        drop(partial);

        let large_clip = envelope(
            "clip.save",
            json!({
                "requestId": "large", "mode": "page", "title": "Large clip",
                "url": "https://example.com/large", "capturedAt": "2026-12-12T14:00:00+03:00",
                "markdown": "x".repeat(256 * 1024)
            }),
        );
        for (request, expected) in [
            (
                envelope("status", json!({"requestId": "first"})),
                "hub.status",
            ),
            (
                envelope("status", json!({"requestId": "second"})),
                "hub.status",
            ),
            (large_clip, "clip.result"),
        ] {
            let id = &request["payload"]["requestId"];
            let mut client = loop {
                match ClientOptions::new().open(&name) {
                    Ok(client) => break client,
                    Err(e) if e.raw_os_error() == Some(231) => {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    Err(e) => panic!("{e}"),
                }
            };
            let frame = request.to_string();
            client.write_u32_le(frame.len() as u32).await.unwrap();
            client.write_all(frame.as_bytes()).await.unwrap();
            let length = client.read_u32_le().await.unwrap() as usize;
            let mut body = vec![0; length];
            client.read_exact(&mut body).await.unwrap();
            let reply: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(reply["type"], expected);
            assert_eq!(&reply["payload"]["requestId"], id);
            if expected == "clip.result" {
                assert_eq!(reply["payload"]["ok"], true, "{reply}");
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(4), exchange)
        .await
        .unwrap();
    assert!(!task.is_finished());
    task.abort();
}

#[cfg(windows)]
#[tokio::test]
async fn windows_pipe_sends_bounded_error_for_oversized_reply() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::windows::named_pipe::ClientOptions;

    let (_dir, _vault, state) = app();
    {
        let store = state.bridge_operations.lock().unwrap();
        store.admit("stored", "clip.save", "{}").unwrap();
        let result = json!({
            "type": "clip.result", "requestId": "stored", "ok": true, "itemId": "clip",
            "filePath": "é".repeat(MAX_CHROME_HOST_RESPONSE_BYTES / 2)
        });
        assert!(store
            .complete("stored", "clip.save", &result.to_string())
            .unwrap());
    }
    let request = json!({"requestId": "query", "opId": "stored"});
    let reply = call(&state, "operationStatus", request.clone()).await;
    assert_eq!(reply["type"], "operationStatus.result");
    assert!(reply.to_string().len() > MAX_CHROME_HOST_RESPONSE_BYTES);

    let name = format!("{HUB_PIPE_NAME}-reply-limit-{}", std::process::id());
    let pipe = windows::create(&name).unwrap();
    let mut client = ClientOptions::new().open(name).unwrap();
    let task = tokio::spawn(async move { windows::serve(pipe, &state).await });
    let request = envelope("operationStatus", request).to_string();
    let reply = tokio::time::timeout(Duration::from_secs(4), async {
        client.write_u32_le(request.len() as u32).await.unwrap();
        client.write_all(request.as_bytes()).await.unwrap();
        let length = client.read_u32_le().await.unwrap() as usize;
        assert!(
            length <= MAX_CHROME_HOST_RESPONSE_BYTES,
            "oversized frame: {length} bytes"
        );
        let mut body = vec![0; length];
        client.read_exact(&mut body).await.unwrap();
        serde_json::from_slice::<Value>(&body).unwrap()
    })
    .await
    .unwrap();
    assert_eq!(
        reply,
        error_reply(
            Some("query"),
            ("internal", "The hub reply exceeded the response byte limit.")
        )
    );
    task.abort();
}

#[cfg(windows)]
#[tokio::test]
async fn windows_pipe_deadline_disconnects_a_stalled_client() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::windows::named_pipe::ClientOptions;

    let (_dir, _vault, state) = app();
    let name = format!("{HUB_PIPE_NAME}-deadline-{}", std::process::id());
    let pipe = windows::create(&name).unwrap();
    let mut client = ClientOptions::new().open(name).unwrap();
    let start = std::time::Instant::now();
    let task = tokio::spawn(async move { windows::serve(pipe, &state).await });
    client.write_all(&[5, 0]).await.unwrap();
    let result = tokio::time::timeout(Duration::from_secs(15), client.read_u8())
        .await
        .expect("the hub left a stalled client connected");
    assert!(result.is_err());
    assert!(start.elapsed() >= Duration::from_secs(10));
    assert!(!task.is_finished());
    task.abort();
}

/// E2E: the full extension journey over the hub dispatch, in one state.
/// status (vault ready) -> clip.save -> listDestinations -> operationStatus
/// -> feed.subscribe (local fixture server) -> feed entries ingested ->
/// the saved clip is on disk with its frontmatter, and the subscription is
/// recorded exactly once (idempotent replay after a hub restart).
#[tokio::test]
async fn e2e_extension_journey_clip_subscribe_and_restart() {
    use clipperfeed_core::{feed::parse_feed, VaultState};
    let (dir, vault, state) = app();

    // 1. Status: the vault is ready and the hub reports it.
    let status = call(&state, "status", json!({"requestId": "e2e-status"})).await;
    assert_eq!(status["type"], "hub.status");
    assert_eq!(status["payload"]["connected"], true);
    assert_eq!(status["payload"]["vaultPath"], json!(vault.to_string_lossy()));
    assert_eq!(status["payload"]["requestId"], "e2e-status");

    // 2. Clip save through the bridge: durable file + frontmatter.
    let clip_input = json!({
        "requestId": "e2e-clip", "mode": "article",
        "title": "E2E Article", "url": "https://example.test/e2e-article",
        "capturedAt": "2026-12-21T09:00:00Z", "markdown": "# E2E\n\nThe journey body.",
        "category": "Science", "tags": ["e2e"]
    });
    let saved = call(&state, "clip.save", clip_input.clone()).await;
    assert_eq!(saved["type"], "clip.result", "{saved}");
    assert_eq!(saved["payload"]["ok"], true, "{saved}");
    let clip_id = saved["payload"]["itemId"].as_str().unwrap().to_string();
    let clip_file = vault.join(saved["payload"]["filePath"].as_str().unwrap());
    let clip_text = std::fs::read_to_string(&clip_file).unwrap();
    assert!(clip_text.contains("The journey body."), "clip body persisted");
    assert!(clip_text.contains("E2E Article"), "clip title persisted");

    // 3. The clip's destination shows up in listDestinations.
    std::fs::create_dir_all(vault.join("clips").join("Reading")).unwrap();
    let folders = call(&state, "listDestinations", json!({"requestId": "e2e-folders"})).await;
    assert_eq!(folders["type"], "listDestinations.result");
    assert!(folders["payload"]["destinations"].as_array().unwrap().contains(&json!("Reading")));

    // 4. operationStatus reports the completed clip save (durable receipt).
    let op = call(&state, "operationStatus", json!({"requestId": "e2e-op", "opId": "e2e-clip"})).await;
    assert_eq!(op["type"], "operationStatus.result");
    assert_eq!(op["payload"]["state"], "done");
    assert_eq!(op["payload"]["result"]["itemId"], clip_id);

    // 5. Subscribe to a feed served by a local fixture server.
    let rss = concat!(
        "<?xml version=\"1.0\"?><rss version=\"2.0\"><channel><title>E2E Feed</title>",
        "<link>http://example.com/</link><description>E2E</description>",
        "<item><guid>e2e-entry</guid><title>E2E Entry</title>",
        "<link>https://example.test/e2e-entry</link>",
        "<description>E2E entry body</description></item></channel></rss>"
    );
    let (url, server) = fixture_server(vec![("/feed", "200 OK", rss)]);
    let sub_input = json!({
        "requestId": "e2e-sub", "feedUrl": format!("{url}/feed"),
        "pollIntervalMinutes": 30.0, "title": "E2E Feed", "category": "Science"
    });
    let sub = call(&state, FEED_SUBSCRIBE, sub_input.clone()).await;
    assert_eq!(sub["type"], "feed.result", "{sub}");
    assert_eq!(sub["payload"]["ok"], true, "{sub}");
    assert_eq!(sub["payload"]["alreadySubscribed"], false, "{sub}");
    let subscription_id = sub["payload"]["subscriptionId"].as_str().unwrap().to_string();
    let stored = state
        .subscriptions
        .lock()
        .unwrap()
        .get(&subscription_id)
        .unwrap()
        .unwrap();
    assert_eq!(stored.poll_interval_minutes, 30);
    assert_eq!(stored.title.as_deref(), Some("E2E Feed"));
    server.join().unwrap();

    // 6. Poll: ingest the feed's entries into the feed store.
    let feeds = state.feeds.lock().unwrap();
    let parsed = parse_feed(rss.as_bytes()).unwrap();
    feeds.upsert_entries(&subscription_id, &parsed.entries).unwrap();
    let entries = feeds.list_entries(&subscription_id, false).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].title.as_deref(), Some("E2E Entry"));
    drop(feeds);

    // 7. Restart the hub state: the clip file, the subscription, and both
    //    durable receipts (clip + feed) survive, and replays are no-ops.
    drop(state);
    let state = open_state(dir.path());
    assert_eq!(
        state.vault.lock().unwrap().state(),
        VaultState::Ready,
        "vault persists across restart"
    );
    assert_eq!(
        call(&state, "clip.save", clip_input).await["payload"]["itemId"],
        clip_id,
        "clip replay returns the original item"
    );
    assert_eq!(
        call(&state, FEED_SUBSCRIBE, sub_input).await["payload"]["subscriptionId"],
        subscription_id,
        "feed replay returns the original subscription"
    );
    let subscriptions = state.subscriptions.lock().unwrap().list().unwrap();
    assert_eq!(subscriptions.len(), 1, "exactly one subscription after replay");
    // The clip file itself is unchanged by the replay (same path, same id).
    assert!(clip_file.exists(), "original clip file still present");
    assert_eq!(
        std::fs::read_to_string(&clip_file).unwrap().contains("The journey body."),
        true,
        "clip content unchanged after replay"
    );
}

fn clip(id: &str, folder: &str, url: &str) -> Value {
    json!({
        "requestId": id, "mode": "page", "title": format!("Clip {id}"), "url": url,
        "capturedAt": "2026-12-12T14:00:00+03:00", "targetFolder": folder, "markdown": "Body."
    })
}

#[tokio::test]
async fn folders_nest_with_counts_and_new_ones_come_from_a_save() {
    let (_dir, vault, state) = app();
    let list = json!({"requestId": "f"});
    let empty = call(&state, "listFolders", list.clone()).await;
    assert_eq!(empty["payload"], json!({"requestId": "f", "folders": [], "clips": 0, "truncated": false}));
    std::fs::create_dir_all(vault.join("clips/AI/Papers")).unwrap();
    call(&state, "clip.save", clip("a", "AI/Papers/New", "https://example.org/a")).await;
    call(&state, "clip.save", clip("b", "AI", "https://example.org/b")).await;
    let reply = call(&state, "listFolders", list).await;
    assert_eq!(reply["type"], "listFolders.result", "{reply}");
    assert_eq!(
        reply["payload"]["folders"],
        json!([{"path": "AI", "clips": 2}, {"path": "AI/Papers", "clips": 1}, {"path": "AI/Papers/New", "clips": 1}])
    );
    assert_eq!(reply["payload"]["clips"], 2);
}

#[test]
fn the_largest_folder_reply_fits_the_chrome_limit() {
    // Two UTF-8 bytes per character is the worst case that JSON leaves alone.
    let path = "\u{0642}".repeat(128);
    assert_eq!(path.len(), 256);
    let folders = vec![json!({"path": path, "clips": u32::MAX}); clipperfeed_core::clip_save::MAX_FOLDERS];
    let reply = envelope("listFolders.result", json!({"requestId": "r".repeat(128), "folders": folders}));
    assert!(reply.to_string().len() < MAX_CHROME_HOST_RESPONSE_BYTES);
}

#[tokio::test]
async fn lookup_finds_saved_pages_followed_feeds_and_categories() {
    let (_dir, _vault, state) = app();
    let page = "https://example.org/post?utm_source=x#part";
    let ask = json!({"requestId": "l", "url": page, "title": "A post", "feedUrls": [
        "https://example.org/feed.xml", "https://example.org/other.xml"
    ]});
    let none = call(&state, "page.lookup", ask.clone()).await;
    assert_eq!(
        none["payload"],
        json!({"requestId": "l", "clipCount": 0, "complete": true, "following": [], "categories": []})
    );
    let saved = call(&state, "clip.save", clip("one", "AI", "https://example.org/post")).await;
    state.subscriptions.lock().unwrap().add(&AddSubscriptionInput {
        feed_url: "https://example.org/feed.xml".into(),
        topic: Some("Reading".into()),
        ..Default::default()
    }).unwrap();
    let reply = call(&state, "page.lookup", ask).await;
    let payload = &reply["payload"];
    assert_eq!(payload["clipCount"], 1, "{reply}");
    assert_eq!(payload["clip"], json!({
        "itemId": saved["payload"]["itemId"], "title": "Clip one", "filePath": saved["payload"]["filePath"]
    }));
    assert_eq!(payload["following"], json!([
        {"feedUrl": "https://example.org/feed.xml", "category": "Reading"}
    ]));
    assert!(payload.get("suggestedCategory").is_none());
}

#[tokio::test]
async fn an_arabic_title_names_the_file_through_save_lookup_and_undo() {
    let (_dir, vault, state) = app();
    let url = "https://example.org/arabic";
    let mut ask = clip("ar", "مقالات", url);
    ask["title"] = json!("كيف تقرأ أكثر؟");
    let saved = call(&state, "clip.save", ask.clone()).await;
    let path = saved["payload"]["filePath"].as_str().unwrap();
    assert_eq!(path, "clips/مقالات/2026-12-12-كيف-تقرأ-أكثر.md");
    assert_eq!(call(&state, "clip.save", ask).await["payload"], saved["payload"], "a repeat finds the same file");
    let found = call(&state, "page.lookup", json!({"requestId": "l", "url": url, "feedUrls": []})).await;
    assert_eq!((&found["payload"]["clipCount"], &found["payload"]["clip"]["filePath"]), (&json!(1), &json!(path)));
    let undone = call(&state, "clip.undo", json!({"requestId": "u", "opId": "ar"})).await;
    assert_eq!(undone["payload"]["state"], "removed", "{undone}");
    assert!(!vault.join(path).exists());
}

#[tokio::test]
async fn undo_removes_one_unchanged_bridge_clip() {
    let (_dir, vault, state) = app();
    let mut files = Vec::new();
    for id in ["keep", "gone", "edited"] {
        let saved = call(&state, "clip.save", clip(id, "AI", "https://example.org/x")).await;
        files.push(vault.join(saved["payload"]["filePath"].as_str().unwrap()));
    }
    std::fs::write(&files[2], "my own words").unwrap();
    let mut states = Vec::new();
    for op_id in ["gone", "gone", "edited", "never"] {
        let reply = call(&state, "clip.undo", json!({"requestId": "u", "opId": op_id})).await;
        assert_eq!(reply["type"], "clip.undo.result", "{reply}");
        assert_eq!(reply["payload"]["opId"], op_id);
        states.push(reply["payload"]["state"].clone());
    }
    assert_eq!(json!(states), json!(["removed", "missing", "changed", "unknown"]));
    assert!(files[0].is_file() && !files[1].exists() && files[2].is_file());
}

#[tokio::test]
async fn additive_requests_reject_hostile_input() {
    let (_dir, _vault, state) = app();
    let url = "https://example.org/";
    for (kind, payload) in [
        ("listFolders", json!({"requestId": "r", "root": "C:/"})),
        ("page.lookup", json!({"requestId": "r"})),
        ("page.lookup", json!({"requestId": "r", "url": "file:///C:/x"})),
        ("page.lookup", json!({"requestId": "r", "url": url, "markdown": "text"})),
        ("page.lookup", json!({"requestId": "r", "url": url, "title": "x".repeat(513)})),
        ("page.lookup", json!({"requestId": "r", "url": url, "feedUrls": vec![url; 33]})),
        ("page.lookup", json!({"requestId": "r", "url": url, "feedUrls": ["javascript:1"]})),
        ("clip.undo", json!({"requestId": "r"})),
        ("clip.undo", json!({"requestId": "r", "opId": "x".repeat(129)})),
        ("clip.undo", json!({"requestId": "r", "opId": "a", "filePath": "clips/x.md"})),
        ("app.open", json!({"requestId": "r", "path": "cmd.exe"})),
        ("app.open", json!({"requestId": "r", "view": "clip"})),
        ("app.open", json!({"requestId": "r", "view": "settings"})),
        ("app.open", json!({"requestId": "r", "itemId": "x"})),
    ] {
        assert_eq!(call(&state, kind, payload.clone()).await, error_reply(Some("r"), INVALID), "{kind} {payload}");
    }
    let shown = call(&state, "app.open", json!({"requestId": "r", "view": "clip", "itemId": "bridge-1"})).await;
    assert_eq!(shown["payload"]["state"], "shown");
}

#[tokio::test]
async fn bridge_regression_retry_outage() {
    let (_dir, _, state) = app();
    let (url, server) = fixture_server(vec![
        ("/feed", "503 Service Unavailable", "Maintenance"),
        ("/feed", "200 OK", RSS),
    ]);
    let payload = json!({"requestId":"waiting","feedUrl":format!("{url}/feed")});
    let first = subscribe(&state, "waiting", &payload).await.unwrap();
    assert_eq!(first["payload"]["error"]["code"], "feed_unreachable");
    let retry = subscribe(&state, "waiting", &payload).await.unwrap();
    assert_eq!(retry["payload"]["ok"], true);
    assert_eq!(subscribe(&state, "waiting", &payload).await.unwrap(), retry);
    server.join().unwrap();
}

#[test]
fn bridge_regression_closed_feed_commit() {
    let (_dir, _, state) = app();
    state.feed.stop.cancel();
    let p = json!({"requestId":"late","feedUrl":"https://example.org/feed"});
    let result = finish_feed(&state, "late", p, Some(FeedValidation::Valid));
    assert_eq!(result.unwrap_err().0, "vault_changed");
    assert!(state.subscriptions.lock().unwrap().list().unwrap().is_empty());
}

#[test]
fn bridge_regression_closed_lookup() {
    let (_dir, _, state) = app();
    let p = json!({"requestId":"lookup","url":"https://example.org"});
    page_lookup(&state, &p).unwrap();
    state.feed.stop.cancel();
    assert_eq!(page_lookup(&state, &p).unwrap_err().0, "vault_changed");
}

#[cfg(windows)]
#[test]
#[ignore = "isolated native runtime"]
fn bridge_regression_live_handoff() {
    use crate::{catalog::Catalog, AppStateHandle};
    use tauri::Manager;
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let catalog = Catalog::open(base).unwrap();
    let entry = catalog.register(&base.join("plain"), None).unwrap();
    let state = open_state(base);
    state.vault.lock().unwrap().choose_vault(&entry.path, None).unwrap();
    let mut context = tauri::generate_context!();
    let profile = clipperfeed_core::paths::profile().unwrap().unwrap();
    crate::separate(context.config_mut(), Some(&profile));
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default().any_thread()
        .manage(catalog).manage(AppStateHandle(Default::default()))
        .build(context).unwrap();
    let h = app.handle();
    let c = h.state::<Catalog>();
    let _ = state.ui.0.set(h.clone());
    let send = |kind, payload| tauri::async_runtime::block_on(call(&state, kind, payload));
    let open = send("app.open", json!({"requestId":"open"}));
    *c.active.lock().unwrap() = Some(entry.vault_id.clone());
    *h.state::<AppStateHandle>().0.lock().unwrap() = Some(state.clone());
    c.db.lock().unwrap().execute("UPDATE vaults SET name=?1", ["🌙".repeat(121)]).unwrap();
    let legacy = send("status", json!({"requestId":"old","client":"extension"}));
    assert!(send("status", json!({"requestId":"old-host"}))["payload"].get("features").is_none());
    let modern = send("status", json!({"requestId":"new","client":"native-host"}));
    let mut payload = json!({"requestId":"queued","title":"waiting","url":"https://example.org",
        "mode":"page","markdown":"Sample","capturedAt":"2026-12-25T12:00:00Z"});
    crate::inbox::queue(&c, &entry, "clip.save", &payload).unwrap();
    payload["vaultId"] = json!(entry.vault_id);
    let status = send("operationStatus", json!({"vaultId":entry.vault_id,"opId":"queued","requestId":"ask"}));
    let retry = send("clip.save", payload.clone());
    assert_eq!((open["payload"]["state"].as_str(), legacy["payload"].get("features"),
        modern["payload"]["locked"].as_bool(), status["payload"]["state"].as_str(),
        retry["payload"]["waiting"].as_bool()), (Some("shown"), None, Some(false), Some("done"), Some(true)));
    assert_eq!(legacy["payload"].as_object().unwrap().len(), 4);
    assert_eq!(modern["payload"]["vaultName"], "🌙".repeat(120));
    assert_eq!(status["payload"]["result"], retry["payload"]);
    assert!(state.bridge_operations.lock().unwrap().get("queued").unwrap().is_none());
    let undone = send("clip.undo", json!({"requestId":"undo","opId":"queued","vaultId":entry.vault_id}));

    // Simulate a queue left by a build that completed transient failures.
    let (url, server) = fixture_server(vec![("/feed", "200 OK", RSS)]);
    let feed = json!({"requestId":"offline","feedUrl":format!("{url}/feed")});
    crate::inbox::queue(&c, &entry, FEED_SUBSCRIBE, &feed).unwrap();
    {
        let store = state.bridge_operations.lock().unwrap();
        let intent = FeedIntent { payload: feed, validation: FeedValidation::Unreachable, existing_id: None };
        store.admit("offline", FEED_SUBSCRIBE, &serde_json::to_string(&intent).unwrap()).unwrap();
        let failed = json!({"type":"feed.result","requestId":"offline","ok":false,"error":bridge_error(UNREACHABLE)});
        store.complete("offline", FEED_SUBSCRIBE, &failed.to_string()).unwrap();
    }
    crate::inbox::command(h, &entry, "resume", &json!({})).unwrap();
    let count = state.subscriptions.lock().unwrap().list().unwrap().len();
    assert_eq!((undone["payload"]["state"].as_str(), count), (Some("removed"), 1));
    server.join().unwrap();

    payload["requestId"] = json!("direct");
    let direct = send("clip.save", payload.clone());
    assert_eq!(direct["payload"]["ok"], true);
    let query = json!({"requestId":"check","opId":"direct","vaultId":entry.vault_id});
    c.privacy.locked.store(true, std::sync::atomic::Ordering::Release);
    let locked = send("operationStatus", query.clone());
    c.privacy.locked.store(false, std::sync::atomic::Ordering::Release);
    *c.active.lock().unwrap() = None;
    let inactive = send("operationStatus", query.clone());
    *c.active.lock().unwrap() = Some(entry.vault_id.clone());
    assert_eq!(send("operationStatus", query)["payload"]["result"], direct["payload"]);

    // Change the generation during validation to exercise the final dispatch check.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/feed",listener.local_addr().unwrap());
    let app = h.clone();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut request = [0;4096];
        assert!(socket.read(&mut request).unwrap()>0);
        app.state::<Catalog>().bump().unwrap();
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", RSS.len(), RSS).unwrap();
    });
    let feed = send(FEED_SUBSCRIBE, json!({"requestId":"switch","feedUrl":url,"vaultId":entry.vault_id}));
    server.join().unwrap();
    assert!(state.bridge_operations.lock().unwrap().get("switch").unwrap().unwrap().result_json.is_some());

    use std::os::windows::fs::OpenOptionsExt;
    payload.as_object_mut().unwrap().remove("vaultId");
    let blocked = "00000000-0000-4000-8000-000000000001";
    for id in [blocked,"next"] {
        payload["requestId"] = json!(id);
        crate::inbox::queue(&c,&entry,"clip.save",&payload).unwrap();
    }
    let path = entry.path.join(".clipperfeed/inbox").join(format!("{blocked}.age"));
    let file = std::fs::OpenOptions::new().read(true).share_mode(3).open(&path).unwrap();
    let scan = |cmd| crate::inbox::command(h,&entry,cmd,&json!({}));
    let resumed = scan("resume");
    let listed = scan("waiting_clips");
    drop(file);
    assert_eq!((&locked["payload"]["error"]["code"], &inactive["payload"]["error"]["code"], &feed["payload"]["ok"],
        resumed.is_ok(), listed.is_ok()), (&json!("vault_locked"), &json!("vault_changed"), &json!(true), true, true));
    assert!(state.bridge_operations.lock().unwrap().get("next").unwrap().is_some());
    assert!(listed.unwrap().as_array().unwrap().iter().any(|v|v["requestId"]==blocked && v["state"]=="failed"));
    scan("resume").unwrap();
    assert!(!path.exists());
}

#[tokio::test]
async fn last_round_cancel_validation() {
    let (_dir, _, state) = app();
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let payload = json!({"requestId":"slow","feedUrl":format!("http://{}/slow",server.local_addr().unwrap())});
    let run = subscribe(&state, "slow", &payload);
    tokio::pin!(run);
    let _connection = tokio::select! {
        c = server.accept() => c.unwrap(),
        _ = &mut run => panic!("no validation"),
    };
    state.feed.stop.cancel();
    let result = tokio::time::timeout(Duration::from_secs(1), run).await.unwrap();
    assert_eq!(result.unwrap_err().0, "vault_changed");
    assert!(state.subscriptions.lock().unwrap().list().unwrap().is_empty());
}
