//! Broker constraint tests (F11, T031).
//! Covers FR-007 + research R4: https-only, no redirects, response size cap,
//! timeout, log redaction.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use clipperfeed_core::net::PublicResolver;
use clipperfeed_plugin_host::broker::{
    transport_with, Broker, BrokerError, BrokerRequest, BrokerResponse, MAX_RESPONSE_BYTES,
};

/// A transport that returns a canned successful response.
fn ok_transport() -> impl Fn(&BrokerRequest) -> Result<BrokerResponse, BrokerError> {
    |_| Ok(BrokerResponse {
        status: 200,
        headers: vec![("content-type".to_string(), "text/plain".to_string())],
        body: "ok".to_string(),
    })
}

#[test]
fn https_url_accepted() {
    let broker = Broker::new(ok_transport());
    let result = broker.request(BrokerRequest {
        url: "https://example.com/data".to_string(),
        method: "GET".to_string(),
        headers: Vec::new(),
        body: None,
    });
    assert!(result.is_ok(), "https should be allowed: {result:?}");
}

#[test]
fn non_https_url_rejected() {
    let broker = Broker::new(ok_transport());
    for url in [
        "http://example.com/data",
        "file:///etc/passwd",
        "ftp://example.com/x",
        "example.com/data",
    ] {
        let err = broker
            .request(BrokerRequest {
                url: url.to_string(),
                method: "GET".to_string(),
                headers: Vec::new(),
                body: None,
            })
            .unwrap_err();
        assert!(
            matches!(err, BrokerError::UrlNotAllowed(_)),
            "url '{url}' should be rejected, got: {err:?}"
        );
    }
}

#[test]
fn embedded_credentials_rejected() {
    let broker = Broker::new(ok_transport());
    let err = broker
        .request(BrokerRequest {
            url: "https://user:pass@example.com/data".to_string(),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
        })
        .unwrap_err();
    assert!(matches!(err, BrokerError::UrlNotAllowed(_)), "got: {err:?}");
}

#[test]
fn response_too_large_rejected() {
    // A transport returning a body larger than the cap.
    let broker = Broker::new(|_req| {
        Ok(BrokerResponse {
            status: 200,
            headers: Vec::new(),
            body: "x".repeat(MAX_RESPONSE_BYTES + 1),
        })
    });
    let err = broker
        .request(BrokerRequest {
            url: "https://example.com/big".to_string(),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
        })
        .unwrap_err();
    assert!(matches!(err, BrokerError::ResponseTooLarge(_)), "got: {err:?}");
}

#[test]
fn response_at_cap_accepted() {
    let broker = Broker::new(|_req| {
        Ok(BrokerResponse {
            status: 200,
            headers: Vec::new(),
            body: "x".repeat(MAX_RESPONSE_BYTES),
        })
    });
    let result = broker.request(BrokerRequest {
        url: "https://example.com/exact".to_string(),
        method: "GET".to_string(),
        headers: Vec::new(),
        body: None,
    });
    assert!(result.is_ok(), "exact-cap body should be allowed: {result:?}");
}

#[test]
fn log_redaction_no_body() {
    // The broker log records URL/status/size but never the body content.
    let broker = Broker::new(|_req| {
        Ok(BrokerResponse {
            status: 201,
            headers: Vec::new(),
            body: "SECRET-ARTICLE-TEXT".to_string(),
        })
    });
    broker
        .request(BrokerRequest {
            url: "https://example.com/secret".to_string(),
            method: "POST".to_string(),
            headers: Vec::new(),
            body: Some("request-body".to_string()),
        })
        .unwrap();
    let log = broker.take_log();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].url, "https://example.com/secret");
    assert_eq!(log[0].status, 201);
    assert_eq!(log[0].response_bytes, "SECRET-ARTICLE-TEXT".len());
    // The log record struct has no body field at all — redaction by design.
}

#[test]
fn transport_error_propagates() {
    let broker = Broker::new(|_req| Err(BrokerError::NetworkError("dns fail".to_string())));
    let err = broker
        .request(BrokerRequest {
            url: "https://example.com/x".to_string(),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
        })
        .unwrap_err();
    assert!(matches!(err, BrokerError::NetworkError(_)), "got: {err:?}");
}

// --- Review R6 additions: SSRF host policy, control chars, empty host, ---
// --- query redaction, bounded log. ---

fn get(url: &str) -> clipperfeed_plugin_host::broker::BrokerRequest {
    clipperfeed_plugin_host::broker::BrokerRequest {
        url: url.to_string(),
        method: "GET".to_string(),
        headers: Vec::new(),
        body: None,
    }
}

#[test]
fn loopback_and_private_hosts_rejected() {
    // SSRF defence (review R6): loopback, link-local (cloud metadata), private
    // ranges and `localhost` are blocked even though they are https.
    let broker = Broker::new(ok_transport());
    for url in [
        "https://127.0.0.1/admin",
        "https://localhost:8443/x",
        "https://LOCALHOST/x",
        "https://169.254.169.254/latest/meta-data",
        "https://10.0.0.5/x",
        "https://192.168.1.1/x",
        "https://172.16.0.1/x",
        "https://0.0.0.0/x",
    ] {
        let err = broker.request(get(url)).unwrap_err();
        assert!(
            matches!(err, BrokerError::UrlNotAllowed(_)),
            "url '{url}' should be blocked by host policy, got: {err:?}"
        );
    }
}

