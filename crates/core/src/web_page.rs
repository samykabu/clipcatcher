//! Fetch one web page and turn it into Markdown for a clip. The fetcher is the
//! guarded one used by feed discovery: public addresses only, checked on every
//! redirect, with a size limit and a deadline.
use crate::discovery::{FetchedPage, Fetcher};
use crate::{Error, Result};

mod metadata;
pub use metadata::PageMetadata;

pub const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebPage {
    pub metadata: PageMetadata,
    pub title: Option<String>,
    pub markdown: String,
    /// The address after redirects.
    pub url: String,
}

fn refuse(message: &str) -> Error {
    Error::NotSupported(message.into())
}

/// Fetch and convert. Messages never repeat the address.
pub async fn read_page(fetcher: &Fetcher, url: &str) -> Result<WebPage> {
    read_capture(fetcher, url, false).await
}

/// Page mode keeps the surrounding page text as well as the main article.
pub async fn read_capture(fetcher: &Fetcher, url: &str, whole_page: bool) -> Result<WebPage> {
    let parsed = url::Url::parse(url).map_err(|_| refuse("This is not a web address."))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(refuse("Only http and https addresses can be saved."));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(refuse("Addresses with a user name or password are not accepted."));
    }
    let page = fetcher(url).await
        .map_err(|_| refuse("The page could not be opened. Private network addresses, very large pages and slow sites are refused."))?;
    if !(200..300).contains(&page.status) {
        return Err(refuse(&format!("The site answered with status {}.", page.status)));
    }
    convert(&page, whole_page)
}

fn convert(page: &FetchedPage, whole_page: bool) -> Result<WebPage> {
    let kind = page.content_type.as_deref().unwrap_or("text/html").to_ascii_lowercase();
    let kind = kind.split(';').next().unwrap_or_default().trim();
    let text = decoded(page);
    let mut metadata = PageMetadata::default();
    let (title, markdown) = match kind {
        "text/html" | "application/xhtml+xml" => {
            metadata = PageMetadata::from_html(&text, Some(&page.final_url));
            (title(&text), capture_markdown(&text, whole_page, &page.final_url))
        },
        "text/plain" | "text/markdown" => (None, text),
        _ => return Err(refuse("This address is not a web page, so there is no text to save.")),
    };
    if markdown.trim().is_empty() {
        return Err(refuse("No text was found on this page. Send the text as Markdown instead."));
    }
    Ok(WebPage { metadata, title, markdown, url: page.final_url.clone() })
}

/// The charset from the header, else from the start of the page, else UTF-8.
fn decoded(page: &FetchedPage) -> String {
    fn label(text: &str) -> Option<&'static encoding_rs::Encoding> {
        let rest = &text[text.find("charset=")? + "charset=".len()..];
        let name: String = rest.trim_start_matches(['"', '\''])
            .chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
        encoding_rs::Encoding::for_label(name.as_bytes())
    }
    let head = String::from_utf8_lossy(&page.body[..page.body.len().min(2048)]).to_ascii_lowercase();
    let encoding = page.content_type.as_deref().and_then(|kind| label(&kind.to_ascii_lowercase()))
        .or_else(|| label(&head)).unwrap_or(encoding_rs::UTF_8);
    encoding.decode(&page.body).0.into_owned()
}

/// Content of every `<name …>…</name>` element, outermost first.
fn elements<'a>(html: &'a str, lower: &str, name: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{name}"), format!("</{name}"));
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(start) = lower[at..].find(&open).map(|n| at + n) {
        let after = start + open.len();
        // `<main>` but not `<mainframe>`.
        let is_tag = lower[after..].starts_with(|c: char| c == '>' || c == '/' || c.is_ascii_whitespace());
        let Some(body) = is_tag.then(|| lower[after..].find('>').map(|n| after + n + 1)).flatten() else {
            at = after;
            continue;
        };
        let (mut depth, mut from) = (1, body);
        let end = loop {
            let next_close = lower[from..].find(&close).map(|n| from + n);
            let next_open = lower[from..].find(&open).map(|n| from + n);
            match (next_open, next_close) {
                (Some(open_at), Some(close_at)) if open_at < close_at => {
                    depth += 1;
                    from = open_at + open.len();
                }
                (_, Some(close_at)) => {
                    depth -= 1;
                    if depth == 0 {
                        break close_at;
                    }
                    from = close_at + close.len();
                }
                (_, None) => break html.len(),
            }
        };
        found.push(&html[body..end]);
        at = end.max(body);
        if at >= html.len() {
            break;
        }
    }
    found
}

