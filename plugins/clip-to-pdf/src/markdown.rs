//! Markdown to HTML, one block at a time, each in its own reading direction.

use pulldown_cmark::{html::push_html, CowStr, Event, HeadingLevel, LinkType, Options, Parser, Tag, TagEnd};

/// Hand over the text whenever this much is ready.
const PIECE: usize = 256 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dir {
    Ltr,
    Rtl,
}

impl Dir {
    pub fn attribute(self) -> &'static str {
        match self {
            Dir::Ltr => " dir=\"ltr\"",
            Dir::Rtl => " dir=\"rtl\" lang=\"ar\"",
        }
    }

    /// The attribute, when it differs from what is around it.
    pub fn unless(self, around: Dir) -> &'static str {
        if self == around {
            ""
        } else {
            self.attribute()
        }
    }
}

/// Which way most letters run. Counting beats looking at the first letter: an
/// Arabic sentence often starts with a product name in English.
pub fn direction(texts: &[&str]) -> Dir {
    let mut balance = 0i64;
    for c in texts.iter().flat_map(|text| text.chars()) {
        balance += letter(c);
    }
    dir_of(balance)
}

fn dir_of(balance: i64) -> Dir {
    if balance > 0 {
        Dir::Rtl
    } else {
        Dir::Ltr
    }
}

fn letter(c: char) -> i64 {
    match c {
        // Hebrew, Arabic, Syriac, Thaana, N'Ko and the presentation forms.
        '\u{0590}'..='\u{08FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFC}' => i64::from(c.is_alphabetic()),
        _ => -i64::from(c.is_alphabetic()),
    }
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

/// Turn a clip into HTML and hand it over in pieces. `write` is called at least
/// once, also for a clip without text.
pub fn render<E>(
    body: &str,
    title: &str,
    dir: Dir,
    pictures: bool,
    mut write: impl FnMut(&str) -> Result<(), E>,
) -> Result<(), E> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_WIKILINKS;
    let mut out = String::new();
    let mut block = Vec::new();
    let (mut depth, mut first, mut written) = (0usize, true, false);
    for event in Parser::new_ext(body, options) {
        match &event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
        block.push(event);
        if depth > 0 {
            continue;
        }
        // The title is already there; many clips repeat it as their first heading.
        if !(first && repeats(&block, title)) {
            push_html(&mut out, prepare(&highlight(&block), dir, pictures).into_iter());
        }
        first = false;
        block.clear();
        if out.len() >= PIECE {
            write(&out)?;
            written = true;
            out.clear();
        }
    }
    if !out.is_empty() || !written {
        write(&out)?;
    }
    Ok(())
}

fn repeats(block: &[Event], title: &str) -> bool {
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    matches!(block.first(), Some(Event::Start(Tag::Heading { .. }))) && words(&text_of(block)) == words(title)
}

fn text_of(events: &[Event]) -> String {
    let mut text = String::new();
    for event in events {
        match event {
            Event::Text(t) | Event::Code(t) => text.push_str(t),
            Event::SoftBreak | Event::HardBreak => text.push(' '),
            _ => {}
        }
    }
    text
}

