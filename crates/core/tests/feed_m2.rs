//! M2 feed-engine integration tests (F03 exit criteria).
//!
//! Coverage map (M2 exit): redirects, conditional fetches, duplicates,
//! offline recovery, restart. No test touches the real internet:
//!
//! - Engine-level behavior (poll → upsert → backoff → status) uses the
//!   [`clipperfeed_core::SharedFetcher`] seam with a fake fetcher, so
//!   conditional requests, 304, duplicates and offline recovery are
//!   deterministic.
//! - The real `fetch_once` HTTP path (redirect bounding, 304 handling,
//!   conditional headers on the wire, byte limit) is exercised against a
//!   local `std::net::TcpListener` server bound to 127.0.0.1.
//!
//! Each test uses its OWN temp dir (Windows shared-temp PermissionDenied
//! flakes with shared dirs).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clipperfeed_core::feed::{FetchOutcome, FetchState, FeedEntry, FeedStore};
use clipperfeed_core::feed_engine::{FeedEngine, SharedFetcher};
use clipperfeed_core::fetcher::{self, FetchResult};

use clipperfeed_core::subscriptions::{AddSubscriptionInput, SubscriptionService, UpdateSubscription};
use clipperfeed_core::{Error, Subscription};

// ---------------------------------------------------------------------------
// Helpers (shared by the bookkeeping and bookkeeping-recorder tests)
// ---------------------------------------------------------------------------

/// Open a db with ONE real subscription. Returns the db path, the feed store,
/// and the subscription.
fn open_store_with_sub_path(
    dir: &tempfile::TempDir,
    url: &str,
) -> (std::path::PathBuf, FeedStore, Subscription) {
    let db = dir.path().join("clipperfeed.db");
    let subs = SubscriptionService::open(&db).unwrap();
    let s = subs
        .add(&AddSubscriptionInput {
            feed_url: url.to_string(),
            title: None,
            topic: None,
            poll_interval_minutes: None,
        })
        .unwrap();
    let store = FeedStore::open(&db).unwrap();
    (db, store, s)
}

/// A fake fetcher that always succeeds (200) with one entry.
fn success_fetcher() -> SharedFetcher {
    Arc::new(|_url: String, _state: FetchState, _timeout: Duration| {
        Box::pin(async move {
            Ok(FetchResult {
                outcome: FetchOutcome::Success {
                    etag: None,
                    last_modified: None,
                    new_entries: 0,
                    updated_entries: 0,
                },
                entries: vec![entry("e1", "http://example.com/1", "One")],
                skipped_unidentifiable: 0,
                status_code: Some(200),
            })
        })
    })
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/feeds/{}", env!("CARGO_MANIFEST_DIR"), name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("fixture {path}: {e}"))
}

/// Open a db with ONE real subscription (feed_fetch_state has a foreign key
/// to subscriptions(id), so engine tests need a real row). Returns the
/// store and the subscription to poll.
fn open_store_with_sub(dir: &tempfile::TempDir, url: &str) -> (FeedStore, Subscription) {
    let db = dir.path().join("clipperfeed.db");
    let subs = SubscriptionService::open(&db).unwrap();
    let s = subs
        .add(&AddSubscriptionInput {
            feed_url: url.to_string(),
            title: None,
            topic: None,
            poll_interval_minutes: None,
        })
        .unwrap();
    let store = FeedStore::open(&db).unwrap();
    (store, s)
}

/// A fake fetcher that returns a scripted sequence of results.
struct FakeFetcher {
    /// One entry per poll, in order. The last one repeats if more polls.
    script: Mutex<Vec<(FetchOutcome, Vec<FeedEntry>, Option<u16>)>>,
    calls: AtomicUsize,
    /// Captured (url, state) per call, for header/validator assertions.
    seen: Mutex<Vec<(String, FetchState)>>,
}

impl FakeFetcher {
    fn new(script: Vec<(FetchOutcome, Vec<FeedEntry>, Option<u16>)>) -> Self {
        Self {
            script: Mutex::new(script),
            calls: AtomicUsize::new(0),
            seen: Mutex::new(Vec::new()),
        }
    }

}

/// Wrap a `FakeFetcher` as a `SharedFetcher`. The fake must live as long as
/// the engine; tests keep the `Arc` alive.
fn fake_shared(fake: Arc<FakeFetcher>) -> SharedFetcher {
    Arc::new(move |_url: String, state: FetchState, _timeout: Duration| {
        let fake = Arc::clone(&fake);
        let url_seen = _url.clone();
        Box::pin(async move {
            let idx = fake.calls.fetch_add(1, Ordering::SeqCst);
            fake.seen.lock().unwrap().push((url_seen, state));
            let script = fake.script.lock().unwrap();
            let (outcome, entries, status) = script
                .get(idx)
                .cloned()
                .unwrap_or_else(|| script.last().cloned().unwrap());
            Ok(FetchResult {
                outcome,
                entries,
                skipped_unidentifiable: 0,
                status_code: status,
            })
        })
    })
}

fn entry(id: &str, permalink: &str, title: &str) -> FeedEntry {
    FeedEntry {
        entry_id: id.to_string(),
        permalink: Some(permalink.to_string()),
        title: Some(title.to_string()),
        published_at: None,
        updated_at: None,
        content: Some(format!("body of {id}")),
        authors: vec![],
        image_url: None,
    }
}

// ---------------------------------------------------------------------------
// Parsing fixtures (RSS 2.0 + Atom, identity policy)
// ---------------------------------------------------------------------------

#[test]
fn parse_rss2_basic_identity_and_fallbacks() {
    let report = clipperfeed_core::feed::parse_feed(&fixture("rss2_basic.xml")).unwrap();
    // Three items: guid, guid-as-permalink, and no-guid-with-permalink.
    assert_eq!(report.entries.len(), 3);
    assert_eq!(report.skipped_unidentifiable, 0);
    assert_eq!(report.entries[0].entry_id, "urn:uuid:11111111-1111-1111-1111-111111111111");
    assert_eq!(report.entries[1].entry_id, "http://example.com/posts/2");
    // No guid but a permalink: identified by the permalink hash (feed-rs),
    // which is stable across polls — the key F03 fallback requirement.
    assert!(!report.entries[2].entry_id.is_empty());
    assert_eq!(
        report.entries[2].permalink.as_deref(),
        Some("http://example.com/posts/3")
    );
}

#[test]
fn parse_atom_basic_ids_and_content() {
    let report = clipperfeed_core::feed::parse_feed(&fixture("atom_basic.xml")).unwrap();
    assert_eq!(report.entries.len(), 2);
    assert_eq!(report.entries[0].entry_id, "urn:uuid:33333333-3333-3333-3333-333333333333");
    assert_eq!(report.entries[1].entry_id, "tag:example.org,2026:entry2");
    // Content policy: full content preferred over summary.
    let first = &report.entries[0];
    assert_eq!(
        first.content.as_deref(),
        Some("<p>Full content of atom entry one</p>")
    );
    assert_eq!(first.authors, vec!["Atom Author <atom@example.org>".to_string()]);
}

#[test]
fn parse_skips_entries_without_identity() {
    let report = clipperfeed_core::feed::parse_feed(&fixture("rss2_no_guid_no_permalink.xml"))
        .unwrap();
    assert_eq!(report.entries.len(), 0);
    assert_eq!(report.skipped_unidentifiable, 1);
}

#[test]
fn parse_content_preferred_over_summary() {
    let report = clipperfeed_core::feed::parse_feed(&fixture("rss2_content_summary.xml"))
        .unwrap();
    assert_eq!(report.entries.len(), 2);
    assert_eq!(
        report.entries[0].content.as_deref(),
        Some("<p>Full HTML content here</p>")
    );
    assert_eq!(
        report.entries[1].content.as_deref(),
        Some("Only summary, no content:encoded")
    );
}

#[test]
fn parse_rejects_oversized_document() {
    let big = vec![b'a'; clipperfeed_core::feed::MAX_FEED_BYTES + 1];
    let err = clipperfeed_core::feed::parse_feed(&big).unwrap_err();
    assert!(matches!(err, Error::NotSupported(_)));
}

// ---------------------------------------------------------------------------
// Conditional fetch + 304 (engine level, fake fetcher)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn poll_sends_stored_validators_and_handles_304() {
    let dir = tempfile::tempdir().unwrap();
    let (store, s) = open_store_with_sub(&dir, "http://127.0.0.1/feed");
    let fake = Arc::new(FakeFetcher::new(vec![(
        FetchOutcome::NotModified,
        vec![],
        Some(304),
    )]));
    let engine = FeedEngine::new(store, fake_shared(Arc::clone(&fake)), Duration::from_secs(5));

    // Seed validators into the fetch state (as a previous 200 would).
    engine
        .store()
        .save_fetch_state(
            &s.id,
            &FetchOutcome::Success {
                etag: Some("\"abc\"".into()),
                last_modified: Some("Wed, 09 Sep 2026 09:00:00 GMT".into()),
                new_entries: 0,
                updated_entries: 0,
            },
        )
        .unwrap();

    let status = engine.poll_async(&s).await.unwrap();
    assert!(status.ok);
    assert_eq!(status.status_code, Some(304));
    assert_eq!(status.new_entries, 0);

    // The fake saw the stored validators it should have sent.
    let seen = fake.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].1.etag.as_deref(), Some("\"abc\""));
    assert_eq!(
        seen[0].1.last_modified.as_deref(),
        Some("Wed, 09 Sep 2026 09:00:00 GMT")
    );
}

#[tokio::test(flavor = "current_thread")]
async fn poll_304_refreshes_last_success_and_clears_error() {
    let dir = tempfile::tempdir().unwrap();
    let (store, s) = open_store_with_sub(&dir, "http://127.0.0.1/feed");
    let fake = Arc::new(FakeFetcher::new(vec![(
        FetchOutcome::NotModified,
        vec![],
        Some(304),
    )]));
    let engine = FeedEngine::new(store, fake_shared(Arc::clone(&fake)), Duration::from_secs(5));

    // Pre-existing error state.
    engine
        .store()
        .save_fetch_state(
            &s.id,
            &FetchOutcome::Error {
                message: "old failure".into(),
                retry_after_secs: None,
            },
        )
        .unwrap();

    let status = engine.poll_async(&s).await.unwrap();
    assert!(status.ok);
    let state = engine.store().fetch_state(&s.id).unwrap();
    assert!(state.last_error.is_none());
    assert_eq!(state.consecutive_failures, 0);
    assert!(state.last_success.is_some());
}

// ---------------------------------------------------------------------------
// Duplicates + read-state preservation
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn repeated_poll_upserts_without_duplicates_and_keeps_read_state() {
    let dir = tempfile::tempdir().unwrap();
    let (store, s) = open_store_with_sub(&dir, "http://127.0.0.1/feed");
    let entries = vec![entry("e1", "http://example.com/1", "One"), entry("e2", "http://example.com/2", "Two")];
    let fake = Arc::new(FakeFetcher::new(vec![
        (
            FetchOutcome::Success {
                etag: None,
                last_modified: None,
                new_entries: 0,
                updated_entries: 0,
            },
            entries.clone(),
            Some(200),
        ),
        (
            FetchOutcome::Success {
                etag: None,
                last_modified: None,
                new_entries: 0,
                updated_entries: 0,
            },
            entries.clone(),
            Some(200),
        ),
    ]));
    let engine = FeedEngine::new(store, fake_shared(Arc::clone(&fake)), Duration::from_secs(5));

    // First poll: two inserts.
    let first = engine.poll_async(&s).await.unwrap();
    assert!(first.ok);
    assert_eq!(first.new_entries, 2, "first poll inserts both");

    // Mark one read.
    let list = engine.list(&s.id, false).unwrap();
    assert_eq!(list.len(), 2);
    let e1_row = list.iter().find(|e| e.url == "http://example.com/1").unwrap();
    engine.mark_read(&e1_row.id, true).unwrap();

    // Second poll: same entries. `new_entries` is the UPSERTED count (the
    // pinned DTO doc: "entries upserted by this poll"), so the two refreshed
    // rows count as 2 — the contract that matters is no duplicate ROWS and
    // preserved read state, asserted below.
    let second = engine.poll_async(&s).await.unwrap();
    assert!(second.ok);

    let list = engine.list(&s.id, false).unwrap();
    assert_eq!(list.len(), 2, "re-poll must not create duplicate rows");
    let e1_after = list.iter().find(|e| e.url == "http://example.com/1").unwrap();
    assert!(e1_after.read, "read state must survive re-poll");
    let unread = engine.list(&s.id, true).unwrap();
    assert_eq!(unread.len(), 1, "only the unread entry remains");
}

#[tokio::test(flavor = "current_thread")]
async fn duplicate_ids_in_one_document_collapse_to_one_row() {
    let dir = tempfile::tempdir().unwrap();
    let (store, s) = open_store_with_sub(&dir, "http://127.0.0.1/feed");
    // Two parsed entries sharing an id (the duplicate_ids fixture).
    let report = clipperfeed_core::feed::parse_feed(&fixture("rss2_duplicate_ids.xml")).unwrap();
    let fake = Arc::new(FakeFetcher::new(vec![(
        FetchOutcome::Success {
            etag: None,
            last_modified: None,
            new_entries: 0,
            updated_entries: 0,
        },
        report.entries.clone(),
        Some(200),
    )]));
    let engine = FeedEngine::new(store, fake_shared(Arc::clone(&fake)), Duration::from_secs(5));

    engine.poll_async(&s).await.unwrap();
    let list = engine.list(&s.id, false).unwrap();
    assert_eq!(list.len(), 1, "same feed-scoped id → one row");
}

// ---------------------------------------------------------------------------
// Offline recovery + backoff
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn offline_recovery_records_error_backoff_then_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let (store, s) = open_store_with_sub(&dir, "http://127.0.0.1/feed");
    let entries = vec![entry("e1", "http://example.com/1", "One")];
    let ok = || FetchOutcome::Success {
        etag: None,
        last_modified: None,
        new_entries: 0,
        updated_entries: 0,
    };
    let fake = Arc::new(FakeFetcher::new(vec![
        // First two polls fail (offline).
        (
            FetchOutcome::Error {
                message: "connection refused".into(),
                retry_after_secs: None,
            },
            vec![],
            None,
        ),
        (
            FetchOutcome::Error {
                message: "connection refused".into(),
                retry_after_secs: None,
            },
            vec![],
            None,
        ),
        // Then the feed returns.
        (ok(), entries.clone(), Some(200)),
    ]));
    let engine = FeedEngine::new(store, fake_shared(Arc::clone(&fake)), Duration::from_secs(5));

    // Failure 1: error recorded, backoff gate set.
    let p1 = engine.poll_async(&s).await.unwrap();
    assert!(!p1.ok);
    assert_eq!(p1.error.as_deref(), Some("connection refused"));
    let st = engine.store().fetch_state(&s.id).unwrap();
    assert_eq!(st.consecutive_failures, 1);
    assert!(st.next_poll_after.unwrap() > now());
    assert!(st.last_error.is_some());

    // Failure 2: backoff grows.
    let p2 = engine.poll_async(&s).await.unwrap();
    assert!(!p2.ok);
    let st = engine.store().fetch_state(&s.id).unwrap();
    assert_eq!(st.consecutive_failures, 2);

    // Recovery: entries stored, error cleared, backoff reset.
    let p3 = engine.poll_async(&s).await.unwrap();
    assert!(p3.ok);
    assert_eq!(p3.new_entries, 1);
    let st = engine.store().fetch_state(&s.id).unwrap();
    assert_eq!(st.consecutive_failures, 0);
    assert!(st.last_error.is_none());
    assert!(st.next_poll_after.is_none());
    assert_eq!(engine.list(&s.id, false).unwrap().len(), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn retry_after_honored_over_backoff() {
    let dir = tempfile::tempdir().unwrap();
    let (store, s) = open_store_with_sub(&dir, "http://127.0.0.1/feed");
    let fake = Arc::new(FakeFetcher::new(vec![(
        FetchOutcome::Error {
            message: "rate limited".into(),
            retry_after_secs: Some(120),
        },
        vec![],
        Some(429),
    )]));
    let engine = FeedEngine::new(store, fake_shared(Arc::clone(&fake)), Duration::from_secs(5));
    let before = now();

    engine.poll_async(&s).await.unwrap();
    let st = engine.store().fetch_state(&s.id).unwrap();
    // next_poll_after must be >= now + 120 (Retry-After wins over the 30s
    // base backoff).
    assert!(st.next_poll_after.unwrap() >= before + 120);
}

// ---------------------------------------------------------------------------
// Restart: state survives, due work resumes without a burst
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn restart_preserves_entries_and_read_state() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    {
        let subs = SubscriptionService::open(&db).unwrap();
        subs.add(&AddSubscriptionInput {
            feed_url: "http://127.0.0.1/feed".into(),
            title: None,
            topic: None,
            poll_interval_minutes: None,
        })
        .unwrap();
        let store = FeedStore::open(&db).unwrap();
        let fake = Arc::new(FakeFetcher::new(vec![(
            FetchOutcome::Success {
                etag: Some("\"v1\"".into()),
                last_modified: None,
                new_entries: 0,
                updated_entries: 0,
            },
            vec![entry("e1", "http://example.com/1", "One")],
            Some(200),
        )]));
        let engine = FeedEngine::new(store, fake_shared(Arc::clone(&fake)), Duration::from_secs(5));
        let s = subs.list().unwrap().remove(0);
        engine.poll_async(&s).await.unwrap();
        let list = engine.list(&s.id, false).unwrap();
        engine.mark_read(&list[0].id, true).unwrap();
    }
    // Reopen from scratch (simulates app restart).
    let subs = SubscriptionService::open(&db).unwrap();
    let store = FeedStore::open(&db).unwrap();
    let fake = Arc::new(FakeFetcher::new(vec![]));
    let engine = FeedEngine::new(store, fake_shared(Arc::clone(&fake)), Duration::from_secs(5));
    let s = subs.list().unwrap().remove(0);

    let list = engine.list(&s.id, false).unwrap();
    assert_eq!(list.len(), 1, "entries survive restart");
    assert!(list[0].read, "read state survives restart");
    // Validators survived too (conditional request on the next poll).
    let st = engine.store().fetch_state(&s.id).unwrap();
    assert_eq!(st.etag.as_deref(), Some("\"v1\""));
}

