//! Publisher trust: signature verification + revocation + trust manifest
//! (RS-8 / F13 FR-009, F12 FR-002).
//!
//! A package is published/installed as **verified** only when ALL hold:
//!
//! 1. The publisher is present in the TrustManifest (`trust.json`) → else
//!    `UnknownPublisher`.
//! 2. The publisher is NOT in the RevocationList (`revoked.json`) → else
//!    `Revoked`.
//! 3. The Ed25519 signature over `sha256(package_bytes)` verifies against the
//!    publisher's public key → else `InvalidSignature`.
//!
//! Verification uses `ring` (Ed25519) + `sha2` (both already in the
//! Cargo.lock). The signing side exists only as a test/CLI helper (dev-deps
//! `ed25519-dalek` + `rand`); the hub verifies, it does not sign.
//!
//! Revocation is checked at install AND re-checked at enable — a list updated
//! after install blocks the next enable.
//!
//! The full implementation is built in T011 against contracts/catalog.md.

/// Errors from the trust layer (mirrors catalog.rs typed errors).
#[derive(Debug, thiserror::Error)]
pub enum TrustError {
    #[error("unknown publisher: {0}")]
    UnknownPublisher(String),
    #[error("publisher revoked: {0}")]
    Revoked(String),
    #[error("invalid signature: {0}")]
    InvalidSignature(String),
    #[error("trust manifest unavailable: {0}")]
    ManifestUnavailable(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("base64 decode error: {0}")]
    Base64(String),
}

use std::collections::HashMap;
use std::path::Path;

use sha2::{Digest, Sha256};

/// The ABI revision a TrustManifest vouches for (data-model §TrustManifest).
pub const TRUST_ABI_REVISION: &str = "1.0.0";

/// The authority for "verified publisher" (`trust.json`). Maps a publisher id
/// to its Ed25519 public key (base64). A publisher absent from `publishers` is
/// `UnknownPublisher`; a key that does not verify a signature is
/// `InvalidSignature`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrustManifest {
    /// publisher id -> Ed25519 public key (base64, 32 bytes).
    pub publishers: HashMap<String, String>,
    /// The ABI revision this trust manifest vouches for ("1.0.0").
    pub abi_revision: String,
}

impl TrustManifest {
    /// An empty trust manifest (no publishers) for the given ABI revision.
    pub fn empty(abi_revision: &str) -> Self {
        TrustManifest {
            publishers: HashMap::new(),
            abi_revision: abi_revision.to_string(),
        }
    }

    /// Load a trust manifest from `path`. A missing file is an empty manifest
    /// (no publishers); a corrupt/unreadable file is `ManifestUnavailable`.
    pub fn load(path: &Path) -> Result<Self, TrustError> {
        if !path.exists() {
            return Ok(TrustManifest::empty(TRUST_ABI_REVISION));
        }
        let text = std::fs::read_to_string(path)?;
        serde_json::from_str(&text).map_err(|e| {
            TrustError::ManifestUnavailable(format!("trust.json is corrupt: {e}"))
        })
    }

    /// Write the trust manifest to `path` as pretty JSON.
    pub fn save(&self, path: &Path) -> Result<(), TrustError> {
        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(path, text)?;
        Ok(())
    }

    /// Whether `publisher` is present in the manifest.
    pub fn has_publisher(&self, publisher: &str) -> bool {
        self.publishers.contains_key(publisher)
    }

    /// The base64 public key for `publisher`, if present.
    pub fn public_key(&self, publisher: &str) -> Option<&str> {
        self.publishers.get(publisher).map(|s| s.as_str())
    }
}

/// The revocation list (`revoked.json`). A publisher in `revoked` is `Revoked`,
/// checked at install AND re-checked at enable.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RevocationList {
    /// Revoked publisher ids.
    pub revoked: Vec<String>,
    /// publisher -> when it was revoked (unix millis).
    pub revoked_at: HashMap<String, i64>,
}

impl RevocationList {
    /// An empty revocation list.
    pub fn empty() -> Self {
        RevocationList {
            revoked: Vec::new(),
            revoked_at: HashMap::new(),
        }
    }

    /// Load a revocation list from `path`. A missing file is empty; a
    /// corrupt/unreadable file is `ManifestUnavailable`.
    pub fn load(path: &Path) -> Result<Self, TrustError> {
        if !path.exists() {
            return Ok(RevocationList::empty());
        }
        let text = std::fs::read_to_string(path)?;
        serde_json::from_str(&text).map_err(|e| {
            TrustError::ManifestUnavailable(format!("revoked.json is corrupt: {e}"))
        })
    }

    /// Write the revocation list to `path` as pretty JSON.
    pub fn save(&self, path: &Path) -> Result<(), TrustError> {
        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(path, text)?;
        Ok(())
    }

    /// Whether `publisher` is revoked.
    pub fn is_revoked(&self, publisher: &str) -> bool {
        self.revoked.iter().any(|p| p == publisher)
    }
}

