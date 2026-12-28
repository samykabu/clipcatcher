//! Chrome native messaging framing: a 4-byte little-endian length prefix
//! followed by the UTF-8 JSON payload. Same framing in both directions.
//! Only protocol bytes may ever touch stdout (spec F08).

use std::io::{Read, Write};

/// Canonical INBOUND frame limit (host <- Chrome), issue 12: 2 MiB, matching
/// MAX_BRIDGE_MESSAGE_BYTES in packages/contracts (one canonical limit for
/// both peers). Configurable via CLIPPERFEED_MAX_FRAME_BYTES for deployments
/// that need a different bound; the default stays consistent with the
/// contracts. OUTBOUND is separately bounded by Chrome's own 1 MiB
/// host->extension response ceiling (enforced by Chrome, not by us) and by
/// MAX_OUTBOUND_MESSAGE_BYTES below so a reply can never be silently clipped.
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 2 * 1024 * 1024;

/// Outbound guard: Chrome refuses (and disconnects on) any native host
/// response over 1 MiB, so we fail loudly instead of writing a frame Chrome
/// will drop mid-stream.
pub const MAX_OUTBOUND_MESSAGE_BYTES: usize = 1024 * 1024;

/// Resolves the inbound limit: CLIPPERFEED_MAX_FRAME_BYTES when it parses as
/// a positive usize, else DEFAULT_MAX_MESSAGE_BYTES. Never panics.
pub fn max_message_bytes() -> usize {
    std::env::var("CLIPPERFEED_MAX_FRAME_BYTES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_MAX_MESSAGE_BYTES)
}

#[derive(Debug)]
pub enum FrameError {
    /// stdin reached EOF cleanly (Chrome closed the pipe).
    Eof,
    /// Declared length exceeds the inbound limit.
    Oversize,
    /// EOF or a short read in the middle of a frame whose header declared a
    /// nonzero body: the frame was truncated (issue 12 — distinct from Eof and
    /// from a zero-filled body).
    Truncated,
    Io(std::io::Error),
}

// io::Error is neither PartialEq nor Eq; compare by variant only.
impl PartialEq for FrameError {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (FrameError::Eof, FrameError::Eof) => true,
            (FrameError::Oversize, FrameError::Oversize) => true,
            (FrameError::Truncated, FrameError::Truncated) => true,
            (FrameError::Io(_), FrameError::Io(_)) => true,
            _ => false,
        }
    }
}

impl From<std::io::Error> for FrameError {
    fn from(e: std::io::Error) -> Self {
        FrameError::Io(e)
    }
}

/// Writes one length-prefixed message. Returns an error only on I/O failure
/// or when the message exceeds Chrome's outbound response ceiling (issue 12:
/// the old code only guarded the 32-bit cast, which allowed > 1 MiB frames
/// Chrome would drop).
pub fn write_message<W: Write>(out: &mut W, msg: &[u8]) -> std::io::Result<()> {
    write_message_with_limit(out, msg, MAX_OUTBOUND_MESSAGE_BYTES)
}

pub(crate) fn write_message_with_limit<W: Write>(
    out: &mut W,
    msg: &[u8],
    limit: usize,
) -> std::io::Result<()> {
    if msg.len() > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "message of {} bytes exceeds the {} byte frame limit",
                msg.len(),
                limit
            ),
        ));
    }
    out.write_all(&(msg.len() as u32).to_le_bytes())?;
    out.write_all(msg)?;
    out.flush()
}

/// Reads one length-prefixed message using the canonical inbound limit
/// (`max_message_bytes()`, default 2 MiB, issue 12).
///
/// - Clean EOF before any length bytes -> `FrameError::Eof`.
/// - Zero-length frame -> `Ok(vec![])` (caller decides; main answers `invalid_request`).
/// - Declared length > limit -> `FrameError::Oversize` (body not consumed;
///   the connection is closed afterwards by the caller).
/// - EOF or short read after a NONZERO header (including EOF immediately
///   after the header) -> `FrameError::Truncated` (issue 12: previously this
///   was accepted as a zero-filled body).
pub fn read_message<R: Read>(input: &mut R) -> Result<Vec<u8>, FrameError> {
    read_message_with_limit(input, max_message_bytes())
}

