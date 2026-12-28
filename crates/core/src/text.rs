//! Plain-text helpers for cards and search: excerpts, writing direction,
//! folding that treats Arabic spelling variants alike, and match snippets.
use serde::Serialize;
use std::path::{Component, Path};

/// A piece of a snippet. `hit` marks text that matches the search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Segment {
    pub text: String,
    pub hit: bool,
}

/// One comparable character, or `None` for marks that do not affect a match.
fn fold(c: char) -> Option<char> {
    Some(match c {
        // Arabic vowel marks and the tatweel stretch.
        '\u{0610}'..='\u{061a}' | '\u{064b}'..='\u{065f}' | '\u{0670}' | '\u{0640}' => return None,
        // Latin combining accents, and invisible direction marks.
        '\u{0300}'..='\u{036f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => return None,
        'أ' | 'إ' | 'آ' | 'ٱ' => 'ا',
        'ى' => 'ي',
        'ة' => 'ه',
        'ؤ' => 'و',
        'ئ' => 'ي',
        c if c.is_whitespace() => ' ',
        c => c.to_lowercase().next().unwrap_or(c),
    })
}

/// The folded form of a text, for searching.
pub fn folded(text: &str) -> String {
    text.chars().filter_map(fold).collect()
}

/// A title as it is ordered in lists: letters without case and marks, and a run of digits by its
/// number, so "Notebook 9" comes before "Notebook 10". Western and Arabic digits count the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NaturalKey(String);

impl NaturalKey {
    pub fn new(text: &str) -> Self {
        Self(folded(text.trim()).chars().map(|ch| digit(ch).unwrap_or(ch)).collect())
    }
}

fn digit(c: char) -> Option<char> {
    match c {
        '0'..='9' => Some(c),
        '\u{660}'..='\u{669}' => char::from_digit(c as u32 - 0x660, 10),
        '\u{6f0}'..='\u{6f9}' => char::from_digit(c as u32 - 0x6f0, 10),
        _ => None,
    }
}

impl Ord for NaturalKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering::{Equal, Greater, Less};
        let (mut a, mut b) = (self.0.chars().peekable(), other.0.chars().peekable());
        loop {
            match (a.peek().copied(), b.peek().copied()) {
                (None, None) => return self.0.cmp(&other.0),
                (None, Some(_)) => return Less,
                (Some(_), None) => return Greater,
                (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                    let run = |it: &mut std::iter::Peekable<std::str::Chars>| {
                        let mut number = String::new();
                        while let Some(d) = it.peek().copied().filter(char::is_ascii_digit) {
                            if !(number.is_empty() && d == '0') {
                                number.push(d);
                            }
                            it.next();
                        }
                        number
                    };
                    let (m, n) = (run(&mut a), run(&mut b));
                    let order = m.len().cmp(&n.len()).then_with(|| m.cmp(&n));
                    if order != Equal {
                        return order;
                    }
                }
                (Some(x), Some(y)) => {
                    if x != y {
                        return x.cmp(&y);
                    }
                    a.next();
                    b.next();
                }
            }
        }
    }
}

impl PartialOrd for NaturalKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Two titles in the order of lists. See [`NaturalKey`].
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    NaturalKey::new(a).cmp(&NaturalKey::new(b))
}

/// The folded words of a query. All of them must match.
pub fn terms(query: &str) -> Vec<String> {
    folded(query).split_whitespace().map(str::to_owned).collect()
}