/// Compute the sha256 hash of `bytes`, returned as a lowercase hex string
/// (contracts/catalog.md: `packageHash` is the sha256 hex of the package file).
pub fn package_hash(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

/// Decode a base64 string (standard alphabet, with or without padding). Used for
/// public keys and signatures stored base64 in the trust manifest / index.
///
/// Handles unpadded input by re-padding to a multiple of 4 and trimming the
/// trailing bytes the padding represented (32-byte key -> 43 data chars + 1
/// `=`; 64-byte signature -> 86 data chars + 2 `=`).
fn base64_decode(input: &str) -> Result<Vec<u8>, TrustError> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    // Count the trailing '=' padding in the ORIGINAL input (before stripping).
    let trimmed = input.trim_end();
    let pad_count = trimmed.chars().rev().take_while(|&c| c == '=').count();
    // Strip padding + whitespace to the data characters.
    let data: String = trimmed
        .chars()
        .filter(|&c| c != '=' && !c.is_whitespace())
        .collect();
    let bytes = data.as_bytes();
    // Re-pad to a multiple of 4 with '=' (treated as zero-value below).
    let remainder = bytes.len() % 4;
    let mut padded = bytes.to_vec();
    if remainder != 0 {
        for _ in 0..(4 - remainder) {
            padded.push(b'=');
        }
    }
    let mut out = Vec::with_capacity(padded.len() / 4 * 3);
    for chunk in padded.chunks(4) {
        let mut buf = [0u8; 4];
        let mut pad_in_chunk = 0usize;
        for (i, &c) in chunk.iter().enumerate() {
            if c == b'=' {
                pad_in_chunk += 1;
                buf[i] = 0;
            } else {
                buf[i] = ALPHABET
                    .iter()
                    .position(|&a| a == c)
                    .ok_or_else(|| {
                        TrustError::Base64(format!("invalid base64 character '{}'", c as char))
                    })? as u8;
            }
        }
        out.push((buf[0] << 2) | (buf[1] >> 4));
        out.push(((buf[1] & 0x0f) << 4) | (buf[2] >> 2));
        out.push(((buf[2] & 0x03) << 6) | buf[3]);
        let _ = pad_in_chunk;
    }
    // Trim the trailing bytes the original padding represented: each '=' at the
    // end means the last decoded byte is partly padding.
    let total = out.len();
    let keep = total.saturating_sub(pad_count);
    out.truncate(keep);
    Ok(out)
}

/// Encode bytes as standard base64 (with padding). Used by the signing helper
/// and to round-trip signatures.
pub fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Verify an Ed25519 signature over `sha256(package_bytes)` against the
/// publisher's base64 public key (contracts/catalog.md trust model). Returns
/// `Ok(())` when the signature is valid, else `InvalidSignature`.
pub fn verify_signature(public_key_b64: &str, signature_b64: &str, package_bytes: &[u8]) -> Result<(), TrustError> {
    let public_key = base64_decode(public_key_b64)?;
    let signature = base64_decode(signature_b64)?;
    if public_key.len() != 32 {
        return Err(TrustError::InvalidSignature(format!(
            "public key is {} bytes, expected 32",
            public_key.len()
        )));
    }
    if signature.len() != 64 {
        return Err(TrustError::InvalidSignature(format!(
            "signature is {} bytes, expected 64",
            signature.len()
        )));
    }
    // The signed message is sha256(package_bytes) (contracts/catalog.md).
    let mut hasher = Sha256::new();
    hasher.update(package_bytes);
    let message = hasher.finalize();

    use ring::signature::UnparsedPublicKey;
    // ring verifies a raw Ed25519 signature over the message. We sign over the
    // sha256 digest, so verify over the same digest.
    let ok = UnparsedPublicKey::new(&ring::signature::ED25519, &public_key)
        .verify(&message, &signature)
        .is_ok();
    if ok {
        Ok(())
    } else {
        Err(TrustError::InvalidSignature(
            "signature does not verify over sha256(package_bytes)".into(),
        ))
    }
}

/// The full trust gate for a package (contracts/catalog.md): unknown publisher,
/// revocation, and signature verification. Returns `Ok(())` only when ALL hold.
pub fn verify_package_trust(
    trust: &TrustManifest,
    revoked: &RevocationList,
    publisher: &str,
    signature_b64: &str,
    package_bytes: &[u8],
) -> Result<(), TrustError> {
    // 1. Publisher present in the trust manifest.
    if !trust.has_publisher(publisher) {
        return Err(TrustError::UnknownPublisher(publisher.to_string()));
    }
    // 2. Publisher not revoked.
    if revoked.is_revoked(publisher) {
        return Err(TrustError::Revoked(publisher.to_string()));
    }
    // 3. Signature verifies against the publisher's public key.
    let public_key = trust
        .public_key(publisher)
        .ok_or_else(|| TrustError::UnknownPublisher(publisher.to_string()))?;
    verify_signature(public_key, signature_b64, package_bytes)
}