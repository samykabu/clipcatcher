//! Source-local edits for the YAML dialect accepted by the vault reader.

use std::fmt::Write as _;
use std::ops::Range;

use chrono::{Datelike, NaiveDate};
use unsafe_libyaml as yaml;

use super::{ClipEditRefusal, ClipProperty, ClipPropertyEdit, ClipPropertyEdits};
use crate::{Error, Frontmatter, Result};

use ClipEditRefusal::*;
use ClipProperty::*;
use ClipPropertyEdit::*;

pub(super) fn has_fence(text: &str) -> bool {
    text.lines()
        .next()
        .is_some_and(|line| line.trim_start_matches('\u{feff}').trim_end() == "---")
}

fn line_ending(text: &str) -> &str {
    match text.split_once('\n') {
        Some((line, _)) if line.ends_with('\r') => "\r\n",
        _ => "\n",
    }
}

pub(super) fn candidate(
    text: &str,
    current: Option<Frontmatter>,
    body: &str,
    edits: &ClipPropertyEdits,
    legacy: impl FnOnce() -> Result<Frontmatter>,
) -> Result<String> {
    let newline = line_ending(text);
    let Some(mut expected) = current else {
        let mut fm = legacy()?;
        for property in PROPERTIES {
            let _ = update(&mut fm, property, edits)?;
        }
        let bom = if text.starts_with('\u{feff}') {
            "\u{feff}"
        } else {
            ""
        };
        let mut document = format!("{bom}---{newline}");
        for (key, value) in [
            ("title", quote(&fm.title)),
            ("url", quote(&fm.url)),
            ("date", quote(&fm.date)),
            ("tags", sequence(&fm.tags)),
        ] {
            write!(document, "{key}: {value}{newline}").unwrap();
        }
        for (key, value) in [("category", &fm.category), ("feed_source", &fm.feed_source), ("author", &fm.author), ("published", &fm.published)] {
            if let Some(value) = value {
                write!(document, "{key}: {}{newline}", quote(value)).unwrap();
            }
        }
        write!(document, "---{newline}{body}").unwrap();
        if !Frontmatter::parse(&document).is_ok_and(|(parsed, _)| parsed == fm) {
            return Err(Error::SerializeError(
                "legacy edit frontmatter did not round-trip".into(),
            ));
        }
        return Ok(document);
    };

    // The successful reader parse established both fences. Retain their original
    // whitespace and line endings, and take the body from the caller verbatim.
    let mut lines = text.split_inclusive('\n');
    let opener = lines.next().unwrap();
    let yaml_len: usize = lines
        .by_ref()
        .take_while(|line| line.trim_end() != "---")
        .map(str::len)
        .sum();
    let yaml_end = opener.len() + yaml_len;
    let closer = text[yaml_end..].split_inclusive('\n').next().unwrap();
    let mut source = std::borrow::Cow::Borrowed(&text[opener.len()..yaml_end]);

    for property in PROPERTIES {
        let Some(value) = update(&mut expected, property, edits)? else {
            continue;
        };
        let fail = |reason| Error::VaultEditUnsupported { property, reason };
        let (proposed, alias_key) = localize(&source, newline, property, &value).map_err(fail)?;
        let header = format!("{opener}{proposed}{closer}");
        if !Frontmatter::parse(&header).is_ok_and(|(parsed, _)| parsed == expected) {
            return Err(fail(if alias_key {
                AnchorOrAlias
            } else {
                UnlocalizableValue
            }));
        }
        source = std::borrow::Cow::Owned(proposed);
    }

    let separator = if !closer.ends_with('\n') && !body.is_empty() {
        newline
    } else {
        ""
    };
    let document = format!("{opener}{source}{closer}{separator}{body}");
    if !Frontmatter::parse(&document).is_ok_and(|(parsed, _)| parsed == expected) {
        return Err(Error::SerializeError(
            "edited document did not round-trip".into(),
        ));
    }
    Ok(document)
}

const PROPERTIES: [ClipProperty; 8] = [Title, Url, CaptureDate, Tags, Category, FeedSource, Author, Published];

fn key(property: ClipProperty) -> &'static str {
    match property {
        Title => "title",
        Url => "url",
        CaptureDate => "date",
        Tags => "tags",
        Category => "category",
        FeedSource => "feed_source",
        Author => "author",
        Published => "published",
    }
}

