//! Cleans a document made by a plugin.
//!
//! Everything is an allow-list: tags, attributes, attribute values, CSS at-rules
//! and CSS functions. What is not named here is dropped (HTML) or refused (CSS).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use ammonia::{Builder, UrlRelative};

/// Turns a picture reference (`picture:<reference>`) into an address the hub
/// serves itself. `None` leaves the picture out.
pub type PictureResolver = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

const TAGS: &[&str] = &[
    "a", "article", "b", "bdi", "blockquote", "br", "caption", "code", "dd", "del", "div", "dl",
    "dt", "em", "figcaption", "figure", "footer", "h1", "h2", "h3", "h4", "h5", "h6", "header",
    "hr", "i", "img", "ins", "kbd", "li", "mark", "nav", "ol", "p", "pre", "s", "section", "small",
    "span", "strong", "sub", "sup", "table", "tbody", "td", "tfoot", "th", "thead", "tr", "u", "ul",
];
/// Dropped together with what is inside them.
const DROPPED_WITH_CONTENT: &[&str] = &[
    "script", "style", "template", "noscript", "iframe", "object", "embed", "svg", "math", "title",
    "textarea", "select", "audio", "video", "canvas",
];
/// Links inside the document may only point at the start of a clip.
const ANCHOR: &str = "clip-";

/// Parsing time grows with the depth of the page, so depth is limited first.
const MAX_DEPTH: usize = 200;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("the document is nested too deeply")]
pub struct TooDeep;

/// Clean one piece of the document's HTML. The result is always balanced, so a
/// piece cannot reach into the ones around it.
pub fn clean_html(html: &str, pictures: PictureResolver) -> Result<String, TooDeep> {
    clean(html, pictures, false)
}

/// Feed images start as web addresses. Plugin documents still require picture: references.
pub fn clean_article(html: &str, pictures: PictureResolver) -> Result<String, TooDeep> {
    clean(html, pictures, true)
}

fn clean(html: &str, pictures: PictureResolver, article: bool) -> Result<String, TooDeep> {
    if is_too_deep(html) {
        return Err(TooDeep);
    }
    let mut attributes: HashMap<&str, HashSet<&str>> = HashMap::new();
    attributes.insert("a", HashSet::from(["href"]));
    attributes.insert("img", HashSet::from(["src", "alt"]));
    attributes.insert("ol", HashSet::from(["start"]));
    attributes.insert("td", HashSet::from(["colspan", "rowspan"]));
    attributes.insert("th", HashSet::from(["colspan", "rowspan"]));
    let cleaned = Builder::empty()
        .tags(TAGS.iter().copied().collect())
        .clean_content_tags(DROPPED_WITH_CONTENT.iter().copied().collect())
        .tag_attributes(attributes)
        .generic_attributes(HashSet::from(["class", "dir", "id", "lang"]))
        .url_schemes(HashSet::from(["http", "https", "picture"]))
        .url_relative(UrlRelative::PassThrough)
        .link_rel(None)
        .strip_comments(true)
        .attribute_filter(move |tag, name, value| {
            if article && (tag, name) == ("img", "src") {
                return pictures(value).map(Cow::Owned);
            }
            allowed(tag, name, value, &pictures)
        })
        .clean(html)
        .to_string();
    Ok(replace_empty_pictures(&cleaned))
}

/// A rough count of elements that are open at the same time. It can only count
/// too many (a `p` that closes itself), never too few.
fn is_too_deep(html: &str) -> bool {
    const NEVER_OPEN: &[&str] = &["br", "hr", "img", "wbr", "input", "meta", "link", "col", "area", "base", "embed", "source", "track", "param"];
    let mut open: HashMap<String, usize> = HashMap::new();
    let mut depth = 0;
    for tag in html.split('<').skip(1) {
        let (closing, tag) = tag.strip_prefix('/').map_or((false, tag), |tag| (true, tag));
        let name: String = tag.chars().take(24).take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        if name.is_empty() || NEVER_OPEN.contains(&name.as_str()) {
            continue;
        }
        let count = open.entry(name).or_default();
        if !closing {
            *count += 1;
            depth += 1;
        } else if *count > 0 {
            *count -= 1;
            depth -= 1;
        }
        if depth > MAX_DEPTH {
            return true;
        }
    }
    false
}

