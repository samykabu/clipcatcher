//! Bridge protocol v1 — Rust mirror of `packages/contracts/schemas/bridge/v1`.
//!
//! Source of truth: the JSON Schemas in packages/contracts (envelope.json and
//! siblings). The wire form is the envelope:
//!
//! ```json
//! {"protocolVersion": 1, "type": "<type>", "payload": { ...type-specific... }}
//! ```
//!
//! The host validates requests before connecting to the hub and relays
//! validated, correlated hub replies in their original wire form.
//!
//! Issue 8: every reply that can correlate carries the request's requestId —
//! hub.status echoes it, errors keep it across validation failures and version
//! mismatches. An error whose frame had no usable id carries `requestId: null`
//! (error.json allows null; empty string is never emitted).
//! Issue 10: requests are validated/allowlisted BEFORE dispatch; a malformed
//! payload for a known type is `invalid_request` with the request's id when
//! present, never forwarded to dispatch.

use crate::hub::HubError;
use serde_json::{json, Value};

pub const HOST_NAME: &str = "com.clipperfeed.host";
/// Envelope `protocolVersion` this host speaks. Majors must match (envelope.json).
pub const PROTOCOL_VERSION: u8 = 1;

/// Message types the envelope allows (envelope.json "type" enum). Anything
/// else is invalid_request before dispatch (issue 10).
const KNOWN_TYPES: &[&str] = &[
    "status",
    "listDestinations",
    "listDestinations.result",
    "vault.list", "vault.list.result", "waiting.list", "waiting.list.result", "feed.count", "feed.count.result",
    "operationStatus",
    "operationStatus.result",
    "clip.save",
    "clip.result",
    "feed.subscribe",
    "feed.result",
    "hub.status",
    "error",
    // Additive v1 messages for the redesigned popup.
    "listFolders",
    "listFolders.result",
    "page.lookup",
    "page.lookup.result",
    "clip.undo",
    "clip.undo.result",
    "app.open",
    "app.open.result",
];

/// Bounds of the additive messages (listFolders-result.json, page-lookup.json).
const MAX_FOLDERS: usize = 2_000;
const MAX_LOOKUP_FEEDS: usize = 32;

/// A bridgeError per error.json#/$defs/bridgeError. Unknown codes must be
/// treated as "internal" by receivers; this host only emits the codes below.
#[derive(Debug)]
pub struct BridgeError {
    pub code: &'static str,
    pub message: String,
    /// Best-correlated requestId for the failing frame, when one existed
    /// (issue 8). Rendered by main.rs into the error reply.
    pub id: Option<String>,
}

impl BridgeError {
    /// Error envelope. `request_id: None` emits `requestId: null` (the only
    /// allowed representation of an uncorrelatable failure, issue 8).
    ///
    /// Issue 10 r4: the message is bounded to 1,024 characters (error.json
    /// maxLength) and NEVER echoes untrusted input — untrusted fragments
    /// (unknown property names, peer-supplied types/values) are replaced with
    /// a fixed placeholder before bounding, so a 1,100-character unknown key
    /// can no longer produce a schema-invalid over-long error.
    pub fn to_payload(&self, request_id: Option<&str>) -> Value {
        let message = bounded_message(&self.message);
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "type": "error",
            "payload": {
                "requestId": request_id,
                "error": {"code": self.code, "message": message},
            },
        })
    }
}

/// Issue 10 r4: bound an error message to 1,024 characters (error.json
/// maxLength) on a char boundary. Messages built from untrusted input are
/// sanitized at their construction site (see `sanitize_untrusted`); this is
/// the final safety net so a schema-invalid reply can never be emitted.
fn bounded_message(message: &str) -> String {
    if message.chars().count() <= 1024 {
        return message.to_string();
    }
    let mut out = String::with_capacity(1024);
    for ch in message.chars() {
        if out.chars().count() >= 1021 {
            break;
        }
        out.push(ch);
    }
    out.push_str("...");
    out
}

/// Issue 10 r4: replaces an untrusted fragment (a peer-supplied key, type or
/// value) with a fixed placeholder so error messages never echo it. The
/// fragment itself is NOT included; only its (bounded) presence is reported.
fn sanitize_untrusted(_fragment: &str) -> &'static str {
    "<untrusted input>"
}

/// Result of parsing one inbound frame: either a dispatchable request
/// (type, payload, and the request's id when one could be correlated) or a
/// BridgeError carrying the best-correlated id (issue 8).
pub struct Parsed {
    pub msg_type: String,
    pub payload: Value,
    pub request_id: Option<String>,
}

/// Issue 10 r3: the envelope allows exactly these top-level keys
/// (envelope.json additionalProperties:false). Anything else is
/// invalid_request, never coerced.
const ENVELOPE_KEYS: &[&str] = &["protocolVersion", "type", "payload"];

/// Rejects unknown envelope properties before anything else touches the
/// frame (issue 10 r3: "extra envelope property -> invalid_request").
fn envelope_keys_ok(obj: &serde_json::Map<String, Value>) -> bool {
    obj.keys().all(|k| ENVELOPE_KEYS.contains(&k.as_str()))
}

/// Extracts a valid requestId from a payload object, or None. A requestId is
/// valid when it is a string of 1..=128 chars (status.json / error.json).
fn valid_request_id(payload: &Value) -> Option<String> {
    payload
        .get("requestId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.chars().count() <= 128)
        .map(str::to_string)
}

/// Parses one inbound request frame. Never panics. Keeps the request's id
/// across validation errors and version mismatches when the frame carried one
/// (issue 8): the envelope skeleton is inspected first, then the id.
pub fn parse_request(bytes: &[u8]) -> Result<Parsed, BridgeError> {
    if bytes.is_empty() {
        return Err(BridgeError {
            code: "invalid_request",
            message: "empty frame".into(),
            id: None,
        });
    }
    let v: Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(_e) => {
            // Issue 10 r4: the serde error message can quote the offending
            // untrusted bytes; never echo them — report the failure kind only.
            return Err(BridgeError {
                code: "invalid_request",
                message: "invalid JSON".into(),
                id: None,
            })
        }
    };
    let obj = match v.as_object() {
        Some(o) => o,
        None => {
            return Err(BridgeError {
                code: "invalid_request",
                message: "envelope must be a JSON object".into(),
                id: None,
            })
        }
    };
    // Issue 10 r4: extract a usable request id BEFORE the extra-key rejection
    // so an error for an uncorrelatable-but-valid-ID request KEEPS the id
    // (review: "Extra envelope field alongside valid ID r — early rejection
    // lost the ID and returned null").
    let payload_obj = obj.get("payload").and_then(Value::as_object);
    let maybe_id = obj.get("payload").and_then(valid_request_id);
    // Issue 10 r3: unknown envelope properties are invalid_request (the
    // envelope schema is additionalProperties:false); check BEFORE any
    // other field so a junk key never reaches dispatch — but keep the id.
    if !envelope_keys_ok(obj) {
        return Err(BridgeError {
            code: "invalid_request",
            message: "envelope has unknown properties".into(),
            id: maybe_id,
        });
    }

    // Envelope: protocolVersion (const 1).
    match obj.get("protocolVersion").and_then(Value::as_u64) {
        Some(1) => {}
        Some(_) => {
            // Keep the id across the mismatch when the frame carried one.
            return Err(BridgeError {
                code: "version_mismatch",
                message: "host speaks protocol v1".into(),
                id: maybe_id,
            });
        }
        None => {
            return Err(BridgeError {
                code: "invalid_request",
                message: "envelope missing protocolVersion".into(),
                id: maybe_id,
            });
        }
    }
    let msg_type = match obj.get("type").and_then(Value::as_str) {
        Some(t) => t.to_string(),
        None => {
            return Err(BridgeError {
                code: "invalid_request",
                message: "envelope missing type".into(),
                id: maybe_id,
            });
        }
    };
    // Issue 10: allowlist the type before anything else touches the payload.
    // Issue 10 r4: the unknown type is UNTRUSTED input — never echo it.
    if !KNOWN_TYPES.contains(&msg_type.as_str()) {
        return Err(BridgeError {
            code: "invalid_request",
            message: format!("unsupported message type: {}", sanitize_untrusted(&msg_type)),
            id: maybe_id,
        });
    }
    let payload = match payload_obj.cloned() {
        Some(p) => Value::Object(p),
        None => {
            return Err(BridgeError {
                code: "invalid_request",
                message: "envelope payload must be an object".into(),
                id: None,
            })
        }
    };
    Ok(Parsed {
        msg_type,
        payload,
        request_id: maybe_id,
    })
}

/// Validates both payloads and relays valid replies in their original wire form.
pub fn handle_request(
    parsed: &Parsed,
    request: &[u8],
    forward: impl FnOnce(&[u8]) -> Result<Vec<u8>, HubError>,
    start_app: impl FnOnce() -> bool,
) -> Vec<u8> {
    let Parsed {
        msg_type,
        payload,
        request_id,
    } = parsed;
    let request_id = request_id.as_deref();
    let local = |reply: Value| reply.to_string().into_bytes();
    if let Some(err) = validate_payload(msg_type, payload) {
        return local(err.to_payload(request_id));
    }

    let expected = match msg_type.as_str() {
        "vault.list" => "vault.list.result",
        "waiting.list" => "waiting.list.result",
        "feed.count" => "feed.count.result",
        "status" => "hub.status",
        "clip.save" => "clip.result",
        "feed.subscribe" => "feed.result",
        "listDestinations" => "listDestinations.result",
        "operationStatus" => "operationStatus.result",
        "listFolders" => "listFolders.result",
        "page.lookup" => "page.lookup.result",
        "clip.undo" => "clip.undo.result",
        "app.open" => "app.open.result",
        _ => {
            return local(
                BridgeError {
                    code: "invalid_request",
                    message: "unsupported request type".into(),
                    id: None,
                }
                .to_payload(request_id),
            );
        }
    };

    const INVALID_HUB_REPLY: &str = "hub returned an invalid reply";
    // This v1 client value is also understood by hubs predating vault features.
    // Both peers must opt in. Old hosts relay meta- unchanged, old hubs ignore the marker.
    let marked = request_id.and_then(|id| id.strip_prefix("meta-"))
        .filter(|_| msg_type == "status" && payload.get("client").is_none())
        .map(|suffix| match suffix.strip_prefix("folders-") { Some(id) => format!("host-folders-meta-{id}"), None => format!("host-meta-{suffix}") }).filter(|id| id.len() <= 128);
    // The same for how far each vault is encrypted (`encryption`, `encryptedPercent` in
    // vault.list.result): an extension that knows the two fields marks its request id `state-`,
    // this host passes it on as `host-state-`, and only a hub that sees that adds them. An older
    // extension refuses a vault with a field it does not know, so it must never get one.
    let state = request_id.and_then(|id| id.strip_prefix("state-"))
        .filter(|_| msg_type == "vault.list")
        .map(|suffix| format!("host-state-{suffix}")).filter(|id| id.len() <= 128);
    let asked_state = state.is_some();
    let marked = marked.or(state);
    let forwarded_id = marked.as_deref().or(request_id);
    let status;
    let request = if msg_type == "status" && payload.get("client").is_none() {
        status = local(json!({"protocolVersion":1,"type":"status",
            "payload":{"requestId":forwarded_id,"client":"native-host"}}));
        &status[..]
    } else if asked_state {
        status = local(json!({"protocolVersion":1,"type":"vault.list","payload":{"requestId":forwarded_id}}));
        &status[..]
    } else {
        request
    };
    let message = match forward(request) {
        Ok(bytes) => match parse_request(&bytes) {
            Ok(mut reply)
                if reply.request_id.as_deref() == forwarded_id
                    && (reply.msg_type == expected || reply.msg_type == "error") =>
            {
                // Nobody is told how far a vault is encrypted without having asked for it.
                if reply_payload_ok(&reply.msg_type, &reply.payload) && (asked_state || !says_state(&reply.payload)) {
                    if marked.is_some() {
                        reply.payload["requestId"] = json!(request_id);
                        return local(json!({"protocolVersion":1,"type":reply.msg_type,"payload":reply.payload}));
                    }
                    return bytes;
                }
                return local(
                    BridgeError {
                        code: "internal",
                        message: INVALID_HUB_REPLY.into(),
                        id: None,
                    }
                    .to_payload(request_id),
                );
            }
            _ => INVALID_HUB_REPLY,
        },
        Err(HubError::Unavailable) if msg_type == "status" => {
            return local(json!({
                "protocolVersion": PROTOCOL_VERSION,
                "type": "hub.status",
                "payload": {"connected": false, "requestId": request_id},
            }));
        }
        Err(HubError::Unavailable) if msg_type == "app.open" && start_app() => {
            return local(json!({
                "protocolVersion": PROTOCOL_VERSION,
                "type": "app.open.result",
                "payload": {"requestId": request_id, "state": "starting"},
            }));
        }
        Err(HubError::Unavailable) => "hub is not running",
        Err(HubError::PipeFailure) => "hub pipe exchange failed",
        // Bridge v1 has no wire timeout code.
        Err(HubError::Timeout) => "hub reply timed out",
    };

    local(
        BridgeError {
            code: "hub_unavailable",
            message: message.into(),
            id: None,
        }
        .to_payload(request_id),
    )
}

