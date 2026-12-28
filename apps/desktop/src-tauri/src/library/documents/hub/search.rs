use super::*;
fn parse(input: &str) -> (Vec<Value>, Vec<String>) {
    let mut words = vec![];
    let mut terms = vec![];
    let mut quoted = false;
    let mut part = String::new();
    let mut phrase = false;
    for ch in input.chars().chain([' ']) {
        if ch == '"' {
            quoted = !quoted;
            phrase = true;
            continue;
        }
        if !ch.is_whitespace() || quoted {
            part.push(ch);
            continue;
        }
        if part.is_empty() {
            continue;
        }
        let (k, v) = part.split_once(':').unwrap_or(("", &part));
        let valid = match k {
            "tag" | "folder" | "feed" => !v.is_empty(),
            "is" => matches!(v, "read" | "unread" | "starred"),
            "in" => matches!(v, "clips" | "articles"),
            _ => {
                if phrase {
                    words.push(json!({"key":"phrase","value":part,"valid":true}))
                }
                terms.push(text::folded(&part));
                part.clear();
                phrase = false;
                continue;
            }
        };
        words.push(json!({"key":k,"value":v,"valid":valid}));
        part.clear();
        phrase = false;
    }
    if !part.is_empty() {
        words.push(json!({"key":"phrase","value":part,"valid":false}))
    }
    (words, terms)
}
// Project HTML only when its source changes. The cache stays in the same
// (possibly encrypted) database and follows removals and undo transactionally.
pub(crate) fn index_articles(tx: &Connection) -> Reply<()> {
    let ready: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='article_pending')", [], |r| r.get(0)).map_err(failure)?;
    if !ready {
        tx.execute_batch("CREATE TABLE IF NOT EXISTS article_terms(id TEXT PRIMARY KEY, words TEXT NOT NULL);
        CREATE TABLE article_pending(id TEXT PRIMARY KEY);
        INSERT INTO article_pending SELECT id FROM feed_entries;
        CREATE TRIGGER article_terms_insert AFTER INSERT ON feed_entries BEGIN
            INSERT OR IGNORE INTO article_pending VALUES(NEW.id);
        END;
        CREATE TRIGGER IF NOT EXISTS article_terms_delete AFTER DELETE ON feed_entries BEGIN
            DELETE FROM article_terms WHERE id=OLD.id;
        END;
        CREATE TRIGGER article_terms_changed AFTER UPDATE OF title,content ON feed_entries
        WHEN OLD.title IS NOT NEW.title OR OLD.content IS NOT NEW.content BEGIN
            INSERT OR IGNORE INTO article_pending VALUES(NEW.id);
        END;").map_err(failure)?;
    }
    if tx.query_row("SELECT EXISTS(SELECT 1 FROM article_pending)", [], |r| r.get::<_,bool>(0)).map_err(failure)? {
        let mut missing = tx.prepare("SELECT id,title,content FROM feed_entries WHERE id IN (SELECT id FROM article_pending)").map_err(failure)?;
        let mut insert = tx.prepare("INSERT OR REPLACE INTO article_terms VALUES(?,?)").map_err(failure)?;
        let mut rows = missing.query([]).map_err(failure)?;
        while let Some(row) = rows.next().map_err(failure)? {
            let project = |i:usize| {
                let raw = row.get_ref(i).ok().and_then(|v| v.as_str().ok()).unwrap_or_default();
                text::folded(&clipperfeed_core::home::project_reading_text(raw))
            };
            insert.execute(params![row.get::<_,String>(0).map_err(failure)?, format!("{}\n{}", project(1), project(2))]).map_err(failure)?;
        }
        tx.execute("DELETE FROM article_pending", []).map_err(failure)?;
    }
    Ok(())
}

