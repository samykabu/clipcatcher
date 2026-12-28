use super::*;
use chrono::{Datelike, Local};
use std::hash::{DefaultHasher, Hash, Hasher};

pub(super) fn window(
    r: &Value,
    query: &Value,
    ids: impl Iterator<Item = impl Hash>,
    total: usize,
    default: u64,
) -> Reply<(std::ops::Range<usize>, Value)> {
    let mut h = DefaultHasher::new();
    r["vaultId"].as_str().hash(&mut h);
    query.to_string().hash(&mut h);
    for id in ids {
        id.hash(&mut h)
    }
    let prefix = format!("{:x}-", h.finish());
    let offset = if r["cursor"].is_null() {
        0
    } else {
        r["cursor"]
            .as_str()
            .and_then(|v| v.strip_prefix(&prefix)?.parse::<usize>().ok())
            .filter(|n| *n < total)
            .ok_or_else(|| ClipError::new("stale_cursor", "Start from the first page."))?
    };
    let limit = r
        .get("limit")
        .map_or(Some(default), Value::as_u64)
        .filter(|n| (1..=200).contains(n))
        .ok_or_else(invalid)?;
    let end = (offset + limit as usize).min(total);
    Ok((
        offset..end,
        json!((end < total).then(|| format!("{prefix}{end}"))),
    ))
}
pub(super) struct Entry {
    pub id: String,
    pub feed: String,
    pub read: bool,
    pub at: i64,
}
impl Entry {
    fn group(&self, by: &str) -> String {
        if by == "feed" {
            return self.feed.clone();
        }
        if by != "date" {
            return String::new();
        }
        let now = Local::now().date_naive();
        let days = chrono::DateTime::from_timestamp(self.at, 0).map_or(99, |d| {
            (now - d.with_timezone(&Local).date_naive()).num_days()
        });
        let start = now.weekday().num_days_from_monday() as i64;
        if days <= 0 {
            "today"
        } else if days == 1 {
            "yesterday"
        } else if days <= start {
            "this_week"
        } else if days <= start + 7 {
            "last_week"
        } else {
            "earlier"
        }
        .into()
    }
}
pub(super) fn entries(s: &AppState, q: &Value) -> Reply<Vec<Entry>> {
    let scope = &q["scope"];
    let kind = scope["kind"].as_str().unwrap_or("all");
    let shelf = match kind {
        "later" => Shelf::Later,
        "starred" => Shelf::Starred,
        "all" | "feed" | "category" => Shelf::All,
        _ => return Err(invalid()),
    };
    let subset = shelf_ids(s, shelf)?;
    let category = if kind == "category" {
        Some(category_name(s, &scope["id"])?.unwrap_or_default())
    } else {
        None
    };
    let search = q["search"].as_str().unwrap_or_default();
    let terms = text::terms(search);
    let hits = if terms.is_empty() {
        None
    } else {
        Some(
            s.library
                .store
                .search_articles(&terms, usize::MAX)
                .map_err(failure)?
                .into_iter()
                .map(|x| x.id)
                .collect::<BTreeSet<_>>(),
        )
    };
    let db = db(s)?;
    let order = if q["sort"] == "old" { "ASC" } else { "DESC" };
    let mut stmt=db.prepare(&format!("SELECT e.id,e.subscription_id,e.read,coalesce(e.published_at,e.fetched_at) FROM feed_entries e JOIN subscriptions s ON s.id=e.subscription_id WHERE (?1 IS NULL OR s.id=?1) AND (?2 IS NULL OR trim(coalesce(s.topic,''))=?2) ORDER BY 4 {order}, e.id")).map_err(failure)?;
    let feed = if kind == "feed" {
        Some(key(scope, "id")?)
    } else {
        None
    };
    let data = stmt
        .query_map(params![feed, category], |row| {
            Ok(Entry {
                id: row.get(0)?,
                feed: row.get(1)?,
                read: row.get(2)?,
                at: row.get(3)?,
            })
        })
        .map_err(failure)?;
    let mut result = vec![];
    for item in data {
        let e = item.map_err(failure)?;
        if subset.as_ref().is_some_and(|ids| !ids.contains(&e.id))
            || hits.as_ref().is_some_and(|ids| !ids.contains(&e.id))
            || q["group"]["by"]
                .as_str()
                .is_some_and(|by| q["group"]["key"] != e.group(by))
        {
            continue;
        }
        result.push(e);
    }
    Ok(result)
}
pub(super) fn titles(s: &AppState) -> Reply<HashMap<String, String>> {
    Ok(s.subscriptions
        .lock()
        .map_err(failure)?
        .list()
        .map_err(failure)?
        .into_iter()
        .map(|sub| (sub.id, sub.title.unwrap_or(sub.feed_url)))
        .collect())
}
pub(super) fn cards(s: &AppState, ids: &[String]) -> Reply<Vec<Value>> {
    let titles = titles(s)?;
    let later = shelf_ids(s, Shelf::Later)?.unwrap_or_default();
    let starred = shelf_ids(s, Shelf::Starred)?.unwrap_or_default();
    let rows = s.library.rows(&*s.vault.lock().map_err(failure)?)?;
    let mut copies: HashMap<&str, Vec<&str>> = HashMap::new();
    for row in rows.iter().filter(|x| !x.url.is_empty()) {
        copies.entry(&row.url).or_default().push(&row.id)
    }
    Ok(s.library
        .store
        .article_cards(ids)
        .map_err(failure)?
        .into_iter()
        .map(|card| {
            let mut v = json!(card);
            v["feedId"] = json!(card.subscription_id);
            v["feedTitle"] = json!(titles
                .get(&card.subscription_id)
                .unwrap_or(&card.subscription_id));
            v["later"] = json!(later.contains(&card.id));
            v["starred"] = json!(starred.contains(&card.id));
            v["clipIds"] = json!(copies.get(card.url.as_str()).cloned().unwrap_or_default());
            v["picture"] = picture_url(card.picture.as_deref());
            v
        })
        .collect())
}
fn page_articles(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    let q = &r["query"];
    let mut rows = entries(s, q)?;
    let all = rows.len();
    let read = rows.iter().filter(|e| e.read).count();
    rows.retain(|e| match q["status"].as_str() {
        Some("read") => e.read,
        Some("unread") => !e.read,
        _ => true,
    });
    if cmd == "articles_groups" {
        let by = key(r, "by")?;
        if by == "none" {
            return Ok(json!([]));
        }
        let titles = titles(s)?;
        let mut groups = BTreeMap::new();
        let mut order = vec![];
        for e in rows {
            let k = e.group(by);
            let count = groups.entry(k.clone()).or_insert_with(|| {
                order.push(k);
                (0, 0)
            });
            count.0 += 1;
            count.1 += usize::from(!e.read)
        }
        return Ok(Value::Array(order.iter().map(|k|json!({"key":k,"name":titles.get(k).unwrap_or(k),"articles":groups[k].0,"unread":groups[k].1})).collect()));
    }
    let (range, next) = window(r, q, rows.iter().map(|x| &x.id), rows.len(), 30)?;
    let ids: Vec<_> = rows[range].iter().map(|e| e.id.clone()).collect();
    Ok(
        json!({"items":cards(s,&ids)?,"total":rows.len(),"nextCursor":next,"counts":{"all":all,"read":read,"unread":all-read}}),
    )
}

