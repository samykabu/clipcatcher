//! Network credential broker (F11, T025).
//!
//! `host_network_request` proxies through the hub's HTTP client. Constraints
//! (research R4): https-only, no redirects, ≤1 MB response, 30 s timeout, URL
//! validation. Logs only URL/status/size, never body (Principle II).
//!
//! Only public addresses are reached, by the same rules as the feed fetcher
//! (`clipperfeed_core::net`): the address in the URL is checked, and so are the
//! addresses its host name leads to, which are the ones connected to.

use clipperfeed_core::net::{check_url, PrivateAddress, PublicResolver, SystemDns};
use reqwest::dns::Resolve;
use reqwest::header::{HeaderName, HeaderValue};

use crate::types::HostError;

/// Max response size (research R4): 1 MB.
pub const MAX_RESPONSE_BYTES: usize = 1 * 1024 * 1024;
/// Per-request timeout (research R4): 30 seconds.
pub const REQUEST_TIMEOUT_MS: u64 = 30_000;

/// A validated network request made through the broker.
#[derive(Debug, Clone)]
pub struct BrokerRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

/// The response returned to the plugin.
#[derive(Debug, Clone)]
pub struct BrokerResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// A log record emitted by the broker (never contains body content).
#[derive(Debug, Clone)]
pub struct BrokerLogRecord {
    pub url: String,
    pub status: u16,
    pub response_bytes: usize,
}

/// Errors from the broker.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BrokerError {
    #[error("url not allowed: {0}")]
    UrlNotAllowed(String),
    #[error("header not allowed: {0}")]
    HeaderNotAllowed(String),
    #[error("timeout: request exceeded {0} ms")]
    Timeout(u64),
    #[error("response too large: exceeds {0} bytes")]
    ResponseTooLarge(usize),
    #[error("network error: {0}")]
    NetworkError(String),
}

impl From<BrokerError> for HostError {
    fn from(error: BrokerError) -> Self {
        match error {
            BrokerError::UrlNotAllowed(_) => HostError::UrlNotAllowed,
            BrokerError::HeaderNotAllowed(name) => HostError::PluginError(format!("header not allowed: {name}")),
            BrokerError::Timeout(_) => HostError::Timeout,
            BrokerError::ResponseTooLarge(_) => HostError::ResponseTooLarge,
            BrokerError::NetworkError(_) => HostError::NetworkError,
        }
    }
}

/// Headers that say where a request goes or how it is framed. They belong to
/// the hub: a different `Host` would reach another site than the one checked
/// and logged.
fn is_hub_header(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("proxy-")
        || ["host", "connection", "content-length", "transfer-encoding", "te", "trailer", "upgrade", "expect"]
            .contains(&name.as_str())
}

/// The network credential broker. Validates URLs and enforces the research R4
/// constraints. The actual HTTP transport is injected (so tests can run without
/// a network and the hub can supply its reqwest client).
pub struct Broker {
    /// The transport: given a validated request, perform it and return the
    /// response. Injected so the broker is testable and hub-agnostic.
    transport: Box<dyn Fn(&BrokerRequest, &(dyn Fn() -> bool + Sync)) -> Result<BrokerResponse, BrokerError> + Send + Sync>,
    log: std::sync::Mutex<Vec<BrokerLogRecord>>,
}