fn article_matches(s: &AppState, terms: &[String]) -> Reply<Vec<reader::Entry>> {
    if terms.is_empty() {
        return reader::entries(s, &json!({}));
    }
    let db = s.library.search_db.lock().map_err(failure)?;
    let tx = index_transaction(&db).map_err(failure)?;
    index_articles(&tx)?;
    tx.commit().map_err(failure)?;
    let mut stmt = db.prepare("SELECT e.id,e.subscription_id,e.read,coalesce(e.published_at,e.fetched_at),t.words
        FROM article_terms t CROSS JOIN feed_entries e ON e.id=t.id JOIN subscriptions s ON s.id=e.subscription_id
        WHERE instr(t.words,?2) AND (?1=?2 OR instr(t.words,?1)) ORDER BY 4 DESC,e.id").map_err(failure)?;
    let mut rows = stmt.query([&terms[0], terms.last().unwrap()]).map_err(failure)?;
    let mut matches = vec![];
    while let Some(row) = rows.next().map_err(failure)? {
        let words = row.get_ref(4).map_err(failure)?.as_str().map_err(failure)?;
        if terms.len() <= 2 || terms[1..terms.len()-1].iter().all(|t| words.contains(t)) {
            matches.push(reader::Entry {
                id:row.get(0).map_err(failure)?, feed:row.get(1).map_err(failure)?,
                read:row.get(2).map_err(failure)?, at:row.get(3).map_err(failure)?,
            });
        }
    }
    Ok(matches)
}

fn search_rows(s: &AppState) -> Reply<(Rows, String)> {
    {
        let mut cache = s.library.searchable.lock().map_err(failure)?;
        if let Some((rows, id, checked)) = cache.as_mut() {
            if checked.elapsed() >= INDEX_AGE {
                *checked = Instant::now();
                let state = s.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    if let Ok(vault) = state.vault.lock() {
                        if !state.feed.stop.is_cancelled() && state.library.rows(&vault).is_err() {
                            state.library.vault_changed();
                        }
                    }
                });
            }
            return Ok((rows.clone(), id.clone()));
        }
    }
    let vault = s.vault.lock().map_err(failure)?;
    let id = vault.read_vault_id().map_err(|e| vault_failure(&vault, e))?;
    let rows = s.library.rows(&vault)?;
    *s.library.searchable.lock().map_err(failure)? = Some((rows.clone(), id.clone(), Instant::now()));
    Ok((rows, id))
}

