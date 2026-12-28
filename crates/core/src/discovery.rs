//! Desktop feed discovery (F04): recognize a direct feed URL, or fetch a
//! page and resolve its advertised RSS/Atom `rel=alternate` links against
//! the page base. Candidates are deduplicated and validated before the
//! caller adds a subscription; "none found" is an empty list, never an
//! error (the UI falls back to manual URL entry).
//!
//! Outbound policy mirrors the feed fetcher ([`crate::fetcher::build_client`]):
//! HTTP(S) only, redirects bounded and re-checked per hop, byte-capped
//! responses. The fetch step is injectable ([`Fetcher`]) so tests are
//! deterministic and offline; the default [`HttpFetcher`] is the real one.
//!
//! HTML scanning is intentionally minimal for M2: a targeted scan of
//! `<link>` tags for `rel`/`type`/`href`, attribute order and quoting
//! (single, double, unquoted) tolerant, whitespace tolerant. Not a full
//! HTML parser — adversarial/malformed markup hardening is a later pass.

use std::borrow::Cow;
use std::sync::Arc;

use url::Url;

use crate::net::{HttpClient, NetworkAccess};
use crate::error::{Error, Result};
use crate::subscriptions::normalize_feed_url;

/// Hard cap on a fetched HTML page for autodiscovery scanning. Feeds
/// validate against the feed lane's cap ([`crate::feed::MAX_FEED_BYTES`]);
/// an HTML page that large is not worth scanning.
pub const MAX_DISCOVERY_PAGE_BYTES: usize = 2 * 1024 * 1024;

/// One discovered feed candidate (F04). Mirrors the desktop DTO in
/// `apps/desktop/src-tauri/src/services.rs` (field names are pinned).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedCandidate {
    /// Resolved absolute feed URL.
    pub url: String,
    /// Feed title from the link tag's `title` attribute, if any.
    pub title: Option<String>,
    /// "rss" | "atom" | "unknown".
    pub format: String,
    /// True when a validate fetch succeeded (F04: validate before adding).
    pub validated: bool,
}

/// One fetched document. `final_url` is the post-redirect URL: relative
/// hrefs and `<base href>` resolve against it, NOT the input URL (M2
/// review #6: a 302 moves the resolution base).
#[derive(Debug, Clone)]
pub struct FetchedPage {
    pub status: u16,
    pub body: Vec<u8>,
    pub content_type: Option<String>,
    pub final_url: String,
}

/// Fetches one URL and returns the fetched page (final URL included).
/// Injectable so discovery logic is deterministic in tests (no network).
pub type Fetcher = Arc<dyn Fn(&str) -> futures_util::future::BoxFuture<'_, Result<FetchedPage>> + Send + Sync>;

/// Build the default fetcher: bounded client (HTTP(S) only, redirects
/// bounded and scheme re-checked per hop — same policy as
/// [`crate::fetcher::build_client`]), body capped at `max_bytes` with a
/// RUNNING cap (the transfer aborts the moment the cumulative count exceeds
/// it, so an oversized document is rejected before the remainder arrives —
/// M2 review #5), explicit per-request deadline, final (post-redirect) URL
/// returned for link resolution.
pub fn default_fetcher(max_bytes: usize) -> Fetcher {
    default_fetcher_with(max_bytes, NetworkAccess::Public)
}

/// [`default_fetcher`] with an explicit address policy.
pub fn default_fetcher_with(max_bytes: usize, access: NetworkAccess) -> Fetcher {
    let client = HttpClient::new(access, MAX_DISCOVERY_REDIRECTS)
        .expect("http client builds with valid bounds");
    Arc::new(move |url: &str| {
        let client = client.clone();
        let url = url.to_string();
        Box::pin(async move {
            let response = client
                .get(&url)?
                .timeout(DISCOVERY_REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|e| Error::NotSupported(format!("discovery fetch failed: {}", e.without_url())))?;
            let status = response.status().as_u16();
            let content_type = response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            // Final URL after redirects: the base for resolving hrefs (#6).
            // Captured before the body stream consumes the response.
            let final_url = response.url().as_str().to_string();
            // Stream with a running cap, like the feed fetcher: stop the
            // transfer the moment the cap is exceeded.
            use futures_util::StreamExt;
            let mut stream = response.bytes_stream();
            let mut bytes = Vec::new();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|e| {
                    Error::NotSupported(format!("discovery body read failed: {}", e.without_url()))
                })?;
                if bytes.len() + chunk.len() > max_bytes {
                    return Err(Error::NotSupported(format!(
                        "discovery document exceeds the {max_bytes} byte limit"
                    )));
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(FetchedPage {
                status,
                body: bytes,
                content_type,
                final_url,
            })
        })
    })
}