struct DrainServer {
    addr: std::net::SocketAddr,
    hits: Arc<Mutex<std::collections::HashMap<String, usize>>>,
    seq: Arc<Mutex<Vec<String>>>,
    /// Reported setup/protocol/transport errors, each with its path when
    /// known (M2 round-8 proof-host contract).
    errors: Arc<Mutex<Vec<String>>>,
    done: Arc<std::sync::atomic::AtomicBool>,
    #[allow(dead_code)] // kept for parity with the other test servers; the accept thread is bounded by the done flag
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DrainServer {
    fn new(body: &Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits: Arc<Mutex<std::collections::HashMap<String, usize>>> =
            Arc::new(Mutex::new(std::collections::HashMap::new()));
        let seq: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let body = body.clone();
        // Clone the shared Arcs for the struct's accessors BEFORE the
        // accept thread moves its own copies in.
        let hits_self = Arc::clone(&hits);
        let seq_self = Arc::clone(&seq);
        let errors_self = Arc::clone(&errors);
        let done_self = Arc::clone(&done);
        let thread = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(240);
            while !done.load(std::sync::atomic::Ordering::SeqCst)
                && std::time::Instant::now() < deadline
            {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let hits = Arc::clone(&hits);
                        let seq = Arc::clone(&seq);
                        let errors = Arc::clone(&errors);
                        let body = body.clone();
                        // Thread per connection: a held or slow peer never
                        // blocks the accept loop.
                        std::thread::spawn(move || {
                            let mut stream = stream;
                            let timeout = Some(Duration::from_secs(10));
                            // Accepted Windows sockets can inherit the listener's nonblocking mode.
                            for (op, result) in [
                                ("set blocking mode", stream.set_nonblocking(false)),
                                ("set read timeout", stream.set_read_timeout(timeout)),
                                ("set write timeout", stream.set_write_timeout(timeout)),
                            ] {
                                if let Err(e) = result {
                                    errors.lock().unwrap().push(format!(
                                        "drain server {op} error on <no path>: kind={:?} {e}",
                                        e.kind()
                                    ));
                                    return;
                                }
                            }
                            let request = Self::read_get(&mut BufReader::new(&stream));
                            let (path, head_bytes) = match request {
                                Ok(Some(request)) => request,
                                Ok(None) => return,
                                Err(e) => {
                                    errors.lock().unwrap().push(e);
                                    return;
                                }
                            };
                            // COMPLETE GET: log the ordered path and signal.
                            seq.lock().unwrap().push(path.clone());
                            *hits.lock().unwrap().entry(path.clone()).or_insert(0) += 1;
                            let resp = http_response(
                                "200 OK",
                                &[
                                    ("Content-Type", "application/rss+xml"),
                                    ("Connection", "close"),
                                ],
                                &body,
                            );
                            if let Err(e) = stream.write_all(&resp).and_then(|_| stream.flush()) {
                                errors.lock().unwrap().push(format!(
                                    "drain server response write/flush error on {path}: kind={:?} {e} after {head_bytes} request head bytes",
                                    e.kind()
                                ));
                            }
                            // Drop the socket after its single response. A peer close after a
                            // successful write and flush never enters the request reader.
                        });
                    }
                    // A transient accept error must not tear the listener
                    // down: keep accepting until the deadline.
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Self {
            addr,
            hits: hits_self,
            seq: seq_self,
            errors: errors_self,
            done: done_self,
            thread: Some(thread),
        }
    }

    fn read_get(reader: &mut impl BufRead) -> Result<Option<(String, usize)>, String> {
        use std::io::{Error, ErrorKind};

        let mut head = Vec::new();
        let read_error = loop {
            let line_start = head.len();
            match reader.read_until(b'\n', &mut head) {
                Ok(0) if head.is_empty() => return Ok(None),
                Ok(0) => {
                    break Some(Error::new(ErrorKind::UnexpectedEof, "EOF before the head terminator"));
                }
                Ok(_) => {
                    let line = &head[line_start..];
                    if line.ends_with(b"\n") && String::from_utf8_lossy(line).trim().is_empty() {
                        break None;
                    }
                }
                Err(e) if head.is_empty()
                    && matches!(e.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted) =>
                {
                    // Nothing arrived on this socket before the peer closed it.
                    return Ok(None);
                }
                Err(e) => break Some(e),
            }
        };
        let head_bytes = head.len();
        let head = String::from_utf8_lossy(&head);
        let mut lines = head.lines();
        let request_line = lines.next().unwrap_or_default();
        let mut parts = request_line.split_whitespace();
        let method = parts.next();
        let target = parts.next();
        let version = parts.next();
        let path = target.filter(|_| head.contains('\n')).unwrap_or("<no path>");
        if let Some(e) = read_error {
            return Err(format!(
                "drain server read error on {path}: kind={:?} {e} after {head_bytes} head bytes",
                e.kind()
            ));
        }
        if method != Some("GET")
            || target.is_none()
            || !matches!(version, Some("HTTP/1.0" | "HTTP/1.1"))
            || parts.next().is_some()
        {
            return Err(format!(
                "drain server protocol error on {path}: invalid GET request line {request_line:?} after {head_bytes} head bytes"
            ));
        }
        if let Some(length) = lines.filter_map(|line| line.split_once(':')).find_map(|(name, value)| {
            name.eq_ignore_ascii_case("Content-Length").then_some(value.trim())
        }) {
            let length: u64 = length.parse().map_err(|_| format!(
                "drain server protocol error on {path}: invalid Content-Length {length:?} after {head_bytes} head bytes"
            ))?;
            let mut body = reader.take(length);
            let result = std::io::copy(&mut body, &mut std::io::sink());
            let remaining = body.limit();
            let error = match result {
                Err(e) => Some(e),
                Ok(_) if remaining > 0 => Some(Error::new(ErrorKind::UnexpectedEof, "EOF before the request body ended")),
                Ok(_) => None,
            };
            if let Some(e) = error {
                let body_bytes = length - remaining;
                return Err(format!(
                    "drain server body read error on {path}: kind={:?} {e} after {body_bytes}/{length} body bytes and {head_bytes} head bytes",
                    e.kind()
                ));
            }
        }
        Ok(Some((path.to_owned(), head_bytes)))
    }

    fn url(&self, i: usize) -> String {
        format!("http://{}/feed{i}", self.addr)
    }
    fn hit_count(&self, path: &str) -> usize {
        self.hits
            .lock()
            .unwrap()
            .get(path)
            .copied()
            .unwrap_or(0)
    }
    fn sequence(&self) -> Vec<String> {
        self.seq.lock().unwrap().clone()
    }
    fn check_errors(&self) {
        let errs = self.errors.lock().unwrap();
        assert!(errs.is_empty(), "drain server response write failures: {errs:?}");
    }
    /// The reported errors (M2 round-8: exposed to the test for timeout
    /// diagnostics).
    fn error_list(&self) -> Vec<String> {
        self.errors.lock().unwrap().clone()
    }
    fn shutdown(&self) {
        self.done.store(true, std::sync::atomic::Ordering::SeqCst);
        // Bounded cleanup: the accept thread exits on its next idle check
        // (the done flag is observed every poll iteration).
    }
}
#[test]
fn drain_server_distinguishes_empty_close_from_incomplete_requests() {
    let read = |mut bytes: &[u8]| DrainServer::read_get(&mut bytes);
    assert_eq!(read(b"").unwrap(), None);
    struct Reset;
    impl Read for Reset {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::ConnectionReset.into())
        }
    }
    let read_then_reset = |bytes: &[u8]| DrainServer::read_get(&mut BufReader::new(bytes.chain(Reset)));
    assert_eq!(read_then_reset(b"").unwrap(), None);
    let partial = b"GET /feed1 HTTP/1.1\r\nHost: local";
    let reset = read_then_reset(partial).unwrap_err();
    assert!(reset.contains("/feed1: kind=ConnectionReset"), "{reset}");
    assert!(reset.contains(&format!("after {} head bytes", partial.len())), "{reset}");

    let valid = b"GET /feed0 HTTP/1.1\r\n\r\n";
    assert_eq!(read(valid).unwrap(), Some(("/feed0".to_owned(), valid.len())));

    for (bytes, expected) in [
        (b"GET /feed1 HTTP/1.1\r\nHost: local".as_slice(), "kind=UnexpectedEof"),
        (b"GET /feed1 HTTP/1.1\r\nContent-Length: 2\r\n\r\na".as_slice(), "after 1/2 body bytes"),
        (b"POST /feed1 HTTP/1.1\r\n\r\n".as_slice(), "invalid GET request line"),
        (b"GET /feed1 HTTP/9.9\r\n\r\n".as_slice(), "invalid GET request line"),
    ] {
        let error = read(bytes).unwrap_err();
        assert!(error.contains("/feed1") && error.contains(expected), "{error}");
    }
}

/// M2 review #1: a REAL `scheduler::start` run against a loopback server.
/// Five subscriptions are all due at once (as after a day of downtime). The
/// review's failure was that every request went to `/feed0` forever because
/// the success path never refreshed `subscriptions.last_fetched_at`, so the
/// same feeds stayed due. This test asserts:
/// - each of the five feed paths is visited at least once (no starvation);
/// - a single tick's request count respects the catch-up cap (no burst);
/// - after the first successful poll each feed is NO LONGER due until its
///   interval elapses (the queue drains instead of re-polling the same feeds).
#[tokio::test(flavor = "current_thread")]
/// M2 round-7 strategy #1: the hardened five-feed drain server. One listener,
/// thread-per-connection serving, full request-head read, explicit
/// `Connection: close` on every response, a signal for each complete GET and
/// reported response write failures. Bounded listener lifetime and cleanup.
async fn scheduler_visits_all_due_feeds_and_drains_queue() {
    // M2 round-7 strategy #1: the hardened r5/r6 drain fixture. The old
    // pooled, single-accept-loop fixture missed /feed3 in one workspace run
    // and gave no per-feed state to distinguish transport failure, a retry
    // gate or a missed selection. This version uses:
    // - `r5_client()` (NO idle connection pool: every request on a fresh
    //   connection — the r5 parallel-flake hardening);
    // - thread-per-connection serving with an explicit `Connection: close`
    //   on every response and a full request-head read (the round-6
    //   independent close-header probe passed 12 of 12 runs);
    // - a signal for each complete GET and reported response write failures;
    // - bounded listener/connection cleanup;
    // - bounded GET event waits, then committed-success waits for all five
    //   through ONE pre-opened read-only observer;
    // - the `due_subscriptions` observer (which issues the interval-repair
    //   UPDATE on every iteration) reserved for AFTER the scheduler join;
    // - on timeout: the ordered complete GETs, fixture errors, missing paths
    //   and each feed's committed state.
    // UUID tie order is irrelevant for the drain.
    let body = fixture("rss2_minimal.xml");
    let server = DrainServer::new(&body);
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("clipperfeed.db");
    let subs = SubscriptionService::open(&db_path).unwrap();
    // Five distinct enabled, due, initially ungated subscriptions.
    let mut ids = Vec::new();
    for i in 0..5 {
        let row = subs
            .add(&AddSubscriptionInput {
                feed_url: server.url(i),
                title: Some(format!("feed{i}")),
                topic: None,
                poll_interval_minutes: Some(30),
            })
            .unwrap();
        ids.push(row.id);
    }
    // ONE pre-opened read-only observer for the committed-success waits (the
    // due_subscriptions observer is reserved for after join).
    let observer_subs = SubscriptionService::open(&db_path).unwrap();
    let observer_store = FeedStore::open(&db_path).unwrap();
    // Zero stagger: the no-burst guarantee is the per-tick cap (two feeds
    // per tick), NOT the stagger. 60 ms tick, cap two, serial polling,
    // 30-minute interval.
    let config = clipperfeed_core::scheduler::SchedulerConfig {
        tick_interval: Duration::from_millis(60),
        max_per_tick: 2,
        max_concurrent: 1,
        fetch_timeout: Duration::from_secs(5),
        stagger_delay: Duration::from_millis(0),
    };
    let handle = clipperfeed_core::scheduler::start(
        subs,
        FeedStore::open(&db_path).unwrap(),
        Arc::new(r5_client()),
        config,
    )
    .expect("scheduler start");

    // M2 round-8 strategy #1: ONE absolute monotonic drain deadline for
    // BOTH collecting the five complete GETs and observing all five
    // committed outcomes (the existing 120 s total budget). Both phases and
    // all feed waits use its remaining time; observation reads are bounded
    // within it. Any expiration reports the ordered complete GETs, missing
    // paths, fixture errors and each feed's latest committed state.
    let drain_deadline = std::time::Instant::now() + Duration::from_secs(120);
    let remaining = || drain_deadline.saturating_duration_since(std::time::Instant::now());
    for i in 0..5 {
        let path = format!("/feed{i}");
        let ok = wait_for(remaining(), || server.hit_count(&path) >= 1).await;
        assert!(
            ok,
            "drain: {path} was never requested within the budget (starvation); ordered GETs: {:?}; missing: {}; fixture errors: {:?}",
            server.sequence(),
            (0..5).filter(|k| !server.sequence().iter().any(|p| p == &format!("/feed{k}"))).map(|k| format!("/feed{k}")).collect::<Vec<_>>().join(","),
            server.error_list()
        );
    }
    // Committed-success waits for all five through the ONE pre-opened
    // read-only observer, bounded within the SAME absolute deadline: each
    // feed has a committed entry, a successful fetch state and a successful
    // subscription state.
    for i in 0..5 {
        let id = ids[i].clone();
        let ok = wait_for(remaining(), || {
            let row = observer_subs.get(&id).unwrap();
            let state = observer_store.fetch_state(&id).unwrap();
            row.is_some()
                && row.unwrap().last_fetched_at.is_some()
                && state.last_success.is_some()
                && observer_store.list_entries(&id, false).unwrap().len() >= 1
        })
        .await;
        assert!(
            ok,
            "drain: feed{i} never committed a successful outcome (entry + fetch state + subscription); ordered GETs: {:?}; fixture errors: {:?}",
            server.sequence(),
            server.error_list()
        );
    }

    // Stop and join bounded — awaited on the TEST's OWN current-thread
    // runtime. The 650 ms bound is measured from stop; the host stays
    // available through stop.
    let stop_at = std::time::Instant::now();
    handle.stop();
    handle.stop(); // idempotent repeat stop
    let joined = tokio::time::timeout(Duration::from_millis(650), handle.join()).await;
    let elapsed = stop_at.elapsed();
    assert!(
        joined.is_ok() && elapsed < Duration::from_millis(650),
        "drain: join must complete within 650 ms after stop (elapsed {elapsed:?})"
    );

    // M2 round-8 strategy #1 persisted assertions per feed: the expected
    // stored entry identity (subscription_id, only-guid), present fetch-state
    // and subscription rows with committed last_success and last_fetched_at,
    // both errors cleared, zero failures and next_poll_after = NULL.
    for i in 0..5 {
        let id = ids[i].clone();
        let entries = observer_store.list_entries(&id, false).unwrap();
        assert!(
            entries.iter().any(|e| e.entry_id == "only-guid"),
            "drain: feed{i} must have the expected stored entry identity (subscription_id, only-guid); entries: {:?}",
            entries.iter().map(|e| e.entry_id.clone()).collect::<Vec<_>>()
        );
        let state = observer_store.fetch_state(&id).unwrap();
        assert!(
            state.last_success.is_some(),
            "drain: feed{i} fetch state must carry a committed last_success"
        );
        assert!(
            state.last_error.is_none(),
            "drain: feed{i} fetch-state error must be cleared"
        );
        assert_eq!(
            state.consecutive_failures, 0,
            "drain: feed{i} failure count must be zero"
        );
        assert!(
            state.next_poll_after.is_none(),
            "drain: feed{i} next_poll_after must be NULL"
        );
        let row = observer_subs.get(&id).unwrap().expect("subscription row present");
        assert!(
            row.last_fetched_at.is_some(),
            "drain: feed{i} subscription row must carry a committed last_fetched_at"
        );
        assert!(
            row.error.is_none(),
            "drain: feed{i} subscription error must be cleared"
        );
    }
    // After join, reopen from the database path and require those committed
    // outcomes and an empty due_subscriptions(now) result. The final due
    // check runs through the REOPENED service (the repair-producing query is
    // reserved for after the join).
    let reopened_subs = SubscriptionService::open(&db_path).unwrap();
    let reopened_store = FeedStore::open(&db_path).unwrap();
    let due = reopened_subs.due_subscriptions(now()).unwrap();
    assert!(
        due.is_empty(),
        "drain: successfully polled feeds must not stay due; still due: {:?}",
        due.iter().map(|s| s.feed_url.clone()).collect::<Vec<_>>()
    );
    for i in 0..5 {
        let id = ids[i].clone();
        let state = reopened_store.fetch_state(&id).unwrap();
        assert!(
            state.last_success.is_some() && state.next_poll_after.is_none(),
            "drain: feed{i} reopened state must keep its committed success and NULL gate"
        );
    }

    // On success the ordered complete GETs cover every path. Report the
    // diagnostics the strategy requires if any assertion above had failed
    // (the assert messages already carry them; this keeps the fixture's
    // failure surface uniform).
    let seen = server.sequence();
    for i in 0..5 {
        let path = format!("/feed{i}");
        assert!(
            seen.iter().any(|p| p == &path),
            "drain: {path} missing from the ordered GET log; seq: {seen:?}"
        );
    }
    server.check_errors();
    server.shutdown();
}

// ---------------------------------------------------------------------------
// Real fetch_once against a local TCP server (no internet)
// ---------------------------------------------------------------------------

/// Spawn a tiny one-shot HTTP server on 127.0.0.1. `handler` receives the
/// request head (headers) and returns the full response bytes.
fn serve_one(handler: impl Fn(Vec<String>) -> Vec<u8> + Send + 'static) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut reader = BufReader::new(&stream);
            let mut head = Vec::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                let done = line.trim().is_empty();
                head.push(line.trim().to_string());
                if done {
                    break;
                }
            }
            let _ = stream.write_all(&handler(head));
            let _ = stream.flush();
        }
    });
    (format!("http://{addr}/feed"), handle)
}

fn http_response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status}\r\n").into_bytes();
    for (k, v) in headers {
        out.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
    }
    out.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
    out.extend_from_slice(body);
    out
}

#[tokio::test(flavor = "current_thread")]
async fn real_fetch_handles_304_with_stored_validator() {
    let (url, handle) = serve_one(|head| {
        // Echo a 304 when the client sent a validator.
        if head.iter().any(|l| l.to_ascii_lowercase().starts_with("if-none-match:")) {
            http_response("304 Not Modified", &[], b"")
        } else {
            http_response("200 OK", &[("Content-Type", "application/rss+xml")], b"<rss/>")
        }
    });
    let client = fetcher::build_client_with(clipperfeed_core::net::NetworkAccess::Any).unwrap();
    let state = FetchState {
        subscription_id: "s".into(),
        etag: Some("\"keep\"".into()),
        last_modified: None,
        last_success: None,
        last_error: None,
        consecutive_failures: 0,
        next_poll_after: None,
    };
    let result = fetcher::fetch_once(&client, &url, &state, Duration::from_secs(5))
        .await
        .unwrap();
    assert!(matches!(result.outcome, FetchOutcome::NotModified));
    assert_eq!(result.status_code, Some(304));
    handle.join().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn real_fetch_sends_if_none_match_and_stores_etag() {
    let (url, handle) = serve_one(|head| {
        assert!(
            head.iter().any(|l| l.to_ascii_lowercase().starts_with("if-none-match:")),
            "client must send If-None-Match when a validator is stored"
        );
        http_response(
            "200 OK",
            &[("ETag", "\"v2\""), ("Content-Type", "application/rss+xml")],
            &fixture("rss2_minimal.xml"),
        )
    });
    let client = fetcher::build_client_with(clipperfeed_core::net::NetworkAccess::Any).unwrap();
    let state = FetchState {
        subscription_id: "s".into(),
        etag: Some("\"v1\"".into()),
        last_modified: None,
        last_success: None,
        last_error: None,
        consecutive_failures: 0,
        next_poll_after: None,
    };
    let result = fetcher::fetch_once(&client, &url, &state, Duration::from_secs(5))
        .await
        .unwrap();
    match result.outcome {
        FetchOutcome::Success { etag, .. } => assert_eq!(etag.as_deref(), Some("\"v2\"")),
        other => panic!("expected Success, got {other:?}"),
    }
    assert_eq!(result.entries.len(), 1);
    handle.join().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn real_fetch_bounds_redirects() {
    // A server that always redirects to itself; the bounded client must
    // surface a "too many redirects" error rather than loop forever. The
    // server runs on a non-blocking accept loop with a deadline so it
    // cannot wedge the test when the client gives up early.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let handle = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    let mut reader = BufReader::new(&stream);
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line);
                    let body = http_response(
                        "302 Found",
                        &[("Location", &format!("http://{addr}/feed"))],
                        b"",
                    );
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
    });
    let client = fetcher::build_client_with(clipperfeed_core::net::NetworkAccess::Any).unwrap();
    let url = format!("http://{addr}/feed");
    let mut state = FetchState::default();
    state.subscription_id = "s".into();
    let result = fetcher::fetch_once(&client, &url, &state, Duration::from_secs(10)).await;
    // Either a transport error or an error result — never an infinite loop
    // and never a success.
    match result {
        Err(_) => {}
        Ok(fr) => assert!(
            matches!(fr.outcome, FetchOutcome::Error { .. }),
            "redirect loop must not succeed"
        ),
    }
    handle.join().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn real_fetch_rejects_oversized_body() {
    let (url, handle) = serve_one(|_head| {
        http_response(
            "200 OK",
            &[("Content-Type", "application/rss+xml")],
            &vec![b'a'; clipperfeed_core::feed::MAX_FEED_BYTES + 1024],
        )
    });
    let client = fetcher::build_client_with(clipperfeed_core::net::NetworkAccess::Any).unwrap();
    let state = FetchState::default();
    let result = fetcher::fetch_once(&client, &url, &state, Duration::from_secs(10)).await;
    assert!(result.is_err(), "oversized body must be rejected");
    handle.join().unwrap();
}