fn prepare<'a>(block: &[Event<'a>], around: Dir, pictures: bool) -> Vec<Event<'a>> {
    // The balance of letters up to each event, so the direction of any part is
    // one subtraction, however deep the lists go.
    // Inside an Arabic clip, "لماذا Markdown؟" is still Arabic: there a third as
    // many Arabic letters as Latin ones are enough.
    let weigh = |c| match letter(c) {
        1 if around == Dir::Rtl => 3,
        other => other,
    };
    let mut balance = Vec::with_capacity(block.len() + 1);
    let mut ends = vec![0; block.len()];
    let mut open = Vec::new();
    balance.push(0i64);
    for (i, event) in block.iter().enumerate() {
        let here: i64 = match event {
            Event::Text(text) => text.chars().map(weigh).sum(),
            _ => 0,
        };
        balance.push(balance[i] + here);
        match event {
            Event::Start(_) => open.push(i),
            Event::End(_) => {
                if let Some(start) = open.pop() {
                    ends[start] = i;
                }
            }
            _ => {}
        }
    }

    let mut out: Vec<Event<'a>> = Vec::with_capacity(block.len());
    let mut dirs = vec![around];
    // Which open quotes are callouts, and the events of a callout's first line, already shown as its title.
    let mut callouts = Vec::new();
    let mut shown = 0..0;
    let mut cell = "td";
    let mut i = 0;
    while i < block.len() {
        let html = |text: String| Event::Html(CowStr::from(text));
        if shown.contains(&i) {
            i += 1;
            continue;
        }
        match &block[i] {
            Event::Start(tag) => {
                let letters = balance[ends[i]] - balance[i];
                let outer = *dirs.last().unwrap_or(&around);
                // Rows and inline parts have no direction of their own.
                let fixed = matches!(tag, Tag::TableHead | Tag::TableRow | Tag::CodeBlock(_)) || is_inline(tag);
                let own = if letters == 0 || fixed { outer } else { dir_of(letters) };
                let attribute = own.unless(outer);
                let opening = match tag {
                    Tag::Paragraph => Some(format!("<p{attribute}>")),
                    Tag::Heading { level, .. } => Some(format!("<{}{attribute}>", heading(*level))),
                    Tag::BlockQuote(_) => match callout(block, i, &ends) {
                        Some((kind, title, line)) => {
                            callouts.push(true);
                            shown = line;
                            Some(format!(
                                "<div class=\"callout\" data-kind=\"{kind}\"{attribute}><div class=\"callout-title\" dir=\"auto\">{}</div>",
                                escape(&title)
                            ))
                        }
                        None => {
                            callouts.push(false);
                            Some(format!("<blockquote{attribute}>"))
                        }
                    },
                    // A link to another note cannot be followed on paper: its words stay.
                    Tag::Link { link_type: LinkType::WikiLink { .. }, .. } => Some(String::new()),
                    Tag::List(None) => Some(format!("<ul{attribute}>")),
                    Tag::List(Some(1)) => Some(format!("<ol{attribute}>")),
                    Tag::List(Some(n)) => Some(format!("<ol start=\"{n}\"{attribute}>")),
                    Tag::Item => Some(format!("<li{attribute}>")),
                    Tag::Table(_) => Some(format!("<table{attribute}>")),
                    Tag::TableHead => {
                        cell = "th";
                        Some("<thead><tr>".into())
                    }
                    Tag::TableRow => Some("<tr>".into()),
                    Tag::TableCell => Some(format!("<{cell}{attribute}>")),
                    Tag::CodeBlock(_) => Some("<pre dir=\"ltr\"><code>".into()),
                    Tag::HtmlBlock => {
                        let raw: String = block[i..ends[i]]
                            .iter()
                            .filter_map(|e| match e {
                                Event::Html(t) | Event::Text(t) => Some(t.as_ref()),
                                _ => None,
                            })
                            .collect();
                        out.push(html(plain_tags(&raw, pictures)));
                        i = ends[i] + 1;
                        continue;
                    }
                    Tag::Image { dest_url, .. } => {
                        if pictures {
                            out.push(html(picture(dest_url, &text_of(&block[i..ends[i]]))));
                        }
                        i = ends[i] + 1;
                        continue;
                    }
                    _ => None,
                };
                dirs.push(own);
                out.push(opening.map_or_else(|| block[i].clone(), html));
            }
            Event::End(end) => {
                dirs.pop();
                let closing = match end {
                    TagEnd::Paragraph => Some("</p>\n".into()),
                    TagEnd::Heading(level) => Some(format!("</{}>\n", heading(*level))),
                    TagEnd::BlockQuote(_) if callouts.pop() == Some(true) => Some("</div>\n".into()),
                    TagEnd::BlockQuote(_) => Some("</blockquote>\n".into()),
                    TagEnd::Link if wiki_link(block, i) => Some(String::new()),
                    TagEnd::List(true) => Some("</ol>\n".into()),
                    TagEnd::List(false) => Some("</ul>\n".into()),
                    TagEnd::Item => Some("</li>\n".into()),
                    TagEnd::Table => Some("</tbody></table>\n".into()),
                    TagEnd::TableHead => {
                        cell = "td";
                        Some("</tr></thead><tbody>".into())
                    }
                    TagEnd::TableRow => Some("</tr>".into()),
                    TagEnd::TableCell => Some(format!("</{cell}>")),
                    TagEnd::CodeBlock => Some("</code></pre>\n".into()),
                    _ => None,
                };
                out.push(closing.map_or_else(|| block[i].clone(), html));
            }
            Event::Code(code) => out.push(html(format!("<code dir=\"ltr\">{}</code>", escape(code)))),
            Event::InlineHtml(raw) => out.push(html(plain_tags(raw, pictures))),
            Event::TaskListMarker(done) => {
                out.push(Event::Text(if *done { "\u{2611} " } else { "\u{2610} " }.into()))
            }
            other => out.push(other.clone()),
        }
        i += 1;
    }
    out
}

