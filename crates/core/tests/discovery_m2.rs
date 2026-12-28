//! F04 discovery lane tests (M2 scope): fixture-driven autodiscovery,
//! direct-feed recognition, dedup, validation, and the bounded client's
//! scheme/redirect policy. NO real network: every discovery test injects a
//! map-backed fetcher. The real client construction is tested for policy
//! shape only (no sockets opened).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use clipperfeed_core::discovery::{
    DiscoveryService, FetchedPage, FeedCandidate, Fetcher,
    MAX_DISCOVERY_PAGE_BYTES, MAX_DISCOVERY_REDIRECTS,
};
use clipperfeed_core::error::Error;

/// One canned response for the injected fetcher.
struct Canned {
    status: u16,
    body: Vec<u8>,
    content_type: Option<String>,
    /// Optional override of the final URL reported back (simulates a
    /// redirect landing elsewhere). Defaults to the requested URL.
    final_url: Option<String>,
}

impl Canned {
    fn new(status: u16, body: Vec<u8>, content_type: Option<String>) -> Self {
        Self {
            status,
            body,
            content_type,
            final_url: None,
        }
    }
}

/// Build a fetcher serving from a URL -> response map. Records the URLs it
/// was asked for so tests can assert fetch behavior. The reported final URL
/// is the requested URL unless the canned response overrides it.
fn map_fetcher(responses: HashMap<String, Canned>) -> (Fetcher, Arc<Mutex<Vec<String>>>) {
    let responses = Arc::new(responses);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let asked_for_spy = asked.clone();
    let fetcher: Fetcher = Arc::new(move |url: &str| {
        let responses = responses.clone();
        let asked = asked_for_spy.clone();
        let url = url.to_string();
        Box::pin(async move {
            asked.lock().unwrap().push(url.clone());
            match responses.get(&url) {
                Some(c) => Ok(FetchedPage {
                    status: c.status,
                    body: c.body.clone(),
                    content_type: c.content_type.clone(),
                    final_url: c.final_url.clone().unwrap_or_else(|| url.clone()),
                }),
                None => Ok(FetchedPage {
                    status: 404,
                    body: Vec::new(),
                    content_type: None,
                    final_url: url.clone(),
                }),
            }
        })
    });
    (fetcher, asked)
}

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("discovery")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("fixture {}: {e}", path.display()))
}

fn html_fixture(name: &str) -> Canned {
    Canned::new(200, fixture(name), Some("text/html; charset=utf-8".into()))
}

// ---------------------------------------------------------------------------
// Autodiscovery: link shapes
// ---------------------------------------------------------------------------

#[tokio::test]
async fn basic_page_resolves_rss_and_atom_candidates() {
    let mut responses = HashMap::new();
    responses.insert(
        "https://site.example/".to_string(),
        html_fixture("page-basic.html"),
    );
    let (fetcher, asked) = map_fetcher(responses);
    let svc = DiscoveryService::with_fetcher(fetcher);

    let got = svc.discover("https://site.example/").await.unwrap();
    assert_eq!(
        got,
        vec![
            FeedCandidate {
                url: "https://site.example/feed.xml".into(),
                title: Some("Site RSS".into()),
                format: "rss".into(),
                validated: false,
            },
            FeedCandidate {
                url: "https://other.example.org/atom.xml".into(),
                title: Some("Site Atom".into()),
                format: "atom".into(),
                validated: false,
            },
        ],
        "document order preserved; relative href resolved against page base"
    );
    // One fetch serves both roles: the body is parsed as a feed (fails),
    // then the SAME bytes are scanned as a page — no second fetch (M2
    // review #6 cross-lane note).
    assert_eq!(
        asked.lock().unwrap().as_slice(),
        ["https://site.example/"]
    );
}

