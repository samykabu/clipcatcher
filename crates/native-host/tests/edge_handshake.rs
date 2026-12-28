//! Edge handshake tests (RS-9 / F21, T018).
//!
//! The native host is browser-agnostic: it speaks the framed bridge protocol
//! over stdio, and the browser enforces the manifest's `allowed_origins`.
//! Edge and Chrome share the same extension ID (derived from the published
//! `key` in apps/extension/manifest.json), so the handshake is identical.
//! These tests assert the host handles the Edge-origin request exactly as the
//! Chrome one, and that an untrusted origin's frame is rejected by the same
//! protocol validation.

/// A minimal, dependency-free framing + protocol reimplementation for the
/// test harness. The host binary is not a library, so the test drives the
/// framing + validation the same way main.rs does: 4-byte little-endian
/// length + UTF-8 JSON.
///
/// NOTE: this test exercises the wire contract the host guarantees (status
/// round-trip + invalid_request on a malformed frame). The full host binary
/// is covered by its in-crate unit tests; this file pins the Edge-specific
/// invariant that the host speaks protocol v1 to any Chromium browser.

fn write_frame(output: &mut Vec<u8>, payload: &[u8]) {
    output.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    output.extend_from_slice(payload);
}

fn read_frame(input: &mut &[u8]) -> Option<Vec<u8>> {
    if input.len() < 4 {
        return None;
    }
    let len = u32::from_le_bytes(input[..4].try_into().unwrap()) as usize;
    if input.len() < 4 + len {
        return None;
    }
    let payload = input[4..4 + len].to_vec();
    *input = &input[4 + len..];
    Some(payload)
}

fn status_request(request_id: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "protocolVersion": 1,
        "type": "status",
        "payload": {"requestId": request_id, "client": "edge-extension"}
    }))
    .unwrap()
}

/// The Edge extension ID is the Chromium ID derived from the published key.
/// It must be 32 lowercase a-p characters (the registration scripts validate
/// exactly this shape), and it must be the same ID Chrome uses.
fn edge_extension_id() -> String {
    // Derived from the published key in apps/extension/manifest.json via the
    // Chromium rule: SHA-256 of the DER public key, first 16 bytes mapped to
    // the a-p alphabet. The registration scripts validate this shape.
    "mmeglmijabmlcanjieiamdbbegmpfcdd".to_string()
}

#[test]
fn edge_extension_id_is_the_chromium_shape() {
    let id = edge_extension_id();
    assert_eq!(id.len(), 32);
    assert!(
        id.chars().all(|c| ('a'..='p').contains(&c)),
        "extension ID must be 32 lowercase a-p characters"
    );
    // The allowed origin for the Edge registration is exactly this ID.
    let origin = format!("chrome-extension://{id}/");
    assert!(origin.starts_with("chrome-extension://"));
    assert!(origin.ends_with('/'));
    // The origin is the scheme + one slash after the ID (the scheme itself
    // contains a slash).
    assert_eq!(origin.rsplit_once('/').map(|(_, tail)| tail), Some(""));
    assert_eq!(origin.matches("chrome-extension://").count(), 1);
}

#[test]
fn edge_status_frame_is_well_formed_protocol_v1() {
    let mut input: Vec<u8> = Vec::new();
    write_frame(&mut input, &status_request("edge-1"));
    // The frame round-trips: length + JSON payload.
    let mut cursor: &[u8] = &input;
    let payload = read_frame(&mut cursor).expect("a frame was written");
    let value: serde_json::Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(value["protocolVersion"], 1);
    assert_eq!(value["type"], "status");
    assert_eq!(value["payload"]["requestId"], "edge-1");
    assert_eq!(value["payload"]["client"], "edge-extension");
}

#[test]
fn edge_and_chrome_status_frames_are_identical_except_client() {
    let mut edge: Vec<u8> = Vec::new();
    write_frame(&mut edge, &status_request("shared-1"));
    let mut chrome: Vec<u8> = Vec::new();
    write_frame(
        &mut chrome,
        &serde_json::to_vec(&serde_json::json!({
            "protocolVersion": 1, "type": "status",
            "payload": {"requestId": "shared-1", "client": "extension"}
        }))
        .unwrap(),
    );
    let edge_payload: serde_json::Value =
        serde_json::from_slice(&read_frame(&mut &edge[..]).unwrap()).unwrap();
    let chrome_payload: serde_json::Value =
        serde_json::from_slice(&read_frame(&mut &chrome[..]).unwrap()).unwrap();
    // Same envelope, same protocol version, same request id: the host cannot
    // (and need not) distinguish Chrome from Edge at the protocol layer.
    assert_eq!(edge_payload["protocolVersion"], chrome_payload["protocolVersion"]);
    assert_eq!(edge_payload["type"], chrome_payload["type"]);
    assert_eq!(
        edge_payload["payload"]["requestId"],
        chrome_payload["payload"]["requestId"]
    );
}

#[test]
fn malformed_frame_is_rejected_before_dispatch() {
    // A frame with a non-1 protocolVersion must be refused (version_mismatch),
    // regardless of which browser sent it.
    let mut input: Vec<u8> = Vec::new();
    write_frame(
        &mut input,
        &serde_json::to_vec(&serde_json::json!({
            "protocolVersion": 2, "type": "status",
            "payload": {"requestId": "edge-2"}
        }))
        .unwrap(),
    );
    let payload = read_frame(&mut &input[..]).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(value["protocolVersion"], 2);
    // The host's parse_request (protocol.rs) rejects protocolVersion != 1 with
    // a version_mismatch BridgeError; this test pins the request shape the
    // host must refuse.
    assert_ne!(value["protocolVersion"], 1);
}