// Mutate only the typed value being requested. Return a YAML fragment only for
// an effective change, so body saves never depend on the source locator.
fn update(
    fm: &mut Frontmatter,
    property: ClipProperty,
    edits: &ClipPropertyEdits,
) -> Result<Option<String>> {
    let invalid = |reason: &str| Error::InvalidClipEdit {
        property: Some(property),
        reason: reason.into(),
    };
    let checked = |value: &str| {
        if value.trim().is_empty() {
            Err(invalid("value must not be blank"))
        } else {
            Ok(())
        }
    };
    let (slot, value) = match property {
        Title => {
            let Some(value) = &edits.title else {
                return Ok(None);
            };
            checked(value)?;
            (&mut fm.title, value.clone())
        }
        Url => {
            let value = match &edits.url {
                Keep => return Ok(None),
                Clear => String::new(),
                Set(value) => {
                    checked(value)?;
                    if !url::Url::parse(value)
                        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
                    {
                        return Err(invalid("URL must be absolute HTTP or HTTPS"));
                    }
                    value.clone()
                }
            };
            (&mut fm.url, value)
        }
        CaptureDate => {
            let value = match edits.capture_date {
                Keep => return Ok(None),
                Clear => String::new(),
                Set(date) => {
                    if !(1..=9999).contains(&date.year()) {
                        return Err(invalid("capture-date year must be in 0001–9999"));
                    }
                    let suffix = date_suffix(&fm.date).ok_or(Error::VaultEditUnsupported {
                        property,
                        reason: UnsupportedCaptureDate,
                    })?;
                    format!("{date}{suffix}")
                }
            };
            (&mut fm.date, value)
        }
        Tags => {
            let Some(tags) = &edits.tags else {
                return Ok(None);
            };
            if fm.tags == *tags {
                return Ok(None);
            }
            fm.tags.clone_from(tags);
            return Ok(Some(sequence(tags)));
        }
        Category | FeedSource | Author | Published => {
            let (slot, edit) = match property {
                Category => (&mut fm.category, &edits.category),
                FeedSource => (&mut fm.feed_source, &edits.feed_source),
                Author => (&mut fm.author, &edits.author),
                Published => (&mut fm.published, &edits.published),
                _ => unreachable!(),
            };
            if property == Published {
                if let Set(value) = edit {
                    if value.parse::<NaiveDate>().is_err() && chrono::DateTime::parse_from_rfc3339(value).is_err() {
                        return Err(invalid("Enter a publication date in YYYY-MM-DD format."));
                    }
                }
            }
            let value = match edit {
                Keep => return Ok(None),
                Clear if slot.as_deref().is_none_or(str::is_empty) => return Ok(None),
                Clear => None,
                Set(value) => {
                    checked(value)?;
                    Some(value.clone())
                }
            };
            if *slot == value {
                return Ok(None);
            }
            let fragment = value.as_deref().map_or_else(|| "null".into(), quote);
            *slot = value;
            return Ok(Some(fragment));
        }
    };
    if *slot == value {
        return Ok(None);
    }
    let fragment = quote(&value);
    *slot = value;
    Ok(Some(fragment))
}

fn date_suffix(value: &str) -> Option<&str> {
    if value.is_empty() {
        return Some("");
    }
    let (prefix, suffix) = value.split_at_checked(10)?;
    let date = NaiveDate::parse_from_str(prefix, "%Y-%m-%d").ok()?;
    if !(1..=9999).contains(&date.year()) || date.to_string() != prefix {
        return None;
    }
    if suffix.is_empty() {
        return Some(suffix);
    }
    let (separator, time) = suffix.split_at_checked(1)?;
    if !matches!(separator, "T" | "t" | " ") {
        return None;
    }
    // RFC 3339 accepts a fraction of arbitrary precision. Validate the
    // timestamp without round-tripping it through a time-zone conversion.
    if chrono::DateTime::parse_from_rfc3339(value).is_ok() {
        return Some(suffix);
    }
    let clock = time.as_bytes();
    let two_digits = |start| {
        clock
            .get(start..start + 2)
            .is_some_and(|digits| digits.iter().all(u8::is_ascii_digit))
    };
    if !two_digits(0) || clock.get(2) != Some(&b':') || !two_digits(3) {
        return None;
    }
    let format = if clock.len() == 5 {
        "%H:%M"
    } else {
        if clock.get(5) != Some(&b':') || !two_digits(6) {
            return None;
        }
        if clock.len() > 8
            && (clock.len() == 9 || clock[8] != b'.' || !clock[9..].iter().all(u8::is_ascii_digit))
        {
            return None;
        }
        "%H:%M:%S%.f"
    };
    chrono::NaiveTime::parse_from_str(time, format).ok()?;
    Some(suffix)
}

