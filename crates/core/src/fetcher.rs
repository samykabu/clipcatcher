//! HTTP fetching for the feed engine (F03): bounded redirects, byte limits,
//! timeouts, conditional requests (ETag / Last-Modified), status handling
//! (304 / 404 / 410 / 5xx / 429 with Retry-After), and the retry/backoff
//! policy shared with the scheduler.
//!
//! This module is sync-core (no tokio inside `fetch_once`); the scheduler
//! in [`crate::scheduler`] drives it from tokio tasks.

use std::time::Duration;

use crate::error::{Error, Result};
use crate::net::{HttpClient, NetworkAccess};
use crate::feed::{FetchOutcome, FeedEntry, FetchState, MAX_FEED_BYTES};

/// Maximum redirects followed for a feed fetch (F03: bounded redirects).
pub const MAX_REDIRECTS: usize = 5;

/// Default per-request timeout for the whole fetch (connect + body).
pub const DEFAULT_FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Result of one fetch attempt: the outcome to store plus the parsed
/// entries when the server returned a fresh document.
#[derive(Debug)]
pub struct FetchResult {
    /// What to hand to `FeedStore::save_fetch_state`.
    pub outcome: FetchOutcome,
    /// Parsed entries on a 200; empty on 304/error.
    pub entries: Vec<FeedEntry>,
    /// Parse report details (skips) for logging/UI.
    pub skipped_unidentifiable: usize,
    /// HTTP status code the server replied with, for the desktop DTO
    /// (`FeedStatus.status_code`). `None` only when no response arrived.
    pub status_code: Option<u16>,
}

/// Fetch one feed URL with conditional-request support.
///
/// `state` supplies the stored validators (If-None-Match / If-Modified-Since).
/// The client is provided by the caller so the scheduler can share one
/// connection pool; `timeout` bounds the whole request.
pub async fn fetch_once(
    client: &HttpClient,
    url: &str,
    state: &FetchState,
    timeout: Duration,
) -> Result<FetchResult> {
    let mut req = client.get(url)?.timeout(timeout);
    if let Some(etag) = state.etag.as_deref() {
        req = req.header("If-None-Match", etag);
    }
    if let Some(last_modified) = state.last_modified.as_deref() {
        req = req.header("If-Modified-Since", last_modified);
    }
    let response = req.send().await.map_err(|e| {
        // reqwest surfaces timeouts and connect errors here.
        Error::NotSupported(format!("feed fetch failed: {e}"))
    })?;

    let status = response.status();
    let etag = response
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let last_modified = response
        .headers()
        .get("last-modified")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let retry_after = parse_retry_after(response.headers().get("retry-after"));

    // Redirects: reqwest follows by default; the caller builds the client
    // with `redirect(Policy::custom(...))` bounded to MAX_REDIRECTS, and a
    // too-many-redirects response surfaces as an error status here.
    match status.as_u16() {
        304 => Ok(FetchResult {
            outcome: FetchOutcome::NotModified,
            entries: Vec::new(),
            skipped_unidentifiable: 0,
            status_code: Some(304),
        }),
        200..=299 => {
            // Bound the body: stream chunks and stop the moment the cap is
            // exceeded, so an oversized document is DETECTED (not silently
            // truncated).
            use futures_util::StreamExt;
            let base = response.url().clone();
            let mut stream = response.bytes_stream();
            let mut bytes = Vec::new();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|e| {
                    Error::NotSupported(format!("feed body read failed: {e}"))
                })?;
                if bytes.len() + chunk.len() > MAX_FEED_BYTES {
                    return Err(Error::NotSupported(format!(
                        "feed document exceeds the {MAX_FEED_BYTES} byte limit"
                    )));
                }
                bytes.extend_from_slice(&chunk);
            }
            // #10: when a response ARRIVED but parsing fails (e.g. HTML
            // served instead of XML), the status code must survive: wrap
            // the parse error so the engine can report the received code.
            let report =
                crate::feed::parse_feed_with_base(&bytes, Some(base.as_str())).map_err(|e| {
                    Error::NotSupported(format!(
                        "feed parse failed (HTTP {}): {e}",
                        status.as_u16()
                    ))
                })?;
            Ok(FetchResult {
                outcome: FetchOutcome::Success {
                    etag,
                    last_modified,
                    new_entries: 0,
                    updated_entries: 0,
                },
                entries: report.entries,
                skipped_unidentifiable: report.skipped_unidentifiable,
                status_code: Some(status.as_u16()),
            })
        }
        404 | 410 => Ok(FetchResult {
            outcome: FetchOutcome::Error {
                message: format!("feed gone (HTTP {})", status.as_u16()),
                retry_after_secs: None,
            },
            entries: Vec::new(),
            skipped_unidentifiable: 0,
            status_code: Some(status.as_u16()),
        }),
        429 | 500..=599 => Ok(FetchResult {
            outcome: FetchOutcome::Error {
                message: format!("feed server error (HTTP {})", status.as_u16()),
                retry_after_secs: retry_after,
            },
            entries: Vec::new(),
            skipped_unidentifiable: 0,
            status_code: Some(status.as_u16()),
        }),
        other => Ok(FetchResult {
            outcome: FetchOutcome::Error {
                message: format!("unexpected HTTP status {other}"),
                retry_after_secs: None,
            },
            entries: Vec::new(),
            skipped_unidentifiable: 0,
            status_code: Some(status.as_u16()),
        }),
    }
}