pub(crate) fn read_message_with_limit<R: Read>(
    input: &mut R,
    limit: usize,
) -> Result<Vec<u8>, FrameError> {
    let mut len_buf = [0u8; 4];
    let mut filled = 0;
    while filled < 4 {
        match input.read(&mut len_buf[filled..]) {
            Ok(0) => {
                if filled == 0 {
                    return Err(FrameError::Eof);
                }
                // Truncated length prefix is a truncation outcome (issue 12).
                return Err(FrameError::Truncated);
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(FrameError::Io(e)),
        }
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > limit {
        return Err(FrameError::Oversize);
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    let mut buf = vec![0u8; len];
    match read_exact(input, &mut buf)? {
        // Header declared a nonzero body but the stream ended early:
        // truncation, never a zero-filled body (issue 12).
        ReadStatus::Eof | ReadStatus::Partial => return Err(FrameError::Truncated),
        ReadStatus::Full => {}
    }
    Ok(buf)
}

enum ReadStatus {
    Eof,
    Partial,
    Full,
}

/// Reads exactly `buf.len()` bytes, or reports clean/partial EOF. Never panics.
fn read_exact<R: Read>(input: &mut R, buf: &mut [u8]) -> Result<ReadStatus, FrameError> {
    let mut filled = 0;
    while filled < buf.len() {
        match input.read(&mut buf[filled..]) {
            Ok(0) => {
                return Ok(if filled == 0 {
                    ReadStatus::Eof
                } else {
                    ReadStatus::Partial
                })
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(FrameError::Io(e)),
        }
    }
    Ok(ReadStatus::Full)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let msg = br#"{"type":"status"}"#;
        let mut buf: Vec<u8> = Vec::new();
        write_message(&mut buf, msg).unwrap();
        let mut cursor = buf.as_slice();
        assert_eq!(read_message(&mut cursor).unwrap(), msg);
        // Stream is fully consumed.
        assert_eq!(read_message(&mut cursor), Err(FrameError::Eof));
    }

    #[test]
    fn framing_is_little_endian_u32() {
        let mut buf: Vec<u8> = Vec::new();
        write_message(&mut buf, b"hi").unwrap();
        assert_eq!(buf, vec![2, 0, 0, 0, b'h', b'i']);
    }

    #[test]
    fn eof_on_clean_close() {
        let mut cursor = &[][..];
        assert_eq!(read_message(&mut cursor), Err(FrameError::Eof));
    }

    #[test]
    fn zero_length_frame_returns_empty_no_panic() {
        let buf = [0u8, 0, 0, 0];
        let mut cursor = buf.as_slice();
        assert_eq!(read_message(&mut cursor).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn eof_after_nonzero_header_is_truncation_not_zero_body() {
        // Issue 12: header claims 4 bytes, stream ends immediately.
        let buf = 4u32.to_le_bytes().to_vec();
        let mut cursor = buf.as_slice();
        assert_eq!(read_message(&mut cursor), Err(FrameError::Truncated));
    }

    #[test]
    fn partial_body_after_nonzero_header_is_truncation() {
        let mut buf = 8u32.to_le_bytes().to_vec();
        buf.extend_from_slice(&[1, 2, 3]); // claims 8, gives 3
        let mut cursor = buf.as_slice();
        assert_eq!(read_message(&mut cursor), Err(FrameError::Truncated));
    }

    #[test]
    fn default_inbound_limit_is_two_mib() {
        // Issue 12: one canonical limit; contracts MAX_BRIDGE_MESSAGE_BYTES = 2 MiB.
        assert_eq!(DEFAULT_MAX_MESSAGE_BYTES, 2 * 1024 * 1024);
        // Unless the env override is set, the resolved limit is the default.
        if std::env::var("CLIPPERFEED_MAX_FRAME_BYTES").is_err() {
            assert_eq!(max_message_bytes(), DEFAULT_MAX_MESSAGE_BYTES);
        }
    }

    #[test]
    fn boundary_sized_frame_is_accepted() {
        // Exactly at the default limit must be accepted (boundary fixture).
        let limit = if std::env::var("CLIPPERFEED_MAX_FRAME_BYTES").is_ok() {
            max_message_bytes()
        } else {
            DEFAULT_MAX_MESSAGE_BYTES
        };
        let mut buf = (limit as u32).to_le_bytes().to_vec();
        buf.resize(limit + 4, b'x');
        let mut cursor = buf.as_slice();
        let msg = read_message(&mut cursor).unwrap();
        assert_eq!(msg.len(), limit);
        assert!(msg.iter().all(|b| *b == b'x'));
        // One byte over the limit is oversize.
        let mut buf = (limit as u32 + 1).to_le_bytes().to_vec();
        buf.resize(limit + 5, b'x');
        let mut cursor = buf.as_slice();
        assert_eq!(read_message(&mut cursor), Err(FrameError::Oversize));
    }

    #[test]
    fn unicode_body_round_trips_bytewise() {
        // Issue 12 fixture: multi-byte UTF-8 body survives framing intact.
        let msg = "{\"t\":\"مرحبا — clipperfeed 🎉\"}".as_bytes();
        let mut buf: Vec<u8> = Vec::new();
        write_message(&mut buf, msg).unwrap();
        let mut cursor = buf.as_slice();
        let got = read_message(&mut cursor).unwrap();
        assert_eq!(got, msg);
        assert!(std::str::from_utf8(&got).unwrap().contains("clipperfeed"));
    }

    #[test]
    fn oversize_outbound_write_is_rejected() {
        // Issue 12: outbound guard — Chrome drops replies over 1 MiB.
        let big = vec![0u8; MAX_OUTBOUND_MESSAGE_BYTES + 1];
        let mut out: Vec<u8> = Vec::new();
        assert!(write_message(&mut out, &big).is_err());
        assert!(out.is_empty());
    }

    #[test]
    fn oversize_frame_is_error_not_panic() {
        // Only the length prefix is needed; read_message rejects before reading a body.
        let limit = max_message_bytes();
        let mut buf = (limit as u32 + 1).to_le_bytes().to_vec();
        buf.extend_from_slice(&[0u8; 8]); // body bytes that must never be consumed
        let mut cursor = buf.as_slice();
        assert_eq!(read_message(&mut cursor), Err(FrameError::Oversize));
        // Body left unconsumed, as documented.
        assert_eq!(cursor.len(), 8);
    }

    #[test]
    fn truncated_body_is_error_not_panic() {
        // Claims 4 bytes, gives 2, then EOF.
        let input: Vec<u8> = vec![4, 0, 0, 0, 1, 2];
        let mut cursor: &[u8] = &input;
        assert!(matches!(read_message(&mut cursor), Err(FrameError::Truncated)));
    }
}
