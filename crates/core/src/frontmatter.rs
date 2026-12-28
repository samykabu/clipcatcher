//! YAML frontmatter parse/serialize for Markdown clip files.
//!
//! Hand-rolled splitter (no heavy deps): the document must start with a
//! `---` line, followed by YAML, closed by another `---` line. The remainder
//! is the Markdown body.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// Frontmatter fields of a clip file. Matches the packages/contracts shape:
/// `title`, `url`, `date`, `tags`, `category`, `feed_source`, `id`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Frontmatter {
    /// Stable logical item id. Optional on disk; generated on first save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    /// Capture timestamp, ISO 8601 with timezone (e.g. 2026-12-11T09:30:00+03:00).
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Empty string or absent means no category.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Feed URL when the clip came from a known feed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feed_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional_text")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional_text")]
    pub published: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional_text")]
    pub site: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional_text")]
    pub lang: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional_text")]
    pub dir: Option<String>,
}

// Existing vaults can have structured author lists. Leave those in the
// original YAML when reading and editing unrelated scalar properties.
fn optional_text<'de, D: serde::Deserializer<'de>>(input: D) -> std::result::Result<Option<String>, D::Error> {
    Ok(serde_yaml::Value::deserialize(input)?.as_str().map(str::to_owned))
}

impl Frontmatter {
    /// Split a markdown document into (frontmatter map, body).
    /// Errors when the document does not start with a `---` fence.
    pub fn parse(text: &str) -> Result<(Frontmatter, String)> {
        let (frontmatter, _, body) = Self::parse_preserving_body(text)?;
        Ok((frontmatter, body.lines().collect::<Vec<_>>().join("\n")))
    }

    /// Return parsed metadata, the original YAML, and a borrowed Markdown body.
    pub fn parse_preserving_body(text: &str) -> Result<(Frontmatter, &str, &str)> {
        let mut lines = text.split_inclusive('\n');
        // Tolerate a leading UTF-8 BOM.
        let first = lines.next().ok_or_else(|| invalid("", "empty document"))?;
        if first.trim_start_matches('\u{feff}').trim_end() != "---" {
            return Err(invalid("", "document does not start with '---'"));
        }
        let start = first.len();
        let mut end = start;
        let mut yaml = String::new();
        for line in lines {
            if line.trim_end() == "---" {
                let frontmatter =
                    serde_yaml::from_str(&yaml).map_err(|e| invalid("", &e.to_string()))?;
                return Ok((frontmatter, &text[start..end], &text[end + line.len()..]));
            }
            end += line.len();
            yaml.push_str(line.lines().next().unwrap_or_default());
            yaml.push('\n');
        }
        Err(invalid("", "frontmatter block is not closed with '---'"))
    }

    /// Serialize to a full document: `---\n<yaml>---\n\n<body>\n`.
    pub fn to_document(&self, body: &str) -> String {
        let yaml = serde_yaml::to_string(self).unwrap_or_else(|e| {
            // Serialization of our own flat struct cannot realistically fail.
            panic!("frontmatter serialization failed: {e}");
        });
        let mut out = String::with_capacity(yaml.len() + body.len() + 8);
        out.push_str("---\n");
        out.push_str(&yaml);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("---\n\n");
        out.push_str(body);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out
    }

    /// Parse a file on disk.
    pub fn parse_file(path: &Path) -> Result<(Frontmatter, String)> {
        let text = std::fs::read_to_string(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::FileNotFound(path.to_path_buf())
            } else {
                Error::io(path, e)
            }
        })?;
        Self::parse_with_path(path, &text)
    }

    /// Parse with the path available for error reporting.
    pub fn parse_with_path(path: &Path, text: &str) -> Result<(Frontmatter, String)> {
        Self::parse(text).map_err(|e| match e {
            Error::InvalidFrontmatter { reason, .. } => Error::InvalidFrontmatter {
                path: path.to_path_buf(),
                reason,
            },
            other => other,
        })
    }
}

fn invalid(_path: &str, reason: &str) -> Error {
    Error::InvalidFrontmatter {
        path: std::path::PathBuf::new(),
        reason: reason.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_preserves_fields() {
        let fm = Frontmatter {
            id: Some("abc-123".into()),
            title: "Hello World".into(),
            url: "https://example.com/post".into(),
            date: "2026-12-11T09:30:00+03:00".into(),
            tags: vec!["rss".into(), "news".into()],
            category: Some("tech".into()),
            feed_source: Some("https://example.com/feed.xml".into()),
            author: None,
            ..Default::default()
        };
        let doc = fm.to_document("# Body\n\nSome text.\n");
        let (parsed, body) = Frontmatter::parse(&doc).unwrap();
        assert_eq!(parsed, fm);
        assert!(body.contains("# Body"));
        assert!(body.contains("Some text."));
    }

    #[test]
    fn round_trip_minimal_fields() {
        let doc =
            "---\ntitle: T\nurl: https://e.com\ndate: 2026-01-01T00:00:00Z\ntags: []\n---\nbody\n";
        let (fm, body) = Frontmatter::parse(doc).unwrap();
        assert_eq!(fm.title, "T");
        assert!(fm.id.is_none());
        assert!(fm.category.is_none());
        assert_eq!(body.trim(), "body");
    }

    #[test]
    fn rejects_missing_fence() {
        assert!(Frontmatter::parse("# just markdown").is_err());
    }

    #[test]
    fn rejects_unclosed_fence() {
        assert!(Frontmatter::parse("---\ntitle: T\n").is_err());
    }

    #[test]
    fn tolerates_bom() {
        let doc = "\u{feff}---\ntitle: T\nurl: u\ndate: d\ntags: []\n---\nbody\n";
        assert!(Frontmatter::parse(doc).is_ok());
    }

    #[test]
    fn borrowed_clip_body_preserves_crlf_and_the_trailing_blank_line() {
        let text = "\u{feff}---\r\ntitle: Example\r\n---\r\n\r\nBody\r\n\r\n";
        let (metadata, yaml, body) = Frontmatter::parse_preserving_body(text).unwrap();
        assert_eq!(metadata.title, "Example");
        assert_eq!(yaml, "title: Example\r\n");
        assert_eq!(body, "\r\nBody\r\n\r\n");
        assert_eq!(Frontmatter::parse(text).unwrap().1, "\nBody\n");
    }
}