#[test]
fn userinfo_variants_rejected() {
    // Review R6: embedded credentials are rejected wherever they appear in the
    // authority, including without a following `/`.
    let broker = Broker::new(ok_transport());
    for url in [
        "https://user:pass@example.com",
        "https://user:pass@example.com?x=1",
        "https://user@example.com#f",
        "https://@example.com/x",
    ] {
        let err = broker.request(get(url)).unwrap_err();
        assert!(
            matches!(err, BrokerError::UrlNotAllowed(_)),
            "url '{url}' with userinfo should be rejected, got: {err:?}"
        );
    }
}

#[test]
fn empty_host_and_control_chars_rejected() {
    let broker = Broker::new(ok_transport());
    // `https://` with no host.
    let err = broker.request(get("https://")).unwrap_err();
    assert!(matches!(err, BrokerError::UrlNotAllowed(_)), "got: {err:?}");
    // Control characters (CRLF injection / whitespace tricks).
    let err = broker
        .request(get("https://example.com/x\r\nHost: evil"))
        .unwrap_err();
    assert!(
        matches!(err, BrokerError::UrlNotAllowed(_)),
        "control chars should be rejected, got: {err:?}"
    );
    let err = broker.request(get("https://exa mple.com/x")).unwrap_err();
    assert!(
        matches!(err, BrokerError::UrlNotAllowed(_)),
        "space in host should be rejected, got: {err:?}"
    );
}

#[test]
fn log_redacts_query_and_fragment() {
    // Review R6 / Principle II: the log keeps origin + path, never the query
    // (which may carry sensitive components) or the fragment.
    let broker = Broker::new(ok_transport());
    broker
        .request(get("https://example.com/path?token=SECRET&x=1#frag"))
        .unwrap();
    let log = broker.take_log();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].url, "https://example.com/path");
    assert!(
        !log[0].url.contains("SECRET"),
        "query must be redacted, got: {}",
        log[0].url
    );
    assert!(!log[0].url.contains("frag"), "fragment must be dropped");
}

#[test]
fn log_is_bounded() {
    // Review R6: the in-memory log must not grow without limit in a running hub.
    let broker = Broker::new(ok_transport());
    for i in 0..(clipperfeed_plugin_host::broker::MAX_LOG_RECORDS + 50) {
        broker.request(get(&format!("https://example.com/{i}"))).unwrap();
    }
    let log = broker.take_log();
    assert_eq!(
        log.len(),
        clipperfeed_plugin_host::broker::MAX_LOG_RECORDS,
        "log must be capped at MAX_LOG_RECORDS"
    );
}

// --- RS-8 T047: production broker transport (redirect::Policy::none, 30 s
// timeout, streaming abort past 1 MB). The transport itself needs a real
// network, so these tests verify construction + that the broker's
// transport-independent constraints (SSRF URL policy, response-size cap) hold
// when the production transport is wired in. ---

#[test]
fn production_transport_constructs() {
    // The production transport builds without panic (reqwest blocking client
    // with no-redirect policy + 30 s timeout).
    let broker = Broker::new(clipperfeed_plugin_host::broker::production_transport());
    // A blocked (loopback) host is rejected by URL validation BEFORE the
    // transport is reached (SSRF defence, review R6) — no network needed.
    let err = broker
        .request(BrokerRequest {
            url: "https://127.0.0.1/data".to_string(),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
        })
        .unwrap_err();
    assert!(
        matches!(err, BrokerError::UrlNotAllowed(_)),
        "loopback host should be blocked by SSRF policy, got: {err:?}"
    );
}

#[test]
fn production_transport_rejects_non_https_before_network() {
    let broker = Broker::new(clipperfeed_plugin_host::broker::production_transport());
    let err = broker
        .request(BrokerRequest {
            url: "http://example.com/data".to_string(),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
        })
        .unwrap_err();
    assert!(
        matches!(err, BrokerError::UrlNotAllowed(_)),
        "non-https should be rejected before the transport, got: {err:?}"
    );
}

#[test]
fn response_size_cap_enforced_with_production_transport_shape() {
    // The broker enforces MAX_RESPONSE_BYTES on the transport's response
    // regardless of which transport produced it. A mock returning an oversized
    // body exercises the cap the production transport's streaming read also
    // enforces (T047).
    let big = Broker::new(|_req| {
        Ok(BrokerResponse {
            status: 200,
            headers: vec![],
            body: "x".repeat(MAX_RESPONSE_BYTES + 1),
        })
    });
    let err = big
        .request(BrokerRequest {
            url: "https://example.com/big".to_string(),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
        })
        .unwrap_err();
    assert!(
        matches!(err, BrokerError::ResponseTooLarge(_)),
        "oversized response should be capped, got: {err:?}"
    );
}