/// The longest article, else the main element, else the whole page.
fn main_part(html: &str) -> &str {
    // ASCII lowering keeps byte positions.
    let lower = html.to_ascii_lowercase();
    ["article", "main"].into_iter()
        .find_map(|name| elements(html, &lower, name).into_iter().max_by_key(|part| part.len()).filter(|part| part.len() > 200))
        .unwrap_or(html)
}

fn title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let raw = elements(html, &lower, "title").into_iter().next()?;
    let text = crate::text::excerpt(&crate::home::project_reading_text(raw), 200);
    (!text.trim().is_empty()).then(|| text.trim().to_owned())
}

/// Apply the same capture choice to cached feed HTML, without another network request.
pub fn capture_markdown(html: &str, whole_page: bool, base: &str) -> String {
    let mut markdown = convert_html(html, whole_page);
    let Ok(base) = url::Url::parse(base) else { return markdown };
    let base = declared_base(html, &base).unwrap_or(base);
    for (span, raw) in destinations(&markdown, false).into_iter().rev() {
        if url::Url::parse(&raw).is_ok() { continue; }
        if let Ok(url) = base.join(&raw) {
            if plain_web(&url) {
                let safe = url.as_str().replace('(', "%28").replace(')', "%29");
                markdown.replace_range(span, &safe);
            }
        }
    }
    markdown
}

/// A web address that names no user: the only kind a clip links to.
fn plain_web(url: &url::Url) -> bool {
    matches!(url.scheme(), "http" | "https") && url.username().is_empty() && url.password().is_none()
}

/// What the page itself says its relative addresses start from: the first
/// `<base href>` that gives a web address, read against the page's own. The
/// fetches that follow still pass the public-network checks.
fn declared_base(html: &str, page: &url::Url) -> Option<url::Url> {
    // Most pages have none; don't parse them a second time for nothing.
    if !html.as_bytes().windows(5).any(|tag| tag.eq_ignore_ascii_case(b"<base")) {
        return None;
    }
    dom_query::Document::from(html).select("base[href]").iter()
        .filter_map(|tag| page.join(tag.attr("href")?.trim()).ok())
        .find(plain_web)
}

/// Where each inline destination is written (without its angle brackets), with the address it stands
/// for: escapes and entities are part of the writing, not of the address. Only inline targets have a
/// destination in the event's own source span; shared reference definitions and literal examples stay untouched.
pub fn destinations(markdown: &str, pictures_only: bool) -> Vec<(std::ops::Range<usize>, String)> {
    use pulldown_cmark::{Event, LinkType::Inline, Parser, Tag};
    let mut spans = Vec::new();
    for (event, span) in Parser::new(markdown).into_offset_iter() {
        let dest = match event {
            Event::Start(Tag::Image { link_type: Inline, dest_url, .. }) => dest_url,
            Event::Start(Tag::Link { link_type: Inline, dest_url, .. }) if !pictures_only => dest_url,
            _ => continue,
        };
        if dest.is_empty() { continue; }
        for (pos, _) in markdown[span.clone()].rmatch_indices("](") {
            let rest = markdown[span.start + pos + 2..span.end].trim_start();
            let Some(written) = written(rest) else { continue };
            let start = span.end - rest.len() + written.start;
            let text = &markdown[start..start + written.len()];
            if text == dest.as_ref() || stands_for(text, &dest) {
                spans.push((start..start + written.len(), dest.into_string()));
                break;
            }
        }
    }
    spans.sort_unstable_by_key(|(span, _)| span.start);
    spans
}