#[tokio::test]
async fn attribute_order_quotes_and_case_tolerated() {
    let mut responses = HashMap::new();
    responses.insert(
        "https://site.example/".to_string(),
        html_fixture("page-attr-order.html"),
    );
    let (fetcher, _) = map_fetcher(responses);
    let svc = DiscoveryService::with_fetcher(fetcher);

    let got = svc.discover("https://site.example/").await.unwrap();
    let urls: Vec<&str> = got.iter().map(|c| c.url.as_str()).collect();
    assert_eq!(
        urls,
        vec![
            "https://site.example/feeds/all",
            "https://site.example/rss",
            "https://site.example/wrapped.xml",
        ],
        "single/double/unquoted values, mixed-case tag+type, wrapped attrs all found"
    );
    assert_eq!(got[1].format, "rss");
    assert_eq!(got[1].title.as_deref(), Some("Upper case tag"));
    assert_eq!(got[0].format, "atom");
}

#[tokio::test]
async fn duplicates_deduplicated_first_wins() {
    let mut responses = HashMap::new();
    responses.insert(
        "https://site.example/".to_string(),
        html_fixture("page-duplicates.html"),
    );
    let (fetcher, _) = map_fetcher(responses);
    let svc = DiscoveryService::with_fetcher(fetcher);

    let got = svc.discover("https://site.example/").await.unwrap();
    // /feed.xml, https://EXAMPLE.com/feed.xml and /feed.xml/: distinct
    // hosts (site.example vs example.com) and a distinct endpoint (trailing
    // slash) all survive — none are duplicates under the normalization
    // rules. The exact-duplicate href collapses to one entry, first wins.
    let urls: Vec<&str> = got.iter().map(|c| c.url.as_str()).collect();
    assert_eq!(
        urls,
        vec![
            "https://site.example/feed.xml",
            "https://example.com/feed.xml",
            "https://example.com/feed.xml/",
        ]
    );
    assert_eq!(got[0].title.as_deref(), Some("First"), "first occurrence wins");
}

#[tokio::test]
async fn page_without_feed_links_returns_empty_not_error() {
    let mut responses = HashMap::new();
    responses.insert(
        "https://site.example/".to_string(),
        html_fixture("page-no-feeds.html"),
    );
    let (fetcher, _) = map_fetcher(responses);
    let svc = DiscoveryService::with_fetcher(fetcher);

    let got = svc.discover("https://site.example/").await.unwrap();
    assert!(got.is_empty(), "F04: no feed found is an empty list, UI falls back to manual entry");
}

#[tokio::test]
async fn relative_resolution_honors_base_href_and_decodes_entities() {
    let mut responses = HashMap::new();
    responses.insert(
        "https://site.example/blog/post/".to_string(),
        html_fixture("page-relative.html"),
    );
    let (fetcher, _) = map_fetcher(responses);
    let svc = DiscoveryService::with_fetcher(fetcher);

    let got = svc.discover("https://site.example/blog/post/").await.unwrap();
    let urls: Vec<&str> = got.iter().map(|c| c.url.as_str()).collect();
    // M2 review #6: <base href="/blog/"> applies (resolved against the
    // final document URL), so "../feed" -> https://site.example/feed (the
    // review's example: base /blog/ + ../feed -> /feed). ftp/mailto hrefs
    // are dropped (http(s) only). The `&amp;` entity in the href is
    // decoded to `&` BEFORE normalization (#6d).
    assert_eq!(
        urls,
        vec![
            "https://site.example/feed",
            "https://cdn.example.net/rss?t=1&u=2",
        ],
    );
}



// ---------------------------------------------------------------------------
// Direct feed URLs
// ---------------------------------------------------------------------------

#[tokio::test]
async fn direct_rss_url_recognized_as_single_validated_candidate() {
    let mut responses = HashMap::new();
    responses.insert(
        "https://example.com/feed.xml".to_string(),
        Canned::new(200, fixture("feed-rss.xml"), Some("application/rss+xml".into())),
    );
    let (fetcher, asked) = map_fetcher(responses);
    let svc = DiscoveryService::with_fetcher(fetcher);

    let got = svc.discover("https://example.com/feed.xml").await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].url, "https://example.com/feed.xml");
    assert_eq!(got[0].format, "rss");
    assert!(got[0].validated, "direct feed is validated before returning");
    assert_eq!(asked.lock().unwrap().len(), 1, "no page scan needed");
}

