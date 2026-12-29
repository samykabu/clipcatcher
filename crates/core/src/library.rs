//! Reading queries for the Reader, Today and search screens, the read state of
//! clips, and the choices made in Settings. Lists return ids in a fixed order,
//! so a screen keeps its place while articles become read or new ones arrive.
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::text::{excerpt, highlight, is_rtl, snippet, Segment};
use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
pub enum Scope {
    All,
    /// Feeds with this category. Empty means feeds without one.
    Category(String),
    Feed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadFilter {
    All,
    Unread,
    Read,
}

impl ReadFilter {
    pub fn accepts(self, read: bool) -> bool {
        match self {
            Self::All => true,
            Self::Unread => !read,
            Self::Read => read,
        }
    }
}

/// What a card shows about one article.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArticleCard {
    pub id: String,
    pub subscription_id: String,
    pub title: String,
    pub url: String,
    pub excerpt: String,
    /// Unix seconds. The time it was fetched when the feed gives no date.
    pub published_at: i64,
    pub minutes: u32,
    pub read: bool,
    pub rtl: bool,
    pub picture: Option<String>,
    pub authors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArticleHit {
    pub id: String,
    pub subscription_id: String,
    pub title: Vec<Segment>,
    pub snippet: Vec<Segment>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub unread: u32,
    pub total: u32,
}

/// Choices made in Settings, kept with the app's data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Preferences {
    pub unread_only: bool,
    pub clips_unread_only: bool,
    pub pictures: bool,
    /// `system`, `light` or `dark`.
    pub theme: String,
    /// `cards` or `list`.
    pub clip_layout: String,
    pub oldest_first: bool,
    /// False until the first-run screen has been left.
    pub setup_done: bool,
    /// Folders behind the number keys, in order.
    pub filing: Vec<String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            unread_only: true,
            clips_unread_only: true,
            pictures: true,
            theme: "system".into(),
            clip_layout: "cards".into(),
            oldest_first: false,
            setup_done: false,
            filing: Vec::new(),
        }
    }
}

struct FullRow {
    card: ArticleCard,
    content: String,
}

pub struct Library {
    conn: Mutex<Connection>,
}

const COLUMNS: &str = "e.id, e.subscription_id, e.permalink, e.title, COALESCE(e.published_at, e.fetched_at),
     e.read, e.content, e.authors, e.image_url, s.feed_url";
const FEED_OF: &str = "feed_entries e JOIN subscriptions s ON s.id = e.subscription_id";

fn card(row: &Row<'_>) -> rusqlite::Result<FullRow> {
    let text = |at: usize| row.get::<_, Option<String>>(at).map(Option::unwrap_or_default);
    let content = text(6)?;
    let (url, title, feed_url) = (text(2)?, text(3)?, text(9)?);
    let words = crate::home::project_reading_text(&content);
    let title = excerpt(&crate::home::project_reading_text(&title), 400);
    let base = if url.starts_with("http") { &url } else { &feed_url };
    let picture = row.get::<_, Option<String>>(8)?.filter(|found| !found.trim().is_empty())
        .or_else(|| crate::discovery::first_picture(&content))
        .and_then(|found| absolute(base, &found));
    Ok(FullRow {
        card: ArticleCard {
            id: row.get(0)?,
            subscription_id: row.get(1)?,
            excerpt: excerpt(&words, 220),
            published_at: row.get(4)?,
            minutes: crate::home::estimate_minutes(Some(&words)).minutes,
            read: row.get::<_, i64>(5)? != 0,
            rtl: is_rtl(if title.is_empty() { &words } else { &title }),
            picture,
            authors: serde_json::from_str(&text(7)?).unwrap_or_default(),
            title,
            url,
        },
        content,
    })
}

fn absolute(base: &str, target: &str) -> Option<String> {
    let url = url::Url::parse(target.trim()).or_else(|_| url::Url::parse(base)?.join(target.trim())).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.into())
}