/// The destination that `rest` starts with, as far as it is written.
fn written(rest: &str) -> Option<std::ops::Range<usize>> {
    let bytes = rest.as_bytes();
    let pointy = bytes.first() == Some(&b'<');
    let (mut at, mut depth) = (usize::from(pointy), 0);
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 1,
            b'>' if pointy => return Some(1..at),
            b'\n' | b'<' if pointy => return None,
            b'(' if !pointy => depth += 1,
            b')' if !pointy && depth == 0 => break,
            b')' if !pointy => depth -= 1,
            byte if !pointy && byte.is_ascii_whitespace() => break,
            _ => {}
        }
        at += 1;
    }
    (!pointy && at > 0).then(|| 0..at.min(bytes.len()))
}

fn stands_for(text: &str, address: &str) -> bool {
    use pulldown_cmark::{Event, Parser, Tag};
    Parser::new(&format!("[x](<{text}>)"))
        .any(|event| matches!(event, Event::Start(Tag::Link { dest_url, .. }) if dest_url.as_ref() == address))
}

/// Older clips wrote a picture as a link that stands alone in its paragraph, with the picture's file
/// name as its label, and the reader shows it as the picture. Each such link, whole, with its address.
pub fn picture_links(markdown: &str) -> Vec<(std::ops::Range<usize>, String)> {
    use pulldown_cmark::{Event, LinkType::Inline, Parser, Tag, TagEnd};
    let events: Vec<_> = Parser::new(markdown).into_offset_iter().collect();
    let mut found = Vec::new();
    for (at, pair) in events.windows(2).enumerate() {
        let [(Event::Start(Tag::Paragraph), _), (Event::Start(Tag::Link { link_type: Inline, dest_url, .. }), span)] = pair else { continue };
        let mut label = String::new();
        let mut rest = events[at + 2..].iter();
        let closed = loop {
            match rest.next() {
                Some((Event::Text(text), _)) => label.push_str(text),
                Some((Event::End(TagEnd::Link), _)) => break true,
                _ => break false,
            }
        };
        if !closed || !matches!(rest.next(), Some((Event::End(TagEnd::Paragraph), _))) { continue; }
        let Some(name) = picture_name(dest_url) else { continue };
        if label == name || label == crate::text::percent_decoded(name) {
            found.push((span.clone(), dest_url.to_string()));
        }
    }
    found
}

/// The file name of a web address that ends in a picture file.
fn picture_name(address: &str) -> Option<&str> {
    let lower = address.to_ascii_lowercase();
    if !lower.starts_with("https://") && !lower.starts_with("http://") { return None; }
    let name = address.split(['?', '#']).next()?.rsplit_once('/')?.1;
    let (stem, ext) = name.to_ascii_lowercase().rsplit_once('.').map(|(stem, ext)| (stem.len(), ext.to_owned()))?;
    (stem > 0 && matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "svg")).then_some(name)
}

fn convert_html(html: &str, whole_page: bool) -> String {
    if whole_page || !html.contains('<') {
        return crate::text::html_to_markdown(html);
    }
    let html = main_part(html);
    htmd::HtmlToMarkdown::builder()
        .skip_tags(vec![
            "script", "style", "iframe", "object", "noscript", "template", "form", "svg", "head",
            "nav", "footer", "aside", "button", "select", "canvas", "audio", "video", "dialog",
        ])
        .build()
        .convert(html)
        .map(|markdown| markdown.trim().to_owned() + "\n")
        .unwrap_or_else(|_| crate::home::project_reading_text(html).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn page(kind: &str, body: &[u8]) -> FetchedPage {
        FetchedPage { status: 200, body: body.into(), content_type: Some(kind.into()), final_url: "https://example.com/a".into() }
    }

    /// A destination is found as it is written and answered as the address it stands for.
    #[test]
    fn destinations_are_unescaped_and_older_picture_links_are_found() {
        let text = "![a](https://e.org/1*a\\(b\\)_c.png \"t\") [l](<https://e.org/x y?q=1&amp;w=2>) ![b](https://e.org/a_(1).png) `![c](https://e.org/c.png)`";
        let found = destinations(text, false);
        let written: Vec<_> = found.iter().map(|(span, _)| &text[span.clone()]).collect();
        let stands: Vec<_> = found.iter().map(|(_, address)| address.as_str()).collect();
        assert_eq!(written, ["https://e.org/1*a\\(b\\)_c.png", "https://e.org/x y?q=1&amp;w=2", "https://e.org/a_(1).png"]);
        assert_eq!(stands, ["https://e.org/1*a(b)_c.png", "https://e.org/x y?q=1&w=2", "https://e.org/a_(1).png"]);
        assert_eq!(destinations(text, true).len(), 2);
        let old = "  [1\\*Ab\\_C.png](https://miro.example/v2/fit:1400/1*Ab_C.png)\n\nImage: [Lab](https://lab.example/a.png)\n\n[a.png](https://lab.example/a.png) and text\n\n[b.txt](https://lab.example/b.txt)\n\n- [c.gif](https://lab.example/c.gif?x=1)";
        let links = picture_links(old);
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!((&old[links[0].0.clone()], links[0].1.as_str()), ("[1\\*Ab\\_C.png](https://miro.example/v2/fit:1400/1*Ab_C.png)", "https://miro.example/v2/fit:1400/1*Ab_C.png"));
    }

    #[test]
    fn review_redirect_base() {
        let mut input = page("text/html", br#"<a href="../details">more</a><img src="images/chart.png">"#);
        input.final_url = "https://example.org/news/article".into();
        for whole in [true, false] {
            let md = convert(&input, whole).unwrap().markdown;
            assert!(md.contains("https://example.org/news/images/chart.png"), "{md}");
            assert!(md.contains("https://example.org/details"), "{md}");
        }
    }

    /// Review 2, finding 7: links and pictures follow the page's own `<base>`.
    #[test]
    fn review_declared_base() {
        let html = |base: &str| format!(
            r#"<html><head><!-- <base href="/comment/"> --><base target="_blank">{base}<base href="/later/"></head>
            <body><a href="notes">more</a><img src="chart.png"><a href="https://example.net/x">full</a></body></html>"#);
        let saved = |base: &str, whole: bool| {
            let mut input = page("text/html", html(base).as_bytes());
            input.final_url = "https://example.org/posts/story".into();
            convert(&input, whole).unwrap().markdown
        };
        for whole in [true, false] {
            let md = saved("<BASE HREF='/media/'>", whole);
            assert!(md.contains("(https://example.org/media/chart.png)") && md.contains("(https://example.org/media/notes)"), "{md}");
            assert!(md.contains("(https://example.net/x)"), "{md}");
            let md = saved(r#"<base href="https://cdn.example.com/a/b">"#, whole);
            assert!(md.contains("(https://cdn.example.com/a/chart.png)"), "{md}");
            // A base that is no web address is passed over for the next one.
            for unusable in [r#"<base href="javascript:alert(1)">"#, r#"<base href="https://user:pass@example.com/">"#, r#"<base href="file:///C:/">"#] {
                let md = saved(unusable, whole);
                assert!(md.contains("(https://example.org/later/chart.png)"), "{md}");
            }
        }
        // A cached feed article has no base of its own.
        assert!(capture_markdown(r#"<img src="chart.png">"#, false, "https://example.org/posts/story").contains("(https://example.org/posts/chart.png)"));
    }

    #[test]
    fn the_article_is_kept_and_the_furniture_is_not() {
        let html = format!(
            "<html><head><title>A &amp; B</title></head><body><nav>Menu</nav><ARTICLE class=x><h1>Hi</h1><p>{}</p>\
             <script>bad()</script><article>inner</article></ARTICLE><footer>Foot</footer></body></html>", "word ".repeat(60));
        let input = page("text/html; charset=utf-8", html.as_bytes());
        let full = convert(&input, true).unwrap();
        assert!(full.markdown.contains("Menu") && full.markdown.contains("Foot"));
        assert!(!full.markdown.contains("bad()"));
        let saved = convert(&input, false).unwrap();
        assert_eq!(saved.title.as_deref(), Some("A & B"));
        assert!(saved.markdown.starts_with("# Hi") && saved.markdown.contains("inner"));
        for gone in ["Menu", "Foot", "bad()"] {
            assert!(!saved.markdown.contains(gone), "{gone}");
        }
    }

    #[test]
    fn broken_and_unusual_pages_do_not_panic() {
        for html in ["", "<", "<article", "<article>", "<article></", "<main/><main>عربي", "<articles><article x>é", "</article><article>"] {
            let _ = main_part(html);
            let _ = title(html);
        }
        assert!(convert(&page("application/pdf", b"%PDF"), false).is_err());
        assert!(convert(&page("text/html", b"<p> </p>"), false).is_err());
    }

    #[test]
    fn address_metadata_matches_captured_article() {
        let html = br##"<meta property="og:url" content="/previous"><meta name="author" content="Previous">
          <script type="application/ld+json">[
            {"@type":"Article","@id":"#article","author":"Stale"},
            {"@type":"Article","url":"/previous","author":"Previous","datePublished":"2020-01-01"},
            {"@type":"Article","mainEntityOfPage":{"@id":"/a"},"author":"Current"}
          ]</script><article><p>Current article text.</p></article>"##;
        let m = convert(&page("text/html", html), false).unwrap().metadata;
        assert_eq!(m.author.as_deref(), Some("Current"));
        assert!(m.published.is_none());
    }

    #[test]
    fn address_metadata_uses_article_before_fallbacks() {
        let html = r#"<html lang="ar" dir="rtl"><head>
            <script type="application/ld+json">{"@graph":[{"@type":"BlogPosting",
            "author":[{"name":"Mira"},{"name":"Lena"}],"datePublished":"2024-04-01T23:45:00-04:00"}]}</script>
            <meta name="author" content="Another"><meta property="og:site_name" content="Field Notes">
            </head><body><article>Text for a web page.</article></body></html>"#;
        let m = convert(&page("text/html", html.as_bytes()), false).unwrap().metadata;
        assert_eq!(m.author.as_deref(), Some("Mira, Lena"));
        assert_eq!(m.published.as_deref(), Some("2024-04-01"));
        assert_eq!(m.site.as_deref(), Some("Field Notes"));
        assert_eq!(m.lang.as_deref(), Some("ar"));
        assert_eq!(m.dir.as_deref(), Some("rtl"));
        assert!(PageMetadata::valid_payload(&serde_json::json!(m)));
        for invalid in [serde_json::json!({"published":"2999-01-01"}), serde_json::json!({"author":"admin"}),
            serde_json::json!({"site":"a".repeat(201)}),serde_json::json!({"dir":"auto"})] {
            assert!(!PageMetadata::valid_payload(&invalid));
        }
    }

    #[test]
    fn feed_metadata_retains_the_article_language_and_skips_addresses() {
        let m = PageMetadata::from_feed(&["admin".into(),"mail@example.org".into(),"Reem".into()],
            Some(0), Some("Al Madar"), Some(r#"<article lang="ar" dir="rtl">Text</article>"#));
        assert_eq!(m.author.as_deref(),Some("Reem"));
        assert_eq!(m.lang.as_deref(),Some("ar"));
        assert_eq!(m.dir.as_deref(),Some("rtl"));
    }

    #[test]
    fn older_arabic_pages_are_read_with_their_own_encoding() {
        let bytes = encoding_rs::WINDOWS_1256.encode("<meta charset=windows-1256><p>مرحبا بالعالم</p>").0.into_owned();
        assert!(convert(&page("text/html", &bytes), false).unwrap().markdown.contains("مرحبا بالعالم"));
        assert!(convert(&page("text/html; charset=windows-1256", &bytes), false).unwrap().markdown.contains("مرحبا"));
    }

    #[tokio::test]
    async fn private_addresses_are_refused_without_repeating_them() {
        let fetcher = crate::discovery::default_fetcher(MAX_PAGE_BYTES);
        for url in ["http://127.0.0.1:1/token", "http://localhost/token", "http://192.168.1.1/token", "http://[::1]/token",
            "http://169.254.169.254/token", "file:///C:/token", "https://user:token@example.com/"] {
            let error = read_page(&fetcher, url).await.unwrap_err().to_string();
            assert!(!error.contains("token"), "{error}");
        }
        let failing: Fetcher = Arc::new(|_| Box::pin(async {
            Ok(FetchedPage { status: 404, body: b"<p>x</p>".to_vec(), content_type: None, final_url: "https://example.com/".into() })
        }));
        assert!(read_page(&failing, "https://example.com/").await.unwrap_err().to_string().contains("404"));
    }
}