/// Explicit deadline for one discovery request (connect + body), mirroring
/// the feed fetcher's [`crate::fetcher::DEFAULT_FETCH_TIMEOUT`]. M2 review
/// #5: the client must not wait indefinitely.
pub const DISCOVERY_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Build a bounded reqwest client: HTTP(S) only, redirects re-checked per
/// hop (bounded), no cookie jar. Discovery uses a tighter redirect bound
/// than feed fetching (3 vs 5) because one page fetch should not hop far.
/// The per-request deadline is set on each request
/// ([`DISCOVERY_REQUEST_TIMEOUT`]), not on the client.
pub fn http_client() -> Result<HttpClient> {
    HttpClient::new(NetworkAccess::Public, MAX_DISCOVERY_REDIRECTS)
}

/// Maximum redirects followed during discovery page fetches.
pub const MAX_DISCOVERY_REDIRECTS: usize = 3;

/// The discovery service (F04). Owns the fetcher (injectable) and calls the
/// feed lane's [`crate::feed::parse_feed`] for validation.
#[derive(Clone)]
pub struct DiscoveryService {
    fetcher: Fetcher,
}

impl Default for DiscoveryService {
    fn default() -> Self {
        Self {
            fetcher: default_fetcher(MAX_DISCOVERY_PAGE_BYTES),
        }
    }
}

impl DiscoveryService {
    /// Build with an injected fetcher (tests; or a caller supplying its own
    /// bounded client).
    pub fn with_fetcher(fetcher: Fetcher) -> Self {
        Self { fetcher }
    }