fn quote(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control()
                || matches!(
                    c,
                    '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}'
                ) =>
            {
                write!(out, "\\u{:04X}", u32::from(c)).unwrap();
            }
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn sequence(values: &[String]) -> String {
    format!(
        "[{}]",
        values
            .iter()
            .map(|value| quote(value))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

type Local<T> = std::result::Result<T, ClipEditRefusal>;

#[derive(PartialEq, Eq)]
enum Kind {
    Scalar(yaml::yaml_scalar_style_t),
    Sequence(bool),
    Mapping(bool),
    Alias,
    Control(yaml::yaml_event_type_t),
}

struct Event {
    kind: Kind,
    span: Range<usize>,
    anchor: bool,
    tagged: bool,
    merge_tag: bool,
    scalar: Option<String>,
}

// libyaml's string reader stores a pointer to the parser itself, so the boxed
// allocation stays put. The borrow keeps the input alive through parser deletion.
struct Parser<'a> {
    parser: Box<std::mem::MaybeUninit<yaml::yaml_parser_t>>,
    source: &'a str,
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> Local<Self> {
        let mut parser = Box::new(std::mem::MaybeUninit::uninit());
        // SAFETY: The parser is initialized here and only owned on success.
        unsafe {
            if yaml::yaml_parser_initialize(parser.as_mut_ptr()).fail {
                return Err(UnlocalizableValue);
            }
            yaml::yaml_parser_set_input_string(
                parser.as_mut_ptr(),
                source.as_ptr(),
                source.len() as u64,
            );
        }
        Ok(Self { parser, source })
    }

    fn next(&mut self, decode_key: bool) -> Local<Event> {
        use std::{ffi::CStr, mem::MaybeUninit, ptr::addr_of};
        struct OwnedEvent(yaml::yaml_event_t);
        impl Drop for OwnedEvent {
            fn drop(&mut self) {
                // SAFETY: OwnedEvent wraps exactly one successful parse event.
                unsafe { yaml::yaml_event_delete(&mut self.0) };
            }
        }

        // SAFETY: Input and parser are live. Only a successful parse initializes
        // the event, and its discriminant selects the active union member.
        // All pointed-to data are copied before the event's destructor runs.
        unsafe {
            let mut raw = MaybeUninit::uninit();
            if yaml::yaml_parser_parse(self.parser.as_mut_ptr(), raw.as_mut_ptr()).fail {
                return Err(UnlocalizableValue);
            }
            let owned = OwnedEvent(raw.assume_init());
            let raw = &owned.0;
            let start = usize::try_from(raw.start_mark.index).map_err(|_| UnlocalizableValue)?;
            let end = usize::try_from(raw.end_mark.index).map_err(|_| UnlocalizableValue)?;
            let span = start..end;
            self.source.get(span.clone()).ok_or(UnlocalizableValue)?;
            let mut scalar = None;
            let (kind, anchor, tag) = match raw.type_ {
                yaml::YAML_SCALAR_EVENT => {
                    let data = &*addr_of!(raw.data.scalar);
                    if decode_key {
                        let bytes = std::slice::from_raw_parts(data.value, data.length as usize);
                        scalar = Some(
                            std::str::from_utf8(bytes)
                                .map_err(|_| UnlocalizableValue)?
                                .into(),
                        );
                    }
                    (Kind::Scalar(data.style), data.anchor, data.tag)
                }
                yaml::YAML_SEQUENCE_START_EVENT => {
                    let data = &*addr_of!(raw.data.sequence_start);
                    (
                        Kind::Sequence(data.style == yaml::YAML_FLOW_SEQUENCE_STYLE),
                        data.anchor,
                        data.tag,
                    )
                }
                yaml::YAML_MAPPING_START_EVENT => {
                    let data = &*addr_of!(raw.data.mapping_start);
                    (
                        Kind::Mapping(data.style == yaml::YAML_FLOW_MAPPING_STYLE),
                        data.anchor,
                        data.tag,
                    )
                }
                yaml::YAML_ALIAS_EVENT => (Kind::Alias, std::ptr::null_mut(), std::ptr::null_mut()),
                control => (
                    Kind::Control(control),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
            };
            let tagged = !tag.is_null();
            let merge_tag =
                tagged && CStr::from_ptr(tag.cast()).to_bytes() == b"tag:yaml.org,2002:merge";
            Ok(Event {
                kind,
                span,
                anchor: !anchor.is_null(),
                tagged,
                merge_tag,
                scalar,
            })
        }
    }
}

impl Drop for Parser<'_> {
    fn drop(&mut self) {
        // SAFETY: Successful initialization transfers the parser to this owner.
        unsafe { yaml::yaml_parser_delete(self.parser.as_mut_ptr()) };
    }
}

struct Node {
    head: Event,
    span: Range<usize>,
    dependency: bool,
    tagged: bool,
    children: Vec<Range<usize>>,
}

impl Node {
    fn read(parser: &mut Parser<'_>, head: Event, track_children: bool) -> Local<Self> {
        let mut span = head.span.clone();
        let mut dependency = head.anchor || head.kind == Kind::Alias;
        let mut tagged = head.tagged;
        let mut children = Vec::new();
        let mut depth = usize::from(matches!(head.kind, Kind::Sequence(_) | Kind::Mapping(_)));
        let track_children = track_children && matches!(head.kind, Kind::Sequence(_));
        while depth > 0 {
            let event = parser.next(false)?;
            dependency |= event.anchor || event.kind == Kind::Alias;
            tagged |= event.tagged;
            match event.kind {
                Kind::Sequence(_) | Kind::Mapping(_) => {
                    depth += 1;
                    span.end = span.end.max(event.span.end);
                }
                Kind::Control(yaml::YAML_MAPPING_END_EVENT | yaml::YAML_SEQUENCE_END_EVENT) => {
                    depth -= 1;
                    // Empty end events of block collections can point at the
                    // next key. Flow closers and real child tokens own bytes.
                    if !event.span.is_empty() {
                        span.end = span.end.max(event.span.end);
                    }
                }
                Kind::Scalar(_) | Kind::Alias => {
                    if track_children && depth == 1 {
                        children.push(event.span.clone());
                    }
                    span.end = span.end.max(event.span.end);
                }
                Kind::Control(_) => return Err(UnlocalizableValue),
            }
        }
        Ok(Self {
            head,
            span,
            dependency,
            tagged,
            children,
        })
    }
}

struct Partition {
    root: Option<Event>,
    pairs: Vec<(Node, Node)>,
    empty_at: usize,
}

impl Partition {
    fn read(source: &str) -> Local<Self> {
        use yaml::{
            YAML_DOCUMENT_END_EVENT, YAML_DOCUMENT_START_EVENT, YAML_MAPPING_END_EVENT,
            YAML_PLAIN_SCALAR_STYLE, YAML_STREAM_END_EVENT, YAML_STREAM_START_EVENT,
        };

        let mut parser = Parser::new(source)?;
        if parser.next(false)?.kind != Kind::Control(YAML_STREAM_START_EVENT) {
            return Err(UnlocalizableValue);
        }
        let document = parser.next(false)?;
        let mut partition = Self {
            root: None,
            pairs: Vec::new(),
            empty_at: source.len(),
        };
        if document.kind == Kind::Control(YAML_STREAM_END_EVENT) {
            return Ok(partition);
        }
        if document.kind != Kind::Control(YAML_DOCUMENT_START_EVENT) {
            return Err(UnlocalizableValue);
        }
        let root = parser.next(false)?;
        if root.anchor || root.kind == Kind::Alias {
            return Err(AnchorOrAlias);
        }
        let empty_document = root.kind == Kind::Scalar(YAML_PLAIN_SCALAR_STYLE)
            && root.span.is_empty()
            && !root.tagged;
        if let Kind::Mapping(flow) = root.kind {
            let mut end = root.span.end;
            loop {
                let head = parser.next(true)?;
                if head.kind == Kind::Control(YAML_MAPPING_END_EVENT) {
                    break;
                }
                if matches!(head.kind, Kind::Control(_)) {
                    return Err(UnlocalizableValue);
                }
                let merge = head.merge_tag
                    || (!head.tagged
                        && head.kind == Kind::Scalar(YAML_PLAIN_SCALAR_STYLE)
                        && head.scalar.as_deref() == Some("<<"));
                if merge {
                    return Err(MergeAtRoot);
                }
                let key = Node::read(&mut parser, head, false)?;
                let value_head = parser.next(false)?;
                if matches!(value_head.kind, Kind::Control(_)) {
                    return Err(UnlocalizableValue);
                }
                let value = Node::read(
                    &mut parser,
                    value_head,
                    key.head.scalar.as_deref() == Some("tags"),
                )?;
                if end > key.span.start || key.span.end > value.span.start {
                    return Err(UnlocalizableValue);
                }
                end = value.span.end;
                partition.pairs.push((key, value));
            }
            if flow {
                return Err(UnlocalizableValue);
            }
            partition.root = Some(root);
        } else if !empty_document {
            return Err(UnlocalizableValue);
        }
        let end = parser.next(false)?;
        if empty_document && !end.span.is_empty() {
            partition.empty_at = line_start(source, end.span.start);
        }
        if end.kind != Kind::Control(YAML_DOCUMENT_END_EVENT)
            || parser.next(false)?.kind != Kind::Control(YAML_STREAM_END_EVENT)
        {
            return Err(UnlocalizableValue);
        }
        Ok(partition)
    }

    fn entries(&self, name: &'static str) -> impl Iterator<Item = &(Node, Node)> {
        self.pairs
            .iter()
            .filter(move |(key, _)| key.head.scalar.as_deref() == Some(name))
    }
}

fn line_start(source: &str, offset: usize) -> usize {
    source[..offset].rfind('\n').map_or(0, |index| index + 1)
}

fn indent_at(source: &str, offset: usize) -> Local<usize> {
    let prefix = &source[line_start(source, offset)..offset];
    if !prefix.bytes().all(|byte| byte == b' ') {
        return Err(UnlocalizableValue);
    }
    Ok(prefix.len())
}

fn localize(
    source: &str,
    newline: &str,
    property: ClipProperty,
    value: &str,
) -> Local<(String, bool)> {
    let original = Partition::read(source)?;
    let name = key(property);
    let mut entries = original.entries(name);
    let entry = entries.next();
    if entries.next().is_some() {
        return Err(AmbiguousKey);
    }
    let mut splices = Vec::new();
    if let Some((key, old)) = entry {
        if key.dependency || old.dependency {
            return Err(AnchorOrAlias);
        }
        if key.tagged || old.tagged {
            return Err(UnlocalizableValue);
        }
        let gap = source
            .get(key.span.end..old.span.start)
            .ok_or(UnlocalizableValue)?;
        let separator = gap.trim_start_matches([' ', '\t']);
        if !separator.starts_with(':') {
            return Err(UnlocalizableValue);
        }
        let colon_end = key.span.end + gap.len() - separator.len() + 1;
        match old.head.kind {
            Kind::Scalar(yaml::YAML_LITERAL_SCALAR_STYLE | yaml::YAML_FOLDED_SCALAR_STYLE) => {
                let fragment = &source[old.span.clone()];
                let header_end = fragment.find('\n').ok_or(UnlocalizableValue)? + 1;
                let indicator = fragment
                    .bytes()
                    .take_while(|byte| matches!(byte, b'|' | b'>' | b'-' | b'+' | b'1'..=b'9'))
                    .count();
                if indicator == 0 {
                    return Err(UnlocalizableValue);
                }
                let content = &fragment[header_end..];
                let mut content_end = 0;
                let mut offset = 0;
                for line in content.split_inclusive('\n') {
                    offset += line.len();
                    if !line.trim_matches([' ', '\t', '\r', '\n']).is_empty() {
                        content_end = offset;
                    }
                }
                splices.push((old.span.start..old.span.start + indicator, value.to_owned()));
                splices.push((
                    old.span.start + header_end..old.span.start + header_end + content_end,
                    String::new(),
                ));
            }
            Kind::Scalar(_) if old.span.is_empty() => {
                splices.push((colon_end..colon_end, format!(" {value}")));
            }
            Kind::Scalar(_) => splices.push((old.span.clone(), value.to_owned())),
            Kind::Sequence(flow) if property == Tags => {
                let range = tag_range(source, old, flow)?;
                let extra_indent = if flow {
                    ""
                } else if indent_at(source, old.span.start)? == indent_at(source, key.span.start)? {
                    "  "
                } else {
                    ""
                };
                splices.push((range, format!("{extra_indent}{value}")));
            }
            _ => return Err(UnlocalizableValue),
        }
    } else {
        let (insertion, indent) = if let Some((first, _)) = original.pairs.first() {
            let root = original.root.as_ref().ok_or(UnlocalizableValue)?;
            let offset = if root.tagged {
                first.span.start
            } else {
                root.span.start
            };
            (line_start(source, offset), indent_at(source, offset)?)
        } else {
            (original.empty_at, 0)
        };
        splices.push((
            insertion..insertion,
            format!("{:indent$}{name}: {value}{newline}", ""),
        ));
    }

    let proposed = splice(source, &splices)?;
    let verified = Partition::read(&proposed)?;
    let alias_key = entry.is_none()
        && original
            .pairs
            .iter()
            .any(|(key, _)| key.head.kind == Kind::Alias);
    let mut new_entries = verified.entries(name);
    if new_entries.next().is_none() || new_entries.next().is_some() {
        return Err(UnlocalizableValue);
    }
    if !same_untouched(
        source,
        &original,
        &proposed,
        &verified,
        name,
        entry.is_some(),
    ) {
        return Err(UnlocalizableValue);
    }
    Ok((proposed, alias_key))
}

fn tag_range(source: &str, old: &Node, flow: bool) -> Local<Range<usize>> {
    let mut end = old.span.start;
    let mut content_end = old.span.end;
    let mut block_breaks = 0;
    for child in &old.children {
        let gap = source.get(end..child.start).ok_or(UnlocalizableValue)?;
        if flow {
            if !gap
                .bytes()
                .all(|byte| matches!(byte, b'[' | b',' | b' ' | b'\t' | b'\r' | b'\n'))
            {
                return Err(UnlocalizableValue);
            }
        } else {
            let (before_dash, after_dash) = gap.rsplit_once('-').ok_or(UnlocalizableValue)?;
            let horizontal = |s: &str| s.bytes().all(|byte| matches!(byte, b' ' | b'\t'));
            let simple = match before_dash.split_once('\n') {
                Some((previous, indent)) => {
                    block_breaks == 0
                        && horizontal(previous.trim_end_matches('\r'))
                        && horizontal(indent)
                }
                None => (end == old.span.start || block_breaks == 1) && horizontal(before_dash),
            };
            if !simple || !horizontal(after_dash) {
                return Err(UnlocalizableValue);
            }
        }
        end = child.end;
        let token = source.get(child.clone()).ok_or(UnlocalizableValue)?;
        if !flow && token.starts_with(['|', '>']) {
            let (indicator, _) = token.split_once('\n').ok_or(UnlocalizableValue)?;
            if indicator.contains('#') {
                return Err(UnlocalizableValue);
            }
            let trimmed = token.trim_end_matches([' ', '\t', '\r', '\n']);
            content_end = child.start + trimmed.len();
            block_breaks = source[content_end..end]
                .bytes()
                .filter(|b| *b == b'\n')
                .count();
        } else {
            content_end = old.span.end;
            block_breaks = 0;
        }
    }
    let tail = source.get(end..old.span.end).ok_or(UnlocalizableValue)?;
    if flow
        && !tail
            .bytes()
            .all(|byte| matches!(byte, b'[' | b']' | b',' | b' ' | b'\t' | b'\r' | b'\n'))
    {
        return Err(UnlocalizableValue);
    }
    // A final literal/folded child owns its content but can include the
    // separator and blank lines before the next root pair in its end mark.
    Ok(old.span.start..content_end)
}

fn splice(source: &str, splices: &[(Range<usize>, String)]) -> Local<String> {
    let mut result = String::with_capacity(source.len());
    let mut end = 0;
    for (range, replacement) in splices {
        source.get(range.clone()).ok_or(UnlocalizableValue)?;
        result.push_str(source.get(end..range.start).ok_or(UnlocalizableValue)?);
        result.push_str(replacement);
        end = range.end;
    }
    result.push_str(source.get(end..).ok_or(UnlocalizableValue)?);
    Ok(result)
}

fn same_untouched(
    before: &str,
    original: &Partition,
    after: &str,
    proposed: &Partition,
    name: &str,
    existing: bool,
) -> bool {
    if let Some(old) = &original.root {
        let Some(new) = &proposed.root else {
            return false;
        };
        if old.kind != new.kind || before[old.span.clone()] != after[new.span.clone()] {
            return false;
        }
    }
    let mut pairs = proposed
        .pairs
        .iter()
        .filter(|(key, _)| existing || key.head.scalar.as_deref() != Some(name));
    for (key, value) in &original.pairs {
        let Some((new_key, new_value)) = pairs.next() else {
            return false;
        };
        if key.head.kind != new_key.head.kind
            || key.head.scalar != new_key.head.scalar
            || before[key.span.clone()] != after[new_key.span.clone()]
        {
            return false;
        }
        if key.head.scalar.as_deref() != Some(name)
            && (value.head.kind != new_value.head.kind
                || before[value.span.clone()] != after[new_value.span.clone()])
        {
            return false;
        }
    }
    pairs.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{EditPublicationPoint, VaultService, EDIT_PUBLICATION_HOOK};
    use std::fs;

    const ORIGINAL: &str = "---\nid: clip\ntitle: Old\n---\noriginal\n";
    const COMPETING: &str = "---\nid: clip\ntitle: Old\n---\nexternal\n";

    #[test]
    fn locator_refuses_duplicate_decoded_keys() {
        // The guarded reader reports duplicate known fields as scan issues first.
        let error = localize("title: A\n\"title\": B\n", "\n", Title, "\"New\"").unwrap_err();
        assert_eq!(error, AmbiguousKey);
    }

    fn with_hook(
        run: impl FnOnce(&VaultService, &std::path::Path, &crate::VaultItem),
        hook: impl FnMut(EditPublicationPoint, &std::path::Path) + 'static,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let root = tmp.path().join("vault");
        fs::create_dir(&root).unwrap();
        let path = root.join("clip.md");
        fs::write(&path, ORIGINAL).unwrap();
        let mut vault = VaultService::new(Some(&config)).unwrap();
        vault.choose_vault(&root, Some(&config)).unwrap();
        let item = vault.find_by_id("clip").unwrap().unwrap();
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                EDIT_PUBLICATION_HOOK.with_borrow_mut(|slot| *slot = None);
            }
        }
        let _reset = Reset;
        EDIT_PUBLICATION_HOOK.with_borrow_mut(|slot| *slot = Some(Box::new(hook)));
        run(&vault, &path, &item);
    }

    fn save(vault: &VaultService, item: &crate::VaultItem) -> Result<crate::WriteClipResult> {
        vault.edit_clip(
            &item.id,
            &item.relative_path,
            &item.revision,
            "candidate\n",
            &Default::default(),
        )
    }

    #[test]
    fn edit_rechecks_full_revision_after_staging() {
        with_hook(
            |vault, path, item| {
                assert!(matches!(
                    save(vault, item),
                    Err(Error::VaultRevisionConflict { .. })
                ));
                assert_eq!(fs::read_to_string(path).unwrap(), ORIGINAL);
                assert_eq!(
                    fs::read_dir(path.parent().unwrap())
                        .unwrap()
                        .filter(|entry| entry.as_ref().unwrap().file_type().unwrap().is_file())
                        .count(),
                    1
                );
            },
            |point, path| {
                if point == EditPublicationPoint::BeforeCheck {
                    let file = fs::File::options().write(true).open(path).unwrap();
                    let modified = file.metadata().unwrap().modified().unwrap();
                    file.set_times(
                        fs::FileTimes::new()
                            .set_modified(modified - std::time::Duration::from_secs(1)),
                    )
                    .unwrap();
                }
            },
        );
    }

    #[test]
    fn edit_recovers_displaced_revision_mismatch_in_the_publication_gap() {
        with_hook(
            |vault, path, item| {
                let error = save(vault, item).unwrap_err();
                let Error::VaultRecoveryRequired {
                    recoveries, detail, ..
                } = error
                else {
                    panic!("expected a recovery outcome, got {error:?}");
                };
                assert!(detail.contains("authorized revision"), "{detail}");
                let backup = recoveries
                    .iter()
                    .find(|p| p.to_string_lossy().contains(".backup-"))
                    .unwrap();
                assert_eq!(fs::read_to_string(backup).unwrap(), COMPETING);
                assert!(fs::read_to_string(path).unwrap().ends_with("candidate\n"));
                assert!(matches!(
                    save(vault, item),
                    Err(Error::VaultRecoveryRequired { .. })
                ));
            },
            |point, path| {
                if point == EditPublicationPoint::BeforePublish {
                    let old_time = fs::metadata(path).unwrap().modified().unwrap();
                    fs::write(path, COMPETING).unwrap();
                    fs::File::options()
                        .write(true)
                        .open(path)
                        .unwrap()
                        .set_times(fs::FileTimes::new().set_modified(old_time))
                        .unwrap();
                }
            },
        );
    }

    #[test]
    fn edit_preserves_original_backup_and_competing_final_bytes() {
        with_hook(
            |vault, path, item| {
                let error = save(vault, item).unwrap_err();
                let Error::VaultRecoveryRequired { recoveries, .. } = error else {
                    panic!("expected a recovery outcome, got {error:?}");
                };
                let backup = recoveries
                    .iter()
                    .find(|p| p.to_string_lossy().contains(".backup-"))
                    .unwrap();
                assert_eq!(fs::read_to_string(backup).unwrap(), ORIGINAL);
                assert_eq!(fs::read_to_string(path).unwrap(), COMPETING);
            },
            |point, path| {
                if point == EditPublicationPoint::BeforeVerify {
                    fs::write(path, COMPETING).unwrap();
                }
            },
        );
    }

    #[test]
    fn edit_holds_the_final_guard_and_returns_the_verified_revision() {
        use std::{cell::RefCell, rc::Rc};
        let verified = Rc::new(RefCell::new(None));
        let copy = verified.clone();
        with_hook(
            |vault, path, item| {
                let receipt = save(vault, item).unwrap();
                assert_eq!(Some(receipt.revision.clone()), *verified.borrow());
                #[cfg(windows)]
                assert_eq!(
                    crate::VaultRevision::of_path(path).unwrap(),
                    receipt.revision
                );
                #[cfg(not(windows))]
                assert_ne!(
                    crate::VaultRevision::of_path(path).unwrap(),
                    receipt.revision
                );
            },
            move |point, path| {
                if point == EditPublicationPoint::AfterFinalRead {
                    *copy.borrow_mut() = Some(crate::VaultRevision::of_path(path).unwrap());
                    #[cfg(windows)]
                    {
                        let err = fs::write(path, COMPETING).unwrap_err();
                        assert!(crate::winfs::is_sharing_violation(&err), "{err:?}");
                        let err = fs::rename(path, path.with_extension("moved")).unwrap_err();
                        assert!(crate::winfs::is_sharing_violation(&err), "{err:?}");
                    }
                    #[cfg(not(windows))]
                    fs::write(path, COMPETING).unwrap();
                }
            },
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn edit_rollback_never_clobbers_a_competing_unix_path() {
        with_hook(
            |vault, path, item| {
                let error = save(vault, item).unwrap_err();
                let Error::VaultRecoveryRequired { recoveries, .. } = error else {
                    panic!("expected a recovery outcome, got {error:?}");
                };
                let backup = recoveries
                    .iter()
                    .find(|p| p.to_string_lossy().contains(".backup-"))
                    .unwrap();
                let stage = recoveries
                    .iter()
                    .find(|p| p.to_string_lossy().contains(".stage-"))
                    .unwrap();
                assert_eq!(fs::read_to_string(backup).unwrap(), ORIGINAL);
                assert_eq!(fs::read_to_string(path).unwrap(), COMPETING);
                assert!(fs::read_to_string(stage).unwrap().ends_with("candidate\n"));
            },
            |point, path| {
                if point == EditPublicationPoint::AfterDisplace {
                    fs::write(path, COMPETING).unwrap();
                }
            },
        );
    }
}
