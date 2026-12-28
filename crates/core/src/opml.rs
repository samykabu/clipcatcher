//! Subscription lists as OPML, the format other feed readers use.
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer};

use crate::{Error, Result, Subscription};

/// One feed in an OPML file. The enclosing outline names its category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpmlFeed {
    pub url: String,
    pub title: Option<String>,
    pub category: Option<String>,
}

const MAX_FEEDS: usize = 5000;

fn bad(error: impl std::fmt::Display) -> Error {
    Error::NotSupported(format!("this is not a readable OPML file: {error}"))
}

/// Read the feeds in an OPML document.
pub fn parse(xml: &str) -> Result<Vec<OpmlFeed>> {
    let mut reader = Reader::from_str(xml.trim_start_matches('\u{feff}'));
    let mut feeds = Vec::new();
    let mut folders: Vec<Option<String>> = Vec::new();
    let mut opml = false;
    let mut depth = 0usize;
    let mut body = false;
    loop {
        let (tag, open) = match reader.read_event().map_err(bad)? {
            Event::Start(tag) => (tag, true),
            Event::Empty(tag) => (tag, false),
            Event::End(tag) => {
                depth = depth.checked_sub(1).ok_or_else(|| bad("unexpected closing tag"))?;
                if depth == 1 {
                    body = false;
                }
                if body && tag.name().as_ref().eq_ignore_ascii_case("outline") {
                    folders.pop();
                }
                continue;
            }
            Event::Eof => break,
            _ => continue,
        };
        if depth == 0 {
            if opml || !tag.name().as_ref().eq_ignore_ascii_case("opml") {
                return Err(bad("expected a single opml root"));
            }
            opml = true;
        } else if depth == 1 {
            body = open && tag.name().as_ref().eq_ignore_ascii_case("body");
        }
        depth += usize::from(open);
        if !body || !tag.name().as_ref().eq_ignore_ascii_case("outline") {
            continue;
        }
        let (mut url, mut title, mut text) = (None, None, None);
        for attribute in tag.attributes().with_checks(false).flatten() {
            let raw = attribute.value.into_owned();
            let value = quick_xml::escape::unescape(&raw).map(|v| v.into_owned()).unwrap_or(raw);
            let value = Some(value.trim().to_owned()).filter(|v| !v.is_empty());
            match attribute.key.as_ref().to_ascii_lowercase().as_str() {
                "xmlurl" => url = value,
                "title" => title = value,
                "text" => text = value,
                _ => {}
            }
        }
        let title = title.or(text);
        if let Some(url) = &url {
            if feeds.len() == MAX_FEEDS {
                return Err(bad("it lists more than 5000 feeds"));
            }
            feeds.push(OpmlFeed {
                url: url.clone(),
                title: title.clone(),
                category: folders.iter().rev().flatten().next().cloned(),
            });
        }
        if open {
            folders.push(if url.is_none() { title } else { None });
        }
    }
    if !opml || depth != 0 {
        return Err(bad("the opml element is missing"));
    }
    Ok(feeds)
}