    /// Discover feed candidates for a URL (F04).
    ///
    /// - A URL that parses as a direct feed (validated via fetch + parse)
    ///   returns a candidate list of one.
    /// - Otherwise the URL is fetched as a page and its advertised
    ///   `rel=alternate` RSS/Atom links are resolved against the FINAL
    ///   (post-redirect) document URL, applying the page's `<base href>`
    ///   when present, then deduplicated in document order.
    /// - An empty list means "none found" — the caller offers manual entry.
    pub async fn discover(&self, url: &str) -> Result<Vec<FeedCandidate>> {
        let url = url.trim();
        if url.is_empty() {
            return Err(Error::InvalidFeedUrl("empty url".into()));
        }
        // Destination policy before the first hop: http(s) only.
        let parsed_input = Url::parse(url)
            .map_err(|e| Error::InvalidFeedUrl(e.to_string()))?;
        if !matches!(parsed_input.scheme(), "http" | "https") {
            return Err(Error::InvalidFeedUrl(format!(
                "unsupported scheme '{}' (expected http or https)",
                parsed_input.scheme()
            )));
        }
        // One fetch, used for both roles: if the body parses as a feed it is
        // a direct feed candidate; otherwise the same bytes are scanned as
        // an HTML page (no second fetch of the same URL).
        let page = (self.fetcher)(url).await?;
        // HTTP status FIRST (M2 review #11): a non-2xx response is an error
        // even when its body happens to parse as a feed — a 503 carrying
        // valid RSS must never yield a validated candidate.
        if !(200..300).contains(&page.status) {
            return Err(Error::InvalidFeedUrl(format!(
                "page fetch returned HTTP {}",
                page.status
            )));
        }
        if let Some(feed) = parse_feed_summary(&page.body) {
            return Ok(vec![FeedCandidate {
                // Normalize the FINAL url: a redirect to a feed URL means
                // the feed lives at the final location.
                url: normalize_feed_url(&page.final_url)?,
                title: feed.title,
                format: feed.format,
                validated: true,
            }]);
        }
        let text = String::from_utf8_lossy(&page.body);
        // Resolution base: the FINAL document URL after redirects (#6), not
        // the input url.
        let final_url = Url::parse(&page.final_url)
            .map_err(|e| Error::InvalidFeedUrl(e.to_string()))?;
        let mut seen = std::collections::HashSet::new();
        let mut candidates = Vec::new();
        // Base decision lives in the base scan (M2 review #6 round-4): walk
        // the `<base href>` values in document order, decode each exactly
        // once, and keep the FIRST one that resolves to http(s) against the
        // final URL. Skip join failures and non-http(s) results; fall back
        // to the final URL only after exhausting the scan.
        let mut base = final_url.clone();
        for raw_href in extract_base_hrefs(&text) {
            let decoded = decode_entities(&raw_href);
            if decoded.trim().is_empty() {
                continue; // blank after decoding: skip
            }
            if let Ok(b) = final_url.join(decoded.as_ref()) {
                if matches!(b.scheme(), "http" | "https") {
                    base = b;
                    break; // first usable base wins
                }
            }
            // Join failure or non-http(s): continue to the next value.
        }
        for link in extract_alternate_links(&text) {
            // Entity-decoded href resolved against the resolved base; skip
            // anything that is not an absolute http(s) URL after resolution.
            let resolved = match base.join(&decode_entities(&link.href)) {
                Ok(u) if matches!(u.scheme(), "http" | "https") => u,
                _ => continue,
            };
            let normalized = match normalize_feed_url(resolved.as_str()) {
                Ok(n) => n,
                Err(_) => continue, // non-http(s) or malformed; skip
            };
            if !seen.insert(normalized.clone()) {
                continue; // duplicate href (F04: deduplicate candidates)
            }
            candidates.push(FeedCandidate {
                url: normalized,
                title: link.title,
                format: link.format,
                validated: false, // caller validates before adding (F04)
            });
        }
        // Match the extension when a blog advertises only article comments
        // in its head. Use an explicit same-origin RSS button, never a guessed URL.
        let comments = |feed: &FeedCandidate| {
            let title = feed.title.as_deref().unwrap_or_default().to_ascii_lowercase();
            let mut words = title.split_whitespace().rev();
            words.next() == Some("feed") && matches!(words.next(), Some("comments" | "comment"))
        };
        if candidates.iter().any(|feed| !comments(feed)) {
            candidates.retain(|feed| !comments(feed));
        } else if !candidates.is_empty() {
            for (name, raw) in html_start_tags(&text) {
                if !name.eq_ignore_ascii_case("a") { continue; }
                let attrs = parse_attributes(raw);
                if !attrs.iter().any(|a| matches!(a.name.as_ref(), "title" | "aria-label")
                    && matches!(a.value.trim().to_ascii_lowercase().as_str(),
                        "rss" | "rss feed" | "subscribe to rss" | "subscribe to rss feed"
                        | "subscribe to our rss" | "subscribe to our rss feed")) { continue; }
                let Some(href) = attrs.iter().find(|a| a.name == "href" && !a.value.trim().is_empty()) else { continue };
                let Ok(link) = base.join(&decode_entities(&href.value)) else { continue };
                if link.origin() != final_url.origin() || !link.username().is_empty() || link.password().is_some() { continue; }
                let Ok(url) = normalize_feed_url(link.as_str()) else { continue };
                if !seen.contains(&url) {
                    return Ok(vec![FeedCandidate { url, title: None, format: "rss".into(), validated: false }]);
                }
            }
        }
        Ok(candidates)
    }

    /// Validate a feed URL: fetch + parse with the feed lane's parser.
    /// `Ok(true)` valid, `Ok(false)` invalid/unsupported. Errors only for
    /// policy violations (non-http(s)) or transport failures the caller
    /// should see (the desktop trait maps these to `Err(String)`).
    pub async fn validate(&self, url: &str) -> Result<bool> {
        let url = url.trim();
        // Destination policy before the first hop: http(s) only.
        let parsed = Url::parse(url)
            .map_err(|e| Error::InvalidFeedUrl(e.to_string()))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(Error::InvalidFeedUrl(format!(
                "unsupported scheme '{}' (expected http or https)",
                parsed.scheme()
            )));
        }
        let page = (self.fetcher)(url).await?;
        if !(200..300).contains(&page.status) {
            return Ok(false);
        }
        Ok(parse_feed_summary(&page.body).is_some())
    }
}