/// Whether the link that ends here was written as `[[a note]]`.
fn wiki_link(block: &[Event], end: usize) -> bool {
    let mut depth = 0;
    for event in block[..end].iter().rev() {
        match event {
            Event::End(TagEnd::Link) => depth += 1,
            Event::Start(Tag::Link { link_type, .. }) if depth == 0 => {
                return matches!(link_type, LinkType::WikiLink { .. });
            }
            Event::Start(Tag::Link { .. }) => depth -= 1,
            _ => {}
        }
    }
    false
}

/// A quote whose first line is `[!kind] Title` is a callout. Gives its colour
/// group, its title and the events of that first line.
fn callout(block: &[Event], quote: usize, ends: &[usize]) -> Option<(&'static str, String, std::ops::Range<usize>)> {
    if !matches!(block.get(quote + 1), Some(Event::Start(Tag::Paragraph))) {
        return None;
    }
    let paragraph_end = ends[quote + 1];
    let line_end = (quote + 2..paragraph_end)
        .find(|&at| matches!(block[at], Event::SoftBreak | Event::HardBreak))
        .unwrap_or(paragraph_end);
    let line = text_of(&block[quote + 2..line_end]);
    let rest = line.strip_prefix("[!")?;
    let (kind, title) = rest.split_once(']')?;
    if kind.is_empty() || !kind.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let kind = kind.to_ascii_lowercase();
    let title = title.trim_start_matches(['+', '-']).trim();
    let group = match kind.as_str() {
        "warning" | "caution" | "danger" | "important" | "attention" => "warning",
        "tip" | "hint" | "success" => "tip",
        _ => "note",
    };
    let title = if title.is_empty() {
        let mut name = kind.clone();
        name[..1].make_ascii_uppercase();
        name
    } else {
        title.to_string()
    };
    // A callout with only a title has no paragraph of its own.
    let shown = if line_end == paragraph_end { quote + 1..paragraph_end + 1 } else { quote + 2..line_end + 1 };
    Some((group, title, shown))
}

/// `==words==` on one line become highlighted words. Code is left alone.
fn highlight<'a>(block: &[Event<'a>]) -> Vec<Event<'a>> {
    let mut out: Vec<Event<'a>> = Vec::with_capacity(block.len());
    let mut code = 0usize;
    let mut i = 0;
    while i < block.len() {
        match &block[i] {
            Event::Start(Tag::CodeBlock(_)) => code += 1,
            Event::End(TagEnd::CodeBlock) => code -= 1,
            _ => {}
        }
        // One line: up to the next line break or the end of this part of the block.
        let line_end = (i..block.len())
            .find(|&at| !matches!(block[at], Event::Text(_) | Event::Code(_) | Event::Start(_) | Event::End(_)) || (at > i && starts_block(&block[at])))
            .unwrap_or(block.len());
        if code > 0 || line_end == i {
            out.push(block[i].clone());
            i += 1;
            continue;
        }
        let mut marks = Vec::new();
        for (at, event) in block[i..line_end].iter().enumerate() {
            if let Event::Text(text) = event {
                let mut from = 0;
                while let Some(found) = text[from..].find("==") {
                    let start = from + found;
                    let run = text[start..].bytes().take_while(|b| *b == b'=').count();
                    if run == 2 {
                        marks.push((i + at, start));
                    }
                    from = start + run;
                }
            }
        }
        // Pair them in order: an opening mark has a word after it, a closing one a word before it.
        let space = |at: usize, offset: usize, after: bool| {
            let Event::Text(text) = &block[at] else { return false };
            if after {
                text[offset + 2..].chars().next().is_some_and(char::is_whitespace)
            } else {
                text[..offset].chars().next_back().is_some_and(char::is_whitespace)
            }
        };
        let mut pairs = Vec::new();
        let mut open = None;
        for &(at, offset) in &marks {
            match open {
                None if !space(at, offset, true) => open = Some((at, offset)),
                Some(first) if !space(at, offset, false) && (at, offset) != (first.0, first.1 + 2) => {
                    pairs.push((first, true));
                    pairs.push(((at, offset), false));
                    open = None;
                }
                _ => {}
            }
        }
        for at in i..line_end {
            let Event::Text(text) = &block[at] else {
                out.push(block[at].clone());
                continue;
            };
            let mut from = 0;
            for &((event, offset), opening) in pairs.iter().filter(|((event, _), _)| *event == at) {
                debug_assert_eq!(event, at);
                if offset > from {
                    out.push(Event::Text(CowStr::from(text[from..offset].to_string())));
                }
                out.push(Event::InlineHtml(CowStr::from(if opening { "<mark>" } else { "</mark>" })));
                from = offset + 2;
            }
            if from == 0 {
                out.push(block[at].clone());
            } else if from < text.len() {
                out.push(Event::Text(CowStr::from(text[from..].to_string())));
            }
        }
        i = line_end;
    }
    out
}