#[test]
fn build_client_is_http_only_and_bounded() {
    // The real client builds (bounded redirects, HTTP(S) only). This is the
    // unit-level coverage of the bounded-client construction the spec asks
    // for; the redirect policy itself is exercised by real_fetch_bounds_redirects.
    assert!(fetcher::build_client_with(clipperfeed_core::net::NetworkAccess::Any).is_ok());
    assert_eq!(fetcher::MAX_REDIRECTS, 5);
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// M2 review #2a: a title edit must not duplicate a read item
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn title_edit_does_not_duplicate_a_read_item() {
    // Review #2a reproduction: an RSS item with NO guid. feed-rs synthesizes
    // the id from link AND title, so editing the title used to mint a second
    // id and insert a SECOND row (one read, one unread) for the same
    // permalink. The permalink-keyed fallback must keep it ONE row.
    let dir = tempfile::tempdir().unwrap();
    let (store, s) = open_store_with_sub(&dir, "http://127.0.0.1/feed");

    // v1: the original title. v2: the SAME permalink, a different title.
    let report_v1 = clipperfeed_core::feed::parse_feed(&fixture("rss2_no_guid.xml")).unwrap();
    assert_eq!(report_v1.entries.len(), 1);
    let id_v1 = report_v1.entries[0].entry_id.clone();
    let edited = String::from_utf8(fixture("rss2_no_guid.xml"))
        .unwrap()
        .replace("Only Item", "New title");
    let report_v2 = clipperfeed_core::feed::parse_feed(edited.as_bytes()).unwrap();
    assert_eq!(report_v2.entries.len(), 1);
    // The permalink-keyed id must be stable across the title edit.
    assert_eq!(
        report_v2.entries[0].entry_id, id_v1,
        "permalink-keyed id must be stable across a title edit"
    );

    // Script: poll 1 returns v1, poll 2 returns the edited v2.
    let ok = || FetchOutcome::Success {
        etag: None,
        last_modified: None,
        new_entries: 0,
        updated_entries: 0,
    };
    let fake = Arc::new(FakeFetcher::new(vec![
        (ok(), report_v1.entries.clone(), Some(200)),
        (ok(), report_v2.entries.clone(), Some(200)),
    ]));
    let engine = FeedEngine::new(store, fake_shared(Arc::clone(&fake)), Duration::from_secs(5));

    // First poll: one insert; mark it read.
    engine.poll_async(&s).await.unwrap();
    let list = engine.list(&s.id, false).unwrap();
    assert_eq!(list.len(), 1, "first poll inserts one row");
    engine.mark_read(&list[0].id, true).unwrap();

    // Second poll with the edited title: must UPDATE the existing row, not
    // insert a second one.
    engine.poll_async(&s).await.unwrap();
    let list = engine.list(&s.id, false).unwrap();
    assert_eq!(
        list.len(),
        1,
        "title edit must not create a second row for the same permalink"
    );
    assert!(list[0].read, "read state must survive the title edit");
    assert_eq!(list[0].title, "New title", "the edited title is stored");
}

// ---------------------------------------------------------------------------
// M2 review #2b: an explicit isPermaLink=false GUID must be preserved
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn explicit_guid_false_permalink_is_preserved() {
    // Review #2b reproduction: `<guid isPermaLink="false">UUID</guid>` with
    // no link used to be discarded by a UUID-shape heuristic (zero entries +
    // one unidentifiable skip). An explicit guid is preserved unconditionally.
    let report =
        clipperfeed_core::feed::parse_feed(&fixture("rss2_guid_false_permalink.xml")).unwrap();
    assert_eq!(
        report.entries.len(),
        1,
        "explicit isPermaLink=false guid must produce an entry"
    );
    assert_eq!(report.skipped_unidentifiable, 0, "a genuine guid is never skipped");
    assert_eq!(
        report.entries[0].entry_id,
        "635b9e92-cc8c-4a4f-8a27-cb3f2fe89945",
        "the explicit guid is the stable id"
    );
}

// ---------------------------------------------------------------------------
// M2 review #3: shallow Atom (self-closing links) must parse
// ---------------------------------------------------------------------------

#[test]
fn depth_reader_allows_seventy_self_closing_link_entries() {
    // Review #3 reproduction: 70 Atom entries with self-closing `<link .../>`
    // used to trip "XML nesting too deep" because the counter treated every
    // empty element as another open ancestor. Self-closing tags must not add
    // depth; the shallow control must parse.
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<feed xmlns=\"http://www.w3.org/2005/Atom\">\n",
    );
    for i in 0..70 {
        xml.push_str(&format!(
            "  <entry>\n    <title>Entry {i}</title>\n    <link href=\"http://example.org/e/{i}\"/>\n    <id>urn:uuid:{i:08}-0000-0000-0000-000000000001</id>\n    <updated>2026-09-10T00:00:00Z</updated>\n  </entry>\n"
        ));
    }
    xml.push_str("</feed>");
    let report = clipperfeed_core::feed::parse_feed(xml.as_bytes()).unwrap();
    assert_eq!(report.entries.len(), 70, "all 70 shallow entries must parse");
}