#[tokio::test]
async fn direct_atom_url_recognized() {
    let mut responses = HashMap::new();
    responses.insert(
        "https://example.com/atom.xml".to_string(),
        Canned::new(200, fixture("feed-atom.xml"), Some("application/atom+xml".into())),
    );
    let svc = DiscoveryService::with_fetcher(map_fetcher(responses).0);

    let got = svc.discover("https://example.com/atom.xml").await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].format, "atom");
    assert!(got[0].validated);
}

#[tokio::test]
async fn validate_reports_true_false_without_error() {
    let mut responses = HashMap::new();
    responses.insert(
        "https://example.com/good.xml".to_string(),
        Canned::new(200, fixture("feed-rss.xml"), None),
    );
    responses.insert(
        "https://example.com/html".to_string(),
        html_fixture("page-basic.html"),
    );
    let svc = DiscoveryService::with_fetcher(map_fetcher(responses).0);

    assert!(svc.validate("https://example.com/good.xml").await.unwrap());
    assert!(!svc.validate("https://example.com/html").await.unwrap(), "HTML page is not a feed");
}

// ---------------------------------------------------------------------------
// Policy and error paths
// ---------------------------------------------------------------------------

#[tokio::test]
async fn errors_never_hold_the_address() {
    // Bound and closed again, so nothing answers there.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let real = DiscoveryService::with_fetcher(clipperfeed_core::discovery::default_fetcher_with(
        8, clipperfeed_core::net::NetworkAccess::Any,
    ));
    let missing = DiscoveryService::with_fetcher(map_fetcher(HashMap::new()).0);
    for svc in [real, missing] {
        for url in [format!("http://127.0.0.1:{port}/feed?token=secret"), "http://[bad/?token=secret".into()] {
            let said = svc.discover(&url).await.unwrap_err().to_string();
            assert!(!said.contains("secret") && !said.contains("127.0.0.1"), "{said}");
        }
    }
}

#[tokio::test]
async fn non_http_scheme_rejected_before_fetch() {
    let (fetcher, asked) = map_fetcher(HashMap::new());
    let svc = DiscoveryService::with_fetcher(fetcher);

    let err = svc.discover("ftp://example.com/feed").await.unwrap_err();
    assert!(matches!(err, Error::InvalidFeedUrl(_)), "got {err:?}");
    assert!(asked.lock().unwrap().is_empty(), "policy check must precede any fetch");
}

#[tokio::test]
async fn empty_url_rejected() {
    let svc = DiscoveryService::with_fetcher(map_fetcher(HashMap::new()).0);
    assert!(matches!(
        svc.discover("   ").await.unwrap_err(),
        Error::InvalidFeedUrl(_)
    ));
}

#[tokio::test]
async fn page_fetch_error_propagates() {
    let fetcher: Fetcher = Arc::new(|url: &str| {
        let url = url.to_string();
        Box::pin(async move {
            Err(Error::NotSupported(format!("discovery fetch failed for {url}: boom")))
        })
    });
    let svc = DiscoveryService::with_fetcher(fetcher);
    let err = svc.discover("https://site.example/").await.unwrap_err();
    assert!(matches!(err, Error::NotSupported(_)), "got {err:?}");
}

#[tokio::test]
async fn page_non_2xx_is_an_error_not_silent_empty() {
    let mut responses = HashMap::new();
    responses.insert(
        "https://site.example/".to_string(),
        Canned::new(503, b"down".to_vec(), None),
    );
    let svc = DiscoveryService::with_fetcher(map_fetcher(responses).0);
    let err = svc.discover("https://site.example/").await.unwrap_err();
    assert!(matches!(err, Error::InvalidFeedUrl(_)), "got {err:?}");
}