/// Parse document bytes as a feed (the feed lane's parser), returning a
/// minimal summary. `None` when the document is not a parseable feed.
/// The discovery byte cap bounds the body before this is reached; the
/// feed-lane cap is re-checked here for injected fetchers that ignore it.
fn parse_feed_summary(body: &[u8]) -> Option<ParsedFeedSummary> {
    if body.len() > crate::feed::MAX_FEED_BYTES {
        return None; // discovery rejects oversized docs at the fetcher; a
                     // non-feed oversized doc simply is not a candidate.
    }
    match crate::feed::parse_feed(body) {
        Ok(report) => Some(ParsedFeedSummary {
            // The feed's own name. An article's title is never a feed's name.
            title: report.title.clone(),
            format: detect_feed_format(body),
        }),
        Err(_) => None,
    }
}

/// Minimal summary of a successfully parsed feed document.
struct ParsedFeedSummary {
    title: Option<String>,
    format: String,
}

/// One advertised `<link rel=alternate ...>` feed link found in a page.
struct AlternateLink {
    href: String,
    title: Option<String>,
    format: String,
}

fn is_tag_name_boundary(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b'/' | b'>')
}

fn tag_name_end(tag: &str) -> usize {
    tag.bytes().position(is_tag_name_boundary).unwrap_or(tag.len())
}

fn find_tag_end(bytes: &[u8], name_end: usize) -> Option<(usize, bool)> {
    let mut tail = &bytes[name_end..];
    loop {
        tail = tail.trim_ascii_start();
        match tail {
            [b'>', ..] => return Some((bytes.len() - tail.len(), false)),
            [b'/', b'>', ..] => return Some((bytes.len() - tail.len() + 1, true)),
            [b'/', rest @ ..] => {
                tail = rest;
                continue;
            }
            [] => return None,
            [_, rest @ ..] => tail = rest,
        }

        // Recovered names may start with '='. Only a later '=' starts a value.
        let attr_end = tail
            .iter()
            .position(|&byte| is_tag_name_boundary(byte) || byte == b'=')
            .unwrap_or(tail.len());
        tail = tail[attr_end..].trim_ascii_start();
        if let [b'=', rest @ ..] = tail {
            let value = rest.trim_ascii_start();
            tail = match value {
                [quote @ (b'"' | b'\''), rest @ ..] => {
                    let end = rest.iter().position(|byte| byte == quote)?;
                    &rest[end + 1..]
                }
                _ => {
                    let end = value
                        .iter()
                        .position(|byte| byte.is_ascii_whitespace() || *byte == b'>')
                        .unwrap_or(value.len());
                    &value[end..]
                }
            };
        }
    }
}

fn after_text_element<'a>(html: &'a str, name: &str) -> &'a str {
    let bytes = html.as_bytes();
    let close = html.match_indices("</").find_map(|(offset, _)| {
        let start = offset + 2;
        let boundary = start + name.len();
        let matching_name = bytes
            .get(start..boundary)
            .is_some_and(|closing| closing.eq_ignore_ascii_case(name.as_bytes()));
        (matching_name && bytes.get(boundary).is_some_and(|&byte| is_tag_name_boundary(byte)))
            .then_some(boundary)
    });
    close
        .and_then(|boundary| find_tag_end(bytes, boundary))
        .map_or("", |(end, _)| &html[end + 1..])
}