/// Issue 10: runtime contract enforcement for the request types this host
/// accepts. Checks the payload fields the bridge schema requires, with the
/// same bounds as the JSON Schemas. Returns None when the payload is
/// acceptable, otherwise an invalid_request BridgeError. Unknown types are
/// rejected earlier by the parse allowlist; this only sees known types.
pub fn validate_payload(msg_type: &str, payload: &Value) -> Option<BridgeError> {
    let invalid = |message: String| BridgeError {
        code: "invalid_request",
        message,
        id: None,
    };
    let is_id = |v: &Value| {
        v.as_str()
            .map(|s| !s.is_empty() && s.chars().count() <= 128)
            .unwrap_or(false)
    };
    if let Some(flag) = payload.get("protectedFolders") {
        if flag != true || !matches!(msg_type, "clip.save"|"operationStatus"|"listFolders"|"listDestinations") {
            return Some(invalid("Invalid protectedFolders option.".into()));
        }
        let mut data = payload.clone();
        data.as_object_mut().unwrap().remove("protectedFolders");
        return validate_payload(msg_type, &data);
    }
    if let Some(target) = payload.get("vaultId") {
        if !vault_id(target) || !matches!(msg_type, "clip.save"|"feed.subscribe"|"listFolders"|"listDestinations"|"page.lookup"|"clip.undo"|"operationStatus"|"app.open"|"waiting.list"|"feed.count") {
            return Some(invalid("Invalid target vault.".into()));
        }
        let mut data = payload.clone();
        data.as_object_mut().unwrap().remove("vaultId");
        return validate_payload(msg_type, &data)
    }
    if matches!(msg_type, "vault.list"|"waiting.list"|"feed.count") {
        return (!is_id(&payload["requestId"]) || unknown_keys(payload,&["requestId"]).is_some())
            .then(|| invalid("Expected a request id.".into()));
    }
    match msg_type {
        "status" => {
            if !is_id(payload.get("requestId").unwrap_or(&Value::Null)) {
                return Some(invalid("status payload requires requestId".into()));
            }
            // Issue 10 r3: unknown payload properties are rejected (status.json
            // additionalProperties:false) — this is what makes a status frame
            // carrying a `destinations` array an invalid_request instead of a
            // silent pass. Issue 10 r4: the key is untrusted — never echo it.
            if let Some(e) = unknown_keys(payload, &["requestId", "client"]) {
                return Some(invalid(format!("status payload: unknown property {}", sanitize_untrusted(&e))));
            }
            if let Some(client) = payload.get("client") {
                match client.as_str() {
                    Some("extension") | Some("native-host") | Some("hub") => {}
                    _ => return Some(invalid("status client must be extension|native-host|hub".into())),
                }
            }
            None
        }
        "listDestinations" => {
            if !is_id(payload.get("requestId").unwrap_or(&Value::Null)) {
                return Some(invalid("listDestinations payload requires requestId".into()));
            }
            // Issue 10 r3: listDestinations takes no client field
            // (listDestinations.json additionalProperties:false). Issue 10
            // r4: the key is untrusted — never echo it.
            if let Some(e) = unknown_keys(payload, &["requestId"]) {
                return Some(invalid(format!("listDestinations payload: unknown property {}", sanitize_untrusted(&e))));
            }
            None
        }
        "operationStatus" => {
            if !is_id(payload.get("requestId").unwrap_or(&Value::Null)) {
                return Some(invalid("operationStatus payload requires requestId".into()));
            }
            if !is_id(payload.get("opId").unwrap_or(&Value::Null)) {
                return Some(invalid("operationStatus payload requires opId".into()));
            }
            if let Some(e) = unknown_keys(payload, &["requestId", "opId"]) {
                return Some(invalid(format!("operationStatus payload: unknown property {}", sanitize_untrusted(&e))));
            }
            None
        }
        "clip.save" => {
            if !is_id(payload.get("requestId").unwrap_or(&Value::Null)) {
                return Some(invalid("clip.save payload requires requestId".into()));
            }
            match payload.get("mode").and_then(Value::as_str) {
                Some("page") | Some("article") | Some("selection") => {}
                _ => return Some(invalid("clip.save mode must be page|article|selection".into())),
            }
            match str_field(payload, "title", 1, 512) {
                Ok(()) => {}
                Err(e) => return Some(invalid(e)),
            }
            match payload.get("url").and_then(Value::as_str) {
                // Issue 10 r3: no whitespace anywhere in the URL (a space is
                // never valid unencoded in a URL); http(s) scheme required.
                // Issue 10 r4: malformed percent escapes are rejected (the
                // Ajv uri oracle rejects "https://a/%xx").
                Some(u) if is_http_url(u) => {}
                _ => return Some(invalid("clip.save url must be an http(s) URL without whitespace or malformed escapes".into())),
            }
            match payload.get("capturedAt").and_then(Value::as_str) {
                // Issue 10 r3: real RFC3339 WITH calendar validation (month/day
                // ranges, leap years) and nothing trailing the timezone.
                Some(s) if rfc3339_valid(s) => {}
                _ => return Some(invalid("clip.save capturedAt must be an ISO 8601 date-time with a real calendar date".into())),
            }
            match payload.get("markdown").and_then(Value::as_str) {
                Some(m) if !m.is_empty() => {
                    // Issue 12: enforce the Markdown budget in UTF-8 BYTES, not
                    // characters (contracts MAX_MARKDOWN_BYTES = 1 MiB). Rust
                    // str::len() IS the UTF-8 byte length.
                    if m.len() > 1024 * 1024 {
                        return Some(invalid(format!(
                            "clip.save markdown exceeds 1 MiB ({} bytes)",
                            m.len()
                        )));
                    }
                }
                _ => return Some(invalid("clip.save markdown must be a non-empty string".into())),
            }
            // Issue 10 r3: tags must be an ARRAY of strings (or absent) — a
            // string tags is invalid_request, never substituted with [].
            if let Some(tags) = payload.get("tags") {
                match tags.as_array() {
                    None => return Some(invalid("clip.save tags must be an array of strings".into())),
                    Some(arr) => {
                        if arr.len() > 32 {
                            return Some(invalid("clip.save tags: at most 32".into()));
                        }
                        for t in arr {
                            match t.as_str() {
                                Some(s) if !s.is_empty() && s.chars().count() <= 64 => {}
                                _ => return Some(invalid("clip.save tags: 1..64 char strings".into())),
                            }
                        }
                        // Schema uniqueItems:true.
                        let mut seen: Vec<&str> = Vec::new();
                        for t in arr.iter().filter_map(Value::as_str) {
                            if seen.contains(&t) {
                                return Some(invalid("clip.save tags must be unique".into()));
                            }
                            seen.push(t);
                        }
                    }
                }
            }
            if let Some(v) = payload.get("category") {
                match v.as_str() {
                    Some(s) if !s.is_empty() && s.chars().count() <= 256 => {}
                    _ => return Some(invalid("clip.save category: 1..256 char string".into())),
                }
            }
            if let Some(v) = payload.get("targetFolder") {
                // Round-17 D3: 1..256 UTF-8 bytes on the COMPLETE supplied
                // string BEFORE any trim/normalization/splitting (Rust str
                // length is already UTF-8 bytes).
                match v.as_str() {
                    Some(s) if !s.is_empty() && s.len() <= 256 => {}
                    _ => return Some(invalid("clip.save targetFolder: 1..256 UTF-8 bytes".into())),
                }
            }
            // Issue 11 r4: targetFolder uses the ONE clips-relative rule
            // (shared with listDestinations-result and the schemas): reject
            // traversal, absolute paths, drive prefixes, blank components,
            // backslashes and control characters. The host previously
            // accepted "../a".
            if let Some(v) = payload.get("targetFolder").and_then(Value::as_str) {
                if !clips_relative_ok(v) {
                    return Some(invalid("clip.save targetFolder must be a clips-relative path".into()));
                }
            }
            for key in ["author", "site", "lang"] {
                if payload.get(key).is_some() && str_field(payload, key, 1, 200).is_err() {
                    return Some(invalid("Invalid page metadata".into()));
                }
            }
            if let Some(lang) = payload.get("lang").and_then(Value::as_str) {
                let mut parts = lang.split('-');
                let first = parts.next().unwrap_or_default();
                if !(2..=3).contains(&first.len()) || !first.bytes().all(|b| b.is_ascii_alphabetic())
                    || parts.any(|part| !(1..=8).contains(&part.len()) || !part.bytes().all(|b| b.is_ascii_alphanumeric())) {
                    return Some(invalid("Invalid language tag".into()));
                }
            }
            if payload.get("dir").is_some_and(|v| v != "ltr" && v != "rtl")
                || payload.get("published").is_some_and(|v| !v.as_str().is_some_and(|s|
                    s.len() == 10 && rfc3339_valid(&format!("{s}T00:00:00Z")))) {
                return Some(invalid("Invalid page metadata".into()));
            }
            if let Some(fs) = payload.get("feedSource") {
                match fs.as_str() {
                    // Issue 10 r4: percent-escape validation matches the url.
                    Some(s) if is_http_url(s) => {}
                    _ => return Some(invalid("clip.save feedSource must be an http(s) URL without whitespace or malformed escapes".into())),
                }
            }
            // clip-save.json additionalProperties:false. Issue 10 r4: the
            // key is untrusted — never echo it.
            if let Some(e) = unknown_keys(payload, &[
                "requestId", "mode", "title", "url", "capturedAt", "markdown",
                "tags", "category", "feedSource", "targetFolder", "author", "published", "site", "lang", "dir",
            ]) {
                return Some(invalid(format!("clip.save payload: unknown property {}", sanitize_untrusted(&e))));
            }
            None
        }
        "feed.subscribe" => {
            if !is_id(payload.get("requestId").unwrap_or(&Value::Null)) {
                return Some(invalid("feed.subscribe payload requires requestId".into()));
            }
            match payload.get("feedUrl").and_then(Value::as_str) {
                // Issue 10 r3: no whitespace in the feed URL. Issue 10 r4:
                // malformed percent escapes rejected (Ajv uri oracle).
                Some(u) if is_http_url(u) => {}
                _ => return Some(invalid("feed.subscribe feedUrl must be an http(s) URL without whitespace or malformed escapes".into())),
            }
            if let Some(v) = payload.get("pollIntervalMinutes") {
                let n = v.as_u64().or_else(|| {
                    v.as_f64().and_then(|n| {
                        if n.is_finite() && n.fract() == 0.0 && (1.0..=1440.0).contains(&n) {
                            Some(n as u64)
                        } else {
                            None
                        }
                    })
                });
                match n {
                    Some(n) if (1..=1440).contains(&n) => {}
                    _ => return Some(invalid("feed.subscribe pollIntervalMinutes must be an integer 1..1440".into())),
                }
            }
            for field in ["title", "category"] {
                if let Some(v) = payload.get(field) {
                    match v.as_str() {
                        Some(s) if !s.is_empty() && s.chars().count() <= 256 => {}
                        _ => return Some(invalid(format!("feed.subscribe {field}: 1..256 char string"))),
                    }
                }
            }
            // feed-subscribe.json additionalProperties:false. Issue 10 r4:
            // the key is untrusted — never echo it.
            if let Some(e) = unknown_keys(payload, &["requestId", "feedUrl", "title", "category", "pollIntervalMinutes"]) {
                return Some(invalid(format!("feed.subscribe payload: unknown property {}", sanitize_untrusted(&e))));
            }
            None
        }
        "listFolders" | "page.lookup" | "clip.undo" | "app.open" => {
            let allowed: &[&str] = match msg_type {
                "page.lookup" => &["requestId", "url", "title", "feedUrls"],
                "clip.undo" => &["requestId", "opId"],
                "app.open" => &["requestId", "view", "itemId"],
                _ => &["requestId"],
            };
            let fields_ok = match msg_type {
                "page.lookup" => {
                    http_url_ok(&payload["url"])
                        && optional_text_ok(payload, "title", 512)
                        && payload.get("feedUrls").is_none_or(|urls| {
                            urls.as_array().is_some_and(|urls| {
                                urls.len() <= MAX_LOOKUP_FEEDS && urls.iter().all(http_url_ok)
                            })
                        })
                }
                "clip.undo" => is_id(&payload["opId"]),
                "app.open" => match payload.get("view").map(Value::as_str) {
                    Some(Some("clip")) => str_field(payload, "itemId", 1, 512).is_ok(),
                    None | Some(Some("feeds")) => payload.get("itemId").is_none(),
                    _ => false,
                },
                _ => true,
            };
            if !is_id(&payload["requestId"]) || !fields_ok || unknown_keys(payload, allowed).is_some() {
                return Some(invalid(format!("{msg_type} payload does not match the contract")));
            }
            None
        }
        // Result types and hub.status are hub->extension messages; the host
        // never dispatches them, but tolerate them without crashing.
        _ => None,
    }
}