// ---------------------------------------------------------------------------
// M2 review #6 (round-3 strategy): entities in the <base href> must be
// decoded EXACTLY ONCE at the join site. The two equivalent advertisements
// from m2-review2.md (~L35) are the SAME feed after decoding; the raw-attribute
// base join produced `/blog/arts&amp;crafts/feed.xml` as a second, wrong path.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn base_href_entities_decode_once_and_deduplicate_with_equivalent_links() {
    let mut responses = HashMap::new();
    responses.insert(
        "https://site.example/".to_string(),
        html_fixture("page-base-entity.html"),
    );
    let svc = DiscoveryService::with_fetcher(map_fetcher(responses).0);

    let got = svc.discover("https://site.example/").await.unwrap();
    // Both advertisements resolve to the same URL after ONE decode pass:
    // base `arts&crafts/` + `feed.xml?t=1&u=2` == `/blog/arts&crafts/feed.xml?t=1&u=2`.
    // The raw `&amp;` form must NOT survive as a separate candidate.
    let urls: Vec<&str> = got.iter().map(|c| c.url.as_str()).collect();
    assert_eq!(
        urls,
        vec!["https://site.example/blog/arts&crafts/feed.xml?t=1&u=2"],
        "one candidate; base decoded exactly once (#6 round-3)"
    );
    // Single-decode proof: `&amp;amp;` becomes `&amp;`, not `&` twice.
    let mut dec = HashMap::new();
    dec.insert(
        "https://site.example/".to_string(),
        Canned::new(
            200,
            b"<link rel=\"alternate\" type=\"application/rss+xml\" href=\"f.xml?a=1&amp;amp;b=2\">"
                .to_vec(),
            Some("text/html".into()),
        ),
    );
    let got = DiscoveryService::with_fetcher(map_fetcher(dec).0)
        .discover("https://site.example/")
        .await
        .unwrap();
    assert_eq!(
        got.iter().map(|c| c.url.as_str()).collect::<Vec<_>>(),
        vec!["https://site.example/f.xml?a=1&amp;b=2"],
        "`&amp;amp;` must decode exactly once to `&amp;` (single-decode)"
    );
}

// ---------------------------------------------------------------------------
// M2 review #11 (first occurrence): HTTP status must be checked BEFORE the
// body is parsed as a feed. A 503 carrying valid RSS is an HTTP error, never
// a validated candidate.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn non_2xx_with_parseable_feed_body_is_error_not_validated() {
    let rss = fixture("feed-rss.xml");
    // discover: 503 with a minimal valid RSS body must NOT return a
    // validated candidate; it is an HTTP error.
    let mut responses = HashMap::new();
    responses.insert(
        "https://site.example/feed.xml".to_string(),
        Canned::new(503, rss.clone(), Some("application/rss+xml".into())),
    );
    let svc = DiscoveryService::with_fetcher(map_fetcher(responses).0);
    let err = svc.discover("https://site.example/feed.xml").await.unwrap_err();
    assert!(
        matches!(err, Error::InvalidFeedUrl(_)) && err.to_string().contains("503"),
        "503 carrying a parseable feed must be an HTTP error, got {err:?}"
    );

    // validate: same response stays false (status checked before parse).
    let mut responses = HashMap::new();
    responses.insert(
        "https://site.example/feed.xml".to_string(),
        Canned::new(503, rss, Some("application/rss+xml".into())),
    );
    let svc = DiscoveryService::with_fetcher(map_fetcher(responses).0);
    assert!(
        !svc.validate("https://site.example/feed.xml").await.unwrap(),
        "validate must return false for non-2xx even with a parseable body"
    );
}

// ---------------------------------------------------------------------------
// M2 review #5: the byte cap is RUNNING — the transfer aborts before the
// delayed remainder arrives. Local loopback server, no internet.
// ---------------------------------------------------------------------------

/// Serve on an ephemeral loopback port until the test process ends. `answer`
/// gets the requested path and the stream. Every connection has its own
/// thread, and one that sends no whole request gets no answer: neither can
/// take the place of the request a test is waiting for. Returns the origin.
fn spawn_server(answer: impl Fn(&str, &mut std::net::TcpStream) + Send + Sync + 'static) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let answer = Arc::new(answer);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let answer = Arc::clone(&answer);
            std::thread::spawn(move || {
                let mut head = Vec::new();
                let mut buf = [0u8; 1024];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(n) if n > 0 => head.extend_from_slice(&buf[..n]),
                        _ => return,
                    }
                }
                let head = String::from_utf8_lossy(&head);
                answer(head.split(' ').nth(1).unwrap_or(""), &mut stream);
            });
        }
    });
    format!("http://{addr}")
}