/// Common ceiling for BOTH `Retry-After` forms, in seconds (24 hours).
/// Strategy r3 #8 pins this: a delta-seconds value and an equivalent
/// HTTP-date must schedule the SAME bounded deadline — a 48 h date and
/// `Retry-After: 172800` both clamp to 86,400. A far-future date (or a
/// huge delta) must not park a feed for years.
pub const RETRY_AFTER_MAX_SECS: i64 = 24 * 60 * 60;

/// Parse a `Retry-After` header against ONE integer UTC receipt second.
/// Pure so tests can supply a fixed clock (strategy r4 #8). RFC 9110
/// §10.2.3 permits BOTH forms:
/// - delta-seconds: classify the WHOLE value first — every byte must be an
///   ASCII digit (no sign, no letters, no internal junk) before any
///   conversion. Leading zeroes are valid (`007` → 7). On this branch an
///   integer OVERFLOW saturates at the 24-hour ceiling (a long digit
///   string means "as far as the server cares"). Anything else (signed
///   values including `-0` and `+3600`, garbage) is invalid → `None`.
/// - HTTP-date: `date_unix - receipt_unix`, same `0..=86_400` clamp; a
///   past date yields 0 (retry immediately).
/// Surrounding spaces and tabs are stripped; missing/empty input is
/// invalid. `None` makes the caller fall back to the exponential backoff
/// (capped separately at 6 h in FeedStore).
fn parse_retry_after_at(value: Option<&str>, receipt_unix: i64) -> Option<i64> {
    // Strip surrounding spaces and tabs only (the header's OWS).
    let v = value?.trim_matches([' ', '\t']);
    if v.is_empty() {
        return None;
    }
    if v.bytes().all(|b| b.is_ascii_digit()) {
        // delta-seconds form: whole value classified. Overflow saturates.
        return Some(parse_saturating_secs(v));
    }
    // HTTP-date form: parse as RFC 2822 (the format HTTP-dates use) and
    // convert to seconds-from-now via the same integer clock.
    let when = chrono::DateTime::parse_from_rfc2822(v).ok()?;
    Some((when.timestamp() - receipt_unix).clamp(0, RETRY_AFTER_MAX_SECS))
}

/// Parse an all-ASCII-digit decimal string, saturating at the 24-hour
/// ceiling on overflow (strategy r4 #8).
fn parse_saturating_secs(v: &str) -> i64 {
    v.parse::<i64>()
        .unwrap_or(RETRY_AFTER_MAX_SECS)
        .clamp(0, RETRY_AFTER_MAX_SECS)
}