fn allowed<'v>(tag: &str, name: &str, value: &'v str, pictures: &PictureResolver) -> Option<Cow<'v, str>> {
    let short = |ok: fn(&u8) -> bool| {
        (!value.is_empty() && value.len() <= 64 && value.bytes().all(|b| ok(&b))).then_some(Cow::Borrowed(value))
    };
    match (tag, name) {
        ("a", "href") => link(value).map(Cow::Owned),
        ("img", "src") => pictures(value.strip_prefix("picture:")?).map(Cow::Owned),
        ("img", "alt") => Some(Cow::Owned(value.chars().take(500).collect())),
        (_, "dir") => matches!(value, "ltr" | "rtl" | "auto").then_some(Cow::Borrowed(value)),
        (_, "lang") => short(|b| b.is_ascii_alphanumeric() || *b == b'-'),
        (_, "class") => short(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b' ')),
        (_, "id") => is_anchor(value).then_some(Cow::Borrowed(value)),
        (_, "start" | "colspan" | "rowspan") => {
            value.parse::<u32>().is_ok_and(|n| n <= 9999).then_some(Cow::Borrowed(value))
        }
        _ => None,
    }
}

fn is_anchor(value: &str) -> bool {
    value.strip_prefix(ANCHOR).is_some_and(|n| !n.is_empty() && n.len() <= 6 && n.bytes().all(|b| b.is_ascii_digit()))
}

fn link(value: &str) -> Option<String> {
    if let Some(anchor) = value.strip_prefix('#') {
        return is_anchor(anchor).then(|| value.to_owned());
    }
    let url = ammonia::Url::parse(value).ok()?;
    let plain = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|host| !host.is_empty())
        && url.username().is_empty()
        && url.password().is_none();
    plain.then(|| url.to_string())
}