impl Library {
    /// Open after the subscription and feed stores, which own the other tables.
    pub fn open(db_path: &Path) -> Result<Self> {
        let conn = crate::storage::open(db_path)?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS app_preferences (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                value TEXT NOT NULL
             );",
        )?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    fn conn(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| Error::NotSupported("library storage is unavailable".into()))
    }

    pub fn preferences(&self) -> Result<Preferences> {
        let saved: Option<String> = self.conn()?
            .query_row("SELECT value FROM app_preferences WHERE id = 1", [], |row| row.get(0)).optional()?;
        Ok(saved.and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default())
    }

    pub fn save_preferences(&self, preferences: &Preferences) -> Result<()> {
        let json = serde_json::to_string(preferences).map_err(|e| Error::SerializeError(e.to_string()))?;
        self.conn()?.execute(
            "INSERT INTO app_preferences (id, value) VALUES (1, ?1) ON CONFLICT(id) DO UPDATE SET value = ?1", [json],
        )?;
        Ok(())
    }

    /// Unread and total articles per subscription. With `within`, only those ids count.
    pub fn counts(&self, within: Option<&BTreeSet<String>>) -> Result<HashMap<String, Counts>> {
        let conn = self.conn()?;
        let mut counts = HashMap::<String, Counts>::new();
        let mut query = conn.prepare("SELECT subscription_id, read, id FROM feed_entries")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            if let Some(within) = within {
                if !within.contains(row.get_ref(2)?.as_str().unwrap_or_default()) {
                    continue;
                }
            }
            let entry = counts.entry(row.get(0)?).or_default();
            entry.total += 1;
            entry.unread += u32::from(row.get::<_, i64>(1)? == 0);
        }
        Ok(counts)
    }

    /// Ids of the matching articles, newest first unless `oldest` is set.
    pub fn article_ids(
        &self, scope: &Scope, filter: ReadFilter, within: Option<&BTreeSet<String>>, oldest: bool,
    ) -> Result<Vec<String>> {
        let (condition, value) = match scope {
            Scope::All => ("?1 = ''", ""),
            Scope::Category(name) => ("trim(COALESCE(s.topic, '')) = ?1", name.trim()),
            Scope::Feed(id) => ("s.id = ?1", id.as_str()),
        };
        let direction = if oldest { "ASC" } else { "DESC" };
        let conn = self.conn()?;
        let mut query = conn.prepare(&format!(
            "SELECT e.id, e.read FROM {FEED_OF} WHERE {condition}
             ORDER BY COALESCE(e.published_at, e.fetched_at) {direction}, e.id ASC"))?;
        let rows = query.query_map([value], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0)))?;
        let mut ids = Vec::new();
        for row in rows {
            let (id, read) = row?;
            if filter.accepts(read) && within.is_none_or(|within| within.contains(&id)) {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    /// Cards for the given ids, in the same order. Missing ids are left out.
    pub fn article_cards(&self, ids: &[String]) -> Result<Vec<ArticleCard>> {
        let conn = self.conn()?;
        let mut query = conn.prepare(&format!("SELECT {COLUMNS} FROM {FEED_OF} WHERE e.id = ?1"))?;
        let mut cards = Vec::with_capacity(ids.len());
        for id in ids {
            cards.extend(query.query_row([id], card).optional()?.map(|row| row.card));
        }
        Ok(cards)
    }

    /// One article with its stored content.
    pub fn article(&self, id: &str) -> Result<Option<(ArticleCard, String)>> {
        Ok(self.conn()?.query_row(&format!("SELECT {COLUMNS} FROM {FEED_OF} WHERE e.id = ?1"), [id], card)
            .optional()?.map(|row| (row.card, row.content)))
    }

    /// Change the read state and return the ids that actually changed, so the
    /// same call with the opposite state undoes it.
    pub fn set_read(&self, ids: &[String], read: bool) -> Result<Vec<String>> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut changed = Vec::new();
        {
            let mut update = tx.prepare("UPDATE feed_entries SET read = ?2 WHERE id = ?1 AND read <> ?2")?;
            for id in ids {
                if update.execute(params![id, read as i64])? > 0 {
                    changed.push(id.clone());
                }
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Newest matching articles. Every term must appear in the title, feed name or text.
    pub fn search_articles(&self, terms: &[String], limit: usize) -> Result<Vec<ArticleHit>> {
        let conn = self.conn()?;
        let mut query = conn.prepare(&format!(
            "SELECT e.id, e.subscription_id, e.title, e.content, coalesce(nullif(trim(s.title),''),s.feed_url) FROM {FEED_OF}
             ORDER BY COALESCE(e.published_at, e.fetched_at) DESC, e.id ASC"))?;
        let mut rows = query.query([])?;
        let mut hits = Vec::new();
        while let Some(row) = rows.next()? {
            let raw = |at: usize| row.get_ref(at).ok().and_then(|value| value.as_str().ok()).unwrap_or_default();
            let title = crate::home::project_reading_text(raw(2));
            let body = crate::home::project_reading_text(raw(3));
            if !matches_all(terms, &[&title, &body, raw(4)]) {
                continue;
            }
            hits.push(ArticleHit {
                id: row.get(0)?,
                subscription_id: row.get(1)?,
                title: highlight(title.trim(), terms),
                snippet: snippet(&body, terms, 160),
            });
            if hits.len() == limit {
                break;
            }
        }
        Ok(hits)
    }

    /// Clips that have been opened, by id.
    pub fn read_clips(&self, vault_id: &str) -> Result<BTreeSet<String>> {
        let conn = self.conn()?;
        let mut query = conn.prepare("SELECT clip_id FROM home_clip_opens WHERE vault_id = ?1")?;
        let ids = query.query_map([vault_id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    pub fn set_clips_read(&self, vault_id: &str, ids: &[String], read: bool) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for id in ids {
            if read {
                crate::home_store::insert_clip_opened(&tx, vault_id, id)?;
            } else {
                tx.execute("DELETE FROM home_clip_opens WHERE vault_id = ?1 AND clip_id = ?2", [vault_id, id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Give every feed in one category another one. `None` leaves them without.
    pub fn rename_feed_category(&self, from: &str, to: Option<&str>) -> Result<usize> {
        let to = to.map(str::trim).filter(|name| !name.is_empty());
        Ok(self.conn()?.execute(
            "UPDATE subscriptions SET topic = ?2 WHERE trim(COALESCE(topic, '')) = ?1 AND ?1 <> ''",
            params![from.trim(), to],
        )?)
    }
}

/// True when every folded term appears in one of the texts.
pub fn matches_all(terms: &[String], texts: &[&str]) -> bool {
    if terms.is_empty() {
        return false;
    }
    let folded: Vec<String> = texts.iter().map(|text| crate::text::folded(text)).collect();
    terms.iter().all(|term| folded.iter().any(|text| text.contains(term.as_str())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AddSubscriptionInput, FeedStore, SubscriptionService};

    fn store() -> (tempfile::TempDir, Library, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let subs = SubscriptionService::open(&path).unwrap();
        let add = |url: &str, topic: Option<&str>| subs.add(&AddSubscriptionInput {
            feed_url: url.into(), title: None, topic: topic.map(Into::into), poll_interval_minutes: None,
        }).unwrap().id;
        let (a, b) = (add("https://a.example/feed", Some("Rust")), add("https://b.example/feed", None));
        FeedStore::open(&path).unwrap();
        let library = Library::open(&path).unwrap();
        let conn = library.conn().unwrap();
        for (id, sub, at, title, content) in [
            ("a1", &a, Some(30), "Borrowing &amp; <b>owning</b>", "<p>One <img src='/p.png'> text</p>"),
            ("a2", &a, Some(10), "Older", "needle here"),
            ("b1", &b, None, "ملفّاتك لك", "<p>نصّ قصير عن المُلاحظات</p>"),
        ] {
            conn.execute(
                "INSERT INTO feed_entries (id, subscription_id, entry_id, permalink, title, published_at, read, fetched_at, content, authors)
                 VALUES (?1, ?2, ?1, 'https://site.example/' || ?1, ?3, ?4, 0, 20, ?5, '[\"Sam\"]')",
                params![id, sub, title, at, content]).unwrap();
        }
        drop(conn);
        (dir, library, a, b)
    }

    fn ids(library: &Library, scope: Scope, filter: ReadFilter) -> Vec<String> {
        library.article_ids(&scope, filter, None, false).unwrap()
    }

    #[test]
    fn lists_follow_scope_filter_and_date() {
        let (_dir, library, a, _) = store();
        assert_eq!(ids(&library, Scope::All, ReadFilter::All), ["a1", "b1", "a2"]);
        assert_eq!(library.article_ids(&Scope::All, ReadFilter::All, None, true).unwrap(), ["a2", "b1", "a1"]);
        assert_eq!(ids(&library, Scope::Category("Rust".into()), ReadFilter::All), ["a1", "a2"]);
        assert_eq!(ids(&library, Scope::Category(String::new()), ReadFilter::All), ["b1"]);
        let all = ids(&library, Scope::Feed(a.clone()), ReadFilter::All);
        assert_eq!(library.set_read(&all[..1], true).unwrap(), ["a1"]);
        assert_eq!(ids(&library, Scope::All, ReadFilter::Unread), ["b1", "a2"]);
        assert_eq!(ids(&library, Scope::All, ReadFilter::Read), ["a1"]);
        // Only what changed comes back, so Undo restores exactly that.
        assert_eq!(library.set_read(&all, true).unwrap(), ["a2"]);
        library.set_read(&["a2".into()], false).unwrap();
        assert_eq!(library.counts(None).unwrap()[&a], Counts { unread: 1, total: 2 });
        let later = BTreeSet::from(["b1".to_string(), "gone".to_string()]);
        assert_eq!(library.article_ids(&Scope::All, ReadFilter::All, Some(&later), false).unwrap(), ["b1"]);
        assert_eq!(library.counts(Some(&later)).unwrap().len(), 1);
    }

    #[test]
    fn a_card_has_plain_text_and_an_absolute_picture() {
        let (_dir, library, ..) = store();
        let cards = library.article_cards(&["b1".into(), "missing".into(), "a1".into()]).unwrap();
        assert_eq!(cards.len(), 2);
        assert!(cards[0].rtl && !cards[1].rtl);
        assert_eq!((cards[0].published_at, cards[1].title.as_str()), (20, "Borrowing & owning"));
        assert_eq!(cards[1].picture.as_deref(), Some("https://site.example/p.png"));
        assert_eq!((cards[1].excerpt.as_str(), cards[1].authors[0].as_str()), ("One text", "Sam"));
        assert_eq!(library.article("a1").unwrap().unwrap().1, "<p>One <img src='/p.png'> text</p>");
    }

    #[test]
    fn search_reads_words_and_not_markup() {
        let (_dir, library, ..) = store();
        let found = |query: &str| -> Vec<String> {
            library.search_articles(&crate::text::terms(query), 10).unwrap().into_iter().map(|hit| hit.id).collect()
        };
        assert_eq!(found("NEEDLE"), ["a2"]);
        assert_eq!(found("ملفاتك ملاحظات"), ["b1"]);
        assert!(found("img").is_empty() && found("").is_empty() && found("needle absent").is_empty());
    }

    #[test]
    fn preferences_and_clip_reads_are_remembered() {
        let (dir, library, ..) = store();
        let defaults = library.preferences().unwrap();
        assert!(defaults.unread_only && defaults.clips_unread_only);
        library.save_preferences(&Preferences { unread_only: false, clips_unread_only: false, filing: vec!["A/B".into()], ..Default::default() }).unwrap();
        library.set_clips_read("v", &["c1".into(), "c2".into()], true).unwrap();
        library.set_clips_read("v", &["c2".into()], false).unwrap();
        let again = Library::open(&dir.path().join("db")).unwrap();
        let saved = again.preferences().unwrap();
        assert!(!saved.unread_only && !saved.clips_unread_only && saved.pictures && saved.filing == ["A/B"]);
        assert_eq!(again.read_clips("v").unwrap(), BTreeSet::from(["c1".to_string()]));
        assert!(again.read_clips("other").unwrap().is_empty());
        assert_eq!(again.rename_feed_category("Rust", Some("Systems")).unwrap(), 1);
        assert_eq!(again.rename_feed_category("", Some("X")).unwrap(), 0);
    }
}