impl Broker {
    /// Create a broker with an injected transport.
    pub fn new(
        transport: impl Fn(&BrokerRequest) -> Result<BrokerResponse, BrokerError> + Send + Sync + 'static,
    ) -> Self {
        Broker {
            transport: Box::new(move |req, _| transport(req)),
            log: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Validate a URL per research R4 and review R6: https-only, parseable, no
    /// embedded credentials anywhere in the authority, a non-empty host, no
    /// control characters, and a host that is not a private address in any
    /// spelling (SSRF defence). What a host name leads to is checked when the
    /// transport connects.
    pub fn validate_url(url: &str) -> Result<(), BrokerError> {
        // Reject control characters anywhere (CRLF injection, whitespace tricks).
        if url.chars().any(|c| c.is_control()) {
            return Err(BrokerError::UrlNotAllowed(
                "url contains control characters".to_string(),
            ));
        }
        let parsed = url::Url::parse(url).map_err(|e| {
            BrokerError::UrlNotAllowed(format!("unparseable url: {e}"))
        })?;
        // https-only.
        if parsed.scheme() != "https" {
            return Err(BrokerError::UrlNotAllowed(
                "only https:// URLs are allowed".to_string(),
            ));
        }
        // Reject embedded credentials anywhere in the URL. The `url` crate
        // parses user:pass@ into username()/password(); a bare `@` in the
        // authority (even with empty userinfo, e.g. `https://@host/`) is also
        // rejected by scanning the authority for `@`.
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(BrokerError::UrlNotAllowed(
                "embedded credentials are not allowed".to_string(),
            ));
        }
        if authority_contains_at(url) {
            return Err(BrokerError::UrlNotAllowed(
                "embedded credentials are not allowed".to_string(),
            ));
        }
        // A non-empty host is required (rejects `https://` with no host).
        let host = parsed.host_str().ok_or_else(|| {
            BrokerError::UrlNotAllowed("url has no host".to_string())
        })?;
        if host.is_empty() {
            return Err(BrokerError::UrlNotAllowed(
                "url has an empty host".to_string(),
            ));
        }
        check_url(&parsed).map_err(|e| BrokerError::UrlNotAllowed(e.to_string()))?;
        Ok(())
    }

    /// Perform a mediated network request. Validates the URL, delegates to the
    /// transport, enforces the response size cap, and logs origin+path/status/
    /// size (never body, never query — Principle II / review R6).
    pub fn production() -> Self {
        Self { transport: Box::new(interruptible(PublicResolver(SystemDns))), log: Default::default() }
    }

    pub fn request(&self, req: BrokerRequest) -> Result<BrokerResponse, BrokerError> {
        self.request_until(req, &|| false)
    }

    pub(crate) fn request_until(&self, req: BrokerRequest, cancelled: &(dyn Fn() -> bool + Sync)) -> Result<BrokerResponse, BrokerError> {
        Self::validate_url(&req.url)?;
        for (name, value) in &req.headers {
            let valid = HeaderName::try_from(name.as_str()).is_ok() && HeaderValue::try_from(value.as_str()).is_ok();
            if !valid || is_hub_header(name) {
                return Err(BrokerError::HeaderNotAllowed(name.clone()));
            }
        }
        let resp = (self.transport)(&req, cancelled)?;
        if resp.body.len() > MAX_RESPONSE_BYTES {
            return Err(BrokerError::ResponseTooLarge(MAX_RESPONSE_BYTES));
        }
        // Log redaction: origin + path + status + size only, never body and
        // never the query string or fragment (Principle II, review R6).
        let redacted = redact_url_for_log(&req.url);
        let mut log = self.log.lock().unwrap();
        if log.len() >= MAX_LOG_RECORDS {
            // Drop the oldest record so the log stays bounded in a running hub.
            log.remove(0);
        }
        log.push(BrokerLogRecord {
            url: redacted,
            status: resp.status,
            response_bytes: resp.body.len(),
        });
        Ok(resp)
    }

    /// Take the broker log (for testing/inspection).
    pub fn take_log(&self) -> Vec<BrokerLogRecord> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }
}

/// Max broker log records retained (review R6: bounded so a running hub does
/// not grow the in-memory log without limit).
pub const MAX_LOG_RECORDS: usize = 256;

/// Reduce a URL to origin + path for logging, dropping the query and fragment
/// (review R6: the query may carry sensitive components). Falls back to the raw
/// string if it cannot be parsed (validation already ran, so this is defensive).
fn redact_url_for_log(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(parsed) => {
            let mut out = String::new();
            out.push_str(&format!("{}://", parsed.scheme()));
            if let Some(host) = parsed.host_str() {
                out.push_str(host);
            }
            if let Some(port) = parsed.port() {
                out.push_str(&format!(":{port}"));
            }
            out.push_str(parsed.path());
            out
        }
        Err(_) => url.to_string(),
    }
}

/// Whether the URL's authority (between `scheme://` and the first `/`, `?` or
/// `#`) contains an `@`, which would indicate embedded credentials (review R6,
/// including the bare-`@` case `https://@host/` that the `url` crate parses
/// with empty userinfo).
fn authority_contains_at(url: &str) -> bool {
    let Some(after_scheme) = url.split_once("://").map(|(_, rest)| rest) else {
        return false;
    };
    // The authority ends at the first path/query/fragment delimiter.
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(after_scheme);
    authority.contains('@')
}

/// Build the PRODUCTION broker transport (RS-8 / F11 T047): a reqwest client
/// with `redirect::Policy::none()` (redirects are NOT followed — closes the
/// T031 deferred sub-claim), the 30 s per-request timeout (typed `Timeout`),
/// and a streaming read that aborts past 1 MB (typed `ResponseTooLarge`). Logs
/// carry origin + path only (the broker's `request` redacts before logging).
///
/// This is the transport the hub injects into `Broker::new` for real plugin
/// network requests; tests keep using an injected mock transport (no network).
pub fn production_transport() -> impl Fn(&BrokerRequest) -> Result<BrokerResponse, BrokerError> + Send + Sync + 'static {
    transport_with(PublicResolver(SystemDns))
}

/// The transport with its own name lookup. Tests use it; the app uses
/// [`production_transport`].
#[doc(hidden)]
pub fn transport_with(
    resolver: impl Resolve + 'static,
) -> impl Fn(&BrokerRequest) -> Result<BrokerResponse, BrokerError> + Send + Sync + 'static {
    let send = interruptible(resolver);
    move |req| send(req, &|| false)
}