pub(super) fn articles(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    let store = &s.library.store;
    match cmd {
        "articles_page" | "articles_groups" => page_articles(s, cmd, r),
        "articles_mark" => Ok(
            json!({"changed":store.set_read(&strings(r,"ids")?,boolean(r,"read")?).map_err(failure)?}),
        ),
        "articles_mark_all" => {
            let before = chrono::Utc::now().timestamp()
                - match r["olderThan"].as_str() {
                    Some("day") => 86400,
                    Some("week") => 604800,
                    None => 0,
                    _ => return Err(invalid()),
                };
            let ids: Vec<_> = entries(s, r)?
                .into_iter()
                .filter(|e| !e.read && (r["olderThan"].is_null() || e.at < before))
                .map(|e| e.id)
                .collect();
            let changed = store.set_read(&ids, true).map_err(failure)?;
            let undo = if changed.is_empty() {
                Value::Null
            } else {
                token(r, "articles_mark_undo", json!(changed))?
            };
            Ok(json!({"changed":changed.len(),"undo":undo}))
        }
        "articles_mark_undo" => restore_token(r, cmd, |value| {
            let ids: Vec<String> = serde_json::from_value(value.clone()).map_err(failure)?;
            Ok(json!({"changed":store.set_read(&ids,false).map_err(failure)?.len()}))
        }),
        "article_flag" => {
            let id = key(r, "id")?.to_owned();
            if store.article(&id).map_err(failure)?.is_none() {
                return Err(missing());
            }
            let on = boolean(r, "on")?;
            match key(r, "flag")? {
                "later" => crate::update_bookmark(
                    &s.feed.db_path.with_file_name("read-later.json"),
                    id,
                    on,
                )
                .map_err(failure)?,
                "starred" => {
                    crate::update_favorite(
                        &s.feed.db_path.with_file_name("favorites.json"),
                        crate::FavoriteKind::Article,
                        id,
                        on,
                    )
                    .map_err(failure)?;
                }
                _ => return Err(invalid()),
            }
            Ok(Value::Null)
        }
        "article_get" => {
            let id = key(r, "id")?.to_string();
            let (card, content) = store.article(&id).map_err(failure)?.ok_or_else(missing)?;
            let base = url::Url::parse(&card.url).ok();
            let content = clipperfeed_pdf_output::sanitize::clean_article(&content, Arc::new(move |src| {
                let url = url::Url::parse(src).ok().or_else(|| base.as_ref()?.join(src).ok())?;
                if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
                    return None;
                }
                picture_url(Some(url.as_str())).as_str().map(str::to_owned)
            })).ok().filter(|html| !html.trim().is_empty());
            let filing = article_filing_now(s, &id)?;
            let sub = s
                .subscriptions
                .lock()
                .map_err(failure)?
                .get(&card.subscription_id)
                .map_err(failure)?
                .ok_or_else(missing)?;
            let categories = category_names(s)?;
            if r["markRead"] == true {
                store
                    .set_read(std::slice::from_ref(&id), true)
                    .map_err(failure)?;
            }
            Ok(
                json!({"card":cards(s,&[id])?.pop().ok_or_else(missing)?,"content":content,"categoryId":sub.topic.and_then(|v|categories.get(&v).cloned()),"filing":{"targets":filing.targets,"suggested":filing.suggested,"alike":filing.copies.len()}}),
            )
        }
        "article_clip_undo" => restore_token(r, cmd, |value| {
            if let Some(id) = value["waiting"].as_str() {
                crate::inbox::article_undo(s, id)?;
            } else {
                unfile(s, value.as_str().ok_or_else(invalid)?.into())?;
            }
            Ok(Value::Null)
        }),
        "article_clip" => {
            let prefs = settings(s)?;
            let folder = r["folder"]
                .as_str()
                .or_else(|| prefs["defaultFolder"].as_str())
                .unwrap_or_default();
            let copy = file_article_to(s, key(r, "id")?, folder, true)?;
            let waiting = copy.relative_path.is_empty();
            let undo = if waiting { json!({"waiting":copy.clip_id}) } else { json!(copy.clip_id) };
            Ok(
                json!({"waiting":waiting,"clipId":copy.clip_id,"title":copy.title,"folder":copy.folder.unwrap_or_default(),"relativePath":copy.relative_path,"undo":token(r,"article_clip_undo",undo)?}),
            )
        }
        _ => Err(invalid()),
    }
}
pub(super) fn feeds(s: &AppState) -> Reply<Vec<Value>> {
    let counts = s.library.store.counts(None).map_err(failure)?;
    let categories = category_names(s)?;
    let prefs: HashMap<_, _> = list(s, "feed")?
        .into_iter()
        .map(|v| {
            (
                v["id"].as_str().unwrap_or_default().to_owned(),
                v["suggestFirst"] == true,
            )
        })
        .collect();
    let subs = s
        .subscriptions
        .lock()
        .map_err(failure)?
        .list()
        .map_err(failure)?;
    let feeds = s.feeds.lock().map_err(failure)?;
    subs.into_iter().map(|sub|{
 let view=crate::subscription_view(&sub,&feeds).map_err(failure)?;
 let count=counts.get(&sub.id).copied().unwrap_or_default();
 let title=sub.title.as_ref().unwrap_or(&sub.feed_url);
 let site=url::Url::parse(&sub.feed_url).ok().and_then(|u|u.host_str().map(String::from)).unwrap_or_default();
 Ok(json!({"id":sub.id,"url":sub.feed_url,"title":title,"site":site,"categoryId":sub.topic.as_ref().and_then(|n|categories.get(n)),"everyMinutes":sub.poll_interval_minutes,"suggestFirst":prefs.get(&sub.id).copied().unwrap_or_default(),"enabled":sub.enabled,"rtl":text::is_rtl(title),"unread":count.unread,"total":count.total,"lastCheckedAt":sub.last_fetched_at,"retryAfter":view.retry_after,"problem":sub.error.map(|_|json!({"kind":"unreachable"}))}))
 }).collect()
}
pub(crate) fn counts(s: &AppState) -> Reply<Value> {
    let feeds = feeds(s)?;
    let count = |shelf| -> Reply<u64> {
        Ok(s.library
            .store
            .counts(shelf_ids(s, shelf)?.as_ref())
            .map_err(failure)?
            .values()
            .map(|x| x.total as u64)
            .sum())
    };
    Ok(
        json!({"unread":feeds.iter().filter_map(|x|x["unread"].as_u64()).sum::<u64>(),"later":count(Shelf::Later)?,"starred":count(Shelf::Starred)?,"failing":feeds.iter().filter(|x|!x["problem"].is_null()).count(),"lastCheckedAt":feeds.iter().filter_map(|x|x["lastCheckedAt"].as_i64()).max(),"checking":output::checking(),"paused":null}),
    )
}