fn search(s: &AppState, r: &Value) -> Reply<Value> {
    let (words, terms) = parse(r["text"].as_str().unwrap_or_default());
    let filters: Vec<_> = words
        .iter()
        .filter(|v| v["valid"] == true)
        .map(|w| {
            (
                w["key"].as_str().unwrap(),
                text::folded(w["value"].as_str().unwrap()),
            )
        })
        .collect();
    let scope = r["scope"].as_str().unwrap_or("everything");
    let (rows, vault_id) = search_rows(s)?;
    let read = s.library.store.read_clips(&vault_id).map_err(storage)?;
    let mut hits = vec![];
    let check = |article: bool, seen: bool, place: &str, tags: &[String], star: bool| {
        filters.iter().all(|(k, v)| match *k {
            "tag" => !article && tags.iter().any(|t| text::folded(t) == *v),
            "folder" => !article && within(&text::folded(place), v),
            "feed" => article && text::folded(place).contains(v),
            "is" => match v.as_str() {
                "starred" => star,
                "read" => seen,
                _ => !seen,
            },
            "in" => article == (v == "articles"),
            _ => true,
        })
    };
    if scope != "articles" {
        let candidates = s.library.indexed_search(&terms.join(" "))?;
        for x in rows.iter() {
            let Some(folder) = &x.folder else { continue };
            if candidates.as_ref().is_some_and(|ids| !ids.contains(&x.id)) {
                continue;
            }
            if check(false, read.contains(&x.id), folder, &x.tags, false)
                && (terms.is_empty() || (candidates.is_some() && !terms.iter().any(|t| t.contains(' '))) || {
                    let body = x.terms();
                    terms.iter().all(|term| body.contains(term))
                })
            {
                hits.push((x.id.clone(), Some(x)))
            }
        }
    }
    let clips = hits.len();
    let titles = reader::titles(s)?;
    if scope != "clips" {
        let stars = if filters.iter().any(|(k,v)| *k == "is" && v == "starred") {
            shelf_ids(s, Shelf::Starred)?.unwrap_or_default()
        } else { BTreeSet::new() };
        for x in article_matches(s, &terms)? {
            if check(
                    true,
                    x.read,
                    titles.get(&x.feed).unwrap_or(&x.feed),
                    &[],
                    stars.contains(&x.id),
                )
            {
                hits.push((x.id, None))
            }
        }
    }
    let (range, next) = reader::window(
        r,
        &json!([r["text"], scope]),
        hits.iter().map(|h| &h.0),
        hits.len(),
        20,
    )?;
    let mut items = vec![];
    for (id, row) in &hits[range] {
        let item = if let Some(x) = row {
            json!({"kind":"clip","id":id,"title":text::highlight(&x.title,&terms),"snippet":text::snippet(&x.text,&terms,200),"place":x.folder,"tags":x.tags,"at":x.saved_at.as_ref().and_then(|v|chrono::DateTime::parse_from_rfc3339(v).ok()).map(|d|d.timestamp()),"minutes":x.minutes,"read":read.contains(id),"rtl":x.rtl,"picture":picture_url(x.picture.as_deref())})
        } else {
            let (x, content) = s
                .library
                .store
                .article(id)
                .map_err(failure)?
                .ok_or_else(missing)?;
            json!({"kind":"article","id":id,"title":text::highlight(&x.title,&terms),"snippet":text::snippet(&text::markdown_text(&text::html_to_markdown(&content)),&terms,200),"place":titles.get(&x.subscription_id).unwrap_or(&x.subscription_id),"tags":[],"at":x.published_at,"minutes":x.minutes,"read":x.read,"rtl":x.rtl,"picture":picture_url(x.picture.as_deref())})
        };
        items.push(item)
    }
    Ok(
        json!({"words":words,"items":items,"total":hits.len(),"nextCursor":next,"clips":clips,"articles":hits.len()-clips}),
    )
}
fn switcher(s: &AppState, r: &Value) -> Reply<Value> {
    let needle = text::folded(r["text"].as_str().unwrap_or(""));
    let limit = r["limit"].as_u64().unwrap_or(20).min(200) as usize;
    let mut items = vec![];
    let mut add = |kind: &str, id: &str, title: &str, detail: &str| {
        if items.len() < limit && text::folded(title).contains(&needle) {
            items.push(json!({"kind":kind,"id":id,"title":title,"detail":detail,"rtl":text::is_rtl(title)}))
        }
    };
    let saved = {
        let _lock = s.library.settings.lock().map_err(failure)?;
        views(s)?
    };
    for v in saved {
        add("view", key(&v, "id")?, key(&v, "name")?, "")
    }
    for v in list(s, "canvas")? {
        add("canvas", key(&v, "id")?, key(&v, "name")?, "")
    }
    for (id, title) in reader::titles(s)? {
        add("feed", &id, &title, "")
    }
    {
        let vault = s.vault.lock().map_err(failure)?;
        for p in vault.list_folders().map_err(failure)? {
            add("folder", &p, &p, "")
        }
        for x in s.library.rows(&vault)?.iter() {
            add(
                if x.folder.is_some() { "clip" } else { "note" },
                &x.id,
                &x.title,
                &x.relative_path,
            )
        }
    }
    let db = db(s)?;
    let mut stmt = db
        .prepare("SELECT id,title FROM feed_entries ORDER BY fetched_at DESC")
        .map_err(failure)?;
    let mut rows = stmt.query([]).map_err(failure)?;
    while let Some(row) = rows.next().map_err(failure)? {
        add(
            "article",
            &row.get::<_, String>(0).map_err(failure)?,
            &row.get::<_, Option<String>>(1)
                .map_err(failure)?
                .unwrap_or_default(),
            "",
        )
    }
    Ok(json!(items))
}
fn home(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    if cmd == "home_skip" {
        put(s, "skip", json!({"id":key(r,"articleId")?}))?;
        return Ok(Value::Null);
    }
    let skipped: BTreeSet<_> = list(s, "skip")?
        .into_iter()
        .filter_map(|x| x["id"].as_str().map(String::from))
        .collect();
    let mut unread: Vec<_> = reader::entries(s, &json!({}))?
        .into_iter()
        .filter(|e| !e.read && !skipped.contains(&e.id))
        .collect();
    let priority: BTreeSet<_> = reader::feeds(s)?
        .into_iter()
        .filter(|f| f["suggestFirst"] == true)
        .filter_map(|x| x["id"].as_str().map(String::from))
        .collect();
    unread.sort_by_key(|e| !priority.contains(&e.feed));
    // Everything unread, for the number beside "From your feeds"; the cards below are a first handful.
    let unread_total = unread.len();
    let ids: Vec<_> = unread.into_iter().take(60).map(|e| e.id).collect();
    let mut cards = reader::cards(s, &ids)?;
    if cmd == "home_plan" {
        let minutes = r["minutes"].as_u64().ok_or_else(invalid)?;
        let mut total = 0;
        let articles: Vec<_> = cards
            .into_iter()
            .filter(|x| {
                let n = x["minutes"].as_u64().unwrap_or(1);
                if total + n > minutes {
                    return false;
                }
                total += n;
                true
            })
            .take(5)
            .collect();
        return Ok(json!({"minutes":minutes,"articles":articles,"total":unread_total}));
    }
    cards.truncate(6);
    let recent = listing(s, "clips_page", &json!({"limit":6,"query":{}}))?;
    let waiting = listing(
        s,
        "clips_page",
        &json!({"limit":6,"query":{"flag":"to_file"}}),
    )?;
    let mut progress = list(s, "progress")?;
    progress.sort_by_key(|x| std::cmp::Reverse(x["at"].as_i64()));
    let mut resume = vec![];
    let vault = s.vault.lock().map_err(failure)?;
    let rows = s.library.rows(&vault)?;
    let read = read_clips(s, &vault)?;
    for p in progress {
        let n = p["progress"].as_f64().unwrap_or_default();
        if n <= 0.0 || n >= 100.0 {
            continue;
        }
        if let Some(x) = rows.iter().find(|x| p["id"] == x.id && x.folder.is_some()) {
            let mut item = page(
                &Arc::new(vec![x.clone()]),
                &read,
                "clips_page",
                &json!({"query":{}}),
            )?["items"][0]
                .clone();
            item["progress"] = json!(n);
            item["minutesLeft"] = json!((x.minutes as f64 * (1.0 - n / 100.0)).ceil().max(1.0));
            item["categoryId"] = json!(x
                .category
                .as_ref()
                .and_then(|v| category_names(s).ok()?.get(v).cloned()));
            item["picture"] = picture_url(x.picture.as_deref());
            resume.push(item);
            if resume.len() == 5 {
                break;
            }
        }
    }
    drop(vault);
    Ok(
        json!({"clips":recent["total"],"continueReading":resume,"recentClips":recent["items"],"waiting":{"toFile":waiting["total"],"unread":recent["counts"]["unread"],"rows":waiting["items"]},"readNext":cards.first().map(|a|json!({"article":a,"reason":"Unread from your feeds"})),"unreadArticles":cards,"canvases":records(s,"canvases_list",r)?}),
    )
}
pub(super) fn query(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    match cmd {
        "search_page" => search(s, r),
        "switcher_find" => switcher(s, r),
        "search_words" => {
            let tags: Vec<_> = bulk(s, "tags_list", r)?
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x["tag"].clone())
                .collect();
            let feeds: Vec<_> = reader::titles(s)?.into_values().collect();
            let folders = s
                .vault
                .lock()
                .map_err(failure)?
                .list_folders()
                .map_err(failure)?;
            Ok(
                json!([{"key":"tag","example":"tag:work","values":tags},{"key":"feed","example":"feed:news","values":feeds},{"key":"folder","example":"folder:Work","values":folders},{"key":"in","example":"in:articles","values":["articles","clips"]},{"key":"is","example":"is:unread","values":["read","unread","starred"]},{"key":"phrase","example":"\"exact words\"","values":[]}]),
            )
        }
        _ => home(s, cmd, r),
    }
}