fn interruptible(resolver: impl Resolve + 'static)
    -> impl Fn(&BrokerRequest, &(dyn Fn() -> bool + Sync)) -> Result<BrokerResponse, BrokerError> + Send + Sync {
    let client = reqwest::Client::builder()
        // No redirects: a 3xx is returned as-is (the plugin sees the status),
        // never followed to another origin (T047 / research R6).
        .redirect(reqwest::redirect::Policy::none())
        // Connect to the addresses this resolver checked. A proxy would look
        // the name up itself, so none is used.
        .dns_resolver(std::sync::Arc::new(resolver))
        .no_proxy()
        // 30 s per-request timeout (research R4).
        .timeout(std::time::Duration::from_millis(REQUEST_TIMEOUT_MS))
        .build()
        .expect("reqwest client builds");

    move |req: &BrokerRequest, cancelled: &(dyn Fn() -> bool + Sync)| {
        // Map the method.
        let method = match req.method.to_ascii_uppercase().as_str() {
            "GET" => reqwest::Method::GET,
            "POST" => reqwest::Method::POST,
            "PUT" => reqwest::Method::PUT,
            "DELETE" => reqwest::Method::DELETE,
            "HEAD" => reqwest::Method::HEAD,
            "PATCH" => reqwest::Method::PATCH,
            other => {
                return Err(BrokerError::UrlNotAllowed(format!(
                    "unsupported method '{other}'"
                )))
            }
        };
        let mut builder = client.request(method, &req.url);
        for (k, v) in &req.headers {
            builder = builder.header(k.clone(), v.clone());
        }
        if let Some(body) = &req.body {
            builder = builder.body(body.clone());
        }
        let fetch = async move {
            let mut resp = builder.send().await.map_err(|e| {
                // A timeout surfaces as reqwest::Error::is_timeout; map it to the
                // typed BrokerError::Timeout, everything else to NetworkError.
                if e.is_timeout() {
                    BrokerError::Timeout(REQUEST_TIMEOUT_MS)
                } else if is_private_address(&e) {
                    BrokerError::UrlNotAllowed(PrivateAddress.to_string())
                } else {
                    BrokerError::NetworkError(e.to_string())
                }
            })?;
            let status = resp.status().as_u16();
            let headers = resp
                .headers()
                .iter()
                .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_string())))
                .collect();
            // Streaming read that aborts past 1 MB (T047): read in chunks and stop
            // (with a typed ResponseTooLarge) once the cap is exceeded, so an
            // oversized body is never fully buffered.
            let mut body = Vec::new();
            while let Some(chunk) = resp.chunk().await.map_err(|e| {
                if e.is_timeout() { BrokerError::Timeout(REQUEST_TIMEOUT_MS) }
                else { BrokerError::NetworkError(e.to_string()) }
            })? {
                body.extend_from_slice(&chunk);
                if body.len() > MAX_RESPONSE_BYTES {
                    return Err(BrokerError::ResponseTooLarge(MAX_RESPONSE_BYTES));
                }
            }
            Ok(BrokerResponse {
                status,
                headers,
                body: String::from_utf8_lossy(&body).to_string(),
            })
        };
        // The synchronous Wasm import can run on a Tokio worker. A scoped
        // runtime drops both the request and its sockets before returning.
        std::thread::scope(|scope| scope.spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
                .map_err(|e| BrokerError::NetworkError(e.to_string()))?;
            runtime.block_on(async {
                tokio::select! {
                    biased;
                    _ = async {
                        while !cancelled() {
                            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                        }
                    } => Err(BrokerError::NetworkError("cancelled".into())),
                    response = fetch => response,
                }
            })
        }).join().unwrap_or_else(|_| Err(BrokerError::NetworkError("transport failed".into()))))
    }
}

/// Whether the request failed because the host name leads to a private address.
fn is_private_address(error: &reqwest::Error) -> bool {
    let mut cause = std::error::Error::source(error);
    while let Some(error) = cause {
        if error.is::<PrivateAddress>() {
            return true;
        }
        cause = error.source();
    }
    false
}

#[test]
fn cancellation_interrupts_a_stalled_response() {
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    use std::io::Read;
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let peer = std::thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        stream.set_read_timeout(Some(std::time::Duration::from_secs(4))).unwrap();
        stream.read(&mut [0; 2048]).unwrap();
        flag.store(true, Ordering::Release);
        assert_eq!(stream.read(&mut [0; 1]).unwrap(), 0);
    });
    let send = interruptible(PublicResolver(SystemDns));
    let req = BrokerRequest { url: format!("http://{addr}/"), method: "GET".into(), headers: Default::default(), body: None };
    assert!(matches!(send(&req, &|| stop.load(Ordering::Acquire)),
        Err(BrokerError::NetworkError(reason)) if reason == "cancelled"));
    peer.join().unwrap();
}