/// Local text projection for cached feed content, with no URL or asset processing.
pub(crate) fn project_html_text(mut input: &str) -> Cow<'_, str> {
    if !input.contains(['<', '&']) {
        return Cow::Borrowed(input);
    }
    // shortcut: targeted tag scanning and entity subset, use an HTML tree if estimates need rendering parity.
    const HIDDEN: &[&str] = &["script", "style", "iframe", "template", "object", "noscript", "svg", "head"];
    const BLOCK: &[&str] = &[
        "p", "div", "br", "hr", "li", "td", "th", "tr", "pre", "blockquote", "section",
        "article", "h1", "h2", "h3", "h4", "h5", "h6",
    ];

    let mut text = String::new();
    while let Some((before, tail)) = input.split_once('<') {
        text.push_str(before);
        if let Some(comment) = tail.strip_prefix("!--") {
            input = comment.split_once("-->").map_or("", |(_, rest)| rest);
            continue;
        }
        if tail.starts_with(['!', '?']) {
            input = tail.split_once('>').map_or("", |(_, rest)| rest);
            continue;
        }
        let closing = tail.starts_with('/');
        let token = tail.strip_prefix('/').unwrap_or(tail);
        if !token.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
            text.push('<');
            input = tail;
            continue;
        }
        let name_end = tag_name_end(token);
        let Some((end, _)) = find_tag_end(token.as_bytes(), name_end) else {
            input = "";
            break;
        };
        let name = &token[..name_end];
        input = &token[end + 1..];
        if !closing && HIDDEN.iter().any(|tag| name.eq_ignore_ascii_case(tag)) {
            input = after_text_element(input, name);
        } else if BLOCK.iter().any(|tag| name.eq_ignore_ascii_case(tag)) {
            text.push(' ');
        }
    }
    text.push_str(input);
    Cow::Owned(decode_entities(&text.replace("&nbsp;", " ")).into_owned())
}

// Advance over each complete token before exposing start-tag attributes.
fn html_start_tags(mut html: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut comment = "";
    let mut foreign_depth = 0usize;
    std::iter::from_fn(move || loop {
        let in_comment = !comment.is_empty();
        let remaining = if in_comment { &mut comment } else { &mut html };
        let Some(open) = remaining.find('<') else {
            if in_comment {
                comment = "";
                continue;
            }
            return None;
        };
        let tail = &remaining[open + 1..];
        *remaining = tail;
        if !in_comment {
            if let Some(body) = tail.strip_prefix("!--") {
                // Keep the pinned source-comment scan confined to the comment.
                (comment, html) = body.split_once("-->").unwrap_or((body, ""));
                continue;
            }
            if foreign_depth > 0 {
                if let Some(body) = tail.strip_prefix("![CDATA[") {
                    html = body.split_once("]]>").map_or("", |(_, rest)| rest);
                    continue;
                }
            }
            if tail.starts_with(['!', '?']) {
                html = tail.split_once('>').map_or("", |(_, rest)| rest);
                continue;
            }
        }
        let closing = tail.starts_with('/');
        let token = tail.strip_prefix('/').unwrap_or(tail);
        if !token.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
            continue;
        }
        let name_end = tag_name_end(token);
        let Some((end, self_closing)) = find_tag_end(token.as_bytes(), name_end) else {
            *remaining = "";
            continue;
        };
        *remaining = &token[end + 1..];
        let tag = &token[..end];
        let (name, attrs) = tag.split_at(name_end);
        if !in_comment {
            // shortcut: approximate foreign context for CDATA, use HTML tree construction for integration points in M5.
            if name.eq_ignore_ascii_case("svg") || name.eq_ignore_ascii_case("math") {
                if closing {
                    foreign_depth = foreign_depth.saturating_sub(1);
                } else if !self_closing {
                    foreign_depth += 1;
                }
            }
            if !closing {
                if name.eq_ignore_ascii_case("plaintext") && foreign_depth == 0 {
                    html = "";
                    continue;
                }
                let raw = ["script", "style"].iter().any(|n| name.eq_ignore_ascii_case(n));
                let html_text = ["title", "textarea", "iframe", "xmp", "noembed", "noframes"]
                    .iter().any(|n| name.eq_ignore_ascii_case(n));
                if raw || (foreign_depth == 0 && html_text) {
                    html = after_text_element(html, name);
                    continue;
                }
            }
        }
        if !closing {
            return Some((name, attrs));
        }
    })
}

