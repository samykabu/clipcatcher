//! The pictures of one document, copied from the vault by the hub.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

const MAX_PICTURE_BYTES: usize = 40 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 512 * 1024 * 1024;
/// Larger pictures take the print engine more memory than it has.
const MAX_PIXELS: u64 = 100_000_000;

/// A folder of numbered picture files. Deleting the folder is the owner's job.
pub struct Pictures {
    folder: PathBuf,
    /// Reference key to picture number, so a repeated picture is stored once.
    known: HashMap<String, u32>,
    total: usize,
}

impl Pictures {
    pub fn new(folder: PathBuf) -> io::Result<Self> {
        std::fs::create_dir_all(&folder)?;
        Ok(Self { folder, known: HashMap::new(), total: 0 })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn known(&self, key: &str) -> Option<u32> {
        self.known.get(key).copied()
    }

    /// Store a picture and return its number. `None` when the bytes are not a
    /// picture that can be printed, or there is no room left.
    pub fn add(&mut self, key: &str, bytes: &[u8]) -> Option<u32> {
        if bytes.len() > MAX_PICTURE_BYTES || self.total + bytes.len() > MAX_TOTAL_BYTES || !printable(bytes) {
            return None;
        }
        let number = self.known.len() as u32;
        std::fs::write(self.folder.join(number.to_string()), bytes).ok()?;
        self.total += bytes.len();
        self.known.insert(key.to_owned(), number);
        Some(number)
    }
}

/// The type of a picture, from its bytes. Names and extensions are not trusted.
pub fn kind(bytes: &[u8]) -> Option<&'static str> {
    Some(match bytes {
        [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'B', b'M', ..] => "image/bmp",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        [_, _, _, _, b'f', b't', b'y', b'p', b'a', b'v', b'i', b'f' | b's', ..] => "image/avif",
        _ => return None,
    })
}

fn printable(bytes: &[u8]) -> bool {
    kind(bytes).is_some() && pixels(bytes).is_none_or(|pixels| pixels <= MAX_PIXELS)
}

/// Width times height for the formats that state it plainly near the start.
fn pixels(bytes: &[u8]) -> Option<u64> {
    let number = |at: usize, size: usize, big: bool| -> Option<u64> {
        let part = bytes.get(at..at + size)?;
        let join = |value: u64, byte: &u8| value << 8 | u64::from(*byte);
        Some(if big { part.iter().fold(0, join) } else { part.iter().rev().fold(0, join) })
    };
    match kind(bytes)? {
        "image/png" => Some(number(16, 4, true)? * number(20, 4, true)?),
        "image/gif" => Some(number(6, 2, false)? * number(8, 2, false)?),
        // The height of a bitmap may be negative (stored top down).
        "image/bmp" => Some(number(18, 4, false)? * u64::from((number(22, 4, false)? as u32 as i32).unsigned_abs())),
        "image/webp" if bytes.get(12..16)? == b"VP8X" => {
            Some((number(24, 3, false)? + 1) * (number(27, 3, false)? + 1))
        }
        "image/jpeg" => {
            let mut at = 2;
            while *bytes.get(at)? == 0xff {
                let marker = *bytes.get(at + 1)?;
                if matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
                    return Some(number(at + 5, 2, true)? * number(at + 7, 2, true)?);
                }
                at += 2 + number(at + 2, 2, true)? as usize;
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes
    }

    #[test]
    fn only_real_pictures_of_a_sane_size_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mut pictures = Pictures::new(dir.path().join("p")).unwrap();
        assert_eq!(pictures.add("a", &png(800, 600)), Some(0));
        assert_eq!(pictures.add("b", &png(60_000, 60_000)), None);
        assert_eq!(pictures.add("c", b"<svg onload=alert(1)>"), None);
        assert_eq!(pictures.add("d", b"MZ not a picture"), None);
        assert_eq!(pictures.add("e", b"\xff\xd8\xff\xe0\0\x04ab\xff\xc0\0\x11\x08\x01\0\x02\0"), Some(1));
        assert_eq!(pictures.known("a"), Some(0));
        assert_eq!(pixels(b"\xff\xd8\xff\xe0\0\x04ab\xff\xc0\0\x11\x08\x01\0\x02\0"), Some(256 * 512));
    }

    #[test]
    fn cut_off_pictures_do_not_panic() {
        for start in [&b"\x89PNG\r\n\x1a\n"[..], b"GIF8", b"BM", b"\xff\xd8\xff", b"RIFF0000WEBPVP8X"] {
            assert_eq!(pixels(start), None);
        }
    }
}