/// Mirrors the v1 reply schemas before the host writes to Chrome.
fn vault_id(v: &Value) -> bool {
    v.as_str().is_some_and(|s| s.len() == 36 && s.bytes().enumerate().all(|(i,c)|
        if matches!(i,8|13|18|23) { c == b'-' } else { c.is_ascii_digit() || (b'a'..=b'f').contains(&c) }))
}

fn vault_list(p: &Value) -> bool {
    let Some(items) = p["vaults"].as_array() else {return false};
    let mut ids = std::collections::HashSet::new();
    let mut open = None;
    if items.len() > 64 || unknown_keys(p,&["requestId","openVaultId","vaults"]).is_some() {return false}
    for v in items {
        // Optional: how far the vault is encrypted. A percentage only while it is partly so, and
        // never against what `encrypted` says.
        let state_ok = match v.get("encryption").map(|e| e.as_str()) {
            None => v.get("encryptedPercent").is_none(),
            Some(Some("partial")) => v.get("encryptedPercent").is_none_or(|p| p.as_u64().is_some_and(|p| p <= 100)),
            Some(Some("full")) => v.get("encryptedPercent").is_none() && v["encrypted"] == true,
            Some(Some("none")) => v.get("encryptedPercent").is_none() && v["encrypted"] == false,
            _ => false,
        };
        if !state_ok || unknown_keys(v,&["vaultId","name","open","encrypted","locked","available","waiting","encryption","encryptedPercent"]).is_some()
            || !vault_id(&v["vaultId"]) || !ids.insert(v["vaultId"].as_str())
            || !text_ok(&v["name"],120) || !v["waiting"].is_u64()
            || ["open","encrypted","locked","available"].iter().any(|k| !v[*k].is_boolean())
            || (v["locked"] == true && v["encrypted"] != true)
            || (v["open"] == true && open.replace(&v["vaultId"]).is_some()) {return false}
    }
    open == p.get("openVaultId")
}

/// A vault list that says how far a vault is encrypted.
fn says_state(p: &Value) -> bool {
    p["vaults"].as_array().is_some_and(|items| items.iter().any(|v| v.get("encryption").is_some() || v.get("encryptedPercent").is_some()))
}

fn feed_count(p:&Value) -> bool {
    if !vault_id(&p["vaultId"]) {return false}
    if p["locked"] == true {
        return unknown_keys(p,&["requestId","vaultId","locked"]).is_none()
    }
    p["locked"] == false && unknown_keys(p,&["requestId","vaultId","locked","feeds","unread","failing","items"]).is_none()
        && p["feeds"].is_u64() && p["unread"].is_u64() && p.get("failing").is_none_or(Value::is_u64)
        && p.get("items").is_none_or(|v|v.as_array().is_some_and(|a|a.len()<=200 && a.iter().all(|f|
            unknown_keys(f,&["subscriptionId","title","category","unread","moved"]).is_none()
            && text_ok(&f["subscriptionId"],128) && text_ok(&f["title"],256) && optional_text_ok(f,"category",256)
            && f["unread"].is_u64() && f.get("moved").is_none_or(|v|v==true))))
}

fn waiting_list(p: &Value) -> bool {
    vault_id(&p["vaultId"]) && p["waiting"].is_u64() && unknown_keys(p,&["requestId","vaultId","waiting","items"]).is_none()
        && p["items"].as_array().is_some_and(|a| a.len()<=100 && a.iter().all(|i|
            unknown_keys(i,&["opId","savedAt","state"]).is_none() && text_ok(&i["opId"],128)
            && i["savedAt"].as_str().is_some_and(rfc3339_valid)
            && matches!(i["state"].as_str(), Some("waiting"|"filed"|"failed"|"unknown_origin"))))
}

fn reply_payload_ok(msg_type: &str, payload: &Value) -> bool {
    let request_id = payload.get("requestId");
    let request_id_ok = match (msg_type, request_id) {
        ("hub.status", None) | ("error", Some(Value::Null)) => true,
        _ => str_field(payload, "requestId", 1, 128).is_ok(),
    };
    if !request_id_ok {
        return false;
    }

    if matches!(msg_type, "page.lookup.result"|"listFolders.result") && (payload.get("vaultId").is_some() || payload.get("locked").is_some()) {
        if !payload.get("vaultId").is_none_or(vault_id) {return false}
        let mut data = payload.clone();
        data.as_object_mut().unwrap().remove("vaultId");
        if let Some(flag) = data.as_object_mut().unwrap().remove("locked") {
            if flag != true {return false}
            if msg_type == "page.lookup.result" {
                if data.get("clip").is_some() || data.get("suggestedCategory").is_some() || data["clipCount"] != 0 || data["categories"] != json!([]) || data["following"] != json!([]) {return false}
            } else if data["clips"] != 0 || data["folders"].as_array().is_none_or(|a|a.iter().any(|f| f["protected"] != true && f["clips"] != 0)) {return false}
        }
        return reply_payload_ok(msg_type,&data);
    }
    match msg_type {
        "vault.list.result" => vault_list(payload),
        "waiting.list.result" => waiting_list(payload),
        "feed.count.result" => feed_count(payload),
        "hub.status" => match payload["connected"].as_bool() {
            Some(true) => {
                unknown_keys(payload, &["requestId", "connected", "version", "vaultPath", "vaultId","vaultName","features","locked"]).is_none()
                    && payload.get("vaultId").is_none_or(vault_id) && optional_text_ok(payload,"vaultName",120)
                    && payload.get("locked").is_none_or(Value::is_boolean)
                    && payload.get("features").is_none_or(|v|v.as_array().is_some_and(|a|a.len()<=16 && a.iter().enumerate().all(|(i,x)| matches!(x.as_str(),Some("vaults"|"waiting"|"feedCount"|"pageMetadata"|"protectedFolders")) && !a[..i].contains(x))))
                    && str_field(payload, "version", 1, usize::MAX).is_ok()
                    && str_field(payload, "vaultPath", 1, usize::MAX).is_ok()
            }
            Some(false) => unknown_keys(payload, &["requestId", "connected"]).is_none(),
            None => false,
        },
        "listDestinations.result" => {
            unknown_keys(payload, &["requestId", "destinations"]).is_none()
                && payload["destinations"].as_array().is_some_and(|destinations| {
                    destinations.len() <= 256
                        && destinations
                            .iter()
                            .all(|path| path.as_str().is_some_and(clips_relative_ok)
                                || (path["protected"] == true && unknown_keys(path,&["path","protected"]).is_none()
                                    && path["path"].as_str().is_some_and(clips_relative_ok)))
                })
        }
        "clip.result" | "feed.result" => operation_result_ok(msg_type, payload),
        "operationStatus.result" => {
            if unknown_keys(payload, &["requestId", "opId", "state", "result"]).is_some()
                || str_field(payload, "opId", 1, 128).is_err()
            {
                return false;
            }
            match payload["state"].as_str() {
                Some("done") => {
                    let result = &payload["result"];
                    result.get("requestId") == payload.get("opId")
                        && result["type"]
                            .as_str()
                            .is_some_and(|kind| operation_result_ok(kind, result))
                }
                Some("pending" | "unknown") => payload.get("result").is_none(),
                _ => false,
            }
        }
        "listFolders.result" => {
            unknown_keys(payload, &["requestId", "folders", "clips", "truncated"]).is_none()
                && payload["clips"].is_u64()
                && payload["truncated"].is_boolean()
                && payload["folders"].as_array().is_some_and(|folders| {
                    folders.len() <= MAX_FOLDERS
                        && folders.iter().all(|folder| {
                            folder.is_object()
                                && unknown_keys(folder, &["path", "clips", "protected"]).is_none()
                                && folder["path"].as_str().is_some_and(clips_relative_ok)
                                && match folder.get("protected") {
                                    None => folder["clips"].is_u64(),
                                    Some(flag) => flag == true && folder.get("clips").is_none(),
                                }
                        })
                })
        }
        "page.lookup.result" => {
            let texts = |name: &str, max: usize| {
                payload[name].as_array().is_some_and(|items| {
                    items.len() <= max && items.iter().all(|item| text_ok(item, 256))
                })
            };
            let clip_ok = match payload.get("clip") {
                None => payload["clipCount"].as_u64() == Some(0),
                Some(clip) => {
                    payload["clipCount"].as_u64().is_some_and(|count| count > 0)
                        && clip.is_object()
                        && unknown_keys(clip, &["itemId", "title", "filePath"]).is_none()
                        && text_ok(&clip["itemId"], 512)
                        && text_ok(&clip["title"], 512)
                        && text_ok(&clip["filePath"], 1024)
                }
            };
            unknown_keys(
                payload,
                &["requestId", "clip", "clipCount", "complete", "following", "categories", "suggestedCategory"],
            )
            .is_none()
                && clip_ok
                && payload["complete"].is_boolean()
                && texts("categories", 256)
                && optional_text_ok(payload, "suggestedCategory", 256)
                && payload["following"].as_array().is_some_and(|feeds| {
                    feeds.len() <= MAX_LOOKUP_FEEDS
                        && feeds.iter().all(|feed| {
                            feed.is_object()
                                && unknown_keys(feed, &["feedUrl", "category"]).is_none()
                                && http_url_ok(&feed["feedUrl"])
                                && optional_text_ok(feed, "category", 256)
                        })
                })
        }
        "clip.undo.result" => {
            unknown_keys(payload, &["requestId", "opId", "state"]).is_none()
                && str_field(payload, "opId", 1, 128).is_ok()
                && matches!(
                    payload["state"].as_str(),
                    Some("removed" | "changed" | "missing" | "expired" | "unknown")
                )
        }
        "app.open.result" => {
            unknown_keys(payload, &["requestId", "state"]).is_none()
                && matches!(payload["state"].as_str(), Some("shown" | "starting"))
        }
        "error" => {
            unknown_keys(payload, &["requestId", "error"]).is_none()
                && bridge_error_ok(&payload["error"])
        }
        _ => false,
    }
}