/// Byte ranges of `text` that match any term.
fn matches(text: &str, terms: &[String]) -> Vec<(usize, usize)> {
    let mut plain = String::new();
    let mut starts = Vec::new();
    for (at, c) in text.char_indices() {
        if let Some(c) = fold(c) {
            starts.extend(std::iter::repeat_n(at, c.len_utf8()));
            plain.push(c);
        }
    }
    let mut found = Vec::new();
    for term in terms.iter().filter(|term| !term.is_empty()) {
        for (at, part) in plain.match_indices(term.as_str()) {
            let last = starts[at + part.len() - 1];
            let end = last + text[last..].chars().next().map_or(0, char::len_utf8);
            // Take in marks that follow the last matched letter.
            let end = text[end..].char_indices().find(|(_, c)| fold(*c).is_some())
                .map_or(text.len(), |(extra, _)| end + extra);
            found.push((starts[at], end));
        }
    }
    found.sort_unstable();
    found.dedup_by(|next, kept| {
        let overlaps = next.0 <= kept.1;
        if overlaps { kept.1 = kept.1.max(next.1) }
        overlaps
    });
    found
}

/// The whole text split into matching and other parts.
pub fn highlight(text: &str, terms: &[String]) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut at = 0;
    for (start, end) in matches(text, terms) {
        if start > at {
            out.push(Segment { text: text[at..start].into(), hit: false });
        }
        out.push(Segment { text: text[start..end].into(), hit: true });
        at = end;
    }
    if at < text.len() || out.is_empty() {
        out.push(Segment { text: text[at..].into(), hit: false });
    }
    out
}

/// About `limit` characters around the first match.
pub fn snippet(text: &str, terms: &[String], limit: usize) -> Vec<Segment> {
    let first = matches(text, terms).first().map_or(0, |found| found.0);
    let before: Vec<usize> = text[..first].char_indices().map(|(at, _)| at).collect();
    let mut start = if before.len() > limit / 3 { before[before.len() - limit / 3] } else { 0 };
    if start > 0 {
        // Begin on a word.
        start += text[start..first].find(' ').map_or(0, |space| space + 1);
    }
    let mut out = excerpt(&text[start..], limit);
    if start > 0 {
        out.insert(0, '…');
    }
    highlight(&out, terms)
}