/// Extract advertised RSS/Atom `rel=alternate` links from an HTML document.
///
/// Minimal targeted scan (M2 scope): finds `<link>` tags whose `rel`
/// includes `alternate` (case-insensitive, whitespace/quote tolerant) and
/// whose `type` is `application/rss+xml` or `application/atom+xml`.
/// Attribute order varies; href/type may appear in any order; single,
/// double or unquoted attribute values are accepted. Malformed markup is
/// skipped, not parsed — hardening is a later pass.
fn extract_alternate_links(html: &str) -> Vec<AlternateLink> {
    let mut out = Vec::new();
    for (name, attrs) in html_start_tags(html) {
        if !name.eq_ignore_ascii_case("link") {
            continue;
        }
        let attrs = parse_attributes(attrs);
        let attr = |name: &str| attrs.iter().find(|a| a.name == name).map(|a| a.value.as_ref());
        let rel = attr("rel").unwrap_or("");
        let rel_is_alternate = rel
            .split_whitespace()
            .any(|t| t.eq_ignore_ascii_case("alternate"));
        if !rel_is_alternate {
            continue;
        }
        let format = match attr("type") {
            Some(t) if t.eq_ignore_ascii_case("application/rss+xml") => "rss",
            Some(t) if t.eq_ignore_ascii_case("application/atom+xml") => "atom",
            _ => continue, // rel=alternate but not a feed type: skip
        };
        let Some(href) = attr("href").map(|s| s.trim()) else {
            continue; // no href: unusable
        };
        if href.is_empty() {
            continue;
        }
        out.push(AlternateLink {
            href: href.to_string(),
            title: attr("title")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            format: format.to_string(),
        });
    }
    out
}

/// The address of the first real picture in a piece of HTML. Tracking pixels
/// and inline data are passed over.
pub(crate) fn first_picture(html: &str) -> Option<String> {
    html_start_tags(html).filter(|(name, _)| name.eq_ignore_ascii_case("img")).find_map(|(_, attrs)| {
        let attrs = parse_attributes(attrs);
        let attr = |name: &str| attrs.iter().find(|a| a.name == name).map(|a| a.value.trim());
        let tiny = |name: &str| attr(name).and_then(|v| v.trim_end_matches("px").parse::<f32>().ok()).is_some_and(|v| v < 32.0);
        let src = attr("src").filter(|src| !src.is_empty() && !src.starts_with("data:"))?;
        (!tiny("width") && !tiny("height")).then(|| src.to_owned())
    })
}

/// Parse a slice of tag attributes into (name, value) pairs. Attribute
/// values may be double-quoted, single-quoted or unquoted; names are
/// lowercased; extra whitespace tolerated. Duplicate names: first wins
/// (document order).
fn parse_attributes(s: &str) -> Vec<Attr<'_>> {
    let bytes = s.as_bytes();
    let mut out: Vec<Attr<'_>> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        // Skip whitespace and stray '/' or '>' (XHTML-style self-closing).
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/' || bytes[i] == b'>') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        // Attribute name: up to '=', whitespace, '/' or '>'.
        let name_start = i;
        while i < bytes.len() && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() && bytes[i] != b'/' && bytes[i] != b'>' {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let name = s[name_start..i].to_ascii_lowercase();
        // Skip whitespace before '='.
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            // Boolean attribute (e.g. `disabled`): record empty value.
            if !name.is_empty() {
                out.push(Attr {
                    name: Cow::Owned(name),
                    value: Cow::Borrowed(""),
                });
            }
            continue;
        }
        i += 1; // skip '='
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        // Value: quoted or unquoted.
        let value;
        if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
            let q = bytes[i];
            let vstart = i + 1;
            i += 1;
            while i < bytes.len() && bytes[i] != q {
                i += 1;
            }
            value = if i < bytes.len() {
                Cow::Borrowed(&s[vstart..i])
            } else {
                Cow::Borrowed(&s[vstart..])
            };
            if i < bytes.len() {
                i += 1; // skip closing quote
            }
        } else {
            let vstart = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            value = Cow::Borrowed(&s[vstart..i]);
        }
        out.push(Attr {
            name: Cow::Owned(name),
            value,
        });
    }
    out
}

/// One parsed HTML attribute.
struct Attr<'a> {
    name: Cow<'static, str>,
    value: Cow<'a, str>,
}