/// Answer /page: `head` bytes go out immediately, then (after `delay_ms`)
/// `tail` more. Returns the URL.
fn spawn_slow_server(head: &'static [u8], tail: &'static [u8], delay_ms: u64) -> String {
    let origin = spawn_server(move |path, stream| {
        if path != "/page" {
            return not_found(stream);
        }
        // Write errors are ignored: the client may already have aborted the
        // transfer, and that is the point.
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/html\r\n\r\n");
        let _ = stream.write_all(head);
        std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        let _ = stream.write_all(tail);
    });
    format!("{origin}/page")
}

fn not_found(stream: &mut std::net::TcpStream) {
    let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
}

/// Answer /site with a 302 to `target`, and `target` with `body`. Returns
/// the /site URL.
fn spawn_redirect(target: &'static str, body: &'static [u8]) -> String {
    let origin = spawn_server(move |path, stream| {
        if path == "/site" {
            let _ = write!(stream, "HTTP/1.1 302 Found\r\nlocation: {target}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        } else if path == target {
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(body);
        } else {
            not_found(stream);
        }
    });
    format!("{origin}/site")
}

#[tokio::test]
async fn running_cap_rejects_before_delayed_remainder() {
    // M2 review #5 reproduction: 8-byte cap, 10 bytes immediately, 40 more
    // after 800 ms. The OLD fetcher collected the whole body first, so the
    // error arrived after ~801 ms. With a running cap the transfer aborts
    // on the first chunk that exceeds the cap: the error must arrive well
    // before the delayed remainder.
    let head: &'static [u8] = b"0123456789";
    let tail: &'static [u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let url = spawn_slow_server(head, tail, 800);
    let svc = DiscoveryService::with_fetcher(clipperfeed_core::discovery::default_fetcher_with(8, clipperfeed_core::net::NetworkAccess::Any));

    let start = std::time::Instant::now();
    let err = svc.discover(&url).await.unwrap_err();
    let elapsed = start.elapsed();
    assert!(
        matches!(err, Error::NotSupported(_)),
        "byte-cap rejection expected, got {err:?}"
    );
    assert!(
        err.to_string().contains("byte limit"),
        "error must name the cap: {err}"
    );
    assert!(
        elapsed.as_millis() < 600,
        "error arrived after {elapsed:?} — the delayed remainder (800 ms) \
         must not be waited for (M2 review #5)"
    );
}

// ---------------------------------------------------------------------------
// M2 review #6: resolution base is the FINAL (post-redirect) URL; the page
// is fetched ONCE. Loopback server serves a real 302, no internet.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn redirect_page_resolves_hrefs_against_final_url() {
    // 302 from /site to /blog/index.html; the page advertises href="feed.xml".
    // Correct result: /blog/feed.xml (base = FINAL url). The old code joined
    // against the input url and returned /feed.xml.
    let body = b"<!DOCTYPE html><html><head><link rel=\"alternate\" \
                  type=\"application/rss+xml\" href=\"feed.xml\"></head></html>";
    let url = spawn_redirect("/blog/index.html", body);
    let origin = url.trim_end_matches("/site");
    let svc = DiscoveryService::with_fetcher(clipperfeed_core::discovery::default_fetcher_with(MAX_DISCOVERY_PAGE_BYTES, clipperfeed_core::net::NetworkAccess::Any));

    let got = svc.discover(&url).await.unwrap();
    assert_eq!(
        got.iter().map(|c| c.url.as_str()).collect::<Vec<_>>(),
        vec![format!("{origin}/blog/feed.xml").as_str()],
        "href must resolve against the FINAL post-redirect URL (#6a)"
    );
}

// ---------------------------------------------------------------------------
// M2 review #6 round-4 (strategy #6): the base DECISION moves into the base
// scan — first resolvable http(s) base wins; a literal '&' never consumes a
// later entity. Real 302 from /site to /blog/base.html on loopback.
// ---------------------------------------------------------------------------

/// Run one base-scan case against a fresh loopback redirect server and
/// assert the ENTIRE ordered candidate list on the final origin.
/// `expected_path` is the path+query on the loopback origin.
async fn assert_base_scan(base_hrefs: &[&str], link_hrefs: &[&str], expected_path: &str) {
    let mut body = String::from("<!DOCTYPE html><html><head>");
    for href in base_hrefs {
        body.push_str(&format!("<base href=\"{href}\">"));
    }
    for href in link_hrefs {
        body.push_str(&format!(
            "<link rel=\"alternate\" type=\"application/rss+xml\" href=\"{href}\">"
        ));
    }
    body.push_str("</head></html>");
    // The server thread needs a 'static body: leak the owned bytes (the
    // test process is short-lived).
    let body: &'static [u8] = Box::leak(body.into_bytes().into_boxed_slice());
    let url = spawn_redirect("/blog/base.html", body);
    let svc = DiscoveryService::with_fetcher(clipperfeed_core::discovery::default_fetcher_with(MAX_DISCOVERY_PAGE_BYTES, clipperfeed_core::net::NetworkAccess::Any));
    let got = svc.discover(&url).await.unwrap();
    // The final document URL is /blog/base.html; the expected candidate is
    // the same origin plus `expected_path`.
    let origin = url
        .trim_start_matches("http://")
        .trim_end_matches("/site");
    let expected = format!("http://{origin}{expected_path}");
    let urls: Vec<String> = got.iter().map(|c| c.url.clone()).collect();
    assert_eq!(
        urls,
        vec![expected],
        "bases {base_hrefs:?} links {link_hrefs:?}"
    );
}

#[tokio::test]
async fn base_scan_skips_unusable_bases_until_first_resolvable() {
    // Strategy #6 table row 1: ftp:// base is skipped (non-http(s)), the
    // entity base wins, later bases are never consulted. The relative
    // advertisement and the absolute-path equivalent (numeric references)
    // are the SAME feed after one decode pass.
    assert_base_scan(
        &["ftp://example.org/", "arts&amp;crafts/", "ignored/"],
        &["feed.xml?t=1&amp;u=2", "/blog/arts&#38;crafts/feed.xml?t=1&#38;u=2"],
        "/blog/arts&crafts/feed.xml?t=1&u=2",
    )
    .await;
}

#[tokio::test]
async fn base_scan_literal_ampersand_does_not_consume_later_entity() {
    // Strategy #6 table row 2: `arts&crafts&amp;design/` — the literal '&'
    // must not swallow the entity; the decoded base keeps BOTH forms and
    // the equivalent numeric advertisement deduplicates against it.
    assert_base_scan(
        &["arts&crafts&amp;design/"],
        &["feed.xml?t=1&amp;u=2", "/blog/arts&crafts&#38;design/feed.xml?t=1&#38;u=2"],
        "/blog/arts&crafts&design/feed.xml?t=1&u=2",
    )
    .await;
}

#[tokio::test]
async fn base_scan_unterminated_tail_copies_suffix_once() {
    // Strategy r5 #6 table row 1: base `ok/` + link `feed.xml?t=1&u=2`.
    // The literal '&' in the query has no later ';' or '&', so the decoder
    // hits the unterminated-tail branch. Before the fix the tail was copied
    // twice, producing an extra `/blog/ok/feed.xml?t=1&u=2&u=2` candidate.
    // The relative advertisement and the absolute-path equivalent (numeric
    // references) must deduplicate to exactly ONE candidate.
    assert_base_scan(
        &["ok/"],
        &["feed.xml?t=1&u=2", "/blog/ok/feed.xml?t=1&#38;u=2"],
        "/blog/ok/feed.xml?t=1&u=2",
    )
    .await;
}