/// Write subscriptions as OPML, grouped by category.
pub fn write(subscriptions: &[Subscription]) -> Result<String> {
    let mut groups = std::collections::BTreeMap::<String, Vec<&Subscription>>::new();
    for sub in subscriptions {
        groups.entry(sub.topic.as_deref().unwrap_or_default().trim().to_owned()).or_default().push(sub);
    }
    let mut out = Writer::new_with_indent(Vec::new(), b' ', 2);
    let mut emit = |event: Event| out.write_event(event).map_err(bad);
    emit(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))?;
    let mut root = BytesStart::new("opml");
    root.push_attribute(("version", "2.0"));
    emit(Event::Start(root))?;
    emit(Event::Start(BytesStart::new("head")))?;
    emit(Event::Start(BytesStart::new("title")))?;
    emit(Event::Text(BytesText::new("ClipCatcher subscriptions")))?;
    emit(Event::End(BytesEnd::new("title")))?;
    emit(Event::End(BytesEnd::new("head")))?;
    emit(Event::Start(BytesStart::new("body")))?;
    for (category, subs) in groups {
        if !category.is_empty() {
            let mut folder = BytesStart::new("outline");
            folder.push_attribute(("text", category.as_str()));
            emit(Event::Start(folder))?;
        }
        for sub in subs {
            let mut row = BytesStart::new("outline");
            row.push_attribute(("type", "rss"));
            row.push_attribute(("text", sub.title.as_deref().unwrap_or(&sub.feed_url)));
            row.push_attribute(("xmlUrl", sub.feed_url.as_str()));
            emit(Event::Empty(row))?;
        }
        if !category.is_empty() {
            emit(Event::End(BytesEnd::new("outline")))?;
        }
    }
    emit(Event::End(BytesEnd::new("body")))?;
    emit(Event::End(BytesEnd::new("opml")))?;
    String::from_utf8(out.into_inner()).map_err(bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_opml_scope() {
        assert!(parse(r#"<wrapper><opml/><outline xmlUrl="bad"/></wrapper>"#).is_err());
        assert!(parse(r#"<opml><head><outline xmlUrl="bad"/></head><body/></opml>"#).unwrap().is_empty());
        assert!(parse("<opml/><opml/>").is_err());
    }

    #[test]
    fn a_file_written_under_the_old_product_name_still_reads() {
        let made = write(&[]).unwrap();
        assert!(made.contains("<title>ClipCatcher subscriptions</title>") && !made.contains("ClipperFeed"));
        let old = r#"<?xml version="1.0" encoding="UTF-8"?><opml version="2.0"><head><title>ClipperFeed subscriptions</title></head>
            <body><outline text="Tech"><outline type="rss" text="A" xmlUrl="https://a.example/"/></outline></body></opml>"#;
        let feeds = parse(old).unwrap();
        assert_eq!((feeds.len(), feeds[0].url.as_str(), feeds[0].category.as_deref()), (1, "https://a.example/", Some("Tech")));
    }

    #[test]
    fn nested_outlines_become_categories() {
        let feeds = parse(r#"<?xml version="1.0"?><opml version="1.0"><body>
            <outline text="Tech &amp; more"><outline text="Rust" type="rss" xmlUrl="https://a.example/f?x=1&amp;y=2"/>
              <outline title="Deep"><outline text="D" xmlUrl="https://d.example/"></outline></outline></outline>
            <outline text="عربي"><outline xmlUrl="https://b.example/rss"/></outline>
            <outline text="Loose" xmlURL="https://c.example/"/></body></opml>"#).unwrap();
        let short: Vec<_> = feeds.iter().map(|f| (f.url.as_str(), f.title.as_deref(), f.category.as_deref())).collect();
        assert_eq!(short, [
            ("https://a.example/f?x=1&y=2", Some("Rust"), Some("Tech & more")),
            ("https://d.example/", Some("D"), Some("Deep")),
            ("https://b.example/rss", None, Some("عربي")),
            ("https://c.example/", Some("Loose"), None),
        ]);
        assert!(parse("<html></html>").is_err());
        assert!(parse("not xml").is_err());
    }

    #[test]
    fn a_written_file_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let subs = crate::SubscriptionService::open(&dir.path().join("db")).unwrap();
        for (url, title, topic) in [("https://a.example/f?x=1&y=2", Some("A \"quoted\" <name>"), Some("Tech & more")), ("https://b.example/", None, None)] {
            subs.add(&crate::AddSubscriptionInput {
                feed_url: url.into(), title: title.map(Into::into), topic: topic.map(Into::into), poll_interval_minutes: None,
            }).unwrap();
        }
        let feeds = parse(&write(&subs.list().unwrap()).unwrap()).unwrap();
        assert_eq!(feeds.len(), 2);
        assert!(feeds.contains(&OpmlFeed {
            url: "https://a.example/f?x=1&y=2".into(), title: Some("A \"quoted\" <name>".into()), category: Some("Tech & more".into()),
        }));
    }
}