/// Decode HTML entities in an attribute value before URL resolution and
/// deduplication (M2 review #6d, round-4 #6): the named entities `&amp;
/// &lt; &gt; &quot; &#39; &apos;` plus decimal (`&#65;`) and hex
/// (`&#x41;`) numeric entities. Unknown named entities are kept verbatim
/// (minimal M2 scope — the full HTML entity table is a hardening pass).
///
/// ONE pass left-to-right, never rescanning output (`&amp;amp;` becomes
/// `&amp;`, not `<`). From each ampersand the scan stops at the NEXT
/// AMPERSAND OR SEMICOLON, whichever comes first (M2 review #6 round-4):
/// at another ampersand the preceding literal span is copied and scanning
/// restarts on that ampersand — a literal `&` never consumes a later
/// entity (`arts&crafts&amp;design` keeps the literal `&` and still
/// decodes the entity). At a semicolon one supported reference is decoded,
/// or the unknown reference is copied verbatim. An unterminated tail is
/// copied unchanged.
fn decode_entities(s: &str) -> Cow<'_, str> {
    if !s.contains('&') {
        return Cow::Borrowed(s);
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut prev = 0; // end of the last copied literal span
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            i += 1;
            continue;
        }
        // Literal span before this ampersand (copied exactly once).
        out.push_str(&s[prev..i]);
        prev = i;
        // From this ampersand: scan to the next '&' or ';', whichever is
        // first.
        let mut j = i + 1;
        while j < bytes.len() && bytes[j] != b'&' && bytes[j] != b';' {
            j += 1;
        }
        if j >= bytes.len() {
            // Unterminated tail: leave it to the final append (which copies
            // from `prev`, at this ampersand, exactly once). Copying it here
            // as well would duplicate the tail (M2 r5 #6).
            break;
        }
        if bytes[j] == b'&' {
            // Another ampersand first: this '&' is literal. Copy the span
            // up to (not including) the next '&' and restart on it.
            out.push_str(&s[i..j]);
            prev = j; // the literal span ends AT the next '&'
            i = j;
        } else {
            // A semicolon first: decode one supported reference, or copy
            // the unknown reference verbatim.
            let body = &s[i + 1..j];
            match decode_entity_body(body) {
                Some(c) => out.push(c),
                None => {
                    out.push('&');
                    out.push_str(body);
                    out.push(';');
                }
            }
            prev = j + 1;
            i = j + 1;
        }
    }
    // Trailing literal after the last processed reference.
    out.push_str(&s[prev..]);
    Cow::Owned(out)
}

/// Decode ONE entity body (the text between `&` and `;`): supported named
/// refs plus decimal/hex numeric refs; `None` for unknown/unsupported.
fn decode_entity_body(body: &str) -> Option<char> {
    match body {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "#39" | "apos" => Some('\''),
        _ => {
            let num = body.strip_prefix('#')?;
            match num.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok().and_then(char::from_u32),
                None => num.parse::<u32>().ok().and_then(char::from_u32),
            }
        }
    }
}

/// Extract every `<base href="...">` value from an HTML document in
/// document order (M2 review #6 round-4: the base DECISION moves into the
/// scan — the caller walks the list and keeps the first value that
/// resolves against the final URL). Minimal scan: every `<base>` tag with
/// an href attribute (any quoting); empty or whitespace-only values are
/// skipped. Scanning stops at an unterminated tag (nothing more to scan).
fn extract_base_hrefs(html: &str) -> Vec<String> {
    html_start_tags(html)
        .filter(|(name, _)| name.eq_ignore_ascii_case("base"))
        .filter_map(|(_, attrs)| {
            parse_attributes(attrs)
                .iter()
                .find(|a| a.name == "href")
                .map(|a| a.value.trim())
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        })
        .collect()
}

/// Detect "rss" | "atom" from the document bytes: the feed lane's parser
/// accepts both; the format string distinguishes by root element shape.
/// Cheap textual check (first bytes after trimming); good enough for the
/// candidate list metadata.
fn detect_feed_format(bytes: &[u8]) -> String {
    // Search the first 1KB for the root element shape.
    let limit = bytes.len().min(1024);
    let text = String::from_utf8_lossy(&bytes[..limit]).to_ascii_lowercase();
    if text.contains("<rss") {
        "rss".to_string()
    } else if text.contains("<feed") {
        "atom".to_string()
    } else {
        "unknown".to_string()
    }
}