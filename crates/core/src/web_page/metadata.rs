use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
}

fn name(s: &str) -> Option<String> {
    if s.len() > 800 {
        return None;
    }
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = s.strip_prefix("By ").unwrap_or(&s);
    (s.chars().count() <= 200
        && s.chars().any(char::is_alphabetic)
        && !s.contains(['@', '/', '\\', '<', '>'])
        && !s.to_ascii_lowercase().starts_with("www.")
        && !(s.contains('.')
            && !s.contains(' ')
            && s.rsplit('.')
                .next()
                .is_some_and(|t| t.len() > 1 && t.bytes().all(|b| b.is_ascii_alphabetic())))
        && !matches!(
            s.to_ascii_lowercase().as_str(),
            "admin" | "unknown" | "administrator" | "anonymous" | "null"
        ))
    .then(|| s.into())
}
fn date(s: &str) -> Option<String> {
    let s = s.trim();
    if s.len() > 200 {
        return None;
    }
    let d = if s.len() == 10 {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?
    } else {
        let dt = DateTime::parse_from_rfc3339(s).ok()?;
        if dt > Utc::now() {
            return None;
        }
        dt.date_naive()
    };
    (d <= Utc::now().date_naive()).then(|| d.to_string())
}
fn language(s: &str) -> Option<String> {
    let mut parts = s.split('-');
    let first = parts.next()?;
    (s.len() <= 200
        && (2..=3).contains(&first.len())
        && first.bytes().all(|b| b.is_ascii_alphabetic())
        && parts
            .all(|p| (1..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric())))
    .then(|| s.into())
}

impl PageMetadata {
    pub fn valid_payload(p: &Value) -> bool {
        let valid = |key: &str, check: fn(&str) -> Option<String>| {
            p.get(key).is_none_or(|v| {
                v.as_str().is_some_and(|s| {
                    s.chars().count() <= 200
                        && !s.chars().any(char::is_control)
                        && check(s).is_some()
                })
            })
        };
        valid("author", name)
            && valid("site", name)
            && valid("lang", language)
            && p.get("published")
                .is_none_or(|v| v.as_str().is_some_and(|s| date(s).as_deref() == Some(s)))
            && p.get("dir").is_none_or(|v| v == "ltr" || v == "rtl")
    }
    pub fn from_feed(
        authors: &[String],
        at: Option<i64>,
        site: Option<&str>,
        body: Option<&str>,
    ) -> Self {
        Self::from_feed_at(authors, at, site, body, None)
    }

    pub fn from_feed_at(
        authors: &[String],
        at: Option<i64>,
        site: Option<&str>,
        body: Option<&str>,
        permalink: Option<&str>,
    ) -> Self {
        let mut m = body
            .filter(|s| s.contains('<'))
            .map(|html| Self::from_html(html, permalink))
            .unwrap_or_default();
        m.author = name(
            &authors
                .iter()
                .filter_map(|s| {
                    let display = s.strip_suffix('>').and_then(|s| s.rsplit_once(" <"))
                        .filter(|(_, email)| email.contains('@')).map_or(s.as_str(), |(n, _)| n);
                    name(display)
                })
                .collect::<Vec<_>>()
                .join(", "),
        )
        .or(m.author);
        m.published = at
            .and_then(|t| DateTime::from_timestamp(t, 0))
            .filter(|t| t <= &Utc::now())
            .map(|t| t.date_naive().to_string())
            .or(m.published);
        m.site = m.site.or_else(|| site.and_then(name));
        m
    }
    pub(super) fn from_html(html: &str, url: Option<&str>) -> Self {
        let doc = dom_query::Document::from(html);
        let page = url.and_then(|s| url::Url::parse(s).ok()).filter(super::plain_web);
        let base = page.as_ref().and_then(|url| super::declared_base(html, url));
        let normalize = |mut url: url::Url| {
            crate::vault::clip_tree::strip_tracking(&mut url);
            url
        };
        let current = page.clone().map(normalize);
        let matches = |raw: &str| {
            !raw.trim().is_empty() && base.as_ref().or(page.as_ref())
                .and_then(|base| base.join(raw).ok())
                .is_some_and(|other| Some(normalize(other)) == current)
        };
        let stale = doc.select("meta[property='og:url' i], meta[name='og:url' i]").iter()
            .any(|tag| !matches(&tag.attr("content").unwrap_or_default()))
            || doc.select("link[rel~='canonical' i][href]").iter()
                .any(|tag| !matches(&tag.attr("href").unwrap_or_default()));
        let mut articles = Vec::new();
        for script in doc.select("script[type='application/ld+json']").iter() {
            if let Ok(v) = serde_json::from_str::<Value>(&script.text()) {
                Self::articles(v, &mut articles);
            }
        }
        let mut m = Self::default();
        if let Some(article) = articles.iter().find(|article| {
            let mut identified = false;
            for key in ["url", "mainEntityOfPage", "@id"] {
                if let Some(value) = article.get(key) {
                    let address = value
                        .as_str()
                        .or_else(|| value["@id"].as_str())
                        .or_else(|| value["url"].as_str());
                    // A fragment alone resolves against every page, including the next article.
                    if address.is_some_and(|s| {
                        let s = s.trim_start();
                        s.starts_with('#') && !s.starts_with("#/") && !s.starts_with("#!")
                    }) {
                        continue;
                    }
                    identified = true;
                    if !address.is_some_and(matches) {
                        return false;
                    }
                }
            }
            identified || (!stale && articles.len() == 1)
        }) {
            m.article(article);
        }
        // Stale head data must not suppress the current story's own byline and date.
        doc.select("aside, footer, nav, [hidden]").remove();
        if stale {
            // Cached feed fragments can put page-level tags inside a body wrapper.
            doc.select("head, meta[name], meta[property]").remove();
        }
        let story = doc.select("article").first();
        let mut authors = Vec::new();
        for tag in doc.select("meta[content]").iter() {
            let Some(key) = tag.attr("name").or_else(|| tag.attr("property")) else {
                continue;
            };
            let s = tag.attr("content").unwrap_or_default();
            match key.to_ascii_lowercase().as_str() {
                "author" | "article:author" | "dc.creator" | "citation_author" => {
                    if let Some(author) = name(&s) {
                        if authors.len() < 100 && !authors.contains(&author) {
                            authors.push(author)
                        }
                    }
                }
                "article:published_time"
                | "citation_publication_date"
                | "citation_date"
                | "dc.date"
                | "dc.date.issued" => {
                    m.published = m.published.or_else(|| date(&s.replace('/', "-")))
                }
                "og:site_name" | "citation_journal_title" | "dc.publisher" => {
                    m.site = m.site.or_else(|| name(&s))
                }
                "dc.language" | "citation_language" | "og:locale" => {
                    m.lang = m.lang.or_else(|| language(&s.replace('_', "-")))
                }
                _ => (),
            }
        }
        m.author = m.author.or_else(|| name(&authors.join(", ")));
        let first = |selector: &str, parse: fn(&str) -> Option<String>| {
            let candidates = if stale && story.exists() {
                story.select(selector)
            } else {
                doc.select(selector)
            };
            candidates.iter().find_map(|el| {
                let value = el
                    .attr("content")
                    .or_else(|| el.attr("datetime"))
                    .unwrap_or_else(|| el.text());
                parse(value.trim())
            })
        };
        m.author = m
            .author
            .or_else(|| {
                first(
                    "[itemprop=author] [itemprop=name], meta[itemprop=author]",
                    name,
                )
            })
            .or_else(|| first("[itemprop=author]", name))
            .or_else(|| first("[rel~=author]", name))
            .or_else(|| first(".byline, .author", name));
        m.published = m
            .published
            .or_else(|| first("[itemprop=datePublished]", date))
            .or_else(|| first("time[datetime]:not([itemprop=dateModified])", date));
        m.site = m.site.or_else(|| {
            first(
                "[itemprop=publisher] [itemprop=name], meta[itemprop=publisher]",
                name,
            )
        });
        let root = doc.select("html");
        let article = doc.select("article, body > div[lang], body > div[dir]");
        m.lang = m
            .lang
            .or_else(|| first("[itemprop=inLanguage]", language))
            .or_else(|| {
                root.attr("lang")
                    .or_else(|| article.attr("lang"))
                    .and_then(|v| language(&v))
            });
        m.dir = m.dir.or_else(|| {
            root.attr("dir")
                .or_else(|| article.attr("dir"))
                .map(|v| v.to_ascii_lowercase())
                .filter(|v| matches!(v.as_str(), "ltr" | "rtl"))
        });
        m
    }
    fn articles(mut v: Value, out: &mut Vec<Value>) {
        if let Value::Array(items) = v {
            for item in items {
                Self::articles(item, out);
            }
            return;
        }
        if let Some(graph) = v.get_mut("@graph") {
            Self::articles(graph.take(), out);
        }
        if values(&v["@type"])
            .iter()
            .any(|t| matches!(t.as_str(), Some("Article" | "NewsArticle" | "BlogPosting")))
        {
            out.push(v);
        }
    }
    fn article(&mut self, v: &Value) {
        let label = |x: &Value| x["name"].as_str().or_else(|| x.as_str()).and_then(name);
        self.author = self.author.take().or_else(|| {
            name(
                &values(&v["author"])
                    .iter()
                    .filter_map(label)
                    .collect::<Vec<_>>()
                    .join(", "),
            )
        });
        self.published = self
            .published
            .take()
            .or_else(|| v["datePublished"].as_str().and_then(date));
        self.site = self.site.take().or_else(|| label(&v["publisher"]));
        self.dir = self.dir.take().or_else(|| {
            v["direction"]
                .as_str()
                .filter(|v| matches!(*v, "ltr" | "rtl"))
                .map(str::to_owned)
        });
        self.lang = self
            .lang
            .take()
            .or_else(|| v["inLanguage"].as_str().and_then(language));
    }
}

fn values(x: &Value) -> &[Value] {
    x.as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(x))
}

#[test]
fn bridge_final_article_identity() {
    let table: Value = serde_json::from_str(include_str!("../../../../packages/contracts/fixtures/article-identity.json")).unwrap();
    let mut wrong = vec![];
    for row in table["cases"].as_array().unwrap() {
        let html = format!("<head>{}</head><body>{}</body>", row["head"].as_str().unwrap(), table["body"].as_str().unwrap());
        let url = row["url"].as_str();
        let direct = PageMetadata::from_html(&html, url);
        let cached = PageMetadata::from_feed_at(&[], None, None, Some(&html), url);
        for (source, m) in [("direct", direct), ("cached", cached)] {
            if m.author.as_deref() != row["author"].as_str() || m.published.as_deref() != row["date"].as_str() {
                wrong.push((source, row["name"].clone()));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn bridge_final_wrapped_feed() {
    let html = r#"<div><meta property="og:url" content="/old"><meta name="author" content="Old">
        <meta property="article:published_time" content="2010-01-01">
        <article><span class="byline">By Current</span><time datetime="2022-01-01">Today</time></article>
        <article><span itemprop="author">Related</span></article></div>"#;
    let m = PageMetadata::from_feed_at(&[], None, None, Some(html), Some("https://example.com/new"));
    assert_eq!(m.author.as_deref(), Some("Current"));
    assert_eq!(m.published.as_deref(), Some("2022-01-01"));
}