/// A picture that could not be used becomes its description.
fn replace_empty_pictures(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        // The end of this tag, not counting '>' inside attribute values.
        let mut quoted = false;
        let end = rest.bytes().position(|b| {
            quoted ^= b == b'"';
            b == b'>' && !quoted
        });
        let Some(end) = end else { break };
        let tag = &rest[..=end];
        if tag.starts_with("<img") && !tag.contains(" src=\"") {
            let alt = tag.split_once(" alt=\"").and_then(|(_, alt)| alt.split('"').next()).unwrap_or("");
            if !alt.trim().is_empty() {
                out.push_str("<span class=\"no-picture\">");
                out.push_str(&alt.replace('<', "&lt;").replace('>', "&gt;"));
                out.push_str("</span>");
            }
        } else {
            out.push_str(tag);
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Cleaned HTML for the preview inside the app, where a link has nowhere to go.
pub fn without_links(cleaned: &str) -> String {
    let mut out = String::with_capacity(cleaned.len());
    let mut rest = cleaned;
    while let Some(start) = rest.find("<a ") {
        out.push_str(&rest[..start]);
        out.push_str("<a>");
        let mut quoted = false;
        let end = rest[start..].bytes().position(|b| {
            quoted ^= b == b'"';
            b == b'>' && !quoted
        });
        let Some(end) = end else { return out };
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("the document's styling uses {0}, which is not allowed")]
pub struct StyleRefused(pub String);

const AT_RULES: &[&str] = &[
    "page", "media", "top-left", "top-center", "top-right", "bottom-left", "bottom-center", "bottom-right",
];
/// None of these can load anything.
const FUNCTIONS: &[&str] = &[
    "calc", "min", "max", "clamp", "var", "rgb", "rgba", "hsl", "hsla", "counter", "counters",
    "linear-gradient", "radial-gradient", "repeating-linear-gradient", "minmax", "repeat", "fit-content",
    "not", "is", "where", "nth-child", "nth-of-type", "lang", "dir",
    // Conditions such as `@media print and (...)`.
    "and", "or",
];

/// Check a stylesheet. It is refused as a whole, never repaired: a plugin author
/// should see the problem, and a repaired stylesheet is a guess.
pub fn check_style(css: &str) -> Result<(), StyleRefused> {
    let refuse = |what: &str| Err(StyleRefused(what.to_owned()));
    // Escapes can spell any forbidden word; comments can split one.
    for forbidden in ["\\", "/*", "<", "\0"] {
        if css.contains(forbidden) {
            return refuse(&format!("{forbidden:?}"));
        }
    }
    let name_ending_at = |end: usize| {
        let start = css[..end]
            .rfind(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_'))
            .map_or(0, |i| i + css[i..].chars().next().map_or(1, char::len_utf8));
        css[start..end].to_ascii_lowercase()
    };
    for (at, c) in css.char_indices() {
        if c == '(' {
            let name = name_ending_at(at);
            if !name.is_empty() && !FUNCTIONS.contains(&name.as_str()) {
                return refuse(&format!("{name}()"));
            }
        } else if c == '@' {
            let name: String = css[at + 1..].chars().take_while(|c| c.is_alphanumeric() || *c == '-').collect();
            if !AT_RULES.contains(&name.to_ascii_lowercase().as_str()) {
                return refuse(&format!("@{name}"));
            }
        }
    }
    Ok(())
}

/// Put cleaned pieces together as one page.
pub fn page(title: &str, style: &str, body: &str) -> String {
    let title = title.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{title}</title>\
         <style>{style}</style></head><body>{body}</body></html>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(html: &str) -> String {
        clean_html(html, Arc::new(|name| (name == "a.png").then(|| "https://document.invalid/pictures/0".into()))).unwrap()
    }

    #[test]
    fn active_content_is_removed() {
        for hostile in [
            "<script>alert(1)</script>",
            "<ScRiPt src=https://evil.example/x.js></sCrIpT>",
            "<svg><script>alert(1)</script><image href='https://evil.example/x'/></svg>",
            "<math><mtext><style><img src=x onerror=alert(1)></style></mtext></math>",
            "<iframe srcdoc='<script>alert(1)</script>'></iframe>",
            "<object data=file:///C:/Windows/win.ini></object><embed src=x>",
            "<link rel=stylesheet href=https://evil.example/x.css>",
            "<meta http-equiv=refresh content='0;url=https://evil.example'>",
            "<base href=https://evil.example/>",
            "<form action=https://evil.example><input name=q><button>go</button></form>",
            "<video src=https://evil.example/v poster=https://evil.example/p></video>",
            "<style>@import 'https://evil.example/x.css';</style>",
            "<img src=x onerror=alert(1)>",
            "<img src='https://evil.example/pixel.png' srcset='https://evil.example/2x 2x'>",
            "<img src='file:///C:/secret.png'><img src='data:image/svg+xml,<svg/>'><img src='//evil.example/x'>",
            "<img src='picture:missing.png'>",
            "<p style='background:url(https://evil.example/x)' onclick=alert(1)>",
            "<noscript><p title='</noscript><img src=x onerror=alert(1)>'></noscript>",
            "<!--><img src=x onerror=alert(1)>-->",
        ] {
            let out = clean(hostile).to_lowercase();
            for bad in ["script", "evil.example", "onerror", "onclick", "<img", "<svg", "<style", "file:", "url(", "srcset", "<iframe", "<form", "<link", "<meta", "<base"] {
                assert!(!out.contains(bad), "{hostile} -> {out}");
            }
        }
    }

    #[test]
    fn only_web_links_and_clip_anchors_survive() {
        assert_eq!(clean("<a href='#clip-12'>x</a>"), "<a href=\"#clip-12\">x</a>");
        assert_eq!(clean("<a href='https://example.com/a?b=1'>x</a>"), "<a href=\"https://example.com/a?b=1\">x</a>");
        for bad in [
            "javascript:alert(1)", " java\nscript:alert(1)", "file:///C:/x", "data:text/html,x", "vbscript:x",
            "/pictures/0", "clip.md", "#top", "#clip-", "#clip-1x", "//evil.example", "https://user:pass@example.com/",
            "picture:a.png", "ms-settings:privacy", "\\\\server\\share",
        ] {
            assert_eq!(clean(&format!("<a href='{bad}'>x</a>")), "<a>x</a>", "{bad}");
        }
    }

    #[test]
    fn pictures_come_from_the_hub_or_become_their_description() {
        assert_eq!(
            clean("<img src='picture:a.png' alt='A'>"),
            "<img src=\"https://document.invalid/pictures/0\" alt=\"A\">"
        );
        assert_eq!(clean("a<img src='picture:b.png' alt='B > &lt;b> \"q\"'>c").matches("<img").count(), 0);
        assert!(clean("<img src='picture:b.png' alt='Sea'>").contains("<span class=\"no-picture\">Sea</span>"));
        let tricky = clean("<img src='picture:b.png' alt='&lt;script>x&lt;/script>'>");
        assert!(!tricky.contains("<script"), "{tricky}");
    }

    #[test]
    fn a_piece_cannot_close_what_is_around_it() {
        assert_eq!(clean("</article></body><p>x"), "<p>x</p>");
        assert_eq!(clean("<section><p>x"), "<section><p>x</p></section>");
    }

    #[test]
    fn deep_nesting_is_refused_before_it_costs_time() {
        let nothing: PictureResolver = Arc::new(|_| None);
        for hostile in ["<blockquote>", "<b></i>", "<div></b></p>", "<DIV >", "<font>"] {
            assert_eq!(clean_html(&hostile.repeat(50_000), nothing.clone()), Err(TooDeep), "{hostile}");
        }
        let fine = "<ul><li>x</li></ul><p>y<br></p>".repeat(20_000);
        assert!(clean_html(&fine, nothing).is_ok());
    }

    #[test]
    fn direction_language_and_arabic_stay() {
        let html = "<h1 dir=\"rtl\" lang=\"ar\">ملفّاتك لك</h1>";
        assert_eq!(clean(html), html);
        assert_eq!(clean("<p dir='x' lang='a b' class='a\"b' id='x'>x</p>"), "<p>x</p>");
    }

    #[test]
    fn styles_that_could_load_or_hide_something_are_refused() {
        check_style("@page{size:A4;margin:22mm;@bottom-center{content:counter(page)}} @media print{p{color:#123}} .a:not(.b){width:calc(1px + 2px)}").unwrap();
        for bad in [
            "p{background:url(https://evil.example/x)}", "p{background:URL(x)}", "@import 'x';", "@IMPORT url(x);",
            "@font-face{src:local(x)}", "p{background:image-set('x' 1x)}", "p{content:attr(href)}", "p{width:expression(alert(1))}",
            "p{background:u\\72l(x)}", "p{background:u/**/rl(x)}", "</style><script>", "@namespace x;", "p{background:src('x')}",
        ] {
            assert!(check_style(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_preview_has_no_links() {
        let cleaned = clean("<p><a href='https://e.com/?q=\">\"' class='x'>a &lt;a href</a> <a href='#clip-1'>b</a></p>");
        assert_eq!(without_links(&cleaned), "<p><a>a &lt;a href</a> <a>b</a></p>");
    }

    #[test]
    fn the_title_cannot_leave_its_element() {
        assert!(page("</title><script>", "", "").contains("<title>&lt;/title&gt;&lt;script&gt;</title>"));
    }
}