// --- Private addresses: every spelling, and names that lead to one. ---

#[test]
fn every_spelling_of_a_private_address_is_refused() {
    let broker = Broker::new(ok_transport());
    for url in [
        "https://[::1]/x",
        "https://[::]/x",
        "https://[::ffff:127.0.0.1]/x",
        "https://[::ffff:192.168.1.1]/x",
        "https://[fd00::1]/x",
        "https://[fe80::1]/x",
        "https://[64:ff9b::7f00:1]/x",
        "https://2130706433/x",
        "https://0x7f.1/x",
        "https://100.64.0.1/x",
        "https://localhost./x",
        "https://a.localhost/x",
    ] {
        let result = broker.request(get(url));
        assert!(matches!(result, Err(BrokerError::UrlNotAllowed(_))), "{url}: {result:?}");
    }
    assert!(broker.request(get("https://[2606:4700:4700::1111]/x")).is_ok());
}

/// A pretend DNS. Every lookup takes the next answer; the last one repeats.
struct Answers(Vec<&'static str>, Arc<AtomicUsize>);

impl reqwest::dns::Resolve for Answers {
    fn resolve(&self, _name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let turn = self.1.fetch_add(1, Ordering::SeqCst).min(self.0.len() - 1);
        let found: Vec<std::net::SocketAddr> = self.0[turn]
            .split(' ')
            .map(|ip| (ip.parse::<std::net::IpAddr>().unwrap(), 0).into())
            .collect();
        Box::pin(std::future::ready(Ok(Box::new(found.into_iter()) as reqwest::dns::Addrs)))
    }
}

fn local_listener() -> (std::net::TcpListener, u16) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

#[test]
fn a_name_that_leads_to_a_private_address_is_refused_before_any_traffic() {
    for answer in ["127.0.0.1", "10.0.0.5", "169.254.169.254", "::1", "::ffff:127.0.0.1", "127.0.0.1 fd00::1"] {
        let (listener, port) = local_listener();
        let broker = Broker::new(transport_with(PublicResolver(Answers(vec![answer], Arc::default()))));
        let result = broker.request(get(&format!("https://innocent.example:{port}/x")));
        assert!(matches!(result, Err(BrokerError::UrlNotAllowed(_))), "{answer}: {result:?}");
        assert!(listener.accept().is_err(), "{answer}: the broker connected");
    }
}

/// The transport the app ships, with the real DNS of this computer.
#[cfg(windows)]
#[test]
fn the_name_of_this_computer_is_refused() {
    let name = std::env::var("COMPUTERNAME").unwrap();
    let broker = Broker::new(clipperfeed_plugin_host::broker::production_transport());
    let result = broker.request(get(&format!("https://{name}/x")));
    assert!(matches!(result, Err(BrokerError::UrlNotAllowed(_))), "{result:?}");
}

/// DNS rebinding: the first answer is public, the next one is this computer.
/// Only one lookup is made for a request, so nobody can swap the address after
/// the check, and a later request is checked again.
#[test]
fn an_answer_that_changes_after_the_check_is_not_used() {
    let (listener, port) = local_listener();
    let lookups = Arc::new(AtomicUsize::new(0));
    let dns = Answers(vec!["203.0.113.1 127.0.0.1", "127.0.0.1"], Arc::clone(&lookups));
    let checked = PublicResolver(dns);
    let first = block_on(reqwest::dns::Resolve::resolve(&checked, "innocent.example".parse().unwrap()));
    let first: Vec<String> = first.unwrap().map(|a| a.ip().to_string()).collect();
    assert_eq!(first, ["203.0.113.1"], "only the public address is connected to");

    let broker = Broker::new(transport_with(checked));
    let result = broker.request(get(&format!("https://innocent.example:{port}/x")));
    assert!(matches!(result, Err(BrokerError::UrlNotAllowed(_))), "{result:?}");
    assert_eq!(lookups.load(Ordering::SeqCst), 2, "one lookup per request");
    assert!(listener.accept().is_err(), "the broker connected");
}

/// A redirect is handed to the plugin and never followed, so it can't lead to
/// an address nobody checked. The server is on this computer, which only the
/// unfiltered lookup of this test can reach.
#[test]
fn a_redirect_is_not_followed() {
    use std::io::{Read, Write};
    let (target, target_port) = local_listener();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let served = std::thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let _ = stream.read(&mut [0; 2048]);
        write!(stream, "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{target_port}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    });
    let send = transport_with(Answers(vec!["127.0.0.1"], Arc::default()));
    let response = send(&get(&format!("http://innocent.example:{port}/x"))).unwrap();
    served.join().unwrap();
    assert_eq!(response.status, 302);
    assert!(target.accept().is_err(), "the redirect was followed");
}

/// For futures that are ready at once.
fn block_on<T>(mut future: std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>>) -> T {
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    match future.as_mut().poll(&mut context) {
        std::task::Poll::Ready(value) => value,
        std::task::Poll::Pending => panic!("not ready"),
    }
}