fn operation_result_ok(msg_type: &str, payload: &Value) -> bool {
    if payload.get("type").is_some_and(|kind| kind != msg_type) {
        return false;
    }
    if !payload.get("vaultId").is_none_or(vault_id)
        || payload.get("waitingIn").is_some_and(|v| msg_type != "clip.result" || v != "folder" || payload["waiting"] != true)
        || payload.get("waiting").is_some_and(|v| v!=true || payload["ok"]!=true || payload.get("alreadySubscribed").is_some()) {return false}
    match (msg_type, payload["ok"].as_bool()) {
        ("clip.result", Some(true)) => {
            unknown_keys(payload, &["requestId", "type", "ok", "filePath", "itemId","vaultId","waiting","waitingIn"]).is_none()
                && str_field(payload, "filePath", 1, usize::MAX).is_ok()
                && str_field(payload, "itemId", 1, 128).is_ok()
        }
        ("feed.result", Some(true)) => {
            unknown_keys(
                payload,
                &["requestId", "type", "ok", "subscriptionId", "alreadySubscribed","vaultId","waiting"],
            )
            .is_none()
                && str_field(payload, "subscriptionId", 1, 128).is_ok()
                && payload.get("alreadySubscribed").is_none_or(Value::is_boolean)
        }
        ("clip.result" | "feed.result", Some(false)) => {
            unknown_keys(payload, &["requestId", "type", "ok", "error","vaultId"]).is_none()
                && bridge_error_ok(&payload["error"])
        }
        _ => false,
    }
}

fn bridge_error_ok(error: &Value) -> bool {
    unknown_keys(error, &["code", "message","vaultId"]).is_none() && error.get("vaultId").is_none_or(vault_id)
        && matches!(
            error["code"].as_str(),
            Some(
                "invalid_request"
                    | "version_mismatch"
                    | "hub_unavailable"
                    | "folder_not_ready" | "vault_locked" | "vault_changed" | "vault_unknown"
                    | "vault_unavailable"
                    | "vault_read_only"
                    | "feed_invalid"
                    | "feed_unreachable"
                    | "unsupported_content"
                    | "duplicate_request"
                    | "internal"
            )
        )
        && str_field(error, "message", 1, 1024).is_ok()
}

fn text_ok(value: &Value, max: usize) -> bool {
    value.as_str().is_some_and(|s| !s.is_empty() && s.chars().count() <= max)
}

fn optional_text_ok(payload: &Value, name: &str, max: usize) -> bool {
    payload.get(name).is_none_or(|value| text_ok(value, max))
}

fn http_url_ok(value: &Value) -> bool {
    value.as_str().is_some_and(is_http_url)
}

fn str_field(payload: &Value, name: &str, min: usize, max: usize) -> Result<(), String> {
    match payload.get(name).and_then(Value::as_str) {
        Some(s) if !s.is_empty() && s.chars().count() >= min && s.chars().count() <= max => Ok(()),
        Some(_) => Err(format!("{name} must be {min}..{max} chars")),
        None => Err(format!("{name} is required")),
    }
}

/// Issue 10 r4: an http(s) URL with no whitespace and NO malformed percent
/// escapes. The Ajv uri oracle rejects "https://a/%xx" (a percent not
/// followed by two hex digits); every "%" must start a valid %XX escape.
fn is_http_url(u: &str) -> bool {
    (u.starts_with("http://") || u.starts_with("https://"))
        && !u.chars().any(char::is_whitespace)
        && percent_escapes_ok(u)
}

/// True when every '%' in `s` is followed by exactly two hex digits.
fn percent_escapes_ok(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if i + 2 >= b.len() {
                return false;
            }
            if !(b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit()) {
                return false;
            }
            i += 3;
            continue;
        }
        i += 1;
    }
    true
}

/// Issue 11 r4: the ONE clips-relative destination rule (shared with the
/// bridge client, the TypeScript contract and the JSON Schemas). Rejects
/// traversal (../a), absolute paths, drive prefixes (C:/x), blank or
/// whitespace-only components, backslashes, control characters and dot
/// segments — including on the TRIMMED form of each segment (round-17 D2:
/// "AI/ .drafts", "AI/   /notes" and "AI/notes. " are hidden/blank once
/// trimmed). "Reading List" is accepted; "AI" maps ONCE to clips/AI. D2
/// compares the TRIMMED first segment against "clips" ignoring ASCII case
/// (" clips/AI", " CLiPS" and " clips " are rejected; "AI/clips" is
/// accepted) — the bridge never exposes the clips/ prefix.
///
/// Round-19 whitespace rule (review #11): a segment may not START or END
/// with a whitespace char — "whitespace" is the EXPLICIT set in
/// SHARED_WS_CODE_POINTS, agreed byte-for-byte between JS and Rust. JS \s
/// and Rust char::is_whitespace() disagree on exactly two chars (verified
/// empirically over U+0000..U+FFFF with node + rustc): U+0085 NEL is \s in
/// JS but NOT White_Space in Rust (Unicode 4.1 property), and U+FEFF BOM is
/// White_Space in Rust but NOT \s in JS. So every consumer uses the shared
/// literal set: U+0009-U+000D, U+0020, U+0085, U+00A0, U+1680, U+2000-U+200A,
/// U+2028, U+2029, U+202F, U+205F, U+3000, U+FEFF (26 code points = JS
/// trim's set = Rust is_whitespace ∪ {U+FEFF}; U+200B ZWSP is in NEITHER
/// and stays allowed). This closes the review-18 G2 table: NEL and BOM
/// endpoints are rejected everywhere. Interior checks still use str::trim,
/// whose whitespace set (is_whitespace, minus U+FEFF) is a superset of the
/// endpoint set — so a segment passing the endpoint rule can never have an
/// interior char the other runtime's trim would miss.
fn clips_relative_ok(d: &str) -> bool {
    if d.is_empty() || d.len() > 256 {
        return false;
    }
    if d.contains('\\') || d.contains(':') {
        return false; // drive prefixes, backslashes
    }
    for ch in d.chars() {
        let cp = ch as u32;
        if cp < 0x20 || cp == 0x7f {
            return false; // control characters
        }
    }
    for (i, seg) in d.split('/').enumerate() {
        if seg.is_empty() {
            return false; // blank component (incl. leading/trailing //)
        }
        // Endpoint rule (round-19 shared rule): a segment's first and last
        // char must be a boundary char — not / \ :, not a control, and not
        // one of the 26 shared whitespace code points. Interior dots and
        // spaces are fine ("x.y", "My List"); a segment may not start or end
        // with a dot, a blank or whitespace (" .drafts", "AI/notes. ",
        // " clips ", NEL/BOM endpoints).
        let first = seg.chars().next().unwrap();
        let last = seg.chars().next_back().unwrap();
        if !is_boundary_char(first) || !is_boundary_char(last) {
            return false;
        }
        let trimmed = seg.trim();
        if trimmed.is_empty() {
            return false; // whitespace-only component
        }
        if trimmed.starts_with('.') || trimmed.ends_with('.') {
            return false; // hidden/odd segments on the TRIMMED form
        }
        // D2: the TRIMMED first segment equals "clips" ignoring ASCII case.
        if i == 0 && trimmed.eq_ignore_ascii_case("clips") {
            return false;
        }
    }
    true
}

/// True when `ch` may be a segment's first/last char: not / \ :, not a C0
/// control or DEL, and not one of the 25 round-19 shared whitespace code
/// points (see clips_relative_ok for the empirical JS/Rust agreement
/// notes). Dots are allowed here (interior dots are fine); the
/// trimmed-dot rule rejects dot-adjacent segments.
fn is_boundary_char(ch: char) -> bool {
    if SHARED_WS_CODE_POINTS.contains(&(ch as u32)) {
        return false;
    }
    !matches!(ch, '/' | '\\' | ':' | ' ' | '\t') && ch as u32 > 0x1f && ch as u32 != 0x7f
}

/// The 26 whitespace code points shared by every consumer (round-19):
/// U+0009-U+000D, U+0020, U+0085, U+00A0, U+1680, U+2000-U+200A, U+2028,
/// U+2029, U+202F, U+205F, U+3000, U+FEFF. JS \s and Rust is_whitespace()
/// agree on all but U+0085 (JS-only) and U+FEFF (Rust-only); this explicit
/// set is the union of both, so both runtimes reject the same endpoint
/// chars.
const SHARED_WS_CODE_POINTS: [u32; 26] = [
    0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x20, 0x85, 0xa0, 0x1680, 0x2000, 0x2001,
    0x2002, 0x2003, 0x2004, 0x2005, 0x2006, 0x2007, 0x2008, 0x2009, 0x200a,
    0x2028, 0x2029, 0x202f, 0x205f, 0x3000, 0xfeff,
];

/// Issue 10 r3: returns the first key of `obj` that is not in `allowed`
/// (payload schemas are additionalProperties:false). Unknown properties are
/// REJECTED, never coerced.
fn unknown_keys(obj: &Value, allowed: &[&str]) -> Option<String> {
    obj.as_object()?.keys().find(|k| !allowed.contains(&k.as_str())).cloned()
}

/// Issue 10 r4: RFC3339 shape PLUS calendar validation: real month/day ranges
/// (leap years included), hour 00-23, minute 00-59, and NOTHING after the
/// timezone designator ("2026-02-31..." and junk after Z are rejected).
///
/// Leap seconds: `2016-12-31T23:59:60Z` (and the other real year-end leap
/// instants the Ajv oracle accepts) is ACCEPTED, but ONLY second 60 at
/// 23:59 on December 31 — arbitrary second 60 anywhere else (e.g.
/// `2026-12-11T12:00:60Z`) is rejected. Lowercase `t`/`z` separators are
/// accepted (the Ajv oracle accepts them; the review required covering them).
fn rfc3339_valid(s: &str) -> bool {
    rfc3339_shape(s) && calendar_ok(s)
}

/// Parses the fixed YYYY-MM-DDTHH:MM:SS prefix (lowercase t/t z accepted) and
/// checks calendar ranges plus the leap-second rule.
fn calendar_ok(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 19 {
        return false;
    }
    let num = |r: std::ops::Range<usize>| -> u32 {
        std::str::from_utf8(&b[r]).ok().and_then(|t| t.parse().ok()).unwrap_or(u32::MAX)
    };
    let year = num(0..4);
    let month = num(5..7);
    let day = num(8..10);
    let hour = num(11..13);
    let min = num(14..16);
    let sec = num(17..19);
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
        return false;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => if leap { 29 } else { 28 },
    };
    if !(day >= 1 && day <= max_day && hour <= 23 && min <= 59) {
        return false;
    }
    if sec <= 59 {
        return true;
    }
    // Issue 10 r4: second 60 is a leap second. Accept ONLY at 23:59:60 on
    // December 31 (the real year-end leap instant; the Ajv oracle accepts
    // 2016-12-31T23:59:60Z); arbitrary second 60 anywhere else is rejected.
    sec == 60 && hour == 23 && min == 59 && month == 12 && day == 31
}