/// The opening of a text, cut at a word, with single spaces.
pub fn excerpt(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut length = 0;
    for word in text.split_whitespace() {
        let size = word.chars().count();
        if length + size > limit {
            if out.is_empty() {
                out.extend(word.chars().take(limit));
            }
            out.push('…');
            return out;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        length += size + 1;
    }
    out
}

/// True when most of the letters are written right to left.
pub fn is_rtl(text: &str) -> bool {
    let (mut right, mut left) = (0, 0);
    for c in text.chars().filter(|c| c.is_alphabetic()).take(200) {
        match c {
            '\u{0590}'..='\u{08ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}' => right += 1,
            _ => left += 1,
        }
    }
    right > left
}

/// A label can hold a whole card. Longer ones are read as plain text.
const MAX_LABEL: usize = 4000;

/// The label and target of the `[label](target)` a text starts with, and the text after it.
fn link_at(text: &str) -> Option<(&str, &str, &str)> {
    let (mut depth, mut at) = (0, 0);
    loop {
        match text.as_bytes().get(at)? {
            b'\\' => at += 1,
            b'[' => depth += 1,
            b']' if depth == 1 => break,
            b']' => depth -= 1,
            _ => {}
        }
        at += 1;
        if at > MAX_LABEL {
            return None;
        }
    }
    let label = &text[1..at];
    // Saved clips have links around whole blocks, with each bracket on its own line.
    let own_lines = label.trim_start_matches([' ', '\t', '\r']).starts_with('\n')
        && label.trim_end_matches([' ', '\t']).ends_with('\n');
    if !own_lines && label.lines().any(|line| line.trim().is_empty()) && !label.trim().is_empty() {
        return None;
    }
    let inside = text[at + 1..].strip_prefix('(')?;
    let exact = || {
        let (target, rest) = if let Some(inner) = inside.strip_prefix('<') {
            inner.split_once('>')?
        } else {
            let mut open = 0;
            inside.split_at(inside.find(|c: char| {
                match c {
                    '(' => open += 1,
                    ')' if open == 0 => return true,
                    ')' => open -= 1,
                    _ => {}
                }
                c.is_whitespace()
            })?)
        };
        let rest = rest.trim_start_matches([' ', '\t']);
        let rest = rest.strip_prefix('"').map_or(Some(rest), |title| Some(title.split_once('"')?.1.trim_start()))?;
        Some((target, rest.strip_prefix(')')?))
    };
    let (target, rest) = exact()
        .or_else(|| inside.split_once(')').filter(|(target, _)| !target.contains('\n')))?;
    Some((label, target, rest))
}

/// Older clips kept a picture as a link with the picture's file name as its label.
fn names_picture(label: &str, target: &str) -> bool {
    let name = target.split(['?', '#']).next().unwrap_or_default().rsplit('/').next().unwrap_or_default();
    let kind = name.rsplit_once('.').map(|(_, kind)| kind.to_ascii_lowercase()).unwrap_or_default();
    matches!(kind.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif") && label.trim().replace('\\', "") == name
}

/// Keep the labels of links, and drop their targets and all pictures. Code stays as it is.
fn push_without_links(markdown: &str, out: &mut String) {
    let mut rest = markdown;
    while let Some(at) = rest.find(['[', '!', '\\', '`', '~']) {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let mark = tail.as_bytes()[0];
        let mut kept = 1;
        rest = match mark {
            b'!' if tail[1..].starts_with('[') => match link_at(&tail[1..]) {
                // A picture has no words of its own.
                Some((_, _, after)) => { kept = 0; after }
                None => &tail[1..],
            },
            b'[' => match link_at(tail) {
                Some((label, target, after)) => {
                    kept = 0;
                    if !names_picture(label, target) {
                        push_without_links(label, out);
                    }
                    after
                }
                None => &tail[1..],
            },
            b'\\' => {
                kept += tail[1..].chars().next().map_or(0, char::len_utf8);
                &tail[kept..]
            }
            b'`' | b'~' => {
                let run = tail.len() - tail.trim_start_matches(char::from(mark)).len();
                let after = &tail[run..];
                let code = if run > 2 { after } else { after.lines().next().unwrap_or_default() };
                let close = code.find(&tail[..run]).filter(|_| mark == b'`' || run > 2);
                kept = close.map_or(run, |close| run + close + run);
                &tail[kept..]
            }
            _ => &tail[1..],
        };
        out.push_str(&tail[..kept]);
    }
    out.push_str(rest);
}

/// Older clips kept what Medium tells screen readers before a picture.
const ZOOM_HINT: &str = "Press enter or click to view image in full size";

/// The words of a Markdown body, without its marks, link targets and pictures.
pub fn markdown_text(markdown: &str) -> String {
    let mut words = String::with_capacity(markdown.len());
    push_without_links(markdown, &mut words);
    let markdown = words;
    let mut out = String::with_capacity(markdown.len());
    let mut fenced = false;
    for line in markdown.lines() {
        let line = line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            out.push_str(line);
            out.push('\n');
            continue;
        }
        let rule = line.len() > 2 && line.chars().all(|c| matches!(c, '-' | '*' | '_' | '=' | '|' | ':' | ' '));
        if rule || line == ZOOM_HINT {
            continue;
        }
        let line = line.trim_start_matches(['#', '>', ' ']);
        let line = ["- ", "* ", "+ "].iter().find_map(|mark| line.strip_prefix(mark)).unwrap_or(line);
        let mut rest = line;
        while let Some(at) = rest.find(['*', '`', '\\', '_', '|']) {
            out.push_str(&rest[..at]);
            let tail = &rest[at..];
            let inside_word = tail.starts_with('_') && out.ends_with(char::is_alphanumeric)
                && tail[1..].starts_with(char::is_alphanumeric);
            if inside_word {
                out.push('_');
            } else if tail.starts_with('|') {
                out.push(' ');
            }
            rest = &tail[1..];
        }
        out.push_str(rest);
        out.push('\n');
    }
    out
}

/// A path inside the vault, from a note's folder and a relative link.
pub fn resolve_link(folder: &str, target: &str) -> Option<String> {
    let mut parts: Vec<String> = folder.split('/').filter(|part| !part.is_empty()).map(str::to_owned).collect();
    for part in Path::new(target).components() {
        match part {
            Component::Normal(name) => parts.push(name.to_str().filter(|name| !name.contains(':'))?.to_owned()),
            Component::CurDir => {}
            Component::ParentDir => { parts.pop()?; }
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

pub fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let pair = (bytes[at] == b'%').then(|| text.get(at + 1..at + 3)).flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(pair.unwrap_or(bytes[at]));
        at += if pair.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// The target of the first picture in a Markdown body.
pub fn first_markdown_picture(markdown: &str) -> Option<String> {
    let mut rest = markdown;
    while let Some(at) = rest.find("![") {
        rest = &rest[at + 2..];
        if let Some(target) = rest.split_once("](").and_then(|(_, tail)| tail.split_once(')')).map(|(target, _)| target) {
            let target = target.trim();
            let target = target.strip_prefix('<').and_then(|t| t.split_once('>')).map_or_else(
                || target.split_whitespace().next().unwrap_or_default(), |(t, _)| t);
            if !target.is_empty() {
                return Some(target.to_owned());
            }
        }
    }
    None
}

/// Cached feed HTML as Markdown, for a filed copy. Plain text stays as it is.
pub fn html_to_markdown(html: &str) -> String {
    if !html.contains('<') {
        return html.to_owned();
    }
    htmd::HtmlToMarkdown::builder()
        .skip_tags(vec!["script", "style", "iframe", "object", "noscript", "template", "form", "svg", "head"])
        .build()
        .convert(html)
        .map(|markdown| markdown.trim().to_owned() + "\n")
        .unwrap_or_else(|_| crate::home::project_reading_text(html).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(segments: &[Segment]) -> String {
        segments.iter().map(|s| if s.hit { format!("[{}]", s.text) } else { s.text.clone() }).collect()
    }

    #[test]
    fn search_ignores_case_and_arabic_spelling_variants() {
        assert_eq!(joined(&highlight("The Rust book", &terms("rust"))), "The [Rust] book");
        assert_eq!(joined(&highlight("كتبتُ مُلاحظةً أولى", &terms("ملاحظه اولي"))), "كتبتُ [مُلاحظةً] [أولى]");
        assert_eq!(joined(&highlight("nothing", &terms("x"))), "nothing");
        assert_eq!(joined(&highlight("", &terms("x"))), "");
        assert_eq!(joined(&highlight("aaa", &terms("a aa"))), "[aaa]");
    }

    #[test]
    fn a_snippet_shows_the_match_with_some_words_around_it() {
        let text = format!("{} needle in the hay {}", "word ".repeat(80), "tail ".repeat(80));
        let shown = joined(&snippet(&text, &terms("needle"), 90));
        assert!(shown.starts_with("…word") && shown.contains("[needle]") && shown.ends_with('…'), "{shown}");
        assert!(shown.chars().count() < 100);
        assert_eq!(excerpt("  one \n two  three ", 7), "one two…");
    }

    #[test]
    fn direction_follows_the_letters() {
        assert!(is_rtl("ملفّاتك لك، فلا تتركها رهينة iPhone"));
        assert!(!is_rtl("What عربي means"));
        assert!(!is_rtl("123"));
    }

    #[test]
    fn markdown_is_reduced_to_its_words() {
        let text = markdown_text("# Title\n\n![alt](a.png) See **bold** [link](https://x.y/z) and snake_case\n\n- item\n\n| a | b |\n|---|---|\n```\ncode\n```\n");
        assert_eq!(text.split_whitespace().collect::<Vec<_>>().join(" "), "Title See bold link and snake_case item a b code");
        assert_eq!(first_markdown_picture("x ![a](<b c.png>) ![d](e.png \"t\")").as_deref(), Some("b c.png"));
        assert_eq!(first_markdown_picture("![](e.png \"t\")").as_deref(), Some("e.png"));
        assert_eq!(first_markdown_picture("no"), None);
    }

    #[test]
    fn links_and_pictures_never_leave_their_addresses_in_the_words() {
        let words = |markdown: &str| markdown_text(markdown).split_whitespace().collect::<Vec<_>>().join(" ");
        let byline = "[\n\n[Sam Writer](https://img.example/fill:40:40/1*me_x.png)\n\n\n\n](https://blog.example/@Sam?source=post_page---byline--b7----)\n\n11 min read";
        assert_eq!(words(byline), "Sam Writer 11 min read");
        assert_eq!(words(&byline.replace('\n', "\r\n")), "Sam Writer 11 min read");
        for (markdown, expected) in [
            ("A\n\n[1\\*a\\_b.jpeg](https://img.example/fit:875/1*a_b.jpeg)\n\nB", "A B"),
            ("[report.pdf](https://x.example/report.pdf) [a.png](https://x.example/b.png)", "report.pdf a.png"),
            ("[![A chart](https://img.example/1*c.png)](https://x.example/full) after", "after"),
            ("![A [nested] name](https://img.example/a_(1).png \"Title\") after", "after"),
            ("[wiki](https://x.example/a_(b)) and [two](<https://x.example/c d>)", "wiki and two"),
            ("[\n\n## Card\n\n### About it\n\n](https://x.example/card)", "Card About it"),
            ("[ ] open, a[0] and \\[kept\\](x)", "[ ] open, a[0] and [kept](x)"),
            ("[ one\n\ntwo ](https://x.example/)", "[ one two ](https://x.example/)"),
            ("Use `[a](b)` or\n\n~~~\n![c](d)\n~~~", "Use [a](b) or ![c](d)"),
            ("مقال [الكاتبة](https://x.example/كاتبة) ![صورة](https://x.example/أ.png)هنا", "مقال الكاتبة هنا"),
            ("A\n\nPress enter or click to view image in full size\n\nB", "A B"),
            ("[ends", "[ends"), ("\\", ""), ("![", "!["), ("[a](", "[a]("), ("`", ""),
        ] {
            assert_eq!(words(markdown), expected, "{markdown}");
        }
    }

    #[test]
    fn feed_html_becomes_markdown() {
        let markdown = html_to_markdown("<h2>Exit</h2><p>One <b>two</b> <a href=\"https://a.b/\">three</a></p><script>bad()</script>");
        assert_eq!(markdown, "## Exit\n\nOne **two** [three](https://a.b/)\n");
        assert_eq!(html_to_markdown("plain & simple"), "plain & simple");
    }

    #[test]
    fn titles_are_ordered_by_their_numbers() {
        let mut titles = vec!["Notebook 34", "Notebook 32", "notebook 4", "Notebook 33", "Notebook 28", "Notebook", "Notebook 100", "Notebook 4b", "Chapter ١٠", "Chapter ٩", "Chapter 2", "eel", "Notebook 004"];
        titles.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(titles, ["Chapter 2", "Chapter ٩", "Chapter ١٠", "eel", "Notebook", "Notebook 004", "notebook 4", "Notebook 4b", "Notebook 28", "Notebook 32", "Notebook 33", "Notebook 34", "Notebook 100"]);
        assert_eq!(natural_cmp("a 99999999999999999999999999 b", "a 100000000000000000000000000 b"), std::cmp::Ordering::Less);
        assert_eq!(natural_cmp("Same", "same"), std::cmp::Ordering::Equal);
        assert_eq!(natural_cmp("", "1"), std::cmp::Ordering::Less);
    }
}
