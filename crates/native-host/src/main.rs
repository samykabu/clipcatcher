//! ClipCatcher Chrome/Edge Native Messaging host.
//!
//! stdio protocol only: read 4-byte little-endian length + UTF-8 JSON from
//! stdin, write the same framing to stdout. NOTHING else may be written to
//! stdout — all diagnostics go to stderr (Chrome ignores stdout except for
//! protocol frames, and mis-framed bytes kill the connection).

mod framing;
mod hub;
mod launch;
mod protocol;

use std::io::{self, Read, Write};

use framing::{write_message, FrameError};
use protocol::{parse_request, HOST_NAME, PROTOCOL_VERSION};

fn main() {
    // stderr is the only safe diagnostic sink for a native host.
    eprintln!("[{HOST_NAME}] native host v{PROTOCOL_VERSION} starting (pid {})", std::process::id());
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut stdin = stdin.lock();
    let mut stdout = stdout.lock();
    let exit = run(&mut stdin, &mut stdout, hub::forward_to_hub, launch::start_desktop_app);
    eprintln!("[{HOST_NAME}] exiting: {exit}");
}

/// Read-process-write loop until Chrome closes stdin or a fatal framing error.
/// Returns a short reason for the exit log line.
fn run(
    input: &mut impl Read,
    output: &mut impl Write,
    forward: impl Fn(&[u8]) -> Result<Vec<u8>, hub::HubError>,
    start_app: impl Fn() -> bool,
) -> &'static str {
    loop {
        match framing::read_message(input) {
            Ok(bytes) => {
                let reply = match parse_request(&bytes) {
                    Ok(parsed) => protocol::handle_request(&parsed, &bytes, &forward, &start_app),
                    Err(err) => err.to_payload(err.id.as_deref()).to_string().into_bytes(),
                };
                if write_message(output, &reply).is_err() {
                    return "stdout closed";
                }
            }
            Err(FrameError::Eof) => return "stdin closed",
            Err(FrameError::Truncated) => {
                // Issue 12: EOF/short read after a nonzero header is a
                // distinct truncation outcome, not a zero-filled body.
                eprintln!("[{HOST_NAME}] truncated frame — closing connection");
                return "truncated frame";
            }
            Err(FrameError::Oversize) => {
                eprintln!("[{HOST_NAME}] oversized frame (> {} bytes) — closing connection", framing::max_message_bytes());
                return "oversize frame";
            }
            Err(FrameError::Io(e)) => {
                eprintln!("[{HOST_NAME}] io error: {e}");
                return "io error";
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn offline(_: &[u8]) -> Result<Vec<u8>, hub::HubError> {
        Err(hub::HubError::Unavailable)
    }

    /// End-to-end framing + protocol round trip over in-memory pipes,
    /// mirroring what the handshake script does over real stdio.
    #[test]
    fn status_round_trip_over_framing() {
        let req = serde_json::to_vec(&json!({
            "protocolVersion": 1, "type": "status",
            "payload": {"requestId": "r1", "client": "extension"}
        }))
        .unwrap();
        let mut input: Vec<u8> = Vec::new();
        write_message(&mut input, &req).unwrap();
        let mut cursor = input.as_slice();
        let mut output: Vec<u8> = Vec::new();

        assert_eq!(run(&mut cursor, &mut output, offline, || false), "stdin closed");

        let mut out_cursor = output.as_slice();
        let resp_bytes = framing::read_message(&mut out_cursor).unwrap();
        let resp: serde_json::Value = serde_json::from_slice(&resp_bytes).unwrap();
        assert_eq!(resp["type"], "hub.status");
        assert_eq!(resp["payload"]["connected"], false);
        // Issue 8: the reply correlates and carries the explicit unavailable
        // state (no version/vaultPath keys).
        assert_eq!(resp["payload"]["requestId"], "r1");
        assert!(resp["payload"].get("version").is_none());
        assert!(resp["payload"].get("vaultPath").is_none());
    }

    /// Oversize frames terminate the loop with an error exit, never a panic.
    #[test]
    fn oversize_frame_terminates_loop() {
        let limit = framing::max_message_bytes();
        let mut input = (limit as u32 + 1).to_le_bytes().to_vec();
        input.extend_from_slice(&[0u8; 16]);
        let mut cursor = input.as_slice();
        let mut output: Vec<u8> = Vec::new();
        assert_eq!(run(&mut cursor, &mut output, offline, || false), "oversize frame");
        // No reply was written for the bad frame.
        assert!(output.is_empty());
    }

    /// Issue 12: EOF or short read after a nonzero header is a distinct
    /// truncation outcome, not a JSON error over a zero-filled body.
    #[test]
    fn truncated_frame_terminates_with_distinct_outcome() {
        // Header claims 16 bytes; body supplies 14, then EOF.
        let mut input = 16u32.to_le_bytes().to_vec();
        input.extend_from_slice(b"{\"protocolVersi");
        let mut cursor = input.as_slice();
        let mut output: Vec<u8> = Vec::new();
        assert_eq!(run(&mut cursor, &mut output, offline, || false), "truncated frame");
        assert!(output.is_empty());

        // EOF immediately after the header (zero body bytes) is truncation too.
        let input = 4u32.to_le_bytes().to_vec();
        let mut cursor = input.as_slice();
        let mut output: Vec<u8> = Vec::new();
        assert_eq!(run(&mut cursor, &mut output, offline, || false), "truncated frame");
        assert!(output.is_empty());
    }

    /// Malformed JSON still produces a framed error response; loop continues.
    /// Issue 8: the uncorrelatable error carries requestId null, not "".
    #[test]
    fn invalid_json_produces_framed_error_and_survives() {
        let mut input: Vec<u8> = Vec::new();
        write_message(&mut input, b"{not json").unwrap();
        write_message(&mut input, br#"{"protocolVersion":1,"type":"status","payload":{"requestId":"r1"}}"#).unwrap();
        let mut cursor = input.as_slice();
        let mut output: Vec<u8> = Vec::new();
        // Stops only when stdin closes (EOF).
        assert_eq!(run(&mut cursor, &mut output, offline, || false), "stdin closed");

        let mut out_cursor = output.as_slice();
        let first: serde_json::Value =
            serde_json::from_slice(&framing::read_message(&mut out_cursor).unwrap()).unwrap();
        assert_eq!(first["type"], "error");
        assert_eq!(first["payload"]["error"]["code"], "invalid_request");
        assert!(first["payload"]["requestId"].is_null());
        let second: serde_json::Value =
            serde_json::from_slice(&framing::read_message(&mut out_cursor).unwrap()).unwrap();
        assert_eq!(second["type"], "hub.status");
        assert_eq!(second["payload"]["requestId"], "r1");
    }
}