pub(super) fn subscriptions(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    match cmd {
        "feeds_list" => return Ok(json!(feeds(s)?)),
        "feeds_counts" => return counts(s),
        "feed_unfollow" => {
            let id = key(r, "id")?;
            let subs = s.subscriptions.lock().map_err(failure)?;
            if subs.get(id).map_err(failure)?.is_none() {
                return Err(missing());
            }
            let undo = snapshot::save(s, r, "feed_unfollow_undo", Some(id), false)?;
            subs.remove(id).map_err(failure)?;
            return Ok(json!({"undo":undo}));
        }
        "feed_unfollow_undo" => {
            let id = snapshot::restore(r, cmd)?;
            return feeds(s)?
                .into_iter()
                .find(|v| v["id"] == id)
                .ok_or_else(missing);
        }
        _ => {}
    }
    let change = if cmd == "feed_change" {
        &r["change"]
    } else {
        r
    };
    let _category = change.get("categoryId")
        .map(|_| s.library.settings.lock()).transpose().map_err(failure)?;
    let topic = category_name(s, &change["categoryId"])?;
    let title = change["title"].as_str().map(String::from);
    let poll_interval_minutes = change["everyMinutes"].as_i64();
    let enabled = change["enabled"].as_bool();
    let id = {
        let subs = s.subscriptions.lock().map_err(failure)?;
        if cmd == "feed_change" {
            let id = key(r, "id")?;
            if subs.get(id).map_err(failure)?.is_none() {
                return Err(missing());
            }
            if let Some(url) = change["url"].as_str() {
                subs.change_url(id, url).map_err(|_| conflict())?
            }
            subs.update(
                id,
                &clipperfeed_core::UpdateSubscription {
                    title: title.map(Some),
                    topic: None,
                    poll_interval_minutes,
                    enabled,
                },
            )
            .map_err(|_| invalid())?;
            id.to_owned()
        } else {
            let url = key(change, "url")?;
            let normalized =
                clipperfeed_core::subscriptions::normalize_feed_url(url).map_err(|_| invalid())?;
            if subs
                .get_by_normalized_url(&normalized)
                .map_err(failure)?
                .is_some()
            {
                return Err(ClipError::new(
                    "already_exists",
                    "Already following this feed.",
                ));
            }
            let sub = subs
                .add(&clipperfeed_core::AddSubscriptionInput {
                    feed_url: url.into(),
                    title,
                    topic: topic.clone(),
                    poll_interval_minutes,
                })
                .map_err(|_| invalid())?;
            if enabled == Some(false) {
                subs.update(
                    &sub.id,
                    &clipperfeed_core::UpdateSubscription {
                        title: None,
                        topic: None,
                        poll_interval_minutes: None,
                        enabled,
                    },
                )
                .map_err(failure)?;
            }
            sub.id
        }
    };
    if change.get("categoryId").is_some() {
        set_feed_category(s, &id, topic.as_deref())?
    }
    if let Some(first) = change["suggestFirst"].as_bool() {
        put(s, "feed", json!({"id":id,"suggestFirst":first}))?;
    }
    feeds(s)?
        .into_iter()
        .find(|x| x["id"] == id)
        .ok_or_else(missing)
}
pub(super) fn opml(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    let path = Path::new(key(r, "path")?);
    if !path.is_absolute() {
        return Err(invalid());
    }
    let subs = s.subscriptions.lock().map_err(failure)?;
    if cmd == "opml_export" {
        let feeds = subs.list().map_err(failure)?;
        let xml = clipperfeed_core::opml::write(&feeds).map_err(failure)?;
        write_new(s, path, xml.as_bytes())?;
        return Ok(json!({"feeds":feeds.len()}));
    }
    use std::io::Read;
    let mut buf = vec![];
    std::fs::File::open(path)
        .map_err(failure)?
        .take(MAX_OPML_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(failure)?;
    if buf.len() as u64 > MAX_OPML_BYTES {
        return Err(invalid());
    }
    let selected = r.get("urls").map(|_| strings(r, "urls")).transpose()?;
    let mut seen: BTreeSet<_> = subs
        .list()
        .map_err(failure)?
        .into_iter()
        .map(|x| x.normalized_url)
        .collect();
    let mut rows = vec![];
    let mut fresh = 0;
    let mut refused = 0;
    for f in clipperfeed_core::opml::parse(&String::from_utf8_lossy(&buf)).map_err(|_| invalid())? {
        if selected.as_ref().is_some_and(|sel| !sel.contains(&f.url)) {
            continue;
        }
        let Ok(url) = clipperfeed_core::subscriptions::normalize_feed_url(&f.url) else {
            refused += 1;
            continue;
        };
        let new = seen.insert(url);
        if new
            && cmd == "opml_import"
            && subs
                .add(&clipperfeed_core::AddSubscriptionInput {
                    feed_url: f.url.clone(),
                    title: f.title.clone(),
                    topic: f.category.clone(),
                    poll_interval_minutes: Some(60),
                })
                .is_err()
        {
            refused += 1;
            continue;
        }
        fresh += usize::from(new);
        rows.push(json!({"url":f.url,"title":f.title,"category":f.category,"fresh":new}))
    }
    if cmd == "opml_preview" {
        Ok(json!({"found":rows.len()+refused,"fresh":fresh,"refused":refused,"feeds":rows}))
    } else {
        Ok(json!({"added":fresh,"existing":rows.len()-fresh,"refused":refused}))
    }
}