/// Parse a `Retry-After` header into a delay in seconds using the current
/// UTC time as the single receipt second. See [`parse_retry_after_at`].
fn parse_retry_after(value: Option<&reqwest::header::HeaderValue>) -> Option<i64> {
    parse_retry_after_at(value?.to_str().ok(), now_unix())
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Build the shared client for feed fetching: public addresses only, bounded
/// redirects re-checked per hop, HTTP(S) only.
pub fn build_client() -> Result<HttpClient> {
    build_client_with(NetworkAccess::Public)
}

/// [`build_client`] with an explicit address policy.
pub fn build_client_with(access: NetworkAccess) -> Result<HttpClient> {
    HttpClient::new(access, MAX_REDIRECTS)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixed receipt second (strategy r4 #8): the pure parser takes ONE UTC
    /// receipt second, so every assertion below is exact, not jittered.
    const FIXED_NOW: i64 = 1_770_000_000;

    fn at(v: Option<&str>) -> Option<i64> {
        parse_retry_after_at(v, FIXED_NOW)
    }

    fn date_at(secs_from_now: i64) -> String {
        (chrono::DateTime::from_timestamp(FIXED_NOW, 0)
            .unwrap()
            + chrono::Duration::seconds(secs_from_now))
            .to_rfc2822()
    }

    /// Strategy r4 #8 evidence: EXACT equality for date/delta pairs at 2,
    /// 24 and 48 hours (7,200, 86,400 and 86,400 seconds).
    #[test]
    fn retry_after_fixed_clock_date_delta_pairs() {
        // 2 h: date and delta agree exactly.
        assert_eq!(at(Some(&date_at(7200))), Some(7200));
        assert_eq!(at(Some("7200")), Some(7200));
        // 24 h: exactly the ceiling.
        assert_eq!(at(Some(&date_at(86_400))), Some(86_400));
        assert_eq!(at(Some("86400")), Some(86_400));
        // 48 h: date AND delta both clamp to the ceiling.
        assert_eq!(at(Some(&date_at(172_800))), Some(RETRY_AFTER_MAX_SECS));
        assert_eq!(at(Some("172800")), Some(RETRY_AFTER_MAX_SECS));
    }

    /// Strategy r4 #8: zero, past dates, leading zeroes, signed values,
    /// missing input, garbage and the long digit string ending in a letter.
    #[test]
    fn retry_after_fixed_clock_edge_cases() {
        // Zero and past dates permit immediate retry.
        assert_eq!(at(Some("0")), Some(0));
        assert_eq!(at(Some("00")), Some(0), "all-zero digits are zero");
        assert_eq!(at(Some(&date_at(-3600))), Some(0), "past date retries immediately");
        // Leading zeroes are valid delta-seconds.
        assert_eq!(at(Some("007")), Some(7), "leading zeroes parse");
        assert_eq!(at(Some(" 120\t")), Some(120), "surrounding spaces/tabs strip");
        // Signed deltas are invalid — including -0 and +3600 — so the
        // existing exponential backoff applies.
        assert_eq!(at(Some("-0")), None, "signed -0 is invalid");
        assert_eq!(at(Some("+3600")), None, "signed +3600 is invalid");
        assert_eq!(at(Some("-5")), None, "negative delta is invalid");
        // Missing/empty/garbage are invalid.
        assert_eq!(at(None), None, "absent is invalid");
        assert_eq!(at(Some("")), None, "empty is invalid");
        assert_eq!(at(Some("   ")), None, "spaces-only is invalid");
        assert_eq!(at(Some("soon")), None, "garbage is invalid");
        // A long digit string ending in a letter falls back EVEN THOUGH its
        // numeric prefix exceeds the ceiling (whole value is classified).
        assert_eq!(
            at(Some("99999999999999999999x")),
            None,
            "letter after digits invalidates the whole value"
        );
    }

    /// Strategy r4 #8: an ALL-DIGIT overflow saturates at the 24-hour
    /// ceiling; the delta branch never returns `None` for pure digits.
    #[test]
    fn retry_after_all_digit_overflow_saturates() {
        assert_eq!(
            at(Some("99999999999999999999")),
            Some(RETRY_AFTER_MAX_SECS),
            "all-digit overflow saturates at the ceiling"
        );
    }

    /// The header-map wrapper keeps working off the real clock.
    #[test]
    fn retry_after_header_wrapper_uses_fixed_parser() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("retry-after", "120".parse().unwrap());
        assert_eq!(parse_retry_after(headers.get("retry-after")), Some(120));
        headers.insert("retry-after", "-5".parse().unwrap());
        assert_eq!(parse_retry_after(headers.get("retry-after")), None);
        assert_eq!(parse_retry_after(None), None);
    }
}