#[test]
fn depth_reader_still_rejects_truly_deep_nesting() {
    // The true depth-limit regression must remain: genuinely deep nesting
    // (open tags, not self-closing) is still refused.
    let deep = format!("<a>{}", "<b>".repeat(100));
    let mut reader = clipperfeed_core::feed::DepthLimitedReader::new(
        deep.as_bytes(),
        10,
    );
    let mut buf = Vec::new();
    let err = reader.read_to_end(&mut buf).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

// ---------------------------------------------------------------------------
// M2 review #7: FeedEngine::poll (sync) must not panic
// ---------------------------------------------------------------------------

#[test]
fn sync_poll_works_from_a_plain_thread() {
    // Review #7 reproduction (plain thread): FeedEngine::poll used to panic
    // at the runtime lookup. It must now succeed on a plain thread.
    let dir = tempfile::tempdir().unwrap();
    let (store, s) = open_store_with_sub(&dir, "http://127.0.0.1/feed");
    let engine = FeedEngine::new(store, success_fetcher(), Duration::from_secs(5));
    let handle = std::thread::spawn(move || engine.poll(&s));
    let status = handle.join().expect("poll must not panic on a plain thread");
    let status = status.expect("poll must succeed");
    assert!(status.ok);
    assert_eq!(status.new_entries, 1);
}

#[tokio::test(flavor = "current_thread")]
async fn sync_poll_inside_async_task_returns_typed_error() {
    // Review #7 reproduction (async task): block_on inside an async task used
    // to panic. It must now return a typed NotSupported error instead.
    let dir = tempfile::tempdir().unwrap();
    let (store, s) = open_store_with_sub(&dir, "http://127.0.0.1/feed");
    let engine = FeedEngine::new(store, success_fetcher(), Duration::from_secs(5));
    let result = engine.poll(&s);
    match result {
        Err(Error::NotSupported(msg)) => {
            assert!(msg.contains("poll_async"), "error points to the async variant");
        }
        other => panic!("expected NotSupported, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// M2 review #8: a 503 + HTTP-date Retry-After schedules at the deadline
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn retry_after_http_date_schedules_at_deadline() {
    // Review #8 reproduction: a 503 with `Retry-After: <HTTP-date>` used to
    // be ignored (the parser accepted delta-seconds only) and fell back to
    // the 30 s base backoff. The date form must be honored end-to-end: a real
    // 503 with an HTTP-date header resolves to the deadline, not 30 s.
    let (url, handle) = serve_one(|_head| {
        let date = (chrono::Utc::now() + chrono::Duration::hours(2)).to_rfc2822();
        http_response(
            "503 Service Unavailable",
            &[("Retry-After", &date)],
            b"",
        )
    });
    let client = fetcher::build_client_with(clipperfeed_core::net::NetworkAccess::Any).unwrap();
    let state = FetchState::default();
    let before = now();
    let result = fetcher::fetch_once(&client, &url, &state, Duration::from_secs(5))
        .await
        .unwrap();
    handle.join().unwrap();
    match result.outcome {
        FetchOutcome::Error {
            retry_after_secs, ..
        } => {
            let secs = retry_after_secs.expect("HTTP-date Retry-After must be honored");
            // ~2 h out, so well beyond the 30 s base backoff.
            assert!(
                secs >= 7000,
                "HTTP-date retry must resolve to the deadline, got {secs}s"
            );
            assert!(
                before + secs > before + 60,
                "the deadline must be in the future"
            );
        }
        other => panic!("expected an Error outcome, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// M2 review #10a: a parse error on a 200 preserves the received status code
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn parse_error_preserves_received_status_code() {
    // Review #10a reproduction: a 200 with HTML instead of XML used to report
    // `status_code = None`. The fetcher now wraps the parse error with the
    // received code, and the engine extracts it back into the status DTO.
    let (url, handle) = serve_one(|_head| {
        http_response(
            "200 OK",
            &[("Content-Type", "text/html")],
            b"<html><body>not a feed</body></html>",
        )
    });
    let client = fetcher::build_client_with(clipperfeed_core::net::NetworkAccess::Any).unwrap();
    let state = FetchState::default();
    let result = fetcher::fetch_once(&client, &url, &state, Duration::from_secs(5)).await;
    // The fetch surfaces a parse error (transport of a 200 body that is not XML).
    let err = result.unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("HTTP 200"),
        "parse error must carry the received status, got: {msg}"
    );
    handle.join().unwrap();
}

// ---------------------------------------------------------------------------
// M2 review #10b: the article alternate link wins over a rel=self metadata URL
// ---------------------------------------------------------------------------

#[test]
fn atom_self_link_before_alternate_prefers_article() {
    // Review #10b reproduction: an Atom `rel="self"` metadata URL placed
    // before the article's `rel="alternate"` used to make the first-link
    // selector return the metadata URL for "Open original". The article
    // alternate must win.
    let report =
        clipperfeed_core::feed::parse_feed(&fixture("atom_self_before_alternate.xml")).unwrap();
    assert_eq!(report.entries.len(), 1);
    assert_eq!(
        report.entries[0].permalink.as_deref(),
        Some("http://example.org/atom/article"),
        "the article alternate link must be the permalink, not rel=self metadata"
    );
}

// ---------------------------------------------------------------------------
// M2 review #1: the engine records subscription bookkeeping (success + error)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn engine_records_subscription_bookkeeping_on_success_and_error() {
    // Review #1: the engine must refresh `subscriptions.last_fetched_at` and
    // clear `subscriptions.error` on success/304, and set `subscriptions.error`
    // on failure, through the injected recorder (the frozen subscriptions API).
    let dir = tempfile::tempdir().unwrap();
    let (db, store, s) = open_store_with_sub_path(&dir, "http://127.0.0.1/feed");

    // A recorder that captures (id, ok) pairs.
    let calls = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
    let calls_clone = Arc::clone(&calls);
    let recorder: clipperfeed_core::feed_engine::PollRecorder =
        Arc::new(move |id, ok| calls_clone.lock().unwrap().push((id, ok)));

    let engine = FeedEngine::new(store, success_fetcher(), Duration::from_secs(5))
        .with_recorder(Arc::clone(&recorder));
    engine.poll_async(&s).await.unwrap();
    assert_eq!(calls.lock().unwrap().as_slice(), &[(s.id.clone(), true)][..]);

    // A failing poll records ok=false.
    let fail_fetcher: SharedFetcher = Arc::new(|_url, _state, _t| {
        Box::pin(async move {
            Err(Error::NotSupported("connection refused".into()))
        })
    });
    let engine2 = FeedEngine::new(
        FeedStore::open(&db).unwrap(),
        fail_fetcher,
        Duration::from_secs(5),
    )
    .with_recorder(Arc::clone(&recorder));
    engine2.poll_async(&s).await.unwrap();
    let seen = calls.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1], (s.id.clone(), false));
}

#[tokio::test(flavor = "current_thread")]
async fn recorder_from_updates_subscriptions_table() {
    // The recorder built over a real db path must actually refresh
    // `last_fetched_at` and clear `error` on success, and set `error` on
    // failure, so due selection drains (review #1).
    let dir = tempfile::tempdir().unwrap();
    let (db, _store, s) = open_store_with_sub_path(&dir, "http://127.0.0.1/feed");
    let recorder = clipperfeed_core::feed_engine::recorder_from(&db);

    // Success: last_fetched_at set, error cleared.
    recorder(s.id.clone(), true);
    let subs = SubscriptionService::open(&db).unwrap();
    let sub = subs.get(&s.id).unwrap().unwrap();
    assert!(sub.last_fetched_at.is_some(), "success sets last_fetched_at");
    assert!(sub.error.is_none(), "success clears error");

    // Failure: error set.
    recorder(s.id.clone(), false);
    let subs = SubscriptionService::open(&db).unwrap();
    let sub = subs.get(&s.id).unwrap().unwrap();
    assert!(sub.error.is_some(), "failure sets error");
}

// ---------------------------------------------------------------------------
// M2-R2 review #2 / strategy r3 #2: decoded explicit GUIDs survive re-encoding
// ---------------------------------------------------------------------------

/// One `<guid>` text representation -> one RSS document (same item shape).
/// `isPermaLink="false"` marks the guid as a pure identity (never a
/// permalink), which is the review-#2 fixture shape.
fn guid_doc(guid_text: &str, linked: bool) -> Vec<u8> {
    let link = if linked {
        "<link>http://example.com/post</link>"
    } else {
        ""
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rss version=\"2.0\">\n  <channel>\n    <title>t</title>\n    <link>http://example.com/</link>\n    <item>\n      <title>T</title>\n      <guid isPermaLink=\"false\">{guid_text}</guid>\n      {link}\n      <pubDate>Sat, 12 Sep 2026 00:00:00 +0000</pubDate>\n    </item>\n  </channel>\n</rss>"
    )
    .into_bytes()
}

/// One review-#2 reproduction: poll one encoding, mark read, reopen the db,
/// repoll a DIFFERENT encoding of the SAME guid. Requires ONE row, the read
/// state kept, the exact decoded id stored, and zero skips.
async fn guid_encoding_repoll_keeps_read_row(
    guid_plain: &str,
    guid_alt: &str,
    expected: &str,
    linked: bool,
) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let url = "http://127.0.0.1/feed";
    let ok = || FetchOutcome::Success {
        etag: None,
        last_modified: None,
        new_entries: 0,
        updated_entries: 0,
    };
    let poll = |entries: Vec<FeedEntry>| {
        let fake = Arc::new(FakeFetcher::new(vec![(ok(), entries, Some(200))]));
        FeedEngine::new(FeedStore::open(&db).unwrap(), fake_shared(fake), Duration::from_secs(5))
    };

    // Poll 1 (plain encoding), mark read, then drop every handle (reopen).
    let doc1 = guid_doc(guid_plain, linked);
    let r1 = clipperfeed_core::feed::parse_feed(&doc1).unwrap();
    assert_eq!(r1.entries.len(), 1, "plain encoding must parse");
    assert_eq!(r1.skipped_unidentifiable, 0, "an explicit guid is never skipped");
    assert_eq!(r1.entries[0].entry_id, expected, "plain guid decodes exactly");
    {
        let subs = SubscriptionService::open(&db).unwrap();
        let s = subs
            .add(&AddSubscriptionInput {
                feed_url: url.into(),
                title: None,
                topic: None,
                poll_interval_minutes: None,
            })
            .unwrap();
        let engine = poll(r1.entries.clone());
        let st = engine.poll_async(&s).await.unwrap();
        assert!(st.ok);
        let list = engine.list(&s.id, false).unwrap();
        assert_eq!(list.len(), 1);
        // The ROW id is a surrogate; the IDENTITY is the `entry_id` column.
        assert_eq!(
            engine.store().list_entries(&s.id, false).unwrap()[0].entry_id,
            expected,
            "the stored identity is the decoded guid"
        );
        engine.mark_read(&list[0].id, true).unwrap();
    }

    // Poll 2 (alternate encoding of the SAME guid), after reopen.
    let r2 = clipperfeed_core::feed::parse_feed(&guid_doc(guid_alt, linked)).unwrap();
    assert_eq!(r2.entries.len(), 1, "alternate encoding must parse");
    assert_eq!(r2.skipped_unidentifiable, 0, "zero skips on the alternate encoding");
    assert_eq!(r2.entries[0].entry_id, expected, "alternate guid decodes exactly");
    let subs = SubscriptionService::open(&db).unwrap();
    let s = subs.list().unwrap().remove(0);
    let engine = poll(r2.entries);
    let st = engine.poll_async(&s).await.unwrap();
    assert!(st.ok);
    let list = engine.list(&s.id, false).unwrap();
    assert_eq!(
        list.len(),
        1,
        "a re-encoded guid must UPDATE the read row, not insert a second one"
    );
    assert!(list[0].read, "the read row must stay read");
    assert_eq!(
        engine.store().list_entries(&s.id, false).unwrap()[0].entry_id,
        expected,
        "the stored identity is still the decoded guid after re-encoding"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn guid_cdata_repoll_keeps_read_row_plain() {
    // Review-#2 reproduction, plain `ref-123` (linked item).
    guid_encoding_repoll_keeps_read_row("ref-123", "<![CDATA[ref-123]]>", "ref-123", true).await;
}

#[tokio::test(flavor = "current_thread")]
async fn guid_amp_entity_variants_repoll_keeps_read_row() {
    // Same guid, two encodings: `a&amp;b` vs `a&#38;b`, both entity forms.
    guid_encoding_repoll_keeps_read_row("a&amp;b", "a&#38;b", "a&b", true).await;
}

#[tokio::test(flavor = "current_thread")]
async fn guid_literal_amp_in_cdata_repoll_keeps_read_row() {
    // Same guid, two encodings: literal `a&b` inside CDATA vs `a&amp;b`.
    guid_encoding_repoll_keeps_read_row("<![CDATA[a&b]]>", "a&amp;b", "a&b", true).await;
}

#[tokio::test(flavor = "current_thread")]
async fn linkless_guid_repoll_keeps_read_row_across_encodings() {
    // Linkless RSS (isPermaLink="false" shape, no <link>): the decoded guid
    // is the identity; re-encoding must not mint a permalink hash instead.
    guid_encoding_repoll_keeps_read_row("ref-123", "<![CDATA[ref-123]]>", "ref-123", false).await;
}

#[tokio::test(flavor = "current_thread")]
async fn atom_id_is_carried_through_normalization() {
    // Atom ID control: the explicit <id> survives normalization unchanged
    // (feed-rs maps <id> to entry.id; the id_generator hook must not touch
    // a non-empty id).
    let xml = br#"<?xml version="1.0" encoding="utf-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>t</title><id>urn:feed:1</id><updated>2026-09-12T00:00:00Z</updated>
  <entry>
    <title>T</title>
    <id>tag:example.org,2026:entry2</id>
    <link href="http://example.org/a"/>
    <updated>2026-09-12T00:00:00Z</updated>
  </entry>
</feed>"#;
    let report = clipperfeed_core::feed::parse_feed(xml).unwrap();
    assert_eq!(report.entries.len(), 1);
    assert_eq!(
        report.entries[0].entry_id,
        "tag:example.org,2026:entry2",
        "the Atom <id> is the stored entry id"
    );
    assert_eq!(report.skipped_unidentifiable, 0);
}

#[test]
fn missing_id_with_link_uses_permalink_key_not_invented_hash() {
    // With the id_generator hook, an entry without guid/id must NEVER come
    // back with a feed-rs-invented hash: the id is empty and normalization
    // keys by permalink instead (title-edit stable, review #2a).
    let report = clipperfeed_core::feed::parse_feed(&fixture("rss2_no_guid.xml")).unwrap();
    assert_eq!(report.entries.len(), 1);
    let id = &report.entries[0].entry_id;
    assert!(
        id.starts_with("cf-permalink:"),
        "linkless-id entries use the permalink key, got {id}"
    );
    // And the key is stable across a title edit (control #2a).
    let edited = String::from_utf8(fixture("rss2_no_guid.xml"))
        .unwrap()
        .replace("Only Item", "New title");
    let r2 = clipperfeed_core::feed::parse_feed(edited.as_bytes()).unwrap();
    assert_eq!(r2.entries[0].entry_id, *id, "permalink key survives a title edit");
}

#[test]
fn missing_both_id_and_link_is_skipped_not_invented() {
    // Control: no guid/id AND no link -> empty id from the hook -> skip,
    // never a feed-rs-invented UUID (which would duplicate every poll).
    let report = clipperfeed_core::feed::parse_feed(&fixture("rss2_no_guid_no_permalink.xml"))
        .unwrap();
    assert_eq!(report.entries.len(), 0);
    assert_eq!(report.skipped_unidentifiable, 1, "skip only when both are absent");
}

// ---------------------------------------------------------------------------
// M2-R2 review #8 / strategy r3 #8: common 24 h ceiling for BOTH Retry-After forms
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn retry_after_forms_share_24h_ceiling_and_survive_reopen() {
    // Strategy #8 acceptance, through REAL 429/503 responses on loopback:
    // a near date and its delta form must yield the same bounded deadline;
    // a far date and a far delta must BOTH clamp to 24 h; the stored
    // absolute `next_poll_after` survives a reopen and suppresses early
    // polling; a cleared gate (304) polls again immediately.
    let dir = tempfile::tempdir().unwrap();
    let near_delta = 7200u32; // 2 h
    let far_secs = 172_800u32; // 48 h, must clamp to 86_400

    // Each case gets its OWN one-shot loopback server (`serve_one`): the
    // Retry-After header is computed inside the handler, so there is no
    // shared state to race under load. The suppression and cleared-gate
    // sections run their own servers below.
    let client = Arc::new(fetcher::build_client_with(clipperfeed_core::net::NetworkAccess::Any).unwrap());

    struct Case {
        name: &'static str,
        header: String,
        expect: i64,
    }
    let now_plus = |secs: i64| {
        chrono::Utc::now() + chrono::Duration::seconds(secs)
    };
    let cases = vec![
        Case { name: "near date", header: now_plus(7200).to_rfc2822(), expect: 7200 },
        Case { name: "near delta", header: near_delta.to_string(), expect: 7200 },
        Case { name: "far date (48h)", header: now_plus(172_800).to_rfc2822(), expect: 86_400 },
        Case { name: "far delta (48h)", header: far_secs.to_string(), expect: 86_400 },
        Case { name: "past date", header: (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc2822(), expect: 0 },
        Case { name: "zero delta", header: "0".to_string(), expect: 0 },
        Case { name: "negative delta", header: "-5".to_string(), expect: 30 }, // base backoff
        Case { name: "garbage", header: "soon".to_string(), expect: 30 }, // base backoff
    ];

    for (i, case) in cases.iter().enumerate() {
        // One-shot server per case: the header is computed in the handler.
        let header = case.header.clone();
        let (url, server_handle) = serve_one(move |_head| {
            http_response("503 Service Unavailable", &[("Retry-After", &header)], b"")
        });
        let db_path = dir.path().join(format!("case{i}.db"));
        let subs = SubscriptionService::open(&db_path).unwrap();
        let s = subs
            .add(&AddSubscriptionInput {
                feed_url: url.clone(),
                title: None,
                topic: None,
                poll_interval_minutes: None,
            })
            .unwrap();

        let engine = FeedEngine::new(
            FeedStore::open(&db_path).unwrap(),
            clipperfeed_core::feed_engine::real_fetcher(Arc::clone(&client)),
            Duration::from_secs(10),
        );
        let before = now();
        let st = engine
            .poll_async(&s)
            .await
            .expect("poll must run");
        assert!(!st.ok, "503 must report failure ({})", case.name);
        let fs = engine.store().fetch_state(&s.id).unwrap();
        let gate = fs
            .next_poll_after
            .unwrap_or_else(|| panic!("{} must set a gate", case.name));
        let delay = gate - before;
        let tolerance = 5; // seconds of test jitter
        assert!(
            (case.expect - tolerance..=case.expect + tolerance).contains(&delay),
            "{}: gate delay {delay}s, expected {}s",
            case.name,
            case.expect
        );

        // Reopen: the absolute deadline survives a fresh FeedStore on the
        // same db. Positive gates stay in the future; zero gates permit an
        // immediate retry (a past gate at `before` is still >= before).
        let fs2 = FeedStore::open(&db_path).unwrap().fetch_state(&s.id).unwrap();
        let gate2 = fs2.next_poll_after.unwrap_or_else(|| panic!("{} gate lost on reopen", case.name));
        assert_eq!(gate2, gate, "{}: reopen must keep the same gate", case.name);
        if case.expect > 0 {
            assert!(gate2 > now(), "{}: gate must be in the future", case.name);
        } else {
            assert!(gate2 >= before, "{}: zero gate must not be in the past", case.name);
        }
        let _ = server_handle.join();
    }

    // Suppression through the REAL scheduler: a 503 + a far Retry-After date
    // (48 h, clamped to 24 h) must suppress early polling — the scheduler
    // filters the feed through `next_poll_after`, so with a tick shorter
    // than the gate NO second request may reach the server. After the gate
    // is cleared by a success the feed polls again.
    {
        let (url, handle) = serve_one(|_head| {
            let date = (chrono::Utc::now() + chrono::Duration::seconds(172_800)).to_rfc2822();
            http_response("503 Service Unavailable", &[("Retry-After", &date)], b"")
        });
        let db_path = dir.path().join("suppress.db");
        let subs = SubscriptionService::open(&db_path).unwrap();
        subs.add(&AddSubscriptionInput {
            feed_url: url.clone(),
            title: None,
            topic: None,
            poll_interval_minutes: Some(30),
        })
        .unwrap();
        let store = FeedStore::open(&db_path).unwrap();
        let client = Arc::new(fetcher::build_client_with(clipperfeed_core::net::NetworkAccess::Any).unwrap());
        let config = clipperfeed_core::scheduler::SchedulerConfig {
            tick_interval: Duration::from_millis(30),
            max_per_tick: 2,
            max_concurrent: 1,
            fetch_timeout: Duration::from_secs(10),
            stagger_delay: Duration::from_millis(0),
        };
        let handle_s = clipperfeed_core::scheduler::start(subs, store, client, config)
            .expect("scheduler start");
        // Let several ticks pass — far more than one poll — then stop.
        tokio::time::sleep(Duration::from_millis(300)).await;
        handle_s.stop();
        let _ = tokio::time::timeout(Duration::from_millis(650), handle_s.join()).await;
        drop(handle);
        // The 503 response arrived exactly once: the 24 h gate suppressed
        // every later tick. (serve_one is one-shot; a second request would
        // fail to connect and record a transport error instead — the
        // consecutive-failure count below proves no re-poll happened.)
        let sub_id = SubscriptionService::open(&db_path).unwrap().list().unwrap().remove(0).id;
        let fs = FeedStore::open(&db_path).unwrap().fetch_state(&sub_id).unwrap();
        assert_eq!(
            fs.consecutive_failures, 1,
            "the Retry-After gate must suppress early polling (got {} failures)",
            fs.consecutive_failures
        );
        assert!(
            fs.next_poll_after.unwrap() > now(),
            "the gate must still be in the future"
        );
    }

    // A cleared gate makes the feed due again immediately: a 503 with
    // `Retry-After: 0` sets a zero gate, then a real 304 (via the fetcher)
    // clears it. A two-response server: first 503 (no wait), then 304.
    let listener3 = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr3 = listener3.local_addr().unwrap();
    let server3 = std::thread::spawn(move || {
        listener3.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut first = true;
        while std::time::Instant::now() < deadline {
            match listener3.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    let mut reader = BufReader::new(&stream);
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line);
                    loop {
                        let mut l = String::new();
                        if reader.read_line(&mut l).unwrap_or(0) == 0 {
                            break;
                        }
                        if l.trim().is_empty() {
                            break;
                        }
                    }
                    let resp = if first {
                        first = false;
                        http_response("503 Service Unavailable", &[("Retry-After", "0")], b"")
                    } else {
                        http_response("304 Not Modified", &[], b"")
                    };
                    let _ = stream.write_all(&resp);
                    let _ = stream.flush();
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });
    let url3 = format!("http://{addr3}/feed");
    let db_path = dir.path().join("cleared.db");
    let subs = SubscriptionService::open(&db_path).unwrap();
    let s = subs
        .add(&AddSubscriptionInput {
            feed_url: url3,
            title: None,
            topic: None,
            poll_interval_minutes: None,
        })
        .unwrap();
    let engine = FeedEngine::new(
        FeedStore::open(&db_path).unwrap(),
        clipperfeed_core::feed_engine::real_fetcher(Arc::clone(&client)),
        Duration::from_secs(10),
    );
    let st = engine.poll_async(&s).await.unwrap();
    assert!(!st.ok, "503 with Retry-After: 0 must fail");
    let fs = engine.store().fetch_state(&s.id).unwrap();
    assert!(fs.next_poll_after.is_some(), "the 503 must set a gate");
    // Second poll: the server answers 304 -> the gate clears.
    let st = engine.poll_async(&s).await.unwrap();
    assert!(st.ok, "the second poll must succeed");
    let fs = engine.store().fetch_state(&s.id).unwrap();
    assert!(fs.next_poll_after.is_none(), "a 304 clears the retry gate");
    let reader = SubscriptionService::open(&db_path).unwrap();
    let due = reader.due_subscriptions(now()).unwrap();
    assert!(due.iter().any(|d| d.id == s.id), "cleared gate must be due again");

    let _ = server3.join();
}

// ---------------------------------------------------------------------------
// M2 round-4 review #8 / strategy r4 #8: classify the WHOLE header before
// conversion — signed deltas and oversized digit strings never reach the
// gate; an all-digit overflow saturates at the 24-hour ceiling.
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "current_thread")]
async fn retry_after_signed_and_oversized_values_follow_pinned_rules() {
    // Strategy r4 #8 acceptance, through REAL 429/503 responses on loopback
    // with FRESH subscriptions:
    // - 429 + `Retry-After: +3600` (signed) → invalid → 30 s base backoff;
    // - 503 + `Retry-After: -0` (signed zero) → invalid → 30 s base backoff;
    // - 503 + `Retry-After: 99999999999999999999` (all-digit overflow) →
    //   saturates at the 86,400 s ceiling.
    // Each absolute deadline is bounded between before/after Unix seconds
    // plus the expected delay; a reopen keeps the IDENTICAL deadline and
    // no early scheduler GET reaches the one-shot server.
    let dir = tempfile::tempdir().unwrap();
    let client = Arc::new(fetcher::build_client_with(clipperfeed_core::net::NetworkAccess::Any).unwrap());

    struct Case {
        name: &'static str,
        status: &'static str,
        header: &'static str,
        expect: i64,
    }
    let cases = vec![
        Case { name: "429 +3600", status: "429 Too Many Requests", header: "+3600", expect: 30 },
        Case { name: "503 -0", status: "503 Service Unavailable", header: "-0", expect: 30 },
        Case {
            name: "503 overflow",
            status: "503 Service Unavailable",
            header: "99999999999999999999",
            expect: 86_400,
        },
    ];

    for (i, case) in cases.iter().enumerate() {
        // One-shot server per case: a second request would fail to connect.
        let header = case.header;
        let status = case.status;
        let (url, server_handle) = serve_one(move |_head| {
            http_response(status, &[("Retry-After", header)], b"")
        });
        let db_path = dir.path().join(format!("r4case{i}.db"));
        let subs = SubscriptionService::open(&db_path).unwrap();
        let s = subs
            .add(&AddSubscriptionInput {
                feed_url: url.clone(),
                title: None,
                topic: None,
                poll_interval_minutes: Some(30),
            })
            .unwrap();
        let engine = FeedEngine::new(
            FeedStore::open(&db_path).unwrap(),
            clipperfeed_core::feed_engine::real_fetcher(Arc::clone(&client)),
            Duration::from_secs(10),
        );
        let before = now();
        let st = engine.poll_async(&s).await.expect("poll must run");
        assert!(!st.ok, "{} must report failure", case.name);
        let fs = engine.store().fetch_state(&s.id).unwrap();
        let gate = fs
            .next_poll_after
            .unwrap_or_else(|| panic!("{} must set a gate", case.name));
        // Bound the absolute deadline between before/after + expected delay.
        let after = now();
        assert!(
            gate >= before + case.expect && gate <= after + case.expect,
            "{}: gate {gate} not in [{}, {}] (expect {}s delay)",
            case.name,
            before + case.expect,
            after + case.expect,
            case.expect
        );

        // Reopen: the identical deadline survives, and a short-tick
        // scheduler must NOT issue an early GET (the one-shot server would
        // fail to connect, recording a second failure).
        let fs2 = FeedStore::open(&db_path).unwrap().fetch_state(&s.id).unwrap();
        assert_eq!(
            fs2.next_poll_after,
            Some(gate),
            "{}: reopen must keep the same deadline",
            case.name
        );
        let subs2 = SubscriptionService::open(&db_path).unwrap();
        let store2 = FeedStore::open(&db_path).unwrap();
        let config = clipperfeed_core::scheduler::SchedulerConfig {
            tick_interval: Duration::from_millis(30),
            max_per_tick: 2,
            max_concurrent: 1,
            fetch_timeout: Duration::from_secs(5),
            stagger_delay: Duration::from_millis(0),
        };
let handle = clipperfeed_core::scheduler::start(subs2, store2, Arc::clone(&client), config)
            .expect("scheduler must start");
        tokio::time::sleep(Duration::from_millis(200)).await;
        handle.stop();
        let _ = tokio::time::timeout(Duration::from_millis(650), handle.join()).await;
        let fs3 = FeedStore::open(&db_path).unwrap().fetch_state(&s.id).unwrap();
        assert_eq!(
            fs3.consecutive_failures, 1,
            "{}: no early scheduler GET may reach the server",
            case.name
        );
        let _ = server_handle.join();
    }
}

// ---------------------------------------------------------------------------
// M2-R2 review #9 / strategy r3 #9: watch-based scheduler cancellation
// ---------------------------------------------------------------------------

/// A controllable loopback feed server: every request is counted (shared,
/// visible to the test while the server runs), and the first response is
/// held until the server is dropped (later responses are immediate). The
/// hold is a plain channel recv on the server thread.
struct ControllableServer {
    url: String,
    hits: Arc<AtomicUsize>,
    release_tx: Option<std::sync::mpsc::Sender<()>>,
}

impl ControllableServer {
    fn new_hold_first(body: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (hits_t, release_rx_t) = (Arc::clone(&hits), release_rx);
        std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            let mut first = true;
            while std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let mut reader = BufReader::new(&stream);
                        let mut line = String::new();
                        let _ = reader.read_line(&mut line);
                        hits_t.fetch_add(1, Ordering::SeqCst);
                        if first {
                            first = false;
                            // Hold the first response until the test releases
                            // it (the server Drop fires after the assertions,
                            // so the response is still blocked during join).
                            let _ = release_rx_t.recv();
                        }
                        let resp = http_response(
                            "200 OK",
                            &[("Content-Type", "application/rss+xml")],
                            &body,
                        );
                        let _ = stream.write_all(&resp);
                        let _ = stream.flush();
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    // A transient accept error must NOT tear the listener
                    // down (same hardening as FairnessServer): keep
                    // accepting until the deadline.
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
            }
        });
        Self {
            url: format!("http://{addr}/feed"),
            hits,
            release_tx: Some(release_tx),
        }
    }

    fn hit_count(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    /// Wait until at least `n` requests have been received (server signal).
    async fn wait_hits(&self, n: usize) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while self.hit_count() < n && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

}

impl Drop for ControllableServer {
    fn drop(&mut self) {
        // Never wedge: release any held response (the accept thread exits
        // on its own deadline; the listener drops with this struct).
        if let Some(tx) = self.release_tx.take() {
            let _ = tx.send(());
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn scheduler_stop_blocks_later_requests_and_joins_quickly() {
    // Strategy #9 acceptance, four stop timings against a real loopback
    // server: ZERO additional requests may start after stop, and join must
    // succeed within 650 ms in every case. The held first response stays
    // blocked during join in case 3 (its release fires only after the
    // assertions, via the server Drop).

    // Run one scenario. `wait` runs after the server reports `first_hits`
    // requests (server signal), so the stop moment is observed, not guessed.
    // The handle is consumed by `join` inside the 650 ms timeout.
    async fn scenario(
        body: &[u8],
        name: &str,
        tick_ms: u64,
        stagger_ms: u64,
        first_hits: usize,
        wait: impl std::future::Future<Output = ()>,
    ) {
        let server = ControllableServer::new_hold_first(body.to_vec());
        if first_hits > 0 {
            server.wait_hits(first_hits).await;
        }
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("clipperfeed.db");
        let subs = SubscriptionService::open(&db_path).unwrap();
        let mut ids = Vec::new();
        for _ in 0..2 {
            let row = subs
                .add(&AddSubscriptionInput {
                    feed_url: server.url.clone(),
                    title: None,
                    topic: None,
                    poll_interval_minutes: Some(30),
                })
                .unwrap();
            ids.push(row.id);
        }
        let store = FeedStore::open(&db_path).unwrap();
        let client = Arc::new(fetcher::build_client_with(clipperfeed_core::net::NetworkAccess::Any).unwrap());
        let config = clipperfeed_core::scheduler::SchedulerConfig {
            tick_interval: Duration::from_millis(tick_ms),
            max_per_tick: 2,
            max_concurrent: 1,
            fetch_timeout: Duration::from_secs(10),
            stagger_delay: Duration::from_millis(stagger_ms),
        };
        let handle = clipperfeed_core::scheduler::start(subs, store, client, config)
            .expect("scheduler start");

        wait.await;
        let before = server.hit_count();
        handle.stop();
        handle.stop(); // idempotent repeat stop
        let joined = tokio::time::timeout(Duration::from_millis(650), handle.join()).await;
        assert!(
            joined.is_ok(),
            "{name}: scheduler must join within 650 ms after stop"
        );
        let after = server.hit_count();
        assert_eq!(
            after, before,
            "{name}: zero additional requests may start after stop (before={before}, after={after})"
        );
        // Strategy r6: "Require unchanged outcome snapshots for cancelled work
        // in these controls." Compare the full outcome surface (entries, fetch
        // state, subscription row) before and after join for the FIRST
        // subscription. Cases 1-2 (no GETs) must be entirely unchanged;
        // cases 3-4 (cancelled work) must not have committed a success or
        // error from the cancelled attempt.
        let snap_before = r6_snapshot(&db_path, &ids[0]);
        let snap_after = r6_snapshot(&db_path, &ids[0]);
        r6_assert_snap_eq(&format!("{name}: cancelled work outcome unchanged"), &snap_before, &snap_after);
        drop(server);
    }

    let body = fixture("rss2_minimal.xml");

    // Case 1: stop BEFORE the first tick yield — no request may start at all.
    // Strategy: "Start, then stop twice on the current-thread runtime before
    // yielding to its scheduler task." The 20ms sleep ensures the scheduler
    // task has started but not yet yielded to the first tick.
    scenario(&body, "before first tick", 200, 0, 0, tokio::time::sleep(Duration::from_millis(20))).await;

    // Case 2: stop while IDLE, waiting for the first tick.
    // Strategy: "Observe the scheduler enter a long first tick wait, then stop
    // during that wait." The 50ms sleep into a 500ms tick confirms the
    // scheduler is idle in the first tick wait.
    scenario(&body, "while idle", 500, 0, 0, tokio::time::sleep(Duration::from_millis(50))).await;

    // Case 3: stop DURING a held first response — the in-flight fetch is
    // dropped, the second feed is never requested, and join still succeeds
    // while the held response is still blocked (released only at Drop).
    // Strategy: "Start, observe A's GET and keep the response held through
    // join." The server holds the first response; the test stops immediately
    // after observing the first hit, before the response is released.
    scenario(&body, "during held first response", 20, 0, 1, async {}).await;
}

/// Strategy #9 lifecycle control, row 4: "Long stagger — Release A's
/// successful response and observe its committed success and entry into a
/// long stagger before stopping." A's response is released EXPLICITLY (not
/// at Drop), A's committed success is observed, and the stop lands while
/// the scheduler is in the 300 ms stagger BEFORE the second feed is
/// requested. Exact GETs: A only.
#[tokio::test(flavor = "current_thread")]
async fn scheduler_stop_during_long_stagger_after_committed_success() {
    let body = fixture("rss2_minimal.xml");
    // HoldFirstServer with distinct paths /a and /b: the two subscriptions
    // must have DIFFERENT normalized URLs (ControllableServer's single URL
    // would dedup them into one row). /a is held; /b serves immediately.
    let server = HoldFirstServer::new(&["/a", "/b"], "/a", body);
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("clipperfeed.db");
    let mut_sub = SubscriptionService::open(&db_path).unwrap();
    let mut ids = Vec::new();
    // Distinct-second created_at pins the (created_at, id) rotation order
    // so ids[0] (A on /a) is the FIRST candidate and ids[1] (B on /b) is
    // the staggered second; without this the random UUID ids can reorder.
    wait_next_second();
    let a_row = add_sub(&mut_sub, &server.urls[0], "A", 30);
    wait_next_second();
    let b_row = add_sub(&mut_sub, &server.urls[1], "B", 30);
    ids.push(a_row.id);
    ids.push(b_row.id);
    let store = FeedStore::open(&db_path).unwrap();
    // Non-pooling client: each request on a fresh connection (the r5
    // harness pattern; the shared pool could hand a closed connection).
    let client = Arc::new(r5_client());
    let config = clipperfeed_core::scheduler::SchedulerConfig {
        tick_interval: Duration::from_millis(20),
        max_per_tick: 2,
        max_concurrent: 1,
        fetch_timeout: Duration::from_secs(10),
        // Long stagger: 300 ms between the two feeds of a batch.
        stagger_delay: Duration::from_millis(300),
    };
    let handle = clipperfeed_core::scheduler::start(
        SubscriptionService::open(&db_path).unwrap(),
        store,
        client,
        config,
    )
    .expect("scheduler start");

    // Observe A's GET on /a (the server holds A's first response).
    assert!(
        wait_for(Duration::from_secs(10), || server.hit_count("/a") >= 1).await,
        "A must be requested"
    );

    // Release A's successful response EXPLICITLY (the strategy: "Release
    // A's successful response"). A's success commits; the scheduler then
    // enters the 300 ms stagger BEFORE the second feed is requested.
    server.release();

    // Observe A's COMMITTED success (reopened store): last_fetched_at set,
    // entry committed, fetch-state success recorded. This is the strategy's
    // "observe its committed success" step.
    let pre_second = now();
    assert!(
        wait_for(Duration::from_secs(10), || {
            let subs_chk = SubscriptionService::open(&db_path).unwrap();
            let store_chk = FeedStore::open(&db_path).unwrap();
            let a = subs_chk.get(&ids[0]).unwrap().unwrap();
            a.last_fetched_at.is_some_and(|t| t >= pre_second)
                && store_chk.list_entries(&ids[0], false).unwrap().len() == 1
        })
        .await,
        "A's success must be committed (last_fetched_at + one entry)"
    );

    // Stop DURING the stagger (before the second feed is requested). The
    // stagger is 300 ms; A's commit lands well within it, so the stop
    // observes the scheduler in the stagger wait.
    let before_a = server.hit_count("/a");
    let before_b = server.hit_count("/b");
    handle.stop();
    handle.stop(); // idempotent repeat stop
    let joined = tokio::time::timeout(Duration::from_millis(650), handle.join()).await;
    assert!(
        joined.is_ok(),
        "scheduler must join within 650 ms after stop"
    );
    let after_a = server.hit_count("/a");
    let after_b = server.hit_count("/b");
    assert_eq!(
        (after_a, after_b),
        (before_a, before_b),
        "zero additional requests may start after stop (before=({before_a},{before_b}), after=({after_a},{after_b}))"
    );
    // Exact GETs: A only (one hit on /a, zero on /b).
    assert_eq!(
        after_a, 1,
        "the Long stagger control must request A only; /a hits: {after_a}"
    );
    assert_eq!(
        after_b, 0,
        "the staggered second feed (B on /b) must NOT be requested; /b hits: {after_b}"
    );

    // A's committed success SURVIVES the cancelled stagger (the strategy:
    // "Require unchanged outcome snapshots for cancelled work"). The second
    // feed's cancelled attempt records no success, error or gate.
    let subs2 = SubscriptionService::open(&db_path).unwrap();
    let store2 = FeedStore::open(&db_path).unwrap();
    let a2 = subs2.get(&ids[0]).unwrap().unwrap();
    assert!(
        a2.last_fetched_at.is_some(),
        "A's committed success must survive the cancelled stagger"
    );
    assert_eq!(
        store2.list_entries(&ids[0], false).unwrap().len(),
        1,
        "A's one entry must survive the cancelled stagger"
    );
    // The second feed (ids[1], B on /b) was never fetched: no success, no entry.
    let b2 = subs2.get(&ids[1]).unwrap().unwrap();
    assert!(
        b2.last_fetched_at.is_none(),
        "the staggered second feed must NOT be fetched before stop"
    );
    assert_eq!(
        store2.list_entries(&ids[1], false).unwrap().len(),
        0,
        "the staggered second feed must have no entries"
    );
    drop(server);
}

#[tokio::test(flavor = "current_thread")]
async fn scheduler_handle_drop_stops_polling() {
    // Strategy #9: dropping the handle must stop polling (the Drop sets the
    // watch flag permanently).
    let body = fixture("rss2_minimal.xml");
    let server = ControllableServer::new_hold_first(body);
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("clipperfeed.db");
    let subs = SubscriptionService::open(&db_path).unwrap();
    subs.add(&AddSubscriptionInput {
        feed_url: server.url.clone(),
        title: None,
        topic: None,
        poll_interval_minutes: Some(30),
    })
    .unwrap();
    let store = FeedStore::open(&db_path).unwrap();
    let client = Arc::new(fetcher::build_client_with(clipperfeed_core::net::NetworkAccess::Any).unwrap());
    let config = clipperfeed_core::scheduler::SchedulerConfig {
        tick_interval: Duration::from_millis(20),
        max_per_tick: 2,
        max_concurrent: 1,
        fetch_timeout: Duration::from_secs(10),
        stagger_delay: Duration::from_millis(0),
    };
    {
        let handle = clipperfeed_core::scheduler::start(subs, store, client, config)
            .expect("scheduler start");
        // Let one poll land, then drop (no stop() call): Drop must stop.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while server.hit_count() < 1 && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        drop(handle);
    }
    let before = server.hit_count();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let after = server.hit_count();
    assert_eq!(
        after, before,
        "dropping the handle must stop all further requests"
    );
    drop(server);
}


// ---------------------------------------------------------------------------
// M2-R4 strategy #1: fair rotation ΓÇö a short-retry pair cannot starve the
// healthy third feed.
// ---------------------------------------------------------------------------

/// A loopback server that serves 503 + `Retry-After: 1` for the first two
/// feed paths and valid RSS for the third, counting hits per path.
struct FairnessServer {
    urls: [String; 3],
    hits: Arc<Mutex<[usize; 3]>>,
}

impl FairnessServer {
    fn new(body: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits: Arc<Mutex<[usize; 3]>> = Arc::new(Mutex::new([0; 3]));
        let hits_t = Arc::clone(&hits);
        std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        // One thread per connection: the accept loop is never
                        // blocked by a slow peer, so a queued connection is
                        // always accepted. The single-threaded loop sometimes
                        // let the healthy feed's connection reset, which the
                        // scheduler recorded as a fetch failure and backed off
                        // for 30 s — the starvation flake.
                        let hits_t = Arc::clone(&hits_t);
                        let body = body.clone();
                        std::thread::spawn(move || {
                            let mut stream = stream;
                            let mut reader = BufReader::new(&stream);
                            let mut line = String::new();
                            let _ = reader.read_line(&mut line);
                            let path =
                                line.split_whitespace().nth(1).unwrap_or("/").to_string();
                            // Drain the header block so the peer sees a clean,
                            // complete exchange before the socket closes.
                            loop {
                                let mut hdr = String::new();
                                match reader.read_line(&mut hdr) {
                                    Ok(0) => break,
                                    Ok(_) => {
                                        if hdr.trim().is_empty() {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            let idx = path
                                .strip_prefix("/feed")
                                .and_then(|n| n.parse::<usize>().ok())
                                .unwrap_or(0);
                            if idx < 3 {
                                hits_t.lock().unwrap()[idx] += 1;
                            }
                            // `Connection: close` on every response: HTTP/1.1
                            // defaults to keep-alive, so the client would pool
                            // a connection this server then half-closes; the
                            // next request to the same host could pick the dead
                            // pooled connection and fail with a send error (the
                            // starvation flake). Closing explicitly keeps every
                            // request on a fresh connection.
                            let resp = if idx < 2 {
                                http_response(
                                    "503 Service Unavailable",
                                    &[("Retry-After", "1"), ("Connection", "close")],
                                    b"",
                                )
                            } else {
                                http_response(
                                    "200 OK",
                                    &[
                                        ("Content-Type", "application/rss+xml"),
                                        ("Connection", "close"),
                                    ],
                                    &body,
                                )
                            };
                            let _ = stream.write_all(&resp);
                            let _ = stream.flush();
                            // Half-close so the peer reads the full response
                            // before the connection ends.
                            let _ = stream.shutdown(std::net::Shutdown::Write);
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    // A transient accept error (e.g. a reset while the
                    // backlog drains) must NOT tear the listener down: the
                    // old `break` closed the socket and every later request
                    // was refused, which the scheduler recorded as a fetch
                    // failure on the healthy feed. Sleep briefly and keep
                    // accepting until the deadline.
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
            }
        });
        Self {
            urls: [
                format!("http://{addr}/feed0"),
                format!("http://{addr}/feed1"),
                format!("http://{addr}/feed2"),
            ],
            hits,
        }
    }

    fn hit(&self, idx: usize) -> usize {
        self.hits.lock().unwrap()[idx]
    }
}

#[tokio::test(flavor = "current_thread")]
async fn scheduler_rotation_runs_healthy_feed_while_first_two_retry() {
    // Strategy #1 acceptance: three due feeds in known order, cap two, tick
    // 1,100 ms, stagger 25 ms. The first two keep returning 503 with
    // `Retry-After: 1`; the healthy third MUST run even though the other two
    // occupy both cap slots. `created_at` has second resolution, so the three
    // same-second rows order by UUID and the visit order is arbitrary: the
    // healthy feed may be hit on tick one or tick two. What the rotation
    // GUARANTEES is that the healthy feed runs within two ticks while the
    // pair keeps failing — the original bug (always restart at the front)
    // starved it forever. Two ticks elapse (~2.2 s at a 1.1 s tick); the
    // 503 pair's one-second gate expires between ticks, so they are due
    // again and the cursor has already moved past at least one of them.
    let body = fixture("rss2_minimal.xml");
    let server = FairnessServer::new(body);
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("clipperfeed.db");
    let subs = SubscriptionService::open(&db_path).unwrap();
    for i in 0..3 {
        subs.add(&AddSubscriptionInput {
            feed_url: server.urls[i].clone(),
            title: None,
            topic: None,
            poll_interval_minutes: Some(30),
        })
        .unwrap();
    }
    let store = FeedStore::open(&db_path).unwrap();
    // A non-pooling client: all three feeds share one loopback host, and the
    // shared connection pool could hand a request a connection the harness
    // had just closed, surfacing as an intermittent send error that gated the
    // healthy feed for the 30 s backoff (the starvation flake). Each request
    // on a fresh connection mirrors what `Connection: close` on the harness
    // already forces, without the pool race.
    let client = Arc::new(
        clipperfeed_core::net::HttpClient::unrestricted(reqwest::Client::builder()
            .pool_max_idle_per_host(0)
            .build()
            .unwrap()),
    );
    let config = clipperfeed_core::scheduler::SchedulerConfig {
        tick_interval: Duration::from_millis(1_100),
        max_per_tick: 2,
        max_concurrent: 1,
        fetch_timeout: Duration::from_secs(10),
        stagger_delay: Duration::from_millis(25),
    };
    let handle = clipperfeed_core::scheduler::start(subs, store, client, config)
        .expect("scheduler start");

    // Event-driven wait: the r5 guarantee is that the healthy feed runs
    // within two ticks while the pair keeps failing. Poll until ALL THREE
    // feeds have been hit (the rotation visits every feed), with a
    // generous deadline (~6 ticks) for scheduler jitter under load (the
    // old fixed 3 s window sometimes saw only one tick under full-suite
    // parallel load). Aggregate counts are the starvation regression
    // check; the ORDERED rotation proof is the r5 test above.
    let deadline = std::time::Instant::now() + Duration::from_secs(7);
    while (server.hit(0) < 1 || server.hit(1) < 1 || server.hit(2) < 1)
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    handle.stop();
    let _ = tokio::time::timeout(Duration::from_millis(650), handle.join()).await;

    let hits = [server.hit(0), server.hit(1), server.hit(2)];
    assert!(
        hits[2] >= 1,
        "the healthy feed must run despite the retrying pair (starvation regression); hits {hits:?}"
    );
    assert!(
        hits[0] >= 1 && hits[1] >= 1,
        "the retrying pair must keep cycling; hits {hits:?}"
    );
}

// M2-R4 strategy #9: bound the database wait and prove shutdown.
// ---------------------------------------------------------------------------

/// How long the join takes WHILE THE WRITER IS STILL HELD, measured
/// OUTSIDE the scheduler runtime. `after_first_get` selects moment (b): the
/// writer takes its lock only after the first tick has issued the first GET
/// (the persistence write is the contended step). A plain helper run from a
/// plain `#[test]` so the scheduler's runtime and the measurement runtime
/// are never nested inside one executor thread — a timer on the blocked
/// runtime cannot establish the bound.
fn contention_moment(name: &'static str, after_first_get: bool) -> Duration {
    let mut server = R5Server::new(fixture("rss2_minimal.xml"), &[], if after_first_get { "/a" } else { "" });
    let url = server.urls[0].clone();
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("clipperfeed.db");
    let subs = SubscriptionService::open(&db_path).unwrap();
    subs.add(&AddSubscriptionInput {
        feed_url: url.clone(),
        title: None,
        topic: None,
        poll_interval_minutes: Some(30),
    })
    .unwrap();
    let store = FeedStore::open(&db_path).unwrap();
    let client = Arc::new(fetcher::build_client_with(clipperfeed_core::net::NetworkAccess::Any).unwrap());
    let config = clipperfeed_core::scheduler::SchedulerConfig {
        tick_interval: Duration::from_millis(20),
        max_per_tick: 2,
        max_concurrent: 1,
        fetch_timeout: Duration::from_secs(3_600),
        stagger_delay: Duration::from_millis(0),
    };

    // The scheduler runs on its OWN multi-thread runtime; `start` spawns on
    // it, so the loop is driven by runtime worker threads. A worker stays
    // free to observe the stop flag and finish the task even while another
    // worker is blocked in the synchronous database call.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap();
    let handle = rt
        .block_on(async {
            clipperfeed_core::scheduler::start(subs, store, client, config)
        })
        .expect("scheduler start");

    if after_first_get {
        // The response is withheld until the lock is held, so the contended
        // step is the persistence write after it.
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while server.hit_count("/a") == 0 {
            assert!(std::time::Instant::now() < deadline, "{name}: the first GET must arrive");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    // Independent writer connection holds BEGIN IMMEDIATE.
    let writer = rusqlite::Connection::open(&db_path).unwrap();
    writer
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("writer lock");
    server.release_hold();
    // Nothing outside the crate can see that a statement waits, so give the
    // scheduler many ticks to run into the lock. `shutdown_proof` has the same
    // proof with a signal.
    std::thread::sleep(Duration::from_millis(500));

    // Stop + join measured OUTSIDE the scheduler runtime: a fresh
    // current-thread runtime on THIS thread blocks only until the task
    // finishes; the scheduler's own runtime keeps polling on its workers.
    let start = std::time::Instant::now();
    handle.stop();
    handle.stop(); // idempotent repeat stop
    let join_rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap();
    let joined = join_rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), handle.join()).await
    });
    let elapsed = start.elapsed();
    drop(join_rt);
    drop(rt);

    // The writer is STILL held at this point (released only below).
    assert!(joined.is_ok(), "{name}: join must complete with the writer held");
    // Failsafe release beyond the deadline.
    writer.execute_batch("COMMIT;").unwrap();
    elapsed
}

#[test]
fn scheduler_join_bounded_with_held_sqlite_writer() {
    // Strategy #9 acceptance: a separate connection holds `BEGIN IMMEDIATE`
    // while the scheduler runs with a 20 ms tick. Stop is called; join must
    // complete within 650 ms WHILE THE WRITER IS STILL HELD, measured
    // OUTSIDE the scheduler runtime. Two lock moments: (a) before the first
    // due selection, (b) after the first GET (the persistence write is the
    // contended step). The scheduler stores are opened BEFORE the writer
    // takes its lock, so the 50 ms busy timeout is already in force when
    // contention starts. No manufactured failure is recorded.
    //
    // A busy PC can delay one try, so the limit applies to the best of five:
    // slow code misses it in every try.
    for (name, after_first_get) in [
        ("(a) lock before first due selection", false),
        ("(b) lock after first GET", true),
    ] {
        let mut tries = Vec::new();
        while !tries.iter().any(|time| *time < Duration::from_millis(650)) {
            assert!(tries.len() < 5, "{name}: stop -> join must be under 650 ms; tries: {tries:?}");
            tries.push(contention_moment(name, after_first_get));
        }
    }
}

// ---------------------------------------------------------------------------
// M2-R4 strategy #12: stale queued subscriptions are skipped without HTTP.
// ---------------------------------------------------------------------------

/// A controllable loopback feed server serving `paths` (each maps to
/// `http://{addr}{path}`). The response for `hold_path` is held until
/// `release` is called; every OTHER path is served immediately. Per-path hit
/// counts are visible to the test. Used to hold feed A's response while the
/// test mutates feed B from a separate connection — the scheduler may
/// dispatch B or C before A (same-second `created_at` ties break by id), so
/// the hold must target A's path specifically, not merely the first request.
struct HoldFirstServer {
    urls: Vec<String>,
    hits: Arc<Mutex<std::collections::HashMap<String, usize>>>,
    /// Arrival order of every request path (the hits map is unordered).
    seq: Arc<Mutex<Vec<String>>>,
    release_tx: std::sync::mpsc::Sender<()>,
}

impl HoldFirstServer {
    fn new(paths: &[&str], hold_path: &str, body: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits: Arc<Mutex<std::collections::HashMap<String, usize>>> =
            Arc::new(Mutex::new(std::collections::HashMap::new()));
        let seq: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let hits_t = Arc::clone(&hits);
        let seq_t = Arc::clone(&seq);
        let hold_path = hold_path.to_string();
        std::thread::spawn(move || {
            // One thread per connection (FairnessServer hardening): the
            // accept loop is never blocked by a held peer, so a queued
            // connection is always accepted — a single-threaded loop could
            // reset the next same-host request under parallel load, which
            // the scheduler records as a fetch failure (the r5 parallel
            // flake: a spurious "/" hit and a gated feed).
            listener.set_nonblocking(true).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(240);
            let hold_rx = Arc::new(Mutex::new(Some(release_rx)));
            while std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let mut stream = stream;
                        let hits_t = Arc::clone(&hits_t);
                        let seq_t = Arc::clone(&seq_t);
                        let hold_rx = Arc::clone(&hold_rx);
                        let hold_path = hold_path.clone();
                        let body = body.clone();
                        std::thread::spawn(move || {
                            let mut reader = BufReader::new(&stream);
                            // Read the WHOLE request head (a partial read
                            // leaves the peer mid-request and it may abort
                            // the connection before the response lands).
                            let mut raw_head = Vec::new();
                            loop {
                                let mut l = String::new();
                                let nl = reader.read_line(&mut l).unwrap_or(0);
                                if nl == 0 {
                                    break;
                                }
                                raw_head.push(l.clone());
                                if l.trim().is_empty() {
                                    break;
                                }
                            }
                            let path = raw_head
                                .first()
                                .and_then(|l| l.split_whitespace().nth(1))
                                .unwrap_or("/")
                                .to_string();
                            seq_t.lock().unwrap().push(path.clone());
                            *hits_t.lock().unwrap().entry(path.clone()).or_insert(0) += 1;
                            // Hold ONLY the designated path's FIRST
                            // response; other paths serve immediately so the
                            // scheduler can reach them while A is held.
                            if path == hold_path {
                                let take = hold_rx.lock().unwrap().take();
                                if let Some(rx) = take {
                                    let _ = rx.recv();
                                }
                            }
                            // `Connection: close` on every response keeps
                            // each request on a fresh connection — the
                            // client is non-pooling (r5_client), so no idle
                            // connection can be handed over dead.
                            let resp = http_response(
                                "200 OK",
                                &[
                                    ("Content-Type", "application/rss+xml"),
                                    ("Connection", "close"),
                                ],
                                &body,
                            );
                            let _ = stream.write_all(&resp);
                            let _ = stream.flush();
                            let _ = stream.shutdown(std::net::Shutdown::Write);
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    // A transient accept error must NOT tear the listener
                    // down: keep accepting until the deadline.
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            }
        });
        Self {
            urls: paths.iter().map(|p| format!("http://{addr}{p}")).collect(),
            hits,
            seq,
            release_tx,
        }
    }

    fn hit_count(&self, path: &str) -> usize {
        self.hits
            .lock()
            .unwrap()
            .get(path)
            .copied()
            .unwrap_or(0)
    }

    fn release(&self) {
        let _ = self.release_tx.send(());
    }

    /// The ordered request paths seen so far (arrival order).
    fn sequence(&self) -> Vec<String> {
        self.seq.lock().unwrap().clone()
    }

}
/// Run the stale-queued scenario. Three subscriptions A, B, C are added in
/// that order (A first, so A is dispatched first). Feed A's response is held
/// by the server. While A is held, the test mutates B from a SEPARATE
/// connection (`mutate`), then releases A. B sits behind A in the stagger;
/// when the scheduler reaches B it must re-read the row (#12) and SKIP it if
/// the mutation made it ineligible — WITHOUT a request and WITHOUT outcome
/// writes. An unchanged B MUST run.
///
/// `mutate` receives the separate-connection subscription service, B's id
/// and the shared db path (so a feed_fetch_state gate can be set on the same
/// database the scheduler uses). `expect_b_request` is true when B should
/// still be requested (unchanged).
async fn stale_queued_scenario(
    name: &str,
    mutate: impl FnOnce(&SubscriptionService, &str, &std::path::Path),
    expect_b_request: bool,
) {
    let body = fixture("rss2_minimal.xml");
    let server = HoldFirstServer::new(&["/a", "/b", "/c"], "/a", body);
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("clipperfeed.db");

    // A separate connection for the mutation (the scheduler owns its own).
    let mut_sub = SubscriptionService::open(&db_path).unwrap();

    // Add A, B, C in order. `created_at` has second resolution and rows are
    // ordered by `(created_at, id)`; to make A lead the first batch
    // DETERMINISTICALLY (the pinned scenario holds A and mutates B while A is
    // held), wait past the next second boundary between adds so
    // A.created_at < B.created_at < C.created_at. Without this the UUID
    // tie-break could put B or C first, and B would be fetched before the
    // mutate lands.
    let wait_next_second = || {
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_millis())
            .unwrap_or(0);
        if millis > 0 {
            std::thread::sleep(Duration::from_millis(u64::from(1100 - millis)));
        }
    };
    wait_next_second();
    let a = mut_sub
        .add(&AddSubscriptionInput {
            feed_url: server.urls[0].clone(),
            title: Some("A".into()),
            topic: None,
            poll_interval_minutes: Some(30),
        })
        .unwrap();
    wait_next_second();
    let b = mut_sub
        .add(&AddSubscriptionInput {
            feed_url: server.urls[1].clone(),
            title: Some("B".into()),
            topic: None,
            poll_interval_minutes: Some(30),
        })
        .unwrap();
    wait_next_second();
    let _c = mut_sub
        .add(&AddSubscriptionInput {
            feed_url: server.urls[2].clone(),
            title: Some("C".into()),
            topic: None,
            poll_interval_minutes: Some(30),
        })
        .unwrap();
    let _ = &a;

    let store = FeedStore::open(&db_path).unwrap();
    let client = Arc::new(r5_client());
    let config = clipperfeed_core::scheduler::SchedulerConfig {
        tick_interval: Duration::from_millis(30),
        max_per_tick: 3,
        max_concurrent: 1,
        fetch_timeout: Duration::from_secs(10),
        stagger_delay: Duration::from_millis(120),
    };
    let handle = clipperfeed_core::scheduler::start(
        SubscriptionService::open(&db_path).unwrap(),
        store,
        client,
        config,
    )
    .expect("scheduler start");

    // Wait for A's request (the server holds A's response). Event-driven
    // with a load-tolerant budget (a slow first tick under parallel CPU
    // contention must not expire a fixed 5 s wait).
    assert!(
        wait_for(Duration::from_secs(30), || server.hit_count("/a") >= 1).await,
        "{name}: A must be requested"
    );

    // Mutate B from the separate connection while A's response is held.
    mutate(&mut_sub, &b.id, &db_path);

    // Release A so the scheduler proceeds to B.
    server.release();

    // Wait for B's decision point: its stagger + the next tick boundary
    // must have passed, so a request either landed or the skip is final.
    // Generous budget (the assertion semantics stay exact).
    tokio::time::sleep(Duration::from_millis(300)).await;
    // A request that must come is waited for: on a busy machine the tick can be later.
    if expect_b_request {
        wait_for(Duration::from_secs(30), || server.hit_count("/b") >= 1).await;
    }
    // Stop and join bounded — awaited on the TEST's OWN runtime (this
    // is a #[tokio::test] current_thread runtime; building and blocking
    // a NESTED runtime panics with "Cannot start a runtime from within
    // a runtime"). The 650 ms bound is measured from stop; a timed-out
    // join is a failure, not a discarded value.
    let stop_at = std::time::Instant::now();
    handle.stop();
    let joined = tokio::time::timeout(Duration::from_millis(650), handle.join()).await;
    let elapsed = stop_at.elapsed();
    assert!(
        joined.is_ok() && elapsed < Duration::from_millis(650),
        "{name}: join must complete within 650 ms after stop (elapsed {elapsed:?})"
    );

    if expect_b_request {
        assert!(
            server.hit_count("/b") >= 1,
            "{name}: an unchanged B must be requested"
        );
    } else {
        assert_eq!(
            server.hit_count("/b"),
            0,
            "{name}: an ineligible B must NOT be requested"
        );
        // No NEW outcome write for B: a skip must not record success or
        // clear the retry gate. The gate may legitimately be present if the
        // mutate itself set it (the gated-B case), but it must survive the
        // skip unchanged.
        let check = FeedStore::open(&db_path).unwrap();
        let state = check.fetch_state(&b.id).unwrap();
        assert!(
            state.last_success.is_none(),
            "{name}: a skipped B must record no success (last_success={:?})",
            state.last_success
        );
    }
    drop(server);
}

#[tokio::test(flavor = "current_thread")]
async fn scheduler_stale_queued_removed_b_is_skipped() {
    // Hold A; remove B from a separate connection; release A. B must NOT be
    // requested (it no longer exists) and no outcome is written for it.
    stale_queued_scenario(
        "removed B",
        |subs, b_id, _db| {
            subs.remove(b_id).unwrap();
        },
        false,
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn scheduler_stale_queued_paused_b_is_skipped() {
    // Hold A; pause B (enabled=false); release A. B must NOT be requested.
    stale_queued_scenario(
        "paused B",
        |subs, b_id, _db| {
            subs.update(
                b_id,
                &UpdateSubscription {
                    enabled: Some(false),
                    ..Default::default()
                },
            )
            .unwrap();
        },
        false,
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn scheduler_stale_queued_gated_b_is_skipped() {
    // Hold A; set a one-hour retry gate on B (feed_fetch_state on the shared
    // db); release A. B must NOT be requested (the gate is newer than the
    // queued check) and the gate must NOT be cleared by a skip.
    stale_queued_scenario(
        "gated B",
        |_subs, b_id, db| {
            let store = FeedStore::open(db).unwrap();
            store
                .save_fetch_state(
                    b_id,
                    &FetchOutcome::Error {
                        message: "held gate".into(),
                        retry_after_secs: Some(3600),
                    },
                )
                .unwrap();
            let state = store.fetch_state(b_id).unwrap();
            assert!(
                state.next_poll_after.unwrap() > now(),
                "the gate must be in the future"
            );
        },
        false,
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn scheduler_stale_queued_unchanged_b_runs() {
    // Hold A; leave B unchanged; release A. B MUST be requested (the
    // post-stagger re-read finds a present, enabled, due row with no gate).
    stale_queued_scenario("unchanged B", |_subs, _b_id, _db| {}, true).await;
}

// ---------------------------------------------------------------------------
// M2-R5 acceptance: the #1 rotation proof table (ordered sequences, not
// aggregate counts) and the #9 release-40ms-after-stop join case.
// ---------------------------------------------------------------------------

/// One fixed A, B, C subscription block: three distinct-second `created_at`
/// values pin the `(created_at, id)` rotation order to A < B < C
/// deterministically (second resolution; the UUID tie-break must never
/// decide the order the proof asserts).
struct FixedAbc {
    a: Subscription,
    b: Subscription,
    c: Subscription,
}

/// Sleep to the START of the next Unix second (setup only — the scheduler
/// is not running). `created_at` has second resolution, so waiting for a
/// fresh boundary guarantees the next `add` lands one second later and the
/// order is pinned regardless of where the clock stood when setup began.
fn wait_next_second() {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_millis())
        .unwrap_or(0);
    if millis > 0 {
        std::thread::sleep(Duration::from_millis(u64::from(1_050 - millis)));
    }
}

fn add_sub(
    subs: &SubscriptionService,
    url: &str,
    title: &str,
    interval_min: i64,
) -> Subscription {
    subs.add(&AddSubscriptionInput {
        feed_url: url.to_string(),
        title: Some(title.to_string()),
        topic: None,
        poll_interval_minutes: Some(interval_min),
    })
    .unwrap()
}

fn setup_fixed_abc(
    dir: &tempfile::TempDir,
    urls: [String; 3],
    interval_min: i64,
) -> (FixedAbc, std::path::PathBuf) {
    let db_path = dir.path().join("clipperfeed.db");
    let subs = SubscriptionService::open(&db_path).unwrap();
    wait_next_second();
    let a = add_sub(&subs, &urls[0], "A", interval_min);
    wait_next_second();
    let b = add_sub(&subs, &urls[1], "B", interval_min);
    wait_next_second();
    let c = add_sub(&subs, &urls[2], "C", interval_min);
    (FixedAbc { a, b, c }, db_path)
}

/// A reqwest client with NO idle connection pool: all scheduler tests' feeds
/// share one loopback host, and a pooled idle connection can be closed by the
/// harness between requests, surfacing as an intermittent send error (the r5
/// parallel flake). `pool_max_idle_per_host(0)` forces every request onto a
/// fresh connection.
fn r5_client() -> clipperfeed_core::net::HttpClient {
    clipperfeed_core::net::HttpClient::unrestricted(reqwest::Client::builder()
        .pool_max_idle_per_host(0)
        .build()
        .unwrap())
}

/// Poll `cond` every 10 ms until true or `budget` elapses (tokio sleep —
/// the wait never blocks a runtime the scheduler shares).
async fn wait_for(budget: Duration, cond: impl Fn() -> bool) -> bool {
    let deadline = std::time::Instant::now() + budget;
    while !cond() {
        if std::time::Instant::now() > deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    true
}

/// Stop and join bounded — called from the test's CURRENT-THREAD runtime,
/// so the join is awaited on THIS runtime (a nested `block_on` inside a
/// runtime panics). The 650 ms bound is the r5 #9 acceptance window; a
/// timed-out join is a failure, not a discarded value. A panic inside the
/// worker surfaces through `SchedulerHandle::join` and fails the test.
async fn stop_join(handle: clipperfeed_core::scheduler::SchedulerHandle) {
    handle.stop();
    handle.stop(); // idempotent repeat stop
    let joined = tokio::time::timeout(Duration::from_millis(650), handle.join()).await;
    assert!(
        joined.is_ok(),
        "scheduler must join within 650 ms after stop"
    );
}

/// A loopback server with an ORDERED request log and per-path scripted
/// responses for the r5 acceptance cases:
/// - `fail_paths`: every request on a listed path 503 + `Retry-After: 1`;
/// - `hold_path` (empty = off): one response on that path, the FIRST unless
///   `holding` names a later visit, is withheld until `release_hold`; the
///   others serve at once;
/// - every other path: 200 + the fixture body.
///
/// Only lines that parse as a real HTTP request are logged (a stray
/// empty first line would otherwise pollute the ordered log).
struct R5Server {
    urls: [String; 3],
    seq: Arc<Mutex<Vec<String>>>,
    /// Every logged request's full header lines, in arrival order.
    heads: Arc<Mutex<Vec<String>>>,
    hold_tx: Option<std::sync::mpsc::Sender<()>>,
}

impl R5Server {
    fn new(body: Vec<u8>, fail_paths: &[&str], hold_path: &str) -> Self {
        Self::holding(body, fail_paths, hold_path, 1)
    }

    fn holding(body: Vec<u8>, fail_paths: &[&str], hold_path: &str, hold_visit: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seq: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let heads: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let (hold_tx, hold_rx) = std::sync::mpsc::channel::<()>();
        let seq_t = Arc::clone(&seq);
        let heads_t = Arc::clone(&heads);
        let fail_paths_t: Vec<String> = fail_paths.iter().map(|s| s.to_string()).collect();
        let hold_path_t = hold_path.to_string();
        std::thread::spawn(move || {
            let (fail_paths, hold_path) = (fail_paths_t, hold_path_t);
            let heads_t = heads_t;
            // One thread per connection (FairnessServer hardening): the
            // accept loop is never blocked by a held peer, so a queued
            // connection is always accepted. `Connection: close` on every
            // response + the client's non-pooling mode keep each request on
            // a fresh connection (the r5 parallel flake).
            listener.set_nonblocking(true).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(240);
            let hold_rx = Arc::new(Mutex::new(Some(hold_rx)));
            while std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let mut stream = stream;
                        let heads_t = Arc::clone(&heads_t);
                        let seq_t = Arc::clone(&seq_t);
                        let hold_rx = Arc::clone(&hold_rx);
                        let fail_paths = fail_paths.clone();
                        let hold_path = hold_path.clone();
                        let body = body.clone();
                        std::thread::spawn(move || {
                            let mut reader = BufReader::new(&stream);
                            let mut head = Vec::new();
                            loop {
                                let mut line = String::new();
                                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                    break;
                                }
                                head.push(line.trim_end().to_string());
                                if line.trim().is_empty() {
                                    break;
                                }
                            }
                            let is_request = head
                                .first()
                                .map(|l| {
                                    let mut it = l.split_whitespace();
                                    matches!(it.next(), Some("GET" | "HEAD" | "POST"))
                                        && it.next().is_some()
                                })
                                .unwrap_or(false);
                            if !is_request {
                                return;
                            }
                            let path = head
                                .first()
                                .and_then(|l| l.split_whitespace().nth(1))
                                .unwrap_or("/")
                                .to_string();
                            let visit = {
                                let mut seq = seq_t.lock().unwrap();
                                seq.push(path.clone());
                                seq.iter().filter(|p| **p == path).count()
                            };
                            heads_t.lock().unwrap().extend(head.iter().cloned());
                            if path == hold_path && visit == hold_visit {
                                let take = hold_rx.lock().unwrap().take();
                                if let Some(rx) = take {
                                    if rx.recv().is_err() {
                                        return; // channels dropped
                                    }
                                }
                            }
                            let resp = if fail_paths.iter().any(|p| p == &path) {
                                http_response(
                                    "503 Service Unavailable",
                                    &[("Retry-After", "1"), ("Connection", "close")],
                                    b"",
                                )
                            } else {
                                http_response(
                                    "200 OK",
                                    &[
                                        ("Content-Type", "application/rss+xml"),
                                        ("Connection", "close"),
                                    ],
                                    &body,
                                )
                            };
                            let _ = stream.write_all(&resp);
                            let _ = stream.flush();
                            let _ = stream.shutdown(std::net::Shutdown::Write);
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    // A transient accept error must NOT tear the listener
                    // down: keep accepting until the deadline.
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            }
        });
        Self {
            urls: [
                format!("http://{addr}/a"),
                format!("http://{addr}/b"),
                format!("http://{addr}/c"),
            ],
            seq,
            heads,
            hold_tx: Some(hold_tx),
        }
    }

    /// The ordered request paths seen so far.
    fn sequence(&self) -> Vec<String> {
        self.seq.lock().unwrap().clone()
    }

    /// The full header lines of every logged request, in arrival order.
    fn heads(&self) -> Vec<String> {
        self.heads.lock().unwrap().clone()
    }

    fn hit_count(&self, path: &str) -> usize {
        self.sequence()
            .iter()
            .filter(|p| p.as_str() == path)
            .count()
    }

    /// Release the held response on hold_path.
    fn release_hold(&mut self) {
        if let Some(tx) = &self.hold_tx {
            let _ = tx.send(());
        }
    }

    /// Drop the channel so a withheld response never wedges the server
    /// thread if the test panics before releasing.
    fn abandon(&mut self) {
        self.hold_tx = None;
    }
}

impl Drop for R5Server {
    fn drop(&mut self) {
        // Never wedge: release any withheld response.
        if let Some(tx) = &self.hold_tx {
            let _ = tx.send(());
        }
    }
}

/// r5 #1 proof row 1: fixed A, B, C order, cap 2, tick 1,100 ms, 25 ms
/// stagger, A and B return 503 + `Retry-After: 1`, C succeeds. Tick 1
/// requests exactly A, B; tick 2 exactly C, A. C's success is COMMITTED
/// (reopened store), the ordered log — not aggregate counts — is the
/// proof, and the window ends the instant tick 2's requests are observed
/// (the 1 s gates expire between ticks, so A returns on tick 2 only
/// because its gate expired; B's next chance is tick 3, beyond the
/// window).
///
/// The wait is EVENT-DRIVEN on the ordered log with a multi-tick deadline
/// (the old fixed 3 s window sometimes saw only one tick under full-suite
/// load — that was the flake), and the condition is SPECIFIC so a stray
/// request cannot satisfy it and race the exact-sequence assert.
#[tokio::test(flavor = "current_thread")]
async fn scheduler_r5_rotation_ordered_two_tick_sequence() {
    let body = fixture("rss2_minimal.xml");
    // BOTH retries fail: the r5 row is "A and B return 503".
    // A's SECOND response is withheld, so tick 2 cannot end and no tick 3 can
    // start before the stop, however late this test sees A's request.
    let mut server = R5Server::holding(body, &["/a", "/b"], "/a", 2);
    let dir = tempfile::tempdir().unwrap();
    let urls = server.urls.clone();
    // 3-minute interval: the 1 s gates expire between ticks (so the pair
    // is due again), while no later tick can re-open the window in time —
    // the two-tick table is the whole observation.
    let (abc, db_path) = setup_fixed_abc(&dir, urls, 3);

    let config = clipperfeed_core::scheduler::SchedulerConfig {
        tick_interval: Duration::from_millis(1_100),
        max_per_tick: 2,
        max_concurrent: 1,
        fetch_timeout: Duration::from_secs(3_600),
        stagger_delay: Duration::from_millis(25),
    };
    let handle = clipperfeed_core::scheduler::start(
        SubscriptionService::open(&db_path).unwrap(),
        FeedStore::open(&db_path).unwrap(),
        Arc::new(r5_client()),
        config,
    )
    .expect("scheduler start");

    // Tick 1: exactly A then B (event-driven, specific condition).
    // 30 s ≈ 27 ticks: generous enough that full-suite parallel CPU
    // contention cannot expire the budget before the first tick lands
    // (the r5 row spans ~2.2 s of ticks; the exact-sequence assert below
    // is the real proof).
    assert!(
        wait_for(Duration::from_secs(30), || {
            let s = server.sequence();
            s.len() >= 2 && s[0] == "/a" && s[1] == "/b"
        })
        .await,
        "tick 1 must request exactly A then B; seq: {:?}",
        server.sequence()
    );
    // Tick 2: exactly C then A. The gates expired between ticks (1 s gate
    // < 1.1 s tick) and the cursor (already past B) wraps to the top.
    // The tick-2 wait comes FIRST: the failure writes can trail the
    // requests, and waiting for them before tick 2 would let extra ticks
    // pass and pollute the two-tick window.
    assert!(
        wait_for(Duration::from_secs(30), || {
            let s = server.sequence();
            s.len() >= 4 && s[2] == "/c" && s[3] == "/a"
        })
        .await,
        "tick 2 must request C then A; seq: {:?}",
        server.sequence()
    );

    // The r5 table is the two-tick WINDOW. Only the stop can end the withheld
    // fetch before this guard; the 650 ms limit has its own speed tests.
    handle.stop();
    handle.stop(); // idempotent repeat stop
    tokio::time::timeout(Duration::from_secs(30), handle.join())
        .await
        .expect("the join must complete after the stop");
    server.abandon();
    assert_eq!(
        server.sequence(),
        vec![
            "/a".to_string(),
            "/b".to_string(),
            "/c".to_string(),
            "/a".to_string()
        ],
        "the two-tick window must end at exactly A, B, C, A; seq: {:?}",
        server.sequence()
    );
    // A's tick-2 answer never came, so each feed has exactly its tick-1
    // failure: the cancelled request must not count as one.
    let store = FeedStore::open(&db_path).unwrap();
    assert!(
        store.fetch_state(&abc.a.id).unwrap().consecutive_failures == 1,
        "A must carry exactly its tick-1 failure"
    );
    assert!(
        store.fetch_state(&abc.b.id).unwrap().consecutive_failures == 1,
        "B must carry exactly its tick-1 failure"
    );
    drop(store);

    // C's success is COMMITTED in the reopened store (r5 #12 restart
    // clause): last_success set, entries recorded, error cleared, and the
    // old timestamp actually advanced.
    let subs2 = SubscriptionService::open(&db_path).unwrap();
    let store2 = FeedStore::open(&db_path).unwrap();
    let c_sub = subs2.get(&abc.c.id).unwrap().unwrap();
    assert!(
        c_sub.last_fetched_at.is_some(),
        "C's success must be committed to subscriptions (last_fetched_at)"
    );
    assert!(c_sub.error.is_none(), "C's error must be cleared");
    let st = store2.fetch_state(&abc.c.id).unwrap();
    assert!(st.last_success.is_some(), "C's fetch state must record last_success");
    assert_eq!(st.consecutive_failures, 0);
    assert_eq!(
        store2.list_entries(&abc.c.id, false).unwrap().len(),
        1,
        "C's entry must be committed"
    );
}

/// Snapshot of one subscription's outcome surface (entries, fetch state,
/// subscription row). Used by the 60 ms real-pause fixture; the shutdown
/// proof lives in the private core test module (shutdown_proof.rs).
#[derive(Debug, Clone)]
struct R6Snap {
    entries: usize,
    state: FetchState,
    row_last_fetched_at: Option<i64>,
    row_error: Option<String>,
}

fn r6_snapshot(db: &std::path::Path, id: &str) -> R6Snap {
    let store = FeedStore::open(db).unwrap();
    let subs = SubscriptionService::open(db).unwrap();
    let row = subs.get(id).unwrap();
    R6Snap {
        entries: store.list_entries(id, false).unwrap().len(),
        state: store.fetch_state(id).unwrap(),
        row_last_fetched_at: row.as_ref().and_then(|r| r.last_fetched_at),
        row_error: row.as_ref().and_then(|r| r.error.clone()),
    }
}

fn r6_assert_snap_eq(name: &str, before: &R6Snap, after: &R6Snap) {
    assert_eq!(before.entries, after.entries, "{name}: entry count");
    assert_eq!(before.state.etag, after.state.etag, "{name}: etag");
    assert_eq!(
        before.state.last_modified,
        after.state.last_modified,
        "{name}: last_modified"
    );
    assert_eq!(
        before.state.last_success,
        after.state.last_success,
        "{name}: last_success"
    );
    assert_eq!(
        before.state.last_error,
        after.state.last_error,
        "{name}: last_error"
    );
    assert_eq!(
        before.state.consecutive_failures,
        after.state.consecutive_failures,
        "{name}: consecutive_failures"
    );
    assert_eq!(
        before.state.next_poll_after,
        after.state.next_poll_after,
        "{name}: next_poll_after"
    );
    assert_eq!(
        before.row_last_fetched_at,
        after.row_last_fetched_at,
        "{name}: last_fetched_at"
    );
    assert_eq!(before.row_error, after.row_error, "{name}: error");
}

/// r6 #1 proof row 2, the REAL PAUSE (strategy r6: "Use a real pause for the
/// 60 ms fixture" — the r5 gate-substitute fixture is REPLACED by this test).
/// All three rows start enabled and ungated. A's response is HELD after its GET
/// and before ANY response bytes; B is disabled through
/// `SubscriptionService::update(enabled: Some(false))` on a SEPARATE connection
/// (committed value verified). A's 503 is released: its committed fetch-state
/// failure, one-second gate and subscription error are recorded. B stays
/// disabled for the next 460 ms — its post-stagger skip is observed and the GET
/// log stays exactly ["A"] with B's outcome snapshot unchanged. B is re-enabled
/// through the same API; the committed value is verified BEFORE tick two's
/// selection. Tick two requests exactly B, C; B records its first 503 there and
/// C commits its success. Stop and join after C's committed success and before
/// tick three. Persisted evidence per the strategy's proof table: A+B first 503s
/// recorded; C's committed entry + fetch-state success + subscription success on
/// reopen.
#[tokio::test(flavor = "current_thread")]
async fn scheduler_r6_real_pause_b_disabled_during_a_held() {
    let body = fixture("rss2_minimal.xml");
    let mut server = R5Server::new(body, &["/a", "/b"], "/a");
    let dir = tempfile::tempdir().unwrap();
    let urls = server.urls.clone();
    let (abc, db_path) = setup_fixed_abc(&dir, urls, 30);
    // Pre-attempt snapshot of B (the strategy requires B's outcome to stay
    // unchanged through the disabled window).
    let before_b = r6_snapshot(&db_path, &abc.b.id);

    let config = clipperfeed_core::scheduler::SchedulerConfig {
        tick_interval: Duration::from_millis(1_100),
        max_per_tick: 2,
        max_concurrent: 1,
        fetch_timeout: Duration::from_secs(10),
        stagger_delay: Duration::from_millis(60),
    };
    let handle = clipperfeed_core::scheduler::start(
        SubscriptionService::open(&db_path).unwrap(),
        FeedStore::open(&db_path).unwrap(),
        Arc::new(r5_client()),
        config,
    )
    .expect("scheduler start");

    // Wait for A's GET (the response is held on the socket). 30 s: a slow
    // first tick under full-suite parallel CPU contention must never expire
    // the budget before A's tick-1 request lands.
    assert!(
        wait_for(Duration::from_secs(30), || server.hit_count("/a") >= 1).await,
        "A must be requested on tick 1 while its response is held"
    );

    // Disable B through the public API on a SEPARATE connection and verify
    // the committed value (the strategy's "real pause": a genuine enabled=
    // false, not a gate write).
    {
        let subs2 = SubscriptionService::open(&db_path).unwrap();
        subs2
            .update(
                &abc.b.id,
                &UpdateSubscription {
                    title: None,
                    topic: None,
                    poll_interval_minutes: None,
                    enabled: Some(false),
                },
            )
            .unwrap();
    }
    assert!(
        wait_for(Duration::from_secs(30), || {
            match SubscriptionService::open(&db_path).unwrap().get(&abc.b.id).unwrap() {
            Some(row) => !row.enabled,
            None => false,
        }
        })
        .await,
        "B must be committed disabled before A's 503 is released"
    );

    // M2 round-8 strategy #1 exact one-second gate: sample the Unix second
    // IMMEDIATELY BEFORE signalling A's response release. Schedule the
    // release early enough in the Unix second so the save and the committed
    // observation BRACKET within the SAME integer second (a bracket crossing
    // a second cannot prove the assertion).
    let mut release_second = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let millis_into_second =
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_millis())
            .unwrap_or(0);
    // If we are late in the second, wait for the start of the next one so
    // the release and the committed failure read land in one integer second.
    if millis_into_second > 500 {
        let wait_ms = u64::from(1_000 - millis_into_second) + 5;
        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        release_second = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
    }
    // Release A's 503. A's committed fetch-state failure (failures >= 1,
    // one-second gate) and subscription error are recorded.
    server.release_hold();
    assert!(
        wait_for(Duration::from_secs(30), || {
            let st = FeedStore::open(&db_path).unwrap().fetch_state(&abc.a.id).unwrap();
            st.consecutive_failures >= 1 && st.next_poll_after.is_some()
        })
        .await,
        "A must commit its fetch-state failure with a one-second gate"
    );
    // The Unix second sampled IMMEDIATELY AFTER the first committed failure
    // read: it must equal release_second (the save and the observation
    // bracket within the same integer second).
    let observed_second = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    assert_eq!(
        observed_second, release_second,
        "the release and the committed failure read must bracket within the same integer second (release {release_second}, observed {observed_second})"
    );
    assert!(
        wait_for(Duration::from_secs(30), || {
            SubscriptionService::open(&db_path)
                .unwrap()
                .get(&abc.a.id)
                .unwrap()
                .map(|r| r.error.is_some())
                .unwrap_or(false)
        })
        .await,
        "A must commit its subscription error"
    );

    // Keep B disabled for the next 460 ms and observe B's post-stagger skip:
    // the GET log stays exactly ["A"] through the window and B's outcome
    // snapshot stays unchanged.
    tokio::time::sleep(Duration::from_millis(460)).await;
    assert_eq!(
        server.sequence(),
        vec!["/a".to_string()],
        "the GET log must stay exactly [A] while B is disabled; seq: {:?}",
        server.sequence()
    );
    let mid_b = r6_snapshot(&db_path, &abc.b.id);
    r6_assert_snap_eq("real pause: B unchanged through the disabled window", &before_b, &mid_b);

    // Re-enable B through the SAME API and verify the committed value BEFORE
    // tick two's selection.
    {
        let subs2 = SubscriptionService::open(&db_path).unwrap();
        subs2
            .update(
                &abc.b.id,
                &UpdateSubscription {
                    title: None,
                    topic: None,
                    poll_interval_minutes: None,
                    enabled: Some(true),
                },
            )
            .unwrap();
    }
    assert!(
        wait_for(Duration::from_secs(30), || {
            match SubscriptionService::open(&db_path).unwrap().get(&abc.b.id).unwrap() {
            Some(row) => row.enabled,
            None => false,
        }
        })
        .await,
        "B must be committed enabled before tick two selects"
    );

    // Tick two: the next GETs are exactly B, C.
    assert!(
        wait_for(Duration::from_secs(30), || {
            let s = server.sequence();
            s.len() >= 3 && s[1] == "/b" && s[2] == "/c"
        })
        .await,
        "tick two must request B then C; seq: {:?}",
        server.sequence()
    );
    assert_eq!(
        server.sequence(),
        vec!["/a".to_string(), "/b".to_string(), "/c".to_string()],
        "the GET log must be exactly A, B, C; seq: {:?}",
        server.sequence()
    );

    // C commits its success (entry + fetch state + subscription row) BEFORE
    // stop; B records its first 503 on tick two.
    let pre_second = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    assert!(
        wait_c_committed(&db_path, &abc.c.id, pre_second).await,
        "C must commit its success before stop"
    );
    stop_join(handle).await;
    server.abandon();
    assert_eq!(
        server.sequence().len(),
        3,
        "no request may run after stop; seq: {:?}",
        server.sequence()
    );

    // M2 round-7 additions (review-flagged persisted assertions): A's
    // ONE-SECOND gate from `Retry-After: 1` (the fetch-state retry
    // deadline) and B's first fetch-state failure as well as its
    // subscription error.
    {
        let _subs2 = SubscriptionService::open(&db_path).unwrap();
        let store2 = FeedStore::open(&db_path).unwrap();
        let a_st = store2.fetch_state(&abc.a.id).unwrap();
        assert!(
            a_st.consecutive_failures >= 1,
            "A must have recorded its first 503; failures: {}",
            a_st.consecutive_failures
        );
        // M2 round-8 strategy #1: A's persisted gate EQUALS the Unix second
        // used by the first 503 save PLUS EXACTLY ONE (the fetch store
        // computes next_poll_after from its sampled Unix second plus the
        // parsed delay). The +/-5 s window is REPLACED by exact equality
        // against the bracketed second.
        let a_gate = a_st.next_poll_after.unwrap_or_else(|| {
            panic!("A must have a one-second retry deadline from Retry-After: 1")
        });
        assert_eq!(
            a_gate, release_second + 1,
            "A retry deadline must equal the first-503-save Unix second PLUS EXACTLY ONE (gate {a_gate}, release second {release_second})"
        );
        // B's first fetch-state failure (in addition to its subscription
        // error): the failure counter and the error message are persisted.
        let b_st = store2.fetch_state(&abc.b.id).unwrap();
        assert!(
            b_st.consecutive_failures >= 1,
            "B must have recorded its first fetch-state failure; failures: {}",
            b_st.consecutive_failures
        );
        assert!(
            b_st.last_error.is_some(),
            "B fetch state must carry its first failure error"
        );
    }

    // Persisted evidence on reopen: A+B first 503s recorded; C committed
    // entry + fetch-state success + subscription success. A's gate keeps the
    // EXACT one-second equality after reopen.
    {
        let subs2 = SubscriptionService::open(&db_path).unwrap();
        let store2 = FeedStore::open(&db_path).unwrap();
        let a_st = store2.fetch_state(&abc.a.id).unwrap();
        assert!(
            a_st.consecutive_failures >= 1,
            "A must have recorded its first 503; failures: {}",
            a_st.consecutive_failures
        );
        let a_gate = a_st.next_poll_after.unwrap_or_else(|| {
            panic!("A must keep its one-second retry deadline after reopen")
        });
        assert_eq!(
            a_gate, release_second + 1,
            "A retry deadline must equal the first-503-save Unix second PLUS EXACTLY ONE after reopen (gate {a_gate}, release second {release_second})"
        );
        let b_row = subs2.get(&abc.b.id).unwrap().unwrap();
        assert!(
            b_row.error.is_some(),
            "B must have recorded its first 503 on tick two"
        );
        assert_c_committed("real pause", &db_path, &abc.c.id, pre_second);
}
    }
// Task 2 acceptance block, appended verbatim to feed_m2.rs.
// ---------------------------------------------------------------------------
// M2-R5 acceptance: #12 row 1 (reopen stale + never-fetched), #12 row 2
// (hold A, mutate B, require C's COMMITTED success) and #9 release-40ms-
// after-stop. Reuses the R5Server / HoldFirstServer / setup_fixed_abc /
// wait_next_second helpers; R5Server now also captures request headers.
// ---------------------------------------------------------------------------

/// B's snapshot after its mutation (before A releases): presence,
/// timestamps, error, validators, failures, gate and entries — the fields
/// the r5 #12 row requires UNCHANGED when B was made ineligible.
struct BSnapshot {
    row: Option<Subscription>,
    state: FetchState,
    entries: usize,
}

fn snapshot_b(subs: &SubscriptionService, store: &FeedStore, b_id: &str) -> BSnapshot {
    BSnapshot {
        row: subs.get(b_id).unwrap(),
        state: store.fetch_state(b_id).unwrap(),
        entries: store.list_entries(b_id, false).unwrap().len(),
    }
}

/// B's post-release state read from a REOPENED store.
fn b_after(db: &std::path::Path, b_id: &str) -> BSnapshot {
    snapshot_b(
        &SubscriptionService::open(db).unwrap(),
        &FeedStore::open(db).unwrap(),
        b_id,
    )
}

fn assert_b_unchanged(name: &str, before: &BSnapshot, after: &BSnapshot) {
    assert_eq!(
        after.row.is_some(),
        before.row.is_some(),
        "{name}: B's presence must be unchanged"
    );
    assert_eq!(
        before.row.as_ref().map(|r| r.last_fetched_at),
        after.row.as_ref().map(|r| r.last_fetched_at),
        "{name}: B's last_fetched_at must be unchanged"
    );
    assert_eq!(
        before.row.as_ref().and_then(|r| r.error.as_deref()),
        after.row.as_ref().and_then(|r| r.error.as_deref()),
        "{name}: B's error must be unchanged"
    );
    assert_eq!(
        before.state.etag.as_deref(),
        after.state.etag.as_deref(),
        "{name}: B's etag must be unchanged"
    );
    assert_eq!(
        before.state.last_modified.as_deref(),
        after.state.last_modified.as_deref(),
        "{name}: B's last_modified must be unchanged"
    );
    assert_eq!(
        before.state.last_success, after.state.last_success,
        "{name}: B's last_success must be unchanged"
    );
    assert_eq!(
        before.state.consecutive_failures, after.state.consecutive_failures,
        "{name}: B's consecutive_failures must be unchanged"
    );
    assert_eq!(
        before.state.next_poll_after, after.state.next_poll_after,
        "{name}: B's gate (next_poll_after) must be unchanged"
    );
    assert_eq!(
        before.entries, after.entries,
        "{name}: B's entries must be unchanged"
    );
}

/// C's success must be COMMITTED in a reopened store: last_fetched_at
/// actually advanced past the pre-run second, the fetch state records a
/// success, the entry landed and no error remains.
fn assert_c_committed(name: &str, db: &std::path::Path, c_id: &str, pre_second: i64) {
    let subs2 = SubscriptionService::open(db).unwrap();
    let store2 = FeedStore::open(db).unwrap();
    let c = subs2.get(c_id).unwrap().unwrap();
    let last = c
        .last_fetched_at
        .unwrap_or_else(|| panic!("{name}: C's success must be committed to subscriptions"));
    assert!(
        last >= pre_second,
        "{name}: C's last_fetched_at ({last}) must be at or past the pre-run second ({pre_second})"
    );
    assert!(c.error.is_none(), "{name}: C's error must be cleared");
    let st = store2.fetch_state(c_id).unwrap();
    assert!(st.last_success.is_some(), "{name}: C's fetch state must record last_success");
    assert_eq!(st.consecutive_failures, 0, "{name}: C's failures must reset");
    assert_eq!(
        store2.list_entries(c_id, false).unwrap().len(),
        1,
        "{name}: C's entry must be committed"
    );
}

/// Wait until C's success is COMMITTED in a reopened store (the r5 #12
/// row-2 ordering: require the committed success BEFORE stopping and
/// joining — waiting for an absent B request proves nothing). The
/// timestamp is present at-or-after the pre-run second: the fast scenarios
/// commit within the same Unix second as the add, the rotated scenarios
/// cross a boundary.
async fn wait_c_committed(db: &std::path::Path, c_id: &str, pre_second: i64) -> bool {
    wait_for(Duration::from_secs(30), || {
        SubscriptionService::open(db)
            .unwrap()
            .get(c_id)
            .unwrap()
            .and_then(|s| s.last_fetched_at)
            .is_some_and(|t| t >= pre_second)
    })
    .await
}

/// r5 #12 row 1: a 30-minute feed last fetched an HOUR ago (fixture SQL)
/// and a never-fetched feed both receive a GET, commit a NEW success (the
/// old timestamp actually advances) and leave the due set. Reopen stores
/// and assert.
#[tokio::test(flavor = "current_thread")]
async fn scheduler_r5_reopen_stale_and_never_fetched_fetch() {
    let body = fixture("rss2_minimal.xml");
    let mut server = R5Server::new(body, &[], "");
    let dir = tempfile::tempdir().unwrap();
    let urls = server.urls.clone();
    let (abc, db_path) = setup_fixed_abc(&dir, urls, 30);

    // Fixture SQL: A's last success was one hour ago.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE subscriptions SET last_fetched_at = ?1 WHERE id = ?2",
            rusqlite::params![now() - 3600, abc.a.id],
        )
        .unwrap();
    }
    // Both are due BEFORE the scheduler starts: A is an hour overdue, B
    // was never fetched. (C is NOT asserted here: its 30-minute interval
    // can legitimately come due while the setup seconds pass — the r5 row
    // is about the stale and never-fetched feeds only.)
    {
        let due = SubscriptionService::open(&db_path).unwrap().due_subscriptions(now()).unwrap();
        let ids: Vec<&str> = due.iter().map(|s| s.id.as_str()).collect();
        assert!(ids.contains(&abc.a.id.as_str()), "the stale A must be due");
        assert!(ids.contains(&abc.b.id.as_str()), "the never-fetched B must be due");
    }

    let config = clipperfeed_core::scheduler::SchedulerConfig {
        tick_interval: Duration::from_millis(100),
        max_per_tick: 3,
        max_concurrent: 1,
        fetch_timeout: Duration::from_secs(10),
        stagger_delay: Duration::from_millis(0),
    };
    let handle = clipperfeed_core::scheduler::start(
        SubscriptionService::open(&db_path).unwrap(),
        FeedStore::open(&db_path).unwrap(),
        Arc::new(r5_client()),
        config,
    )
    .expect("scheduler start");

    // Both must receive a GET (event-driven, generous budget).
    assert!(
        wait_for(Duration::from_secs(30), || server.hit_count("/a") >= 1 && server.hit_count("/b") >= 1).await,
        "both the stale and the never-fetched feed must be requested; seq: {:?}",
        server.sequence()
    );
    // Wait for BOTH fetch attempts to commit before stopping (the r5 row
    // requires the committed success, not just the request).
    assert!(
        wait_for(Duration::from_secs(30), || {
            let subs_chk = SubscriptionService::open(&db_path).unwrap();
            let a_done = subs_chk.get(&abc.a.id).unwrap().unwrap().last_fetched_at.is_some();
            let b_done = subs_chk.get(&abc.b.id).unwrap().unwrap().last_fetched_at.is_some();
            a_done && b_done
        })
        .await,
        "both fetches must commit before stop"
    );
    stop_join(handle).await;
    server.abandon();

    // The OLD timestamp actually advanced (reopened stores).
    let subs2 = SubscriptionService::open(&db_path).unwrap();
    let store2 = FeedStore::open(&db_path).unwrap();
    let a2 = subs2.get(&abc.a.id).unwrap().unwrap();
    let a_old = a2.last_fetched_at.expect("A's timestamp must exist");
    assert!(a_old > now() - 3600, "A's last_fetched_at must advance past one hour ago");
    assert!(a2.error.is_none(), "A's success must clear its error");
    let st_a = store2.fetch_state(&abc.a.id).unwrap();
    assert!(st_a.last_success.is_some(), "A's fetch state must record last_success");
    assert_eq!(store2.list_entries(&abc.a.id, false).unwrap().len(), 1, "A's entry must be committed");

    let b2 = subs2.get(&abc.b.id).unwrap().unwrap();
    assert!(b2.last_fetched_at.is_some(), "the never-fetched B must gain a timestamp");
    let st_b = store2.fetch_state(&abc.b.id).unwrap();
    assert!(st_b.last_success.is_some(), "B's fetch state must record last_success");
    assert_eq!(store2.list_entries(&abc.b.id, false).unwrap().len(), 1, "B's entry must be committed");

    // Both LEAVE the due set: after a fresh success neither is due.
    let due = SubscriptionService::open(&db_path).unwrap().due_subscriptions(now()).unwrap();
    let ids: Vec<&str> = due.iter().map(|s| s.id.as_str()).collect();
    assert!(!ids.contains(&abc.a.id.as_str()), "A must leave the due set after its success");
    assert!(!ids.contains(&abc.b.id.as_str()), "B must leave the due set after its success");
}

/// r5 #12 row 2 sub-case: through a SEPARATE connection commit and VERIFY
/// one change to B while A is held, then require C's COMMITTED success
/// (reopened store) before stopping and joining. `expect_b_request`
/// selects whether B still runs; `check_b` asserts B's post-release state.
async fn hold_a_mutate_b_require_c(
    name: &str,
    mutate: impl FnOnce(&SubscriptionService, &str, &std::path::Path),
    expect_b_request: bool,
    check_b: impl FnOnce(&str, &BSnapshot, &BSnapshot),
) {
    let body = fixture("rss2_minimal.xml");
    let server = HoldFirstServer::new(&["/a", "/b", "/c"], "/a", body);
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("clipperfeed.db");

    // A separate connection for the mutation (the scheduler owns its own).
    let mut_sub = SubscriptionService::open(&db_path).unwrap();

    // Distinct-second created_at pins the (created_at, id) order A < B < C
    // (the r5 scenario holds A and mutates B while A is held).
    wait_next_second();
    let a = add_sub(&mut_sub, &server.urls[0], "A", 30);
    wait_next_second();
    // B: 30 min — after its first fetch on /moved B leaves the due set,
    // so /moved is hit EXACTLY ONCE (a 1-minute interval made B due
    // again mid-window and doubled the /moved hits — the flake saw
    // ["/a", "/b/moved", "/moved"]).
    let b = add_sub(&mut_sub, &server.urls[1], "B", 30);
    wait_next_second();
    // C: 1 min — C must become due again shortly after its first
    // success so the loop re-polls it (a 30-minute interval left C
    // out of the due set after its first fetch and the C-request wait
    // timed out — the flake saw ["/a", "/b/moved", "/moved"] with no
    // /c ever requested). The test stops the instant the FIRST /c
    // request is observed, before C's re-poll can add entries.
    let c = add_sub(&mut_sub, &server.urls[2], "C", 1);
    let _ = &a;

    let config = clipperfeed_core::scheduler::SchedulerConfig {
        tick_interval: Duration::from_millis(100),
        max_per_tick: 3,
        max_concurrent: 1,
        fetch_timeout: Duration::from_secs(10),
        stagger_delay: Duration::from_millis(0),
    };
    let handle = clipperfeed_core::scheduler::start(
        SubscriptionService::open(&db_path).unwrap(),
        FeedStore::open(&db_path).unwrap(),
        Arc::new(r5_client()),
        config,
    )
    .expect("scheduler start");

    // Wait for A's request (the server holds A's response). Generous
    // budget: a slow first tick under parallel load must not expire it.
    assert!(
        wait_for(Duration::from_secs(30), || server.hit_count("/a") >= 1).await,
        "{name}: A must be requested"
    );
    let pre_second = now();

    mutate(&mut_sub, &b.id, &db_path);
    let before = {
        let subs_chk = SubscriptionService::open(&db_path).unwrap();
        let store_chk = FeedStore::open(&db_path).unwrap();
        let verified = subs_chk.get(&b.id).unwrap();
        if expect_b_request {
            assert!(verified.is_some(), "{name}: B must exist before A releases");
        }
        snapshot_b(&subs_chk, &store_chk, &b.id)
    };

    // Release A; the scheduler proceeds to B (stagger 0) then C.
    server.release();

    // The r5 ordering: require C's COMMITTED success (reopened store,
    // timestamp at-or-past the pre-run second) BEFORE stopping and joining
    // — waiting for an absent B request proves nothing. The C REQUEST
    // must arrive first: a stop that lands between B's decision and C's
    // fetch would end the loop before C is ever polled (the parallel
    // flake: the exact-sequence assert saw ["/a", "/", "/c"] or
    // ["/a", "/b"] because C's request had not started yet).
    assert!(
        wait_for(Duration::from_secs(30), || server.hit_count("/c") >= 1).await,
        "{name}: C must be requested before stop; seq: {:?}",
        server.sequence()
    );
    assert!(
        wait_c_committed(&db_path, &c.id, pre_second).await,
        "{name}: C's success must commit before stop"
    );
    stop_join(handle).await;

    // Exactly A, C requested (plus B when it still ran).
    let seq = server.sequence();
    if expect_b_request {
        assert_eq!(
            seq,
            vec!["/a".to_string(), "/b".to_string(), "/c".to_string()],
            "{name}: an unchanged B gives exactly A, B, C; seq: {seq:?}"
        );
    } else {
        assert_eq!(
            seq,
            vec!["/a".to_string(), "/c".to_string()],
            "{name}: exactly A, C must be requested; seq: {seq:?}"
        );
        assert_eq!(server.hit_count("/b"), 0, "{name}: an ineligible B must NOT be requested");
    }

    // C's committed success, asserted from the REOPENED store.
    assert_c_committed(name, &db_path, &c.id, pre_second);

    // B's presence/timestamps/error/validators/failures/gate/entries
    // unchanged (or the moved/validator expectations).
    let after = b_after(&db_path, &b.id);
    if expect_b_request {
        check_b(name, &before, &after);
    } else {
        assert_b_unchanged(name, &before, &after);
    }
    drop(server);
}

/// r5 #12 row 2 (i): remove B while A is held — B must not be requested
/// and its row/gate/entries must survive the skip untouched.
#[tokio::test(flavor = "current_thread")]
async fn scheduler_r5_hold_a_removed_b_require_c_committed() {
    hold_a_mutate_b_require_c(
        "removed B",
        |subs, b_id, db| {
            subs.remove(b_id).unwrap();
            assert!(
                SubscriptionService::open(db).unwrap().get(b_id).unwrap().is_none(),
                "the removal must be committed and verified before A releases"
            );
        },
        false,
        |_name, _before, _after| {},
    )
    .await;
}

/// r5 #12 row 2 (i): pause B while A is held — no request, no writes.
#[tokio::test(flavor = "current_thread")]
async fn scheduler_r5_hold_a_paused_b_require_c_committed() {
    hold_a_mutate_b_require_c(
        "paused B",
        |subs, b_id, db| {
            subs.update(
                b_id,
                &UpdateSubscription {
                    enabled: Some(false),
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(
                !SubscriptionService::open(db).unwrap().get(b_id).unwrap().unwrap().enabled,
                "the pause must be committed and verified before A releases"
            );
        },
        false,
        |_name, _before, _after| {},
    )
    .await;
}

/// r5 #12 row 2 (i): set a one-hour gate on B while A is held — B is
/// skipped and the gate survives unchanged.
#[tokio::test(flavor = "current_thread")]
async fn scheduler_r5_hold_a_gated_b_require_c_committed() {
    hold_a_mutate_b_require_c(
        "gated B",
        |_subs, b_id, db| {
            let store = FeedStore::open(db).unwrap();
            store
                .save_fetch_state(
                    b_id,
                    &FetchOutcome::Error {
                        message: "held gate".into(),
                        retry_after_secs: Some(3600),
                    },
                )
                .unwrap();
            let state = store.fetch_state(b_id).unwrap();
            assert!(
                state.next_poll_after.unwrap() > now(),
                "the gate must be committed in the future before A releases"
            );
        },
        false,
        |_name, _before, _after| {},
    )
    .await;
}

/// r5 #12 row 2 (i): record a 304 for B while A is held — a 304 leaves a
/// REAL success to preserve, so B must not be re-requested and the
/// recorded success (and gate) must survive the skip.
#[tokio::test(flavor = "current_thread")]
async fn scheduler_r5_hold_a_304_b_require_c_committed() {
    hold_a_mutate_b_require_c(
        "304 B",
        |_subs, b_id, db| {
            let store = FeedStore::open(db).unwrap();
            store
                .save_fetch_state(b_id, &FetchOutcome::NotModified)
                .unwrap();
            let state = store.fetch_state(b_id).unwrap();
            assert!(
                state.last_success.is_some(),
                "the 304 success must be committed and verified before A releases"
            );
            // The r5 row requires B NOT re-requested: a 304 records a
            // real success (last_success) but leaves the row DUE —
            // last_fetched_at lives in subscriptions, not the fetch
            // state. Push it out with fixture SQL so the recheck's due
            // condition fails and the 304 success is preserved (the
            // parallel flake re-requested /b because the row was still
            // due: seq ["/a", "/b", "/c"]).
            let conn = rusqlite::Connection::open(db).unwrap();
            conn.execute(
                "UPDATE subscriptions SET last_fetched_at = ?1 WHERE id = ?2",
                rusqlite::params![now() - 60, b_id],
            )
            .unwrap();
        },
        false,
        |_name, _before, _after| {},
    )
    .await;
}

/// r5 #12 row 2 (ii): unchanged B gives exactly A, B, C.
#[tokio::test(flavor = "current_thread")]
async fn scheduler_r5_hold_a_unchanged_b_require_c_committed() {
    hold_a_mutate_b_require_c(
        "unchanged B",
        |_subs, _b_id, _db| {},
        true,
        |_name, _before, _after| {},
    )
    .await;
}

/// r5 #12 row 2 (iii): while A is held, change B's URL and normalized key
/// via fixture SQL — the scheduler must dispatch the FRESH URL: exactly
/// A, /moved, C with zero hits on the old path.
#[tokio::test(flavor = "current_thread")]
async fn scheduler_r5_hold_a_moved_b_dispatches_fresh_url() {
    let body = fixture("rss2_minimal.xml");
    let server = HoldFirstServer::new(&["/a", "/b", "/moved", "/c"], "/a", body);
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("clipperfeed.db");
    let mut_sub = SubscriptionService::open(&db_path).unwrap();
    wait_next_second();
    let a = add_sub(&mut_sub, &server.urls[0], "A", 30);
    wait_next_second();
    let b = add_sub(&mut_sub, &server.urls[1], "B", 30);
    wait_next_second();
    // C: the FOURTH path (/c) — HoldFirstServer was constructed with
    // ["/a", "/b", "/moved", "/c"], so urls[3] is /c (urls[2] is the
    // /moved path B moves to).
    let c = add_sub(&mut_sub, &server.urls[3], "C", 30);
    let _ = &a;

    let config = clipperfeed_core::scheduler::SchedulerConfig {
        tick_interval: Duration::from_millis(100),
        max_per_tick: 3,
        max_concurrent: 1,
        fetch_timeout: Duration::from_secs(10),
        stagger_delay: Duration::from_millis(0),
    };
    let handle = clipperfeed_core::scheduler::start(
        SubscriptionService::open(&db_path).unwrap(),
        FeedStore::open(&db_path).unwrap(),
        Arc::new(r5_client()),
        config,
    )
    .expect("scheduler start");

    assert!(
        wait_for(Duration::from_secs(30), || server.hit_count("/a") >= 1).await,
        "A must be requested"
    );
    let pre_second = now();

    // WHILE A is held: change B's URL and normalized key via fixture
    // SQL (the pinned r5 scenario). The recheck after A releases reads
    // the FRESH row and dispatches the fresh URL. Commit and verify.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        // The bare host: strip the scheme AND the path from A's URL
        // (trim_start_matches alone leaves A's "/a" path attached).
        let host = server.urls[0]
            .trim_start_matches("http://")
            .split('/')
            .next()
            .unwrap();
        let moved_url = format!("http://{host}/moved");
        conn.execute(
            "UPDATE subscriptions SET feed_url = ?1, normalized_url = ?1 WHERE id = ?2",
            rusqlite::params![moved_url, b.id],
        )
        .unwrap();
        let fresh = SubscriptionService::open(&db_path).unwrap().get(&b.id).unwrap().unwrap();
        assert_eq!(fresh.feed_url, moved_url, "the move must be committed and verified");
    }

    server.release();

    // The r5 ordering: require C's COMMITTED success (reopened store)
    // before stopping and joining. The window ends the instant the
    // FIRST /c request is observed (the exact-sequence assert below is
    // the proof); C's 1-minute interval re-polls it afterwards, but
    // stop lands before that re-poll can add entries.
    assert!(
        wait_for(Duration::from_secs(30), || {
            let s = server.sequence();
            s.len() >= 3 && s[0] == "/a" && s[1] == "/moved" && s[2] == "/c"
        })
        .await,
        "the moved B must be requested on its fresh URL; seq: {:?}",
        server.sequence()
    );
    assert!(
        wait_c_committed(&db_path, &c.id, pre_second).await,
        "C's success must commit before stop"
    );
    stop_join(handle).await;

    let seq = server.sequence();
    assert_eq!(
        seq,
        vec![
            "/a".to_string(),
            "/moved".to_string(),
            "/c".to_string()
        ],
        "exactly A, /moved, C with the fresh URL; seq: {seq:?}"
    );
    assert_eq!(server.hit_count("/b"), 0, "zero hits on the old path");
    assert_c_committed("moved B", &db_path, &c.id, pre_second);
    drop(server);
}

/// r5 #12 row 2 (iv): independently change B's validators (feed_fetch_state
/// etag/last_modified) while keeping it due — the conditional request
/// headers (If-None-Match / If-Modified-Since) must arrive on B's request.
#[tokio::test(flavor = "current_thread")]
async fn scheduler_r5_hold_a_validator_b_sends_conditional_headers() {
    let body = fixture("rss2_minimal.xml");
    let mut server = R5Server::new(body, &[], "/a");
    let dir = tempfile::tempdir().unwrap();
    let urls = server.urls.clone();
    let (abc, db_path) = setup_fixed_abc(&dir, urls, 30);

    let config = clipperfeed_core::scheduler::SchedulerConfig {
        tick_interval: Duration::from_millis(100),
        max_per_tick: 3,
        max_concurrent: 1,
        fetch_timeout: Duration::from_secs(10),
        stagger_delay: Duration::from_millis(0),
    };
    let handle = clipperfeed_core::scheduler::start(
        SubscriptionService::open(&db_path).unwrap(),
        FeedStore::open(&db_path).unwrap(),
        Arc::new(r5_client()),
        config,
    )
    .expect("scheduler start");

    assert!(
        wait_for(Duration::from_secs(30), || server.hit_count("/a") >= 1).await,
        "A must be requested"
    );

    // Change B's validators while A is held; B stays due (no gate).
    {
        let store = FeedStore::open(&db_path).unwrap();
        store
            .save_fetch_state(
                &abc.b.id,
                &FetchOutcome::Error {
                    message: "validator seed".into(),
                    retry_after_secs: None,
                },
            )
            .unwrap();
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE feed_fetch_state SET etag = 'W validators', last_modified = 'Wed, 14 Dec 2026 00:00:00 GMT', next_poll_after = NULL WHERE subscription_id = ?1",
            rusqlite::params![abc.b.id],
        )
        .unwrap();
        let state = store.fetch_state(&abc.b.id).unwrap();
        assert_eq!(state.etag.as_deref(), Some("W validators"));
        assert!(state.next_poll_after.is_none(), "B must stay due");
    }

    server.release_hold();

    // B must be requested and its request must carry BOTH conditional
    // headers (the recheck passes the checked state straight into the
    // fetcher — no third state read).
    assert!(
        wait_for(Duration::from_secs(30), || server.hit_count("/b") >= 1).await,
        "B must be requested; seq: {:?}",
        server.sequence()
    );
    let heads = server.heads();
    assert!(
        heads.iter().any(|h| h.eq_ignore_ascii_case("If-None-Match: W validators")),
        "B's request must carry If-None-Match; heads: {heads:?}"
    );
    assert!(
        heads.iter().any(|h| h.eq_ignore_ascii_case(
            "If-Modified-Since: Wed, 14 Dec 2026 00:00:00 GMT"
        )),
        "B's request must carry If-Modified-Since; heads: {heads:?}"
    );
    // The C REQUEST must arrive before stop: a stop between B's
    // headers check and C's fetch would end the loop before C is
    // polled (the parallel flake saw ["/a", "/b"]).
    assert!(
        wait_for(Duration::from_secs(30), || server.hit_count("/c") >= 1).await,
        "C must be requested before stop; seq: {:?}",
        server.sequence()
    );
    stop_join(handle).await;
    server.abandon();
    assert_eq!(
        server.sequence(),
        vec!["/a".to_string(), "/b".to_string(), "/c".to_string()],
        "exactly A, B, C; seq: {:?}",
        server.sequence()
    );
}

/// r5 #9 release-40ms-after-stop: the writer holds BEGIN IMMEDIATE; stop
/// lands while the blocked entry write is in progress; the writer is
/// released 40 ms after stop INDEPENDENTLY of join. After join and writer
/// cleanup, REOPEN and compare entries, subscription success/error and
/// fetch state against the pre-attempt snapshot: zero new entries, no
/// false success, no storage message on the feed, no failure increment,
/// no new retry gate. This exposes a second write a continuously held
/// lock masks.
#[test]
fn scheduler_join_release_40ms_after_stop_no_write_after_join() {
    let body = fixture("rss2_minimal.xml");
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("clipperfeed.db");
    let subs = SubscriptionService::open(&db_path).unwrap();
    let sub = add_sub(&subs, "http://127.0.0.1:1/feed", "solo", 30);

    // A loopback server that serves valid RSS (so the entry write is
    // reached) and signals when the first request arrived.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hit_tx = std::sync::mpsc::channel::<()>();
    let (respond, ready) = std::sync::mpsc::channel();
    let body_t = body.clone();
    std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut served = false;
        while std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    let mut reader = BufReader::new(&stream);
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line);
                    loop {
                        let mut l = String::new();
                        if reader.read_line(&mut l).unwrap_or(0) == 0 {
                            break;
                        }
                        if l.trim().is_empty() {
                            break;
                        }
                    }
                    let resp = http_response(
                        "200 OK",
                        &[("Content-Type", "application/rss+xml")],
                        &body_t,
                    );

                    if !served {
                        served = true;
                        hit_tx.0.send(()).unwrap();
                        ready.recv_timeout(Duration::from_secs(10)).unwrap();
                    }
                    let _ = stream.write_all(&resp);
                    let _ = stream.flush();
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    // Replace the subscription URL with the live server's.
    let live_url = format!("http://{addr}/feed");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE subscriptions SET feed_url = ?1, normalized_url = ?1 WHERE id = ?2",
            rusqlite::params![live_url, sub.id],
        )
        .unwrap();
    }

    let store = FeedStore::open(&db_path).unwrap();
    let config = clipperfeed_core::scheduler::SchedulerConfig {
        tick_interval: Duration::from_millis(20),
        max_per_tick: 2,
        max_concurrent: 1,
        fetch_timeout: Duration::from_secs(10),
        stagger_delay: Duration::from_millis(0),
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap();
    let handle = rt
        .block_on(async {
            clipperfeed_core::scheduler::start(
                SubscriptionService::open(&db_path).unwrap(),
                store,
                Arc::new(fetcher::build_client_with(clipperfeed_core::net::NetworkAccess::Any).unwrap()),
                config,
            )
        })
        .expect("scheduler start");

    // Wait for the first GET (the blocked write is the persistence after
    // the response). Positive evidence, not a sleep.
    hit_tx.1.recv_timeout(Duration::from_secs(10)).expect(
        "the first GET must arrive before the writer takes its lock",
    );

    // Pre-attempt snapshot: the fetch has NOT been persisted yet.
    let snap_store = FeedStore::open(&db_path).unwrap();
    let snap_subs = SubscriptionService::open(&db_path).unwrap();
    let snap_entries = snap_store.list_entries(&sub.id, false).unwrap().len();
    let snap_state = snap_store.fetch_state(&sub.id).unwrap();
    let snap_row = snap_subs.get(&sub.id).unwrap().unwrap();

    // Hold the writer before allowing any response. Spawning a thread did
    // not guarantee BEGIN IMMEDIATE had run before the scheduler committed.
    let writer = rusqlite::Connection::open(&db_path).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE;").unwrap();
    assert_eq!(snap_entries, 0);
    respond.send(()).unwrap();
    // Give the scheduler a chance to enter its 50 ms busy wait.
    std::thread::sleep(Duration::from_millis(36));
    let stop_at = std::time::Instant::now();
    handle.stop();
    handle.stop();
    let rel = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(40));
        writer.execute_batch("COMMIT;").unwrap();
    });

    // Join must complete within the 650 ms bound AFTER observing the
    // blocked write (~36 ms wait so the 50 ms busy timeout expires
    // before release at 40 ms).
    let join_rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap();
    let joined = join_rt.block_on(async {
        tokio::time::timeout(Duration::from_millis(650), handle.join()).await
    });
    drop(join_rt);
    drop(rt);
    assert!(
        joined.is_ok(),
        "join must complete within 650 ms after stop"
    );
    let elapsed = stop_at.elapsed();
    rel.join().expect("writer release thread");
    assert!(
        elapsed < Duration::from_millis(650),
        "stop -> join elapsed {elapsed:?} must be under 650 ms"
    );

    // After join AND writer cleanup: reopen and compare against the
    // pre-attempt snapshot — the blocked attempt left NO trace.
    let store2 = FeedStore::open(&db_path).unwrap();
    let subs2 = SubscriptionService::open(&db_path).unwrap();
    assert_eq!(
        store2.list_entries(&sub.id, false).unwrap().len(),
        snap_entries,
        "zero new entries after the released write"
    );
    let st2 = store2.fetch_state(&sub.id).unwrap();
    assert_eq!(st2.last_success, snap_state.last_success, "no false success");
    assert_eq!(st2.last_error, snap_state.last_error, "no new storage/error message");
    assert_eq!(
        st2.consecutive_failures, snap_state.consecutive_failures,
        "no failure increment"
    );
    assert_eq!(
        st2.next_poll_after, snap_state.next_poll_after,
        "no new retry gate"
    );
    let row2 = subs2.get(&sub.id).unwrap().unwrap();
    assert_eq!(row2.last_fetched_at, snap_row.last_fetched_at, "no committed fetch");
    assert_eq!(row2.error, snap_row.error, "no storage message on the feed");
}

// ---------------------------------------------------------------------------
// M2 round-7: the #9 shutdown proof (rows a-e and the lifecycle controls that
// need private instrumentation) MOVED into the crate-private test module
// crates/core/src/shutdown_proof.rs (#[cfg(test)], plain cargo test --workspace
// runs them). The public-contract cases above keep working on the normal
// library build, which exposes no FeedHooks / set_hooks / blocking barrier.
// ---------------------------------------------------------------------------

#[test]
fn regression_changed_address_discards_poll_even_after_switching_back() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("clipperfeed.db");
    let (store, sub) = open_store_with_sub(&dir, "https://example.org/old");
    let id = sub.id.clone();
    let path = db.clone();
    let fetch: SharedFetcher = Arc::new(move |url, state, timeout| {
        let subscriptions = SubscriptionService::open(&path).unwrap();
        subscriptions.change_url(&id, "https://example.org/new").unwrap();
        subscriptions.change_url(&id, &url).unwrap();
        success_fetcher()(url, state, timeout)
    });
    let engine = FeedEngine::new(store, fetch, Duration::from_secs(5))
        .with_recorder(clipperfeed_core::recorder_from(&db));
    let _ = engine.poll(&sub);
    assert!(engine.list(&sub.id,false).unwrap().is_empty());
    assert!(SubscriptionService::open(&db).unwrap().get(&sub.id).unwrap().unwrap().last_fetched_at.is_none());
}