#[tokio::test]
async fn base_scan_unterminated_tail_in_base_copies_suffix_once() {
    // Strategy r5 #6 table row 2: base `arts&crafts/` + link `feed.xml`.
    // The base's literal '&' also ends in an unterminated tail. Before the
    // fix the duplication produced an extra `/blog/arts&crafts/&crafts/feed.xml`.
    // Exactly ONE candidate on the final origin.
    assert_base_scan(
        &["arts&crafts/"],
        &["feed.xml", "/blog/arts&#38;crafts/feed.xml"],
        "/blog/arts&crafts/feed.xml",
    )
    .await;
}

#[tokio::test]
async fn base_scan_falls_back_to_final_url_when_all_bases_unusable() {
    // Strategy #6 table row 3: blank and FTP-only bases all skip; the scan
    // is exhausted, so links resolve against the FINAL url.
    assert_base_scan(
        &["", "   ", "ftp://example.org/"],
        &["feed.xml?t=1&amp;u=2"],
        "/blog/feed.xml?t=1&u=2",
    )
    .await;
}

#[tokio::test]
async fn link_href_literal_ampersand_mixed_with_entity_decodes_once() {
    // Strategy #6: repeat the mixed literal/entity case in a LINK href.
    // `a&b&amp;c` must decode to `a&b&c` in ONE pass — the literal '&'
    // keeps `b&amp;c` from being consumed as one entity; `&amp;amp;d`
    // decodes once to `&amp;d`.
    let mut responses = HashMap::new();
    responses.insert(
        "https://site.example/".to_string(),
        Canned::new(
            200,
            b"<link rel=\"alternate\" type=\"application/rss+xml\" \
               href=\"feed.xml?q=a&b&amp;c&amp;amp;d=2\">"
                .to_vec(),
            Some("text/html".into()),
        ),
    );
    let svc = DiscoveryService::with_fetcher(map_fetcher(responses).0);
    let got = svc.discover("https://site.example/").await.unwrap();
    assert_eq!(
        got.iter().map(|c| c.url.as_str()).collect::<Vec<_>>(),
        vec!["https://site.example/feed.xml?q=a&b&c&amp;d=2"],
        "literal & kept, &amp; decoded once, &amp;amp; decodes once to &amp;"
    );
}

// ---------------------------------------------------------------------------
// Real client construction (no sockets opened): policy shape
// ---------------------------------------------------------------------------

#[test]
fn http_client_builds_with_bounded_policy() {
    // Builds the real bounded client: HTTP(S) only, redirect bound. No
    // request is made — construction only, so no network is touched.
    // (reqwest does not expose the policy back out; the custom-policy
    // closure in discovery.rs is the contract under test.)
    let _client = clipperfeed_core::discovery::http_client().unwrap();
    assert!(MAX_DISCOVERY_REDIRECTS >= 1);
}

#[test]
fn redirect_bound_constant_matches_fetcher_pattern() {
    // Discovery's bound is tighter than feed fetching's (5) — one page fetch
    // should not hop far. Both re-check scheme per hop (code above).
    assert!(MAX_DISCOVERY_REDIRECTS < clipperfeed_core::fetcher::MAX_REDIRECTS);
}
#[tokio::test]
async fn publication_rss_button_takes_priority_over_article_comments() {
    let page = "https://devblogs.microsoft.com/dotnet/article/";
    let body = br#"<link rel="alternate" type="application/rss+xml" title=".NET Blog Article Comments Feed" href="feed/">
        <a title="RSS Feed" href="https://other.example/feed/"></a>
        <a aria-label="Subscribe to Our RSS Feed" href="../feed/"></a>"#;
    let (fetcher, asked) = map_fetcher(HashMap::from([(
        page.to_string(), Canned::new(200, body.to_vec(), Some("text/html".into()))
    )]));
    let feeds = DiscoveryService::with_fetcher(fetcher).discover(page).await.unwrap();
    assert_eq!(feeds.len(), 1);
    assert_eq!(feeds[0].url, "https://devblogs.microsoft.com/dotnet/feed/");
    assert!(!feeds[0].validated);
    assert_eq!(asked.lock().unwrap().len(), 1);
}