fn starts_block(event: &Event) -> bool {
    matches!(event, Event::Start(tag) if !is_inline(tag) && !matches!(tag, Tag::Image { .. }))
        || matches!(event, Event::End(end) if !matches!(end, TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link | TagEnd::Image))
}

fn is_inline(tag: &Tag) -> bool {
    matches!(tag, Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. })
}

/// The clip's title is the only first-level heading, so the PDF's outline has
/// one entry per clip.
fn heading(level: HeadingLevel) -> &'static str {
    match level {
        HeadingLevel::H1 | HeadingLevel::H2 => "h2",
        HeadingLevel::H3 => "h3",
        HeadingLevel::H4 => "h4",
        HeadingLevel::H5 => "h5",
        HeadingLevel::H6 => "h6",
    }
}

/// A picture is named, never opened: `picture:` tells ClipCatcher to look the
/// reference up in the vault. One it can't find becomes its description.
fn picture(reference: &str, description: &str) -> String {
    let mut out = String::from("<img src=\"picture:");
    for byte in reference.bytes() {
        if byte.is_ascii_alphanumeric() || b".-_".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("{out}\" alt=\"{}\">", escape(description))
}

const PLAIN: &[&str] = &[
    "b", "strong", "i", "em", "u", "s", "del", "ins", "mark", "small", "sub", "sup", "kbd", "code", "br", "hr", "p",
    "div", "span", "ul", "ol", "li", "dl", "dt", "dd", "blockquote", "pre", "figure", "figcaption", "h2", "h3", "h4",
    "h5", "h6", "table", "caption", "thead", "tbody", "tfoot", "tr", "th", "td",
];

/// Keep simple tags from HTML inside a clip, without their attributes, and drop
/// the rest. ClipCatcher cleans the document again; this keeps an unfinished
/// comment or script from hiding the text after it.
fn plain_tags(raw: &str, pictures: bool) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start].replace('>', "&gt;"));
        rest = &rest[start..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.split_once("-->").map_or("", |(_, after)| after);
            continue;
        }
        let Some(end) = tag_end(rest) else {
            out.push_str(&escape(rest));
            return out;
        };
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        let (slash, inner) = tag.strip_prefix('/').map_or(("", tag), |inner| ("/", inner));
        let name: String = inner.chars().take_while(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
        match name.as_str() {
            "script" | "style" if slash.is_empty() => {
                let closing = format!("</{name}");
                rest = rest.to_ascii_lowercase().find(&closing).map_or("", |at| &rest[at..]);
            }
            "h1" => out.push_str(&format!("<{slash}h2>")),
            "a" if slash.is_empty() => match attribute(inner, "href") {
                Some(url) => out.push_str(&format!("<a href=\"{}\">", escape(&url))),
                None => out.push_str("<a>"),
            },
            "a" => out.push_str("</a>"),
            "img" if pictures => {
                if let Some(source) = attribute(inner, "src") {
                    out.push_str(&picture(&source, &attribute(inner, "alt").unwrap_or_default()));
                }
            }
            plain if PLAIN.contains(&plain) => out.push_str(&format!("<{slash}{plain}>")),
            _ => {}
        }
    }
    out.push_str(&rest.replace('>', "&gt;"));
    out
}

fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    tag.bytes().position(|b| match quote {
        Some(q) => {
            if b == q {
                quote = None;
            }
            false
        }
        None => {
            if b == b'"' || b == b'\'' {
                quote = Some(b);
            }
            b == b'>'
        }
    })
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    loop {
        let at = from + lower[from..].find(name)?;
        from = at + name.len();
        let before = lower[..at].chars().next_back();
        let Some(value) = tag[from..].trim_start().strip_prefix('=') else { continue };
        if !before.is_some_and(char::is_whitespace) {
            continue;
        }
        let value = value.trim_start();
        let value = match value.chars().next()? {
            quote @ ('"' | '\'') => value[1..].split(quote).next()?,
            _ => value.split_whitespace().next()?,
        };
        return Some(value.replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&"));
    }
}