/// Shape check for an RFC3339 date-time with timezone:
/// "YYYY-MM-DDTHH:MM:SS" followed by an OPTIONAL fractional-seconds part
/// (".ddd...", as produced by JS Date.toISOString()), then "Z" or an offset
/// "+HH:MM"/"-HH:MM" (the offset's first digit may be any digit; hours run
/// 00-23). No full parse needed at the host gate; the hub validates semantics.
/// Issue 10: Date.toISOString() emits fractional seconds ("...T14:30:00.123Z")
/// and the schema-valid value must be accepted.
/// Issue 10 r4: lowercase `t`/`z` separators are accepted (the Ajv oracle and
/// RFC 3339 both allow them; the review required covering them).
fn rfc3339_shape(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 20 {
        return false;
    }
    fn digits(b: &[u8], r: std::ops::Range<usize>) -> bool {
        b[r].iter().all(u8::is_ascii_digit)
    }
    if !(digits(b, 0..4) && b[4] == b'-' && digits(b, 5..7) && b[7] == b'-' && digits(b, 8..10)
        && (b[10] == b'T' || b[10] == b't') && digits(b, 11..13) && b[13] == b':' && digits(b, 14..16) && b[16] == b':' && digits(b, 17..19))
    {
        return false;
    }
    // Optional fractional seconds: "." followed by one or more digits.
    let mut i = 19;
    if b[i] == b'.' {
        i += 1;
        if i >= b.len() || !b[i].is_ascii_digit() {
            return false;
        }
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i >= b.len() {
        return false;
    }
    // Issue 10 r3: the timezone designator must END the string — junk after
    // "Z" or after the offset is invalid (the review: "junk after Z passed").
    match b[i] {
        b'Z' | b'z' => i + 1 == b.len(),
        // Offset: +HH:MM or -HH:MM, e.g. "+03:00". Offset hours run 00-14
        // (RFC3339 allows +14:00; the review's valid +14:00 must pass);
        // offset minutes run 00-59.
        b'+' | b'-' => {
            b.len() == i + 6
                && digits(b, i + 1..i + 3)
                && b[i + 3] == b':'
                && digits(b, i + 4..i + 6)
                && (b[i + 1] == b'0' || b[i + 1] == b'1')
                && (b[i + 1] != b'1' || b[i + 2] <= b'4')
                && b[i + 4] <= b'5'
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope(msg_type: &str, payload: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({"protocolVersion": 1, "type": msg_type, "payload": payload})).unwrap()
    }

    fn offline_reply(msg_type: &str, payload: &Value, id: Option<&str>) -> Value {
        let bytes = envelope(msg_type, payload.clone());
        let mut parsed = parse_request(&bytes).unwrap();
        if let Some(id) = id {
            parsed.request_id = Some(id.to_string());
        }
        let reply = handle_request(&parsed, &bytes, |_| Err(HubError::Unavailable), || false);
        serde_json::from_slice(&reply).unwrap()
    }

    #[test]
    fn bridge_regression_host_negotiates_status() {
        let old = envelope("status", json!({"requestId":"old","client":"extension"}));
        handle_request(&parse_request(&old).unwrap(), &old, |bytes| {
            assert_eq!(bytes, old);
            Err(HubError::Unavailable)
        }, || false);
        let request = envelope("status", json!({"requestId":"r"}));
        let parsed = parse_request(&request).unwrap();
        handle_request(&parsed, &request, |bytes| {
            assert_eq!(parse_request(bytes).unwrap().payload["client"], "native-host");
            Err(HubError::Unavailable)
        }, || false);
    }

    /// How far a vault is encrypted reaches only an extension that asked for it (`state-`), through
    /// a hub that was asked by this host (`host-state-`), with the extension's own id put back.
    #[test]
    fn vault_state_requires_both_peers_and_restores_correlation() {
        let id = "11111111-1111-4111-8111-111111111111";
        let vault = |more: Value| {
            let mut v = json!({"vaultId":id,"name":"Personal","open":true,"encrypted":true,"locked":false,"available":true,"waiting":0});
            v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            v
        };
        let list = |request: &str, v: Value| envelope("vault.list.result", json!({"requestId":request,"vaults":[v],"openVaultId":id}));
        // Asked: passed on with the host's mark, answered with the extension's id.
        let request = envelope("vault.list", json!({"requestId":"state-r"}));
        let response = handle_request(&parse_request(&request).unwrap(), &request, |bytes| {
            assert_eq!(parse_request(bytes).unwrap().payload, json!({"requestId":"host-state-r"}));
            Ok(list("host-state-r", vault(json!({"encryption":"partial","encryptedPercent":40}))))
        }, || false);
        let reply = parse_request(&response).unwrap();
        assert_eq!((reply.msg_type.as_str(), &reply.payload["requestId"]), ("vault.list.result", &json!("state-r")));
        assert_eq!((&reply.payload["vaults"][0]["encryption"], &reply.payload["vaults"][0]["encryptedPercent"]), (&json!("partial"), &json!(40)));
        // Asked of a hub that does not know the mark: the list as it always was goes through.
        let response = handle_request(&parse_request(&request).unwrap(), &request, |_| Ok(list("host-state-r", vault(json!({})))), || false);
        let reply = parse_request(&response).unwrap();
        assert_eq!((reply.msg_type.as_str(), &reply.payload["requestId"]), ("vault.list.result", &json!("state-r")));
        assert_eq!(reply.payload["vaults"][0].as_object().unwrap().len(), 7);
        // Not asked: the request goes on as it came, and a list that says more is not passed on.
        let plain = envelope("vault.list", json!({"requestId":"r"}));
        let response = handle_request(&parse_request(&plain).unwrap(), &plain, |bytes| {
            assert_eq!(bytes, plain);
            Ok(list("r", vault(json!({}))))
        }, || false);
        assert_eq!(parse_request(&response).unwrap().msg_type, "vault.list.result");
        let response = handle_request(&parse_request(&plain).unwrap(), &plain, |_| Ok(list("r", vault(json!({"encryption":"full"})))), || false);
        let reply = parse_request(&response).unwrap();
        assert_eq!((reply.msg_type.as_str(), &reply.payload["error"]["code"]), ("error", &json!("internal")));
        // What the two fields may say.
        let ok = |more: Value| vault_list(&json!({"requestId":"r","vaults":[vault(more)],"openVaultId":id}));
        assert!(ok(json!({})) && ok(json!({"encryption":"full"})) && ok(json!({"encryption":"partial"})));
        assert!(ok(json!({"encryption":"partial","encryptedPercent":0})) && ok(json!({"encryption":"partial","encryptedPercent":100})));
        assert!(ok(json!({"encryption":"none","encrypted":false})));
        for bad in [json!({"encryption":"some"}), json!({"encryption":true}), json!({"encryptedPercent":5}), json!({"encryption":"full","encryptedPercent":100}),
            json!({"encryption":"partial","encryptedPercent":101}), json!({"encryption":"partial","encryptedPercent":-1}), json!({"encryption":"partial","encryptedPercent":"5"}),
            json!({"encryption":"none"}), json!({"encryption":"full","encrypted":false}), json!({"encryption":"full","state":"x"})] {
            assert!(!ok(bad.clone()), "{bad}");
        }
    }

    #[test]
    fn protected_folders_require_opt_in_and_omit_counts() {
        let request = envelope("status", json!({"requestId":"meta-folders-r"}));
        let response = handle_request(&parse_request(&request).unwrap(), &request, |bytes| {
            let p = parse_request(bytes).unwrap().payload;
            assert_eq!(p["requestId"],"host-folders-meta-r");
            Ok(envelope("hub.status",json!({"requestId":p["requestId"],"connected":true,
                "version":"1","vaultPath":"D:/Test","features":["pageMetadata","protectedFolders"]})))
        }, || false);
        assert_eq!(parse_request(&response).unwrap().payload["requestId"],"meta-folders-r");
        let folder = json!({"path":"Private","protected":true});
        let mut list = json!({"requestId":"r","folders":[folder],"clips":0,"truncated":false});
        assert!(reply_payload_ok("listFolders.result",&list));
        list["folders"][0]["clips"] = json!(0);
        assert!(!reply_payload_ok("listFolders.result",&list));
        assert!(reply_payload_ok("listDestinations.result",&json!({"requestId":"r","destinations":["A",folder]})));
        let mut result = json!({"requestId":"r","ok":true,"itemId":"r","filePath":"inbox/r.age","waiting":true,"waitingIn":"folder"});
        assert!(reply_payload_ok("clip.result",&result));
        result.as_object_mut().unwrap().remove("waiting");
        assert!(!reply_payload_ok("clip.result",&result));
    }

    #[test]
    fn metadata_requires_both_peers_and_restores_correlation() {
        let request = envelope("status", json!({"requestId":"meta-r"}));
        let response = handle_request(&parse_request(&request).unwrap(), &request, |bytes| {
            let p = parse_request(bytes).unwrap().payload;
            assert_eq!(p, json!({"requestId":"host-meta-r","client":"native-host"}));
            Ok(envelope("hub.status",json!({"requestId":"host-meta-r","connected":true,
                "version":"1","vaultPath":"D:/Test","features":["pageMetadata"]})))
        }, || false);
        assert_eq!(parse_request(&response).unwrap().payload["requestId"],"meta-r");
        let mut clip=json!({"requestId":"id","mode":"page","title":"Page","url":"https://example.org",
            "capturedAt":"2025-01-01T00:00:00Z","markdown":"Text","author":"Alia","published":"2024-02-29","dir":"rtl"});
        assert!(validate_payload("clip.save",&clip).is_none());
        for (key,value) in [("dir","auto".into()),("lang","en_US".into()),("published","2025-02-29".into()),("author","x".repeat(201))] {
            let old=clip[key].take();
            clip[key]=json!(value);
            assert!(validate_payload("clip.save",&clip).is_some());
            clip[key]=old;
        }
    }

    #[test]
    fn status_reply_echoes_request_id_and_unavailable_state() {
        // Issue 8: correlated status reply with explicit unavailable state.
        let bytes = envelope("status", json!({"requestId": "r1", "client": "extension"}));
        let parsed = parse_request(&bytes).unwrap();
        let (t, p, id) = (parsed.msg_type, parsed.payload, parsed.request_id);
        assert_eq!(t, "status");
        assert_eq!(id.as_deref(), Some("r1"));
        let res = offline_reply(&t, &p, id.as_deref());
        assert_eq!(res["type"], "hub.status");
        assert_eq!(res["payload"]["connected"], false);
        assert_eq!(res["payload"]["requestId"], "r1");
        // Unavailable state must NOT carry version/vaultPath (issue 8).
        assert!(res["payload"].get("version").is_none());
        assert!(res["payload"].get("vaultPath").is_none());
        assert_eq!(res["protocolVersion"], 1);
    }

    #[test]
    fn status_request_with_invalid_payload_is_invalid_request_not_hub_status() {
        // Issue 10: the full inbound envelope is validated BEFORE dispatch —
        // a malformed status frame must NOT be answered as hub.status.
        let bytes = envelope("status", json!({"client": "extension"})); // no requestId
        let parsed = parse_request(&bytes).unwrap();
        let res = offline_reply(&parsed.msg_type, &parsed.payload, parsed.request_id.as_deref());
        assert_eq!(res["type"], "error");
        assert_eq!(res["payload"]["error"]["code"], "invalid_request");

        let bytes = envelope("status", json!({"requestId": "r9", "client": "spaceship"}));
        let parsed = parse_request(&bytes).unwrap();
        let res = offline_reply(&parsed.msg_type, &parsed.payload, parsed.request_id.as_deref());
        assert_eq!(res["type"], "error");
        assert_eq!(res["payload"]["error"]["code"], "invalid_request");
    }

    #[test]
    fn reply_echoes_inbound_correlation_id_not_a_reextracted_one() {
        // Issue 10/13: the reply's requestId is the parsed envelope's id.
        let bytes = envelope("status", json!({"requestId": "m1-handshake-1", "client": "extension"}));
        let parsed = parse_request(&bytes).unwrap();
        let res = offline_reply(&parsed.msg_type, &parsed.payload, parsed.request_id.as_deref());
        assert_eq!(res["payload"]["requestId"], "m1-handshake-1");
    }

    #[test]
    fn rejects_a_hub_error_with_the_wrong_request_id() {
        let bytes = envelope("listDestinations", json!({"requestId": "request"}));
        let parsed = parse_request(&bytes).unwrap();
        let reply = handle_request(&parsed, &bytes, |_| {
            Ok(envelope("error", json!({
                "requestId": "unrelated", "error": {"code": "internal", "message": "failed"}
            })))
        }, || false);
        let reply: Value = serde_json::from_slice(&reply).unwrap();
        assert_eq!(reply["payload"]["requestId"], "request");
        assert_eq!(reply["payload"]["error"]["message"], "hub returned an invalid reply");
    }

    #[test]
    fn fractional_captured_at_is_accepted() {
        // Issue 10: Date.toISOString() emits fractional seconds; the
        // schema-valid value must pass the host shape gate.
        for ts in [
            "2026-12-11T14:30:00.123Z",
            "2026-12-11T14:30:00.123456Z",
            "2026-12-11T14:30:00.123+03:00",
            "2026-12-11T14:30:00Z",
            "2026-12-11T14:30:00+03:00",
        ] {
            assert!(rfc3339_shape(ts), "rejected valid capturedAt: {ts}");
        }
        // Still rejects malformed shapes.
        for ts in [
            "2026-12-11T14:30:00.",        // dot with no digits
            "2026-12-11T14:30:00.123",     // no timezone
            "2026-12-11T14:30:00.Z",       // empty fraction
            "not-a-date",
            "2026-12-11T14:30:00+03:0",    // short offset
        ] {
            assert!(!rfc3339_shape(ts), "accepted invalid capturedAt: {ts}");
        }
        // End-to-end: a clip.save with fractional capturedAt passes the gate.
        let bytes = envelope(
            "clip.save",
            json!({"requestId": "frac1", "mode": "page", "title": "T", "url": "https://e.com",
                   "capturedAt": "2026-12-11T14:30:00.123Z", "markdown": "# hi"}),
        );
        let parsed = parse_request(&bytes).unwrap();
        let gate = validate_payload(&parsed.msg_type, &parsed.payload);
        assert!(gate.is_none(), "fractional capturedAt rejected: {:?}", gate.map(|e| e.message));
    }

    #[test]
    fn version_mismatch_keeps_request_id() {
        // Issue 8: a mismatched-version request with a valid ID keeps its ID.
        let bytes = serde_json::to_vec(&json!({
            "protocolVersion": 2, "type": "status", "payload": {"requestId": "keep-me"}
        }))
        .unwrap();
        let err = match parse_request(&bytes) {
            Ok(_) => panic!("expected error"),
            Err(e) => e,
        };
        assert_eq!(err.code, "version_mismatch");
        assert_eq!(err.id.as_deref(), Some("keep-me"));
    }

    #[test]
    fn uncorrelatable_error_uses_null_not_empty() {
        // Issue 8: parse failure with no id -> requestId null (schema allows).
        let err = match parse_request(b"{not json") {
            Ok(_) => panic!("expected error"),
            Err(e) => e,
        };
        assert_eq!(err.code, "invalid_request");
        assert_eq!(err.id, None);
        let v = err.to_payload(err.id.as_deref());
        assert!(v["payload"]["requestId"].is_null());
    }

    #[test]
    fn invalid_clip_save_payload_is_invalid_request_not_hub_unavailable() {
        // Issue 10: malformed clip.save gets invalid_request with the id.
        let bytes = envelope("clip.save", json!({"requestId": "bad1", "mode": "rocket", "title": ""}));
        let parsed = parse_request(&bytes).unwrap();
        let (t, p, id) = (parsed.msg_type, parsed.payload, parsed.request_id);
        let res = offline_reply(&t, &p, id.as_deref());
        assert_eq!(res["type"], "error");
        assert_eq!(res["payload"]["requestId"], "bad1");
        assert_eq!(res["payload"]["error"]["code"], "invalid_request");
        assert_eq!(id.as_deref(), Some("bad1"));
    }

    #[test]
    fn unknown_type_is_rejected_before_dispatch() {
        // Issue 10: allowlist rejects unknown types at parse time.
        let bytes = envelope("launch_rocket", json!({"requestId": "r4"}));
        match parse_request(&bytes) {
            Ok(_) => panic!("expected error"),
            Err(e) => assert_eq!(e.code, "invalid_request"),
        }
    }

    #[test]
    fn valid_clip_save_without_hub_reports_hub_unavailable_with_request_id() {
        let bytes = envelope(
            "clip.save",
            json!({"requestId": "abc123", "mode": "article", "title": "T", "url": "https://example.com",
                   "capturedAt": "2026-12-11T14:30:00+03:00", "markdown": "# hi"}),
        );
        let parsed = parse_request(&bytes).unwrap();
        // The payload must pass the issue-10 validation gate first.
        let gate = validate_payload(&parsed.msg_type, &parsed.payload);
        assert!(gate.is_none(), "validation rejected a valid clip.save: {:?}", gate.map(|e| e.message));
        let res = offline_reply(&parsed.msg_type, &parsed.payload, parsed.request_id.as_deref());
        assert_eq!(res["type"], "error");
        assert_eq!(res["payload"]["requestId"], "abc123");
        assert_eq!(res["payload"]["error"]["code"], "hub_unavailable");
    }

    #[test]
    fn feed_subscribe_without_hub_reports_hub_unavailable() {
        let bytes = envelope("feed.subscribe", json!({"requestId": "r2", "feedUrl": "https://example.com/feed.xml"}));
        let parsed = parse_request(&bytes).unwrap();
        let res = offline_reply(&parsed.msg_type, &parsed.payload, parsed.request_id.as_deref());
        assert_eq!(res["payload"]["requestId"], "r2");
        assert_eq!(res["payload"]["error"]["code"], "hub_unavailable");
    }

    #[test]
    fn markdown_over_one_mib_bytes_is_invalid_request() {
        // Issue 12: the byte limit, not the character count.
        let big = "x".repeat(1024 * 1024 + 1);
        let bytes = envelope(
            "clip.save",
            json!({"requestId": "big1", "mode": "page", "title": "T", "url": "https://e.com",
                   "capturedAt": "2026-12-11T14:30:00Z", "markdown": big}),
        );
        let parsed = parse_request(&bytes).unwrap();
        let res = offline_reply(&parsed.msg_type, &parsed.payload, parsed.request_id.as_deref());
        assert_eq!(res["payload"]["error"]["code"], "invalid_request");
    }

    #[test]
    fn issue10_r3_envelope_extra_property_is_invalid_request() {
        // Review: "Extra envelope property ... Host accepted all three."
        let bytes = serde_json::to_vec(&json!({
            "protocolVersion": 1, "type": "status", "payload": {"requestId": "r1"},
            "extra": true
        }))
        .unwrap();
        match parse_request(&bytes) {
            Ok(_) => panic!("extra envelope property must be invalid_request"),
            Err(e) => assert_eq!(e.code, "invalid_request"),
        }
        // Per-type: status carrying a destinations array.
        let bytes = envelope("status", json!({"requestId": "r2", "destinations": ["a"]}));
        assert!(validate_payload("status", &json!({"requestId": "r2", "destinations": ["a"]})).is_some());
        let _ = bytes;
        // listDestinations carrying a client field.
        assert!(validate_payload("listDestinations", &json!({"requestId": "r3", "client": "extension"})).is_some());
        // clip.save with an unknown property.
        assert!(validate_payload("clip.save", &json!({
            "requestId": "r4", "mode": "page", "title": "t", "url": "https://e.com",
            "capturedAt": "2026-12-11T00:00:00Z", "markdown": "x", "extra": 1
        })).is_some());
    }

    #[test]
    fn issue10_r3_status_with_destinations_rejected_end_to_end() {
        // A status frame whose payload is a valid listDestinations RESULT
        // payload (the review's exact case) must be invalid_request.
        let bytes = envelope("status", json!({"requestId": "r5", "destinations": ["Clips/AI"]}));
        let parsed = parse_request(&bytes).unwrap();
        let res = offline_reply(&parsed.msg_type, &parsed.payload, parsed.request_id.as_deref());
        assert_eq!(res["type"], "error");
        assert_eq!(res["payload"]["error"]["code"], "invalid_request");
        assert_eq!(res["payload"]["requestId"], "r5");
    }

    #[test]
    fn issue10_r3_string_tags_are_rejected_not_substituted() {
        // Review: "string tags ... Host accepted all" (substituted []).
        let bytes = envelope("clip.save", json!({
            "requestId": "t1", "mode": "page", "title": "T", "url": "https://e.com",
            "capturedAt": "2026-12-11T00:00:00Z", "markdown": "# hi", "tags": "a,b"
        }));
        let parsed = parse_request(&bytes).unwrap();
        let res = offline_reply(&parsed.msg_type, &parsed.payload, parsed.request_id.as_deref());
        assert_eq!(res["payload"]["error"]["code"], "invalid_request");
        // Duplicate tags are also invalid (schema uniqueItems).
        assert!(validate_payload("clip.save", &json!({
            "requestId": "t2", "mode": "page", "title": "T", "url": "https://e.com",
            "capturedAt": "2026-12-11T00:00:00Z", "markdown": "x", "tags": ["a", "a"]
        })).is_some());
        // A proper array still passes.
        assert!(validate_payload("clip.save", &json!({
            "requestId": "t3", "mode": "page", "title": "T", "url": "https://e.com",
            "capturedAt": "2026-12-11T00:00:00Z", "markdown": "x", "tags": ["a", "b"]
        })).is_none());
    }

    #[test]
    fn issue10_r3_calendar_validated_timestamps() {
        // Review: "February 31 and junk after Z passed despite schema failure."
        for bad in [
            "2026-02-31T00:00:00Z",   // Feb 31
            "2026-13-01T00:00:00Z",   // month 13
            "2026-04-31T00:00:00Z",   // Apr 31
            "2025-02-29T00:00:00Z",   // 2025 not a leap year
            "2026-12-11T24:00:00Z",   // hour 24
            "2026-12-11T12:60:00Z",   // minute 60
            "2026-12-11T12:00:60Z",   // second 60
            "2026-12-11T00:00:00Zjunk", // junk after Z
            "2026-12-11T00:00:00+03:00junk",
        ] {
            assert!(!rfc3339_valid(bad), "accepted invalid calendar date: {bad}");
        }
        for good in [
            "2024-02-29T00:00:00Z",   // leap year
            "2026-12-31T23:59:59.999+14:00",
            "2026-02-28T00:00:00Z",
        ] {
            assert!(rfc3339_valid(good), "rejected valid date: {good}");
        }
    }

    #[test]
    fn issue10_r3_url_with_space_is_rejected() {
        // Review: "URL containing a space ... Host accepted all."
        assert!(validate_payload("clip.save", &json!({
            "requestId": "u1", "mode": "page", "title": "T",
            "url": "https://e.com/a b", "capturedAt": "2026-12-11T00:00:00Z", "markdown": "x"
        })).is_some());
        assert!(validate_payload("feed.subscribe", &json!({
            "requestId": "u2", "feedUrl": "https://e.com/feed a.xml"
        })).is_some());
    }

    #[test]
    fn issue10_r3_validation_runs_before_any_hub_interaction() {
        let bytes = envelope("listDestinations", json!({"requestId": "p1", "client": "x"}));
        let parsed = parse_request(&bytes).unwrap();
        let reply = handle_request(&parsed, &bytes, |_| panic!("invalid request reached the pipe"), || panic!("started the app"));
        let res: Value = serde_json::from_slice(&reply).unwrap();
        assert_eq!(res["type"], "error");
        assert_eq!(res["payload"]["error"]["code"], "invalid_request");
    }

    #[test]
    fn malformed_envelopes_are_rejected_without_panic() {
        assert!(parse_request(b"").is_err()); // zero-length frame
        assert!(parse_request(b"not json").is_err());
        assert!(parse_request(br#"{"noType":1}"#).is_err()); // missing protocolVersion
        assert!(parse_request(br#"{"protocolVersion":1}"#).is_err()); // missing type
        assert!(parse_request(br#"{"protocolVersion":1,"type":"status"}"#).is_err()); // payload not object
        let ok = envelope("status", json!({"requestId": "r5"}));
        assert!(parse_request(&ok).is_ok());
    }

    #[test]
    fn error_payload_shape_matches_error_json() {
        let err = BridgeError { code: "internal", message: "boom".into(), id: None };
        let v = err.to_payload(Some("r6"));
        assert_eq!(v["payload"]["requestId"], "r6");
        assert_eq!(v["payload"]["error"]["code"], "internal");
        assert!(v["payload"]["error"]["message"].is_string());
    }

    // =========================================================================
    // Issue 10 r4 regression tests — each reproduces a round-3 finding.
    // =========================================================================

    #[test]
    fn issue10_r4_leap_second_is_accepted_but_arbitrary_60_is_not() {
        // Review: "2016-12-31T23:59:60Z — Ajv and the prior host accepted it.
        // The new calendar gate rejects it." Accept the year-end leap second
        // WITHOUT allowing arbitrary second 60. The Ajv oracle (ajv-formats
        // 3.0.1) accepts 23:59:60 on ANY real date but rejects offsets with
        // second 60; the host accepts the documented year-end instant and
        // rejects everything else with second 60.
        for good in [
            "2016-12-31T23:59:60Z",
            "2015-12-31T23:59:60Z", // another real year-end leap instant
            "2024-12-31T23:59:60Z",
        ] {
            assert!(rfc3339_valid(good), "rejected valid leap second: {good}");
        }
        for bad in [
            "2026-12-11T12:00:60Z", // arbitrary second 60 (not year-end)
            "2016-12-31T23:59:61Z", // second 61 is never valid
            "2016-06-30T23:59:60Z", // June 30 is not the year-end instant
            "2016-12-31T23:58:60Z", // minute 58 + second 60 is not the boundary
        ] {
            assert!(!rfc3339_valid(bad), "accepted invalid second-60: {bad}");
        }
    }

    #[test]
    fn issue10_r4_lowercase_separators_and_invalid_dates() {
        // Review: "Lowercase t/z ... still pass Ajv and fail both hosts."
        for good in [
            "2026-12-11t14:30:00z",
            "2026-12-11t14:30:00.123z",
            "2026-12-11T14:30:00+03:00",
        ] {
            assert!(rfc3339_valid(good), "rejected valid lowercase-separator date: {good}");
        }
        for bad in [
            "2026-02-31T00:00:00Z", // invalid date
            "2026-12-11T00:00:00Zjunk", // junk suffix
            "2026-12-11T00:00:00+03:00junk",
            "not-a-date",
        ] {
            assert!(!rfc3339_valid(bad), "accepted invalid date: {bad}");
        }
    }

    #[test]
    fn issue10_r4_malformed_percent_escapes_are_rejected() {
        // Review: "https://a/%xx — Ajv rejected it. Both clip and feed
        // requests reached hub_unavailable." The host gate must reject it too.
        assert!(validate_payload("clip.save", &json!({
            "requestId": "p1", "mode": "page", "title": "T",
            "url": "https://a/%xx", "capturedAt": "2026-12-11T00:00:00Z", "markdown": "x"
        })).is_some());
        assert!(validate_payload("feed.subscribe", &json!({
            "requestId": "p2", "feedUrl": "https://a/%xx"
        })).is_some());
        // Valid escapes still pass the gate.
        assert!(validate_payload("clip.save", &json!({
            "requestId": "p3", "mode": "page", "title": "T",
            "url": "https://a/%20b", "capturedAt": "2026-12-11T00:00:00Z", "markdown": "x"
        })).is_none());
        assert!(percent_escapes_ok("https://a/%20b?q=%2F"));
        assert!(!percent_escapes_ok("https://a/%zz"));
        assert!(!percent_escapes_ok("https://a/%"));
    }

    #[test]
    fn issue10_r4_integral_json_1_0_is_accepted_as_1() {
        // Ajv integer considers 1.0 semantically integral, so the host accepts
        // numeric-equivalent 1.0 and 1 rather than disagreeing by representation.
        assert!(validate_payload("feed.subscribe", &json!({
            "requestId": "i1", "feedUrl": "https://e.com/feed.xml", "pollIntervalMinutes": 1.0
        })).is_none());
        assert!(validate_payload("feed.subscribe", &json!({
            "requestId": "i2", "feedUrl": "https://e.com/feed.xml", "pollIntervalMinutes": 1
        })).is_none());
        assert!(validate_payload("feed.subscribe", &json!({
            "requestId": "i3", "feedUrl": "https://e.com/feed.xml", "pollIntervalMinutes": 1.5
        })).is_some());
    }

    #[test]
    fn issue10_r4_extra_key_with_valid_id_keeps_the_id() {
        // Review: "Extra envelope field alongside valid ID r — early rejection
        // lost the ID and returned null." The id must survive.
        let bytes = serde_json::to_vec(&json!({
            "protocolVersion": 1, "type": "status", "payload": {"requestId": "keep-r"},
            "extra": true
        }))
        .unwrap();
        let err = match parse_request(&bytes) {
            Ok(_) => panic!("extra envelope property must be invalid_request"),
            Err(e) => e,
        };
        assert_eq!(err.code, "invalid_request");
        assert_eq!(err.id.as_deref(), Some("keep-r"), "the usable id must survive extra-key rejection");
    }

    #[test]
    fn issue10_r4_error_messages_are_bounded_and_do_not_echo_untrusted_input() {
        // Review: "a 1,100-character unknown status key now produces a
        // schema-invalid error exceeding 1,024 characters." Bound to 1,024
        // and never echo the untrusted key.
        let long_key = "k".repeat(1100);
        let err = validate_payload("status", &json!({"requestId": "r1", long_key.as_str(): 1})).unwrap();
        let payload = err.to_payload(Some("r1"));
        let message = payload["payload"]["error"]["message"].as_str().unwrap();
        assert!(message.chars().count() <= 1024, "error message exceeds 1,024 chars: {}", message.chars().count());
        assert!(!message.contains(&long_key), "error message echoes the untrusted key");
        // The untrusted type is not echoed either.
        let long_type = "launch_rocket_".to_string() + &"x".repeat(1100);
        let bytes = envelope(&long_type, json!({"requestId": "r2"}));
        let err = match parse_request(&bytes) {
            Ok(_) => panic!("unknown type must be rejected"),
            Err(e) => e,
        };
        let payload = err.to_payload(err.id.as_deref());
        let message = payload["payload"]["error"]["message"].as_str().unwrap();
        assert!(message.chars().count() <= 1024);
        assert!(!message.contains("launch_rocket"));
    }

    #[test]
    fn issue10_r4_target_folder_clips_relative_rule() {
        // Review: "The host accepted ../a." One clips-relative rule now.
        let bad_utf8 = "é".repeat(129);
        let bad_del = format!("AI{}Notes", '\u{7f}');
        let bad_emoji = "📚".repeat(65);
        let bad_cjk = format!("{}AB", "界".repeat(85));
        let bad_unit_separator = format!("AI{}Notes", '\u{1f}');
        for bad in ["../a", "C:/x", "clips/AI", "Clips/AI", "cLiPs/AI", "clips/clips/AI", "/abs", "a//b", "trailing/", "back\\slash", "a/./b", bad_utf8.as_str(), bad_del.as_str(), bad_emoji.as_str(), bad_cjk.as_str(), bad_unit_separator.as_str()] {
            assert!(validate_payload("clip.save", &json!({
                "requestId": "tf1", "mode": "page", "title": "T", "url": "https://e.com",
                "capturedAt": "2026-12-11T00:00:00Z", "markdown": "x", "targetFolder": bad
            })).is_some(), "accepted non-clips-relative targetFolder: {bad}");
        }
        let good_utf8 = "é".repeat(128);
        for good in ["AI", "Reading List", "AI/Notes", good_utf8.as_str()] {
            assert!(validate_payload("clip.save", &json!({
                "requestId": "tf2", "mode": "page", "title": "T", "url": "https://e.com",
                "capturedAt": "2026-12-11T00:00:00Z", "markdown": "x", "targetFolder": good
            })).is_none(), "rejected valid targetFolder: {good}");
        }
    }

    #[test]
    fn round17_d2_d3_destination_parity() {
        // Round-17 strategy D2/D3: the host must reject exactly what core,
        // the extension client and the schemas now reject. D2: the TRIMMED
        // first segment equals "clips" ignoring ASCII case (with blanks);
        // dot/blank segments on the trimmed form. D3: 1..256 UTF-8 bytes on
        // the complete supplied string before any trim/split.
        let clip = |tf: &str| json!({
            "requestId": "r17", "mode": "page", "title": "T", "url": "https://e.com",
            "capturedAt": "2026-12-11T00:00:00Z", "markdown": "x", "targetFolder": tf
        });
        // D2 rejects: trimmed first segment equals clips (any case, blanks).
        for bad in [" clips/AI", " CLiPS", " clips ", " clips", " .drafts", "AI/ .drafts", "AI/   /notes", "AI/notes. "] {
            assert!(validate_payload("clip.save", &clip(bad)).is_some(),
                "accepted non-clips-relative targetFolder: {bad:?}");
        }
        // D2 accepts.
        for good in ["AI", "Reading List/AI", "AI/clips", "My List", "x.y", "a..b"] {
            assert!(validate_payload("clip.save", &clip(good)).is_none(),
                "rejected valid targetFolder: {good:?}");
        }
        // D3 byte bound measured on the COMPLETE string before trim/split.
        let book64 = "📚".repeat(64); // 256 bytes
        let e128 = "é".repeat(128); // 256 bytes
        assert_eq!(book64.len(), 256);
        assert_eq!(e128.len(), 256);
        assert!(validate_payload("clip.save", &clip(&book64)).is_none(), "rejected 256-byte 📚 destination");
        assert!(validate_payload("clip.save", &clip(&e128)).is_none(), "rejected 256-byte é destination");
        // One ASCII byte appended = 257 bytes (reject) for both scripts.
        let book64_a = book64.clone() + "A";
        let e128_a = e128.clone() + "A";
        assert_eq!(book64_a.len(), 257);
        assert_eq!(e128_a.len(), 257);
        assert!(validate_payload("clip.save", &clip(&book64_a)).is_some(), "accepted 257-byte 📚 destination");
        assert!(validate_payload("clip.save", &clip(&e128_a)).is_some(), "accepted 257-byte é destination");
        // Leading blanks still count toward the 256-byte bound.
        let blank_e128 = format!(" {e128}");
        assert!(validate_payload("clip.save", &clip(&blank_e128)).is_some(), "accepted 257-byte leading-blank destination");
    }

    #[test]
    fn round19_shared_whitespace_endpoint_rule() {
        // Round-19 (review #11): a segment may not START or END with a
        // whitespace char from the SHARED set (JS \s ∪ Rust
        // is_whitespace(), 26 code points). Every row of the review-18 G2
        // table is rejected by the host now, matching the extension and the
        // schemas. Interior whitespace stays allowed.
        let clip = |tf: &str| json!({
            "requestId": "r19", "mode": "page", "title": "T", "url": "https://e.com",
            "capturedAt": "2026-12-11T00:00:00Z", "markdown": "x", "targetFolder": tf
        });
        // G2 table rows — ALL reject (NEL/BOM endpoints were the JS/Rust
        // disagreement; ASCII-space endpoints were already rejected here).
        let nel = '\u{85}';
        let bom = '\u{FEFF}';
        let nbsp = '\u{A0}';
        let ogham = '\u{1680}';
        let nel_only = nel.to_string();
        let bom_only = bom.to_string();
        for bad in [
            format!("A/{nel}/B").as_str(), nel_only.as_str(), format!("{nel}clips/AI").as_str(), // NEL
            format!("A/{bom}/B").as_str(), bom_only.as_str(), format!("{bom}clips/AI").as_str(), // BOM
            " AI", "AI ", "AI/ Notes", // ASCII-space endpoints
            format!("A{nbsp}").as_str(), format!("{nbsp}A").as_str(), // NBSP endpoints
            format!("A{ogham}").as_str(), format!("{ogham}A").as_str(), // Ogham-space endpoints
        ] {
            assert!(validate_payload("clip.save", &clip(bad)).is_some(),
                "accepted whitespace-endpoint targetFolder: {bad:?}");
        }
        // Interior whitespace of any shared-set char stays ALLOWED.
        for good in [
            format!("AI{nel}Notes").as_str(), format!("AI{bom}Notes").as_str(),
            format!("A{nel}B").as_str(), "My List", "x.y", "a..b", "AI",
            "Reading List/AI", "AI/clips", "A/B", "\u{1F4DA}",
            "\u{200B}", // ZWSP: in NEITHER runtime's whitespace set
        ] {
            assert!(validate_payload("clip.save", &clip(good)).is_none(),
                "rejected valid targetFolder: {good:?}");
        }
        // The listDestinations-result gate shares clips_relative_ok; verify
        // the same strings through the destinations path if reachable, else
        // the function is the single source (tested above via clip.save).
        assert!(!clips_relative_ok(&format!("A/{nel}/B")));
        assert!(!clips_relative_ok(&format!("A/{bom}/B")));
        assert!(!clips_relative_ok(" AI"));
        assert!(clips_relative_ok(&format!("AI{nel}Notes")));
    }

    #[test]
    fn issue10_r4_every_emitted_error_envelope_is_schema_valid() {
        // Every error the host emits must satisfy error.json: requestId
        // string|null 1..128, error {code,message} with message 1..1024.
        let cases: Vec<Value> = vec![
            // parse failures
            match parse_request(b"{not json") { Err(e) => e.to_payload(e.id.as_deref()), Ok(_) => panic!() },
            match parse_request(br#"{"protocolVersion":1}"#) { Err(e) => e.to_payload(e.id.as_deref()), Ok(_) => panic!() },
            // validation failures with and without ids
            offline_reply("status", &json!({"client": "extension"}), None),
            offline_reply("status", &json!({"requestId": "r9", "client": "spaceship"}), Some("r9")),
            offline_reply("clip.save", &json!({"requestId": "bad1", "mode": "rocket", "title": ""}), Some("bad1")),
            offline_reply("listDestinations", &json!({"requestId": "p1", "client": "x"}), Some("p1")),
            // hub_unavailable
            offline_reply("clip.save", &json!({"requestId": "abc123", "mode": "article", "title": "T",
                "url": "https://example.com", "capturedAt": "2026-12-11T14:30:00+03:00", "markdown": "# hi"}), Some("abc123")),
        ];
        for reply in cases {
            assert_eq!(reply["type"], "error", "non-error reply where an error was expected: {reply}");
            let rid = &reply["payload"]["requestId"];
            assert!(rid.is_null() || (rid.as_str().map(|s| !s.is_empty() && s.chars().count() <= 128).unwrap_or(false)),
                "error requestId invalid: {rid}");
            let code = reply["payload"]["error"]["code"].as_str().unwrap();
            assert!(["invalid_request", "version_mismatch", "hub_unavailable", "vault_unavailable",
                     "vault_read_only", "feed_invalid", "feed_unreachable", "unsupported_content",
                     "duplicate_request", "internal"].contains(&code), "unknown code: {code}");
            let message = reply["payload"]["error"]["message"].as_str().unwrap();
            assert!(!message.is_empty() && message.chars().count() <= 1024,
                "error message out of bounds: {}", message.chars().count());
        }
    }

    fn exchange(request: Value, reply: Value) -> Value {
        let bytes = envelope(request["type"].as_str().unwrap(), request["payload"].clone());
        let parsed = parse_request(&bytes).unwrap();
        let reply = handle_request(
            &parsed,
            &bytes,
            |_| Ok(reply.to_string().into_bytes()),
            || panic!("started the app"),
        );
        serde_json::from_slice(&reply).unwrap()
    }

    /// Every additive fixture gets the same verdict here as from the schemas.
    #[test]
    fn additive_messages_agree_with_the_contract_fixtures() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packages/contracts/fixtures/bridge-v1");
        let (mut requests, mut replies) = (0, 0);
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            if !["list-folders", "page-lookup", "clip-undo", "app-open","target-","vault-list","feed-count","waiting-list","error-vault","hub-status-vault"]
                .iter()
                .any(|prefix| name.starts_with(&format!("envelope-{prefix}")))
            {
                continue;
            }
            let message: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let kind = message["type"].as_str().unwrap();
            let accepted = if kind.ends_with(".result") || matches!(kind,"hub.status"|"error") {
                replies += 1;
                reply_payload_ok(kind, &message["payload"])
            } else {
                requests += 1;
                validate_payload(kind, &message["payload"]).is_none()
            };
            assert_eq!(accepted, name.ends_with(".valid.json"), "{name}");
        }
        assert!(requests >= 12 && replies >= 10, "{requests} requests, {replies} replies");
    }

    #[test]
    fn additive_replies_are_relayed_or_replaced() {
        let request = json!({"type": "clip.undo", "payload": {"requestId": "r", "opId": "o"}});
        let good = json!({"protocolVersion": 1, "type": "clip.undo.result",
            "payload": {"requestId": "r", "opId": "o", "state": "removed"}});
        assert_eq!(exchange(request.clone(), good.clone()), good);
        let mut forged = good;
        forged["payload"]["path"] = json!("C:/x");
        assert_eq!(exchange(request, forged)["payload"]["error"]["code"], "internal");
        // An older hub does not know the message and says so.
        let old = BridgeError { code: "invalid_request", message: "no".into(), id: None }.to_payload(Some("r"));
        assert_eq!(exchange(json!({"type": "listFolders", "payload": {"requestId": "r"}}), old.clone()), old);
    }

    #[test]
    fn app_open_starts_the_app_only_when_the_hub_is_absent() {
        let bytes = envelope("app.open", json!({"requestId": "r"}));
        let parsed = parse_request(&bytes).unwrap();
        let ask = |error, started: bool| -> Value {
            let calls = std::cell::Cell::new(0);
            let reply = handle_request(&parsed, &bytes, |_| Err(error), || {
                calls.set(calls.get() + 1);
                started
            });
            let reply: Value = serde_json::from_slice(&reply).unwrap();
            json!([calls.get(), reply["type"], reply["payload"]["state"], reply["payload"]["error"]["code"]])
        };
        assert_eq!(ask(HubError::Unavailable, true), json!([1, "app.open.result", "starting", null]));
        assert_eq!(ask(HubError::Unavailable, false), json!([1, "error", null, "hub_unavailable"]));
        assert_eq!(ask(HubError::Timeout, true), json!([0, "error", null, "hub_unavailable"]));
        // No other request may start it.
        for (kind, payload) in [
            ("listFolders", json!({"requestId": "r"})),
            ("page.lookup", json!({"requestId": "r", "url": "https://example.org/"})),
            ("clip.undo", json!({"requestId": "r", "opId": "o"})),
        ] {
            let bytes = envelope(kind, payload);
            let parsed = parse_request(&bytes).unwrap();
            let reply = handle_request(&parsed, &bytes, |_| Err(HubError::Unavailable), || panic!("{kind}"));
            let reply: Value = serde_json::from_slice(&reply).unwrap();
            assert_eq!(reply["payload"]["error"]["code"], "hub_unavailable");
        }
    }
}
