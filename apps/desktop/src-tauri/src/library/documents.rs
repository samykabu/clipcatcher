//! Stored JSON documents are independent per vault. No client-provided
//! filename is used for a record or a settings key.
use super::*;
pub(crate) mod hub;
mod draft_move;
pub(super) use draft_move::move_with_draft;
mod searches;
use rusqlite::{params, Connection};
use serde_json::{json, Value};

fn failure(_: impl std::fmt::Display) -> ClipError {
    ClipError::new("storage_failure", "Could not access the library.")
}
fn invalid() -> ClipError {
    ClipError::new("invalid_input", "Check the supplied details.")
}
fn db(state: &AppState) -> Reply<Connection> {
    let db = clipperfeed_core::storage::open(&state.feed.db_path).map_err(failure)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS library_documents(kind TEXT,id TEXT,value TEXT NOT NULL,PRIMARY KEY(kind,id));").map_err(failure)?;
    Ok(db)
}
fn list(state: &AppState, kind: &str) -> Reply<Vec<Value>> {
    let db = db(state)?;
    let mut stmt = db
        .prepare("SELECT value FROM library_documents WHERE kind=?1 ORDER BY id")
        .map_err(failure)?;
    let rows = stmt
        .query_map([kind], |row| row.get::<_, String>(0))
        .map_err(failure)?;
    rows.map(|r| serde_json::from_str(&r.map_err(failure)?).map_err(failure))
        .collect()
}
fn put(state: &AppState, kind: &str, mut item: Value) -> Reply<Value> {
    if !item.is_object() || item.to_string().len() > 4 * 1024 * 1024 {
        return Err(invalid());
    }
    if item["id"].is_null() {
        item["id"] = json!(uuid::Uuid::new_v4());
    }
    let id = item["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 512)
        .ok_or_else(invalid)?;
    db(state)?.execute("INSERT INTO library_documents VALUES(?1,?2,?3) ON CONFLICT(kind,id) DO UPDATE SET value=excluded.value",
        params![kind,id,item.to_string()]).map_err(failure)?;
    Ok(item)
}
fn remove(state: &AppState, kind: &str, id: &str) -> Reply<()> {
    db(state)?
        .execute(
            "DELETE FROM library_documents WHERE kind=?1 AND id=?2",
            params![kind, id],
        )
        .map_err(failure)?;
    Ok(())
}
/// An unsaved edit of one clip. It lives in the vault's database (encrypted with it) from shortly after
/// the typing until the person saves, discards or keeps both; reading a clip never removes it.
fn wrap_draft(path: &Path, draft: &Value) -> Reply<Value> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let bytes = clipperfeed_core::storage::encode(&path.with_extension("age"), draft.to_string().as_bytes()).map_err(storage)?;
    Ok(json!({"id":draft["id"],"sealed":STANDARD.encode(bytes)}))
}

/// The vault database resumes responsibility for drafts before the folder key goes away.
/// A draft may outlive its clip, so identify it by authenticated ciphertext.
pub(crate) fn release_folder_drafts(s: &AppState, key: &vault_crypto::Vault) -> Reply<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let db = db(s)?;
    let tx = index_transaction(&db).map_err(failure)?;
    {
        let mut stmt = tx.prepare("SELECT id,value FROM library_documents WHERE kind='draft' AND json_type(value,'$.sealed')='text'").map_err(failure)?;
        let mut rows = stmt.query([]).map_err(failure)?;
        while let Some(row) = rows.next().map_err(failure)? {
            let id: String = row.get(0).map_err(failure)?;
            let raw: String = row.get(1).map_err(failure)?;
            let value: Value = serde_json::from_str(&raw).map_err(failure)?;
            let bytes = STANDARD.decode(value["sealed"].as_str().ok_or_else(invalid)?).map_err(failure)?;
            let Ok(vault_crypto::Opened::Verified(plain)) = key.open(&bytes) else { continue };
            let draft: Value = serde_json::from_slice(&plain).map_err(failure)?;
            if draft["id"] != id { return Err(invalid()); }
            // A pending move may still belong to another protected folder.
            if draft.get("moveFrom").is_some() { return Err(conflict()); }
            tx.execute("UPDATE library_documents SET value=? WHERE kind='draft' AND id=?", params![draft.to_string(),id]).map_err(failure)?;
        }
    }
    tx.commit().map_err(failure)
}

fn read_draft(id: &str, path: &Path, value: Value) -> Reply<Value> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let Some(encoded) = value["sealed"].as_str() else { return Ok(value) };
    let bytes = STANDARD.decode(encoded).map_err(failure)?;
    let plain = clipperfeed_core::storage::decode(&path.with_extension("age"), &bytes).map_err(storage)?;
    let draft: Value = serde_json::from_slice(&plain).map_err(failure)?;
    if draft["id"] != id { return Err(invalid()); }
    Ok(draft)
}

fn draft_of(state: &AppState, vault: &VaultService, row: &ClipRow) -> Reply<Value> {
    let kept = draft_move::current(state, vault, &row.item)?;
    let kept = read_draft(&row.id, &row.item.path, kept)?;
    if !kept.is_object() { return Ok(Value::Null); }
    Ok(json!({"id":kept["draft"],"text":kept["text"],"markdown":kept["markdown"],"baseRevision":kept["baseRevision"],"savedAt":kept["savedAt"]}))
}

fn drop_draft(state: &AppState, vault: &VaultService, row: &ClipRow, draft: Option<&str>) -> Reply<()> {
    let kept = draft_move::current(state, vault, &row.item)?;
    if draft.is_some() && read_draft(&row.id, &row.item.path, kept.clone())?["draft"].as_str() != draft {
        return Ok(());
    }
    db(state)?.execute("DELETE FROM library_documents WHERE kind='draft' AND id=? AND value=?",
        params![row.id, kept.to_string()]).map_err(failure)?;
    Ok(())
}
fn keep_draft(state: &AppState, row: &ClipRow, r: &Value) -> Reply<()> {
    let clip = &row.id;
    let markdown = r["markdown"].as_str().ok_or_else(invalid)?;
    let text = &r["text"];
    let base = &r["baseRevision"];
    if !(text.is_null() || text.is_string()) || !(base.is_null() || base.is_object()) {
        return Err(invalid());
    }
    // A draft kept without a name gets one, so it can still be acknowledged by name.
    let draft = match r.get("draft").filter(|d| !d.is_null()) {
        Some(d) => d.as_str().filter(|d| !d.is_empty() && d.len() <= 128).ok_or_else(invalid)?.to_owned(),
        None => uuid::Uuid::new_v4().to_string(),
    };
    let mut value = json!({"id":clip,"draft":draft,"text":text,"markdown":markdown,"baseRevision":base,"savedAt":chrono::Utc::now().timestamp()});
    if row.sealed() { value = wrap_draft(&row.item.path, &value)?; }
    put(state, "draft", value)?;
    Ok(())
}
fn create(
    state: &AppState,
    title: String,
    folder: Option<String>,
    body: String,
    url: String,
    metadata: clipperfeed_core::web_page::PageMetadata,
) -> Reply<Value> {
    if title.trim().is_empty() {
        return Err(invalid());
    }
    let vault = state.vault.lock().map_err(failure)?;
    let saved = vault
        .write_clip(&clipperfeed_core::WriteClipInput {
            title,
            metadata,
            subdir: folder.filter(|s| !s.is_empty()),
            body,
            url,
            ..Default::default()
        })
        .map_err(|e| vault_failure(&vault, e))?;
    state.library.vault_changed();
    Ok(json!({"id":saved.id,"relativePath":saved.relative_path}))
}
pub(super) fn targets(markdown: &str, folder: &str) -> BTreeSet<String> {
    let mut links = BTreeSet::new();
    for (start, end) in [("](", ")"), ("[[", "]]")] {
        for part in markdown.split(start).skip(1) {
            let Some((raw, _)) = part.split_once(end) else {
                continue;
            };
            let dest = raw
                .split(['#', '|'])
                .next()
                .unwrap_or_default()
                .trim()
                .trim_matches(['<', '>']);
            if dest.is_empty() || dest.contains(':') {
                continue;
            }
            if start == "[[" {
                links.insert(format!("wiki:{dest}"));
            }
            if let Some(path) = resolve_link(folder, &percent_decoded(dest)) {
                links.insert(path);
            }
        }
    }
    links
}
/// What `[[…]]` may call a clip beside its title, as in Obsidian: the name of its file, or its path
/// below the clips.
fn file_names(row: &ClipRow) -> [&str; 2] {
    let path = row.relative_path.strip_suffix(".age").unwrap_or(&row.relative_path);
    let path = path.strip_suffix(".md").unwrap_or(path);
    [path.rsplit('/').next().unwrap_or(path), path.strip_prefix("clips/").unwrap_or(path)]
}
/// The path of `target` from every folder that both lie in. A vault of Obsidian that was brought into a
/// folder here has links that count from that folder.
fn from_above<'a>(source: &ClipRow, target: &'a ClipRow) -> impl Iterator<Item = &'a str> {
    let here = source.relative_path.strip_prefix("clips/").unwrap_or(&source.relative_path).to_owned();
    let path = file_names(target)[1];
    path.match_indices('/').filter(move |(at, _)| here.starts_with(&path[..=*at])).map(move |(at, _)| &path[at + 1..])
}
/// How many folders two files have in common, from the top.
fn shared(a: &str, b: &str) -> usize {
    a.split('/').zip(b.split('/')).take_while(|(a, b)| a == b).count()
}
fn points_to(source: &ClipRow, target: &ClipRow) -> bool {
    let relative = target.relative_path.strip_suffix(".age").unwrap_or(&target.relative_path);
    source.links.contains(&format!("wiki:{}", target.title))
        || file_names(target).into_iter().chain(from_above(source, target)).any(|name| source.links.contains(&format!("wiki:{name}")))
        || source.links.contains(relative)
        || source.links.contains(&target.id)
        || relative
            .strip_suffix(".md")
            .is_some_and(|base| source.links.contains(base))
}
fn key<'a>(r: &'a Value, k: &str) -> Reply<&'a str> {
    r[k].as_str()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(invalid)
}
fn missing() -> ClipError {
    ClipError::new("not_found", "Item no longer available.")
}
fn conflict() -> ClipError {
    ClipError::new("conflict", "The item changed. Read it again.")
}
pub(crate) fn settings(s: &AppState) -> Reply<Value> {
    let prefs = s.library.store.preferences().map_err(storage)?;
    let mut defaults = json!({"defaultFolder":"","whatToSave":"article","keepPictures":true,"clipsUnreadOnly":prefs.clips_unread_only,"feedsUnreadOnly":prefs.unread_only,"articleLayout":"list","showOtherNotes":true,"learnFromReading":false,"exportFolder":""});
    if let Some(saved) = list(s, "settings")?.pop() {
        for (k, v) in defaults.as_object_mut().unwrap() {
            if let Some(value) = saved.get(k) {
                *v = value.clone()
            }
        }
    }
    defaults["learnFromReading"] = json!(s.classifier.lock().map_err(failure)?
        .get_activity_retention().map_err(failure)?.activity_retention);
    Ok(defaults)
}
/// The view of every clip. It is put back when it is missing, so a clip can always be reached.
pub(crate) const ALL_CLIPS: &str = "all-clips";
/// The views a vault has on its first day, in the order of their tabs.
fn starter_views() -> Vec<Value> {
    let view = |id: &str, name: &str, layout: &str, sort: &str, group: &str, flag: Value| {
        json!({"id":id,"kind":"clips","name":name,"layout":layout,"status":"all","sort":sort,"group":group,
            "flag":flag,"tag":null,"hide":[],"pictures":true})
    };
    vec![
        view(ALL_CLIPS, "All clips", "cards", "new", "none", Value::Null),
        view("by-folder", "By folder", "board", "new", "folder", Value::Null),
        view("table", "Table", "table", "title", "none", Value::Null),
        view("saved-by-day", "Saved by day", "timeline", "new", "date", Value::Null),
        view("to-file", "To file", "cards", "new", "none", json!("to_file")),
    ]
}
/// Every saved view in tab order. The first time a vault's views are read, the starter views are made
/// (a new vault, an opened folder, a migrated one, or one from before they existed) and a mark is left,
/// so a view the person deletes later stays deleted. Only "All clips" is ever made again.
pub(crate) fn views(s: &AppState) -> Reply<Vec<Value>> {
    let mut views = list(s, "view")?;
    views.sort_by_key(|v| v["order"].as_u64());
    let made = !list(s, "made")?.is_empty();
    let named = |views: &[Value], name: &str| views.iter().any(|v| v["kind"] == "clips"
        && v["name"].as_str().is_some_and(|n| text::folded(n.trim()) == text::folded(name)));
    let add: Vec<Value> = starter_views().into_iter().filter(|new| {
        let id = new["id"].as_str().unwrap_or_default();
        !views.iter().any(|v| v["id"] == new["id"])
            && if made { id == ALL_CLIPS } else { id == ALL_CLIPS || !named(&views, new["name"].as_str().unwrap_or_default()) }
    }).collect();
    // Repair older upgrades too, including a custom view already named All clips (2).
    let mut repaired = false;
    if let Some(canonical) = add.iter().chain(&views).find(|v| v["id"] == ALL_CLIPS) {
        let name = key(canonical, "name")?.to_owned();
        for i in 0..views.len() {
            if views[i]["id"] != ALL_CLIPS && named(&views[i..=i], &name) {
                let mut n = 2;
                while named(&views, &format!("{name} ({n})")) { n += 1; }
                views[i]["name"] = json!(format!("{name} ({n})"));
                repaired = true;
            }
        }
    }
    if made && add.is_empty() && !repaired {
        return Ok(views);
    }
    // The new ones come first, the person's own keep their order after them.
    let (clips, others): (Vec<Value>, Vec<Value>) = views.into_iter().partition(|v| v["kind"] == "clips");
    let mut clips: Vec<Value> = add.into_iter().chain(clips).collect();
    let mut conn = db(s)?;
    let tx = conn.transaction().map_err(failure)?;
    for (n, v) in clips.iter_mut().enumerate() {
        v["order"] = json!(n);
        tx.execute("INSERT INTO library_documents VALUES('view',?1,?2) ON CONFLICT(kind,id) DO UPDATE SET value=excluded.value",
            params![key(v, "id")?, v.to_string()]).map_err(failure)?;
    }
    tx.execute("INSERT OR IGNORE INTO library_documents VALUES('made','views','{\"id\":\"views\"}')", []).map_err(failure)?;
    tx.commit().map_err(failure)?;
    clips.extend(others);
    Ok(clips)
}
fn records(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    let _lock = s.library.settings.lock().map_err(failure)?;
    if cmd.starts_with("vault_settings") {
        let mut data = settings(s)?;
        if cmd.ends_with("set") {
            for (k, v) in r["change"].as_object().ok_or_else(invalid)? {
                if data.get(k).is_none()
                    || !(data[k].is_boolean() && v.is_boolean()
                        || data[k].is_string() && v.is_string())
                {
                    return Err(invalid());
                }
                if k=="exportFolder" {
                    if let Some(dir)=v.as_str().filter(|d|!d.is_empty()) {
                        let catalog = s.ui.0.get().map(|app| tauri::Manager::state::<crate::catalog::Catalog>(app));
                        crate::services::check_destination(catalog.as_deref(), &Path::new(dir).join("export.pdf"))?;
                    }
                }
                data[k] = v.clone()
            }
            if !matches!(
                data["whatToSave"].as_str(),
                Some("article" | "page" | "selection")
            ) || !matches!(
                data["articleLayout"].as_str(),
                Some("list" | "column" | "expanded" | "magazine" | "card")
            ) {
                return Err(invalid());
            }
            let mut prefs = s.library.store.preferences().map_err(failure)?;
            prefs.unread_only = data["feedsUnreadOnly"] == true;
            prefs.clips_unread_only = data["clipsUnreadOnly"] == true;
            s.library.store.save_preferences(&prefs).map_err(failure)?;
            let mut saved = data.clone();
            saved.as_object_mut().unwrap().remove("learnFromReading");
            // Kept only once the person chose: a vault that never did follows the app's default, also a later one.
            if r["change"].get("keepPictures").is_none()
                && list(s, "settings")?.pop().is_none_or(|stored| stored.get("keepPictures").is_none())
            {
                saved.as_object_mut().unwrap().remove("keepPictures");
            }
            saved["id"] = json!("settings");
            put(s, "settings", saved)?;
            if r["change"].get("learnFromReading").is_some() {
                s.classifier
                    .lock()
                    .map_err(failure)?
                    .set_activity_retention(data["learnFromReading"] == true)
                    .map_err(failure)?;
            }
        }
        return Ok(data);
    }
    if cmd.starts_with("layout") {
        // The window's tabs, splits and sizes for this vault: one JSON object the hub does not read.
        // It lives in the vault's database, so tab captions of an encrypted vault are encrypted with it.
        if cmd == "layout_set" {
            let layout = &r["layout"];
            if layout.is_null() {
                remove(s, "layout", "window")?;
            } else if !layout.is_object() || layout.to_string().len() > 512 * 1024 {
                return Err(invalid());
            } else {
                let vault = s.vault.lock().map_err(failure)?;
                let mut layout = layout.clone();
                if vault.vault_path().is_some_and(|root| !clipperfeed_core::storage::folders_under(root).is_empty()) {
                    let rows = s.library.rows(&vault)?;
                    trim_layout(&mut layout, |id| rows.iter().any(|r| r.id == id && !r.sealed()));
                }
                put(s, "layout", json!({"id":"window","layout":layout}))?;
            }
            return Ok(Value::Null);
        }
        return Ok(json!({"layout":list(s, "layout")?.pop().map(|mut kept| kept["layout"].take())}));
    }
    if cmd.starts_with("view") {
        let mut views = views(s)?;
        let mut kind = &r["kind"];
        if cmd == "view_save" {
            let mut v = r["view"].clone();
            key(&v, "name")?;
            if !matches!(v["kind"].as_str(), Some("articles" | "clips")) {
                return Err(invalid());
            }
            let name = text::folded(key(&v, "name")?.trim());
            if views.iter().any(|i| i["kind"] == v["kind"] && i["id"] != v["id"]
                && i["name"].as_str().is_some_and(|other| text::folded(other.trim()) == name)) {
                return Err(ClipError::new("already_exists", "A view with that name is already there."));
            }
            v["order"] = if v["id"].is_null() {
                json!(views.iter().filter(|i| i["kind"] == v["kind"])
                    .filter_map(|i| i["order"].as_u64()).max().map_or(0, |n| n + 1))
            } else {
                views
                    .iter()
                    .find(|i| i["id"] == v["id"] && i["kind"] == v["kind"])
                    .ok_or_else(missing)?["order"]
                    .clone()
            };
            return put(s, "view", v);
        }
        let deleted;
        if cmd == "view_delete" {
            deleted = views
                .iter()
                .find(|v| v["id"] == r["id"])
                .ok_or_else(missing)?["kind"]
                .clone();
            kind = &deleted;
            if r["id"] == ALL_CLIPS || views.iter().filter(|v| v["kind"] == *kind).count() < 2 {
                return Err(ClipError::new("conflict", "This view stays. Every vault keeps it."));
            }
            remove(s, "view", key(r, "id")?)?;
            views.retain(|v| v["id"] != r["id"]);
        }
        views.retain(|v| v["kind"] == *kind);
        if cmd == "views_order" {
            let ids = r["ids"].as_array().ok_or_else(invalid)?;
            if ids.len() != views.len() || views.iter().any(|v| !ids.contains(&v["id"])) {
                return Err(invalid());
            }
            views.sort_by_key(|v| ids.iter().position(|id| id == &v["id"]));
            let mut conn = db(s)?;
            let tx = conn.transaction().map_err(failure)?;
            for (n, v) in views.iter_mut().enumerate() {
                v["order"] = json!(n);
                if tx.execute("UPDATE library_documents SET value=? WHERE kind='view' AND id=?",
                    params![v.to_string(), key(v, "id")?]).map_err(failure)? != 1 {
                    return Err(conflict());
                }
            }
            tx.commit().map_err(failure)?;
        }
        return Ok(json!(views));
    }
    let all = list(s, "canvas")?;
    let now = chrono::Utc::now().timestamp();
    let summary = |v: &Value| {
        let shapes = |k: &str| {
            v[k].as_array()
                .into_iter()
                .flatten()
                .take(60)
                .map(|n| json!({"x":n["x"],"y":n["y"],"w":n["w"],"h":n["h"]}))
                .collect::<Vec<_>>()
        };
        json!({"id":v["id"],"name":v["name"],"nodes":v["nodes"].as_array().map_or(0,Vec::len),"generated":v["generated"]==true,"thumbnail":{"nodes":shapes("nodes"),"groups":shapes("groups")},"updatedAt":v["updatedAt"]})
    };
    if cmd == "canvases_list" {
        // First the canvas the app makes itself, then the person's own.
        let whole = whole_library(s, now)?;
        return Ok(json!(std::iter::once(&whole).chain(all.iter()).map(summary).collect::<Vec<_>>()));
    }
    let mut v = if cmd == "canvas_create" {
        let vault = s.vault.lock().map_err(failure)?;
        let rows = s.library.rows(&vault)?;
        let nodes:Vec<_>=rows.iter().filter(|row|r["clipIds"].as_array().is_some_and(|ids|ids.iter().any(|i|i==&row.id))||r["folder"].as_str().is_some_and(|f|row.folder.as_ref().is_some_and(|p|within(p,f)))).enumerate().map(|(n,row)|json!({"id":uuid::Uuid::new_v4(),"type":"clip","ref":row.id,"x":n%5*260,"y":n/5*180,"w":240,"h":160,"text":null})).collect();
        json!({"name":key(r,"name")?,"nodes":nodes,"groups":[],"edges":[],"view":{"x":0,"y":0,"zoom":1},"generated":false,"revision":1})
    } else {
        let id = key(
            if cmd == "canvas_save" {
                &r["canvas"]
            } else {
                r
            },
            "id",
        )?;
        if id == WHOLE_LIBRARY {
            if cmd != "canvas_get" {
                return Err(ClipError::new("unsupported", "The whole library canvas is made by the app and cannot be changed."));
            }
            whole_library(s, now)?
        } else {
            all.into_iter()
                .find(|v| v["id"] == id)
                .ok_or_else(missing)?
        }
    };
    match cmd {
        "canvas_delete" => {
            // With a revision, only the canvas at that revision goes: one that was saved to meanwhile is
            // somebody's work. Read, check and delete happen under the lock every canvas command takes
            // (`records`), like the check of `canvas_save`. Without a revision: whatever it is, as before.
            match &r["expectedRevision"] {
                Value::Null => {}
                expected if expected.is_u64() => {
                    if &v["revision"] != expected {
                        return Err(conflict());
                    }
                }
                _ => return Err(invalid()),
            }
            remove(s, "canvas", key(&v, "id")?)?;
            return Ok(Value::Null);
        }
        "canvas_save" => {
            if v["revision"] != r["expectedRevision"] {
                return Err(conflict());
            }
            for field in ["nodes", "groups", "edges"] {
                if !r["canvas"][field].is_array() {
                    return Err(invalid());
                }
            }
            for field in ["nodes", "groups", "edges", "view", "name"] {
                v[field] = r["canvas"][field].clone()
            }
        }
        "canvas_rename" => v["name"] = json!(key(r, "name")?),
        _ => {}
    }
    if cmd != "canvas_get" {
        if cmd != "canvas_create" {
            v["revision"] = json!(v["revision"].as_u64().ok_or_else(invalid)? + 1)
        }
        v["updatedAt"] = json!(now);
        v = put(s, "canvas", v)?;
        if cmd == "canvas_save" {
            return Ok(json!({"revision":v["revision"]}));
        }
        if cmd == "canvas_rename" {
            return Ok(summary(&v));
        }
    }
    let vault = s.vault.lock().map_err(failure)?;
    let rows = s.library.rows(&vault)?;
    let mut cards = json!({});
    for node in v["nodes"].as_array().into_iter().flatten() {
        if let Some(id) = node["ref"].as_str() {
            cards[id]=rows.iter().find(|row|row.id==id).map_or_else(||json!({"title":"","picture":null,"rtl":false,"missing":true}),|row|json!({"title":row.title,"picture":hub::picture_url(row.picture.as_deref()),"rtl":row.rtl,"missing":false}));
        }
    }
    v["cards"] = cards;
    Ok(v)
}
const WHOLE_LIBRARY: &str = "whole-library";
/// The canvas nobody drew: one group per folder that holds clips, with its six newest clips as cards.
fn whole_library(s: &AppState, now: i64) -> Reply<Value> {
    let vault = s.vault.lock().map_err(failure)?;
    let rows = s.library.rows(&vault)?;
    let mut folders: std::collections::BTreeMap<String, Vec<&ClipRow>> = Default::default();
    for row in rows.iter() {
        folders.entry(row.folder.clone().unwrap_or_default()).or_default().push(row);
    }
    let (mut nodes, mut groups) = (Vec::new(), Vec::new());
    for (column, (folder, mut clips)) in folders.into_iter().enumerate() {
        clips.sort_by(|a, b| b.saved_at.cmp(&a.saved_at));
        let (x, y) = (40 + (column % 4) * 560, 40 + (column / 4) * 560);
        let name = if folder.is_empty() { "Top of the vault" } else { folder.rsplit('/').next().unwrap_or(&folder) };
        groups.push(json!({"id":format!("g-{column}"),"name":name,"categoryId":null,"folder":folder,"x":x,"y":y,"w":520,"h":500}));
        for (i, clip) in clips.iter().take(6).enumerate() {
            nodes.push(json!({"id":format!("n-{column}-{i}"),"type":"clip","ref":clip.id,"x":x+20+(i%2)*250,"y":y+50+(i/2)*145,"w":230,"h":120,"text":null}));
        }
    }
    Ok(json!({"id":WHOLE_LIBRARY,"name":"Whole library","revision":0,"view":{"x":0,"y":0,"zoom":0.6},"nodes":nodes,"groups":groups,"edges":[],"updatedAt":now,"generated":true}))
}
fn site(row: &ClipRow) -> Option<String> {
    url::Url::parse(&row.url).ok()?.host_str().map(String::from)
}
fn group(row: &ClipRow, by: &str, read: bool) -> String {
    match by {
        "folder" => row.folder.clone().unwrap_or_default(),
        "source" => site(row).unwrap_or_default(),
        "category" => row.category.clone().unwrap_or_default(),
        "status" => if read { "read" } else { "unread" }.into(),
        "date" => {
            use chrono::Datelike;
            let today = chrono::Local::now().date_naive();
            let days = row
                .saved_at
                .as_deref()
                .and_then(|s| s.get(..10)?.parse::<chrono::NaiveDate>().ok())
                .map_or(99, |d| (today - d).num_days());
            let start = today.weekday().num_days_from_monday() as i64;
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
        _ => String::new(),
    }
}
pub(crate) fn listing(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    let vault = s.vault.lock().map_err(failure)?;
    let rows = s.library.rows(&vault)?;
    let read = read_clips(s, &vault)?;
    let suggestions = hub::suggestions(s, &vault, &rows)?;
    if cmd == "folders_tree" {
        let names = hub::category_names(s)?;
        let mut colours = HashMap::new();
        let mut counts = BTreeMap::<String, (usize, usize, usize)>::new();
        let mut total = 0;
        for row in rows.iter() {
            if let Some(f) = &row.folder {
                total += 1;
                if let Some(id) = row.category.as_ref().and_then(|name| names.get(name)) {
                    colours.entry(f.as_str()).or_insert(id);
                }
                counts.entry(f.clone()).or_default().0 += 1;
                let mut p = f.as_str();
                while !p.is_empty() {
                    let entry = counts.entry(p.into()).or_default();
                    entry.1 += 1;
                    entry.2 += usize::from(!read.contains(&row.id));
                    p = p.rsplit_once('/').map_or("", |x| x.0)
                }
            }
        }
        let mut paths = vault.list_folders().map_err(storage)?;
        paths.sort();
        let mut recent = Vec::new();
        for f in rows
            .iter()
            .filter_map(|x| x.folder.as_ref())
            .filter(|f| !f.is_empty())
        {
            if !recent.contains(&f) {
                recent.push(f)
            }
            if recent.len() == 6 {
                break;
            }
        }
        let folders:Vec<_>=paths.iter().filter(|p|!p.is_empty()).map(|p|{
 let (parent,name)=p.rsplit_once('/').unwrap_or(("",p));let (direct,clips,unread)=counts.get(p).copied().unwrap_or_default();
 let mut item = json!({"path":p,"name":name,"parent":parent,"categoryId":colours.get(p.as_str()),"direct":direct,"clips":clips,"unread":unread});
 crate::sealed_folders::decorate(s,&vault,p,&mut item)?;
 item.as_object_mut().unwrap().remove("job");
 Ok(item)
 }).collect::<Reply<_>>()?;
        return Ok(
            json!({"folders":folders,"clips":total,"rootDirect":counts.get("").map_or(0,|x|x.0),"defaultFolder":settings(s)?["defaultFolder"],"recentFolders":recent,"otherNotes":rows.len()-total,"toFile":suggestions.len()}),
        );
    }
    let mut request = r.clone();
    let names = hub::category_names(s)?;
    if request["query"]["categoryId"].is_string() {
        request["query"]["categoryId"] =
            json!(hub::category_name(s, &request["query"]["categoryId"])?);
    }
    if request["query"]["group"]["by"] == "category" && request["query"]["group"]["key"] != "" {
        request["query"]["group"]["key"] =
            json!(hub::category_name(s, &request["query"]["group"]["key"])?);
    }
    let rows = if request["query"]["flag"] == "to_file" {
        Arc::new(
            rows.iter()
                .filter(|row| suggestions.contains_key(&row.id))
                .cloned()
                .collect(),
        )
    } else {
        rows
    };
    let mut result = if let Some(ids) = s.library.indexed_search(request["query"]["search"].as_str().unwrap_or(""))? {
        let filtered = Arc::new(rows.iter().filter(|row| ids.contains(&row.id)).cloned().collect());
        page_inner(&filtered, &read, cmd, &request, true)?
    } else {
        page(&rows, &read, cmd, &request)?
    };
    if cmd == "clips_groups" && r["by"] == "category" {
        for group in result.as_array_mut().unwrap() {
            if let Some(id) = group["key"].as_str().and_then(|n| names.get(n)) {
                group["key"] = json!(id)
            }
        }
    } else if let Some(items) = result.get_mut("items").and_then(Value::as_array_mut) {
        for card in items {
            card["categoryId"] = json!(card["categoryId"].as_str().and_then(|n| names.get(n)));
            card["suggestedCategoryId"] = json!(suggestions.get(key(card, "id")?));
            card["picture"] = hub::picture_url(card["picture"].as_str());
        }
    }
    Ok(result)
}
fn page(rows: &Rows, read: &BTreeSet<String>, cmd: &str, r: &Value) -> Reply<Value> {
    page_inner(rows,read,cmd,r,false)
}
fn page_inner(rows:&Rows,read:&BTreeSet<String>,cmd:&str,r:&Value,indexed:bool)->Reply<Value>{
    use std::hash::{DefaultHasher, Hash, Hasher};
    let q = &r["query"];
    let needle = if indexed{String::new()}else{q["search"].as_str().unwrap_or("").to_lowercase()};
    let mut matching: Vec<_> = rows
        .iter()
        .filter(|row| {
            let Some(folder) = row.folder.as_deref() else {
                return false;
            };
            q["folder"].as_str().is_none_or(|p| {
                if q["subfolders"] == false {
                    folder == p
                } else {
                    within(folder, p)
                }
            }) && q["tag"]
                .as_str()
                .is_none_or(|t| row.tags.iter().any(|v| v == t))
                && q.get("categoryId")
                    .is_none_or(|id| id.as_str() == row.category.as_deref())
                && (q["flag"] != "own_notes" || row.url.is_empty())
                && q["group"]["by"]
                    .as_str()
                    .is_none_or(|by| q["group"]["key"] == group(row, by, read.contains(&row.id)))
                && needle.split_whitespace().all(|w| {
                    [&row.title, &row.text, &row.url]
                        .into_iter()
                        .chain(row.tags.iter()).chain(&row.author)
                        .any(|f| f.to_lowercase().contains(w))
                })
        })
        .collect();
    let all = matching.len();
    let seen = matching.iter().filter(|row| read.contains(&row.id)).count();
    matching.retain(|row| match q["status"].as_str() {
        Some("read") => read.contains(&row.id),
        Some("unread") => !read.contains(&row.id),
        _ => true,
    });
    if cmd == "clips_groups" {
        let mut groups = BTreeMap::<String, (usize, u64)>::new();
        for row in matching {
            let entry = groups
                .entry(group(row, key(r, "by")?, read.contains(&row.id)))
                .or_default();
            entry.0 += 1;
            entry.1 += row.minutes as u64;
        }
        return Ok(Value::Array(groups.into_iter().map(|(k,(clips,minutes))|json!({"key":k,"name":k,"clips":clips,"minutes":minutes})).collect()));
    }
    match q["sort"].as_str() {
        // Every sort is stable over "newest first", whose ties follow the title: so do the ties here.
        Some("old") => matching.sort_by(|a, b| a.saved_at.cmp(&b.saved_at)),
        Some("title") => matching.sort_by_cached_key(|row| text::NaturalKey::new(&row.title)),
        Some("minutes") => matching.sort_by_key(|row| row.minutes),
        Some("source") => matching.sort_by_cached_key(|row| site(row)),
        _ => {}
    }
    let mut h = DefaultHasher::new();
    q.to_string().hash(&mut h);
    r["vaultId"].as_str().hash(&mut h);
    for row in &matching {
        row.id.hash(&mut h);
        row.item.revision.content_hash.hash(&mut h)
    }
    let prefix = format!("{:x}-", h.finish());
    let offset = if r["cursor"].is_null() {
        r["anchorId"].as_str()
            .and_then(|id| matching.iter().position(|row| row.id == id))
            .unwrap_or(0)
    } else {
        r["cursor"]
            .as_str()
            .and_then(|c| c.strip_prefix(&prefix)?.parse::<usize>().ok())
            .filter(|n| *n < matching.len())
            .ok_or_else(|| ClipError::new("stale_cursor", "Start again from the first page."))?
    };
    let limit = r["limit"].as_u64().unwrap_or(30);
    if !(1..=200).contains(&limit) {
        return Err(invalid());
    }
    let items: Vec<_> = matching
        .iter()
        .skip(offset)
        .take(limit as usize)
        .map(|row| {
            let mut card = json!(summary(row, &read));
            card["categoryId"] = json!(row.category);
            card["suggestedCategoryId"] = Value::Null;
            card["site"] = json!(site(row));
            card["own"] = json!(row.url.is_empty());
            card["feedTitle"] = json!(row.feed_source);
            card["savedAt"] = json!(row
                .saved_at
                .as_ref()
                .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
                .map(|d| d.timestamp()));
            card
        })
        .collect();
    let end = offset + items.len();
    Ok(
        json!({"items":items,"total":matching.len(),"nextCursor":(end<matching.len()).then(||format!("{prefix}{end}")),"counts":{"all":all,"read":seen,"unread":all-seen}}),
    )
}
fn reference(row: &ClipRow) -> Value {
    json!({"id":row.id,"title":row.title,"folder":row.folder.as_deref().unwrap_or_default(),"relativePath":row.relative_path})
}
/// A name with the ending of a picture or another file that Obsidian shows in a note.
fn shown_file(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, end)| {
        ["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "avif", "pdf", "mp3", "m4a", "wav", "ogg", "flac", "mp4", "webm", "mov", "mkv", "canvas"]
            .iter().any(|known| end.eq_ignore_ascii_case(known))
    })
}
fn links(rows: &Rows, here: &ClipRow) -> Value {
    let mut to = Vec::new();
    let mut from = Vec::new();
    let mut unresolved: BTreeSet<_> = here
        .links
        .iter()
        .filter_map(|v| v.strip_prefix("wiki:"))
        // `![[picture.png]]` shows a file and names no clip.
        .filter(|name| !shown_file(name))
        .collect();
    for row in rows.iter() {
        unresolved.remove(row.title.as_str());
        file_names(row).into_iter().chain(from_above(here, row)).for_each(|name| { unresolved.remove(name); });
        if row.id == here.id {
            continue;
        }
        if points_to(row, here) {
            to.push(reference(row))
        }
        if points_to(here, row) {
            from.push(reference(row))
        }
    }
    json!({"to":to,"from":from,"unresolved":unresolved})
}
pub(crate) fn revision(v: &VaultRevision) -> Value {
    json!({"sizeBytes":v.size_bytes,"modifiedMs":v.modified_ms,"contentHash":v.content_hash})
}
#[cfg(test)]
pub(crate) fn clip(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    clip_command(s, cmd, r, &mut false, Default::default())
}

fn clip_command(s: &AppState, cmd: &str, r: &Value, marked: &mut bool, metadata: clipperfeed_core::web_page::PageMetadata) -> Reply<Value> {
    // Category rename holds settings from worklist selection through the last rewrite.
    let _category = r["properties"].get("categoryId")
        .map(|_| s.library.settings.lock()).transpose().map_err(failure)?;
    let mut request = r.clone();
    if r["properties"]["categoryId"].is_string() {
        request["properties"]["categoryId"] =
            json!(hub::category_name(s, &r["properties"]["categoryId"])?);
    }
    let r = &request;
    let created = matches!(cmd, "clip_create" | "clip_from_address");
    let item = if created {
        let folder = r["folder"].as_str().map(String::from).or_else(|| {
            settings(s).ok()?["defaultFolder"]
                .as_str()
                .map(String::from)
        });
        create(
            s,
            key(r, "title")?.into(),
            folder,
            r["markdown"].as_str().unwrap_or("").into(),
            r["properties"]["source"].as_str().unwrap_or("").into(),
            metadata,
        )?
    } else {
        Value::Null
    };
    let vault = s.vault.lock().map_err(failure)?;
    let rows = s.library.rows(&vault)?;
    if cmd == "clip_titles" || cmd == "clip_by_title" {
        if cmd == "clip_by_title" {
            let title = key(r, "title")?;
            let hit = if let Some(path) = r["relativePath"].as_str() {
                rows.iter().find(|row| {
                    let stored = row.relative_path.strip_suffix(".age").unwrap_or(&row.relative_path);
                    stored == path
                })
            } else {
                // Of several, the one nearest to the note that names it; else the first.
                let from = r["from"].as_str().unwrap_or_default();
                let far = |row: &ClipRow| std::cmp::Reverse(shared(from, &row.relative_path));
                rows.iter().filter(|row| row.title == title).min_by_key(|row| far(row))
                    .or_else(|| rows.iter().filter(|row| file_names(row)[0].to_lowercase() == title.to_lowercase()).min_by_key(|row| far(row)))
            };
            return Ok(hit.map_or(Value::Null, |row| reference(row)));
        }
        let text = r["text"].as_str().unwrap_or("").to_lowercase();
        return Ok(Value::Array(
            rows.iter()
                .filter(|row| row.title.to_lowercase().contains(&text))
                .take(r["limit"].as_u64().unwrap_or(30).min(200) as usize)
                .map(|row| reference(row))
                .collect(),
        ));
    }
    let id = key(if created { &item } else { r }, "id")?;
    let Some(row) = rows.iter().find(|row| row.id == id) else {
        return if cmd == "draft_drop" { Ok(Value::Null) } else { Err(missing()) };
    };
    if cmd == "clip_links" {
        return Ok(links(&rows, row));
    }
    if cmd == "draft_drop" {
        drop_draft(s, &vault, row, r["draft"].as_str())?;
        return Ok(Value::Null);
    }
    if cmd == "draft_keep" {
        keep_draft(s, row, r)?;
        return Ok(Value::Null);
    }
    // A reader reloads on clip changes. Notifying on every reload invalidates its own answer.
    let was_read = read_clips(s, &vault)?.contains(id);
    *marked = cmd == "clip_get" && r["markRead"] == true && !was_read;
    let mut doc = if cmd == "clip_get" && r["markRead"] == true {
        services::open_clip(&vault, &*s.classifier.lock().map_err(failure)?, id, true)?
    } else {
        services::read_clip(&vault, id)?
    };
    if cmd == "clip_save" || created && r["properties"].is_object() {
        if !created && r["expectedRevision"] != revision(&doc.revision) {
            return Err(conflict());
        }
        let mut changes = json!({});
        for (k, field) in [
            ("title", "title"),
            ("source", "url"),
            ("author", "author"),
            ("published", "published"),
            ("categoryId", "category"),
            ("saved", "capture_date"),
            ("tags", "tags"),
        ] {
            if let Some(v) = r["properties"].get(k) {
                changes[field] = if matches!(field, "title" | "tags") {
                    v.clone()
                } else if v.is_null() {
                    json!({"operation":"clear"})
                } else {
                    json!({"operation":"set","value":v})
                };
            }
        }
        let request=serde_json::from_value(json!({"id":id,"expected_relative_path":doc.card.relative_path,"expected_revision":doc.revision,"body":if created{&doc.markdown}else{r["markdown"].as_str().unwrap_or(&doc.markdown)},"properties":changes})).map_err(|_|invalid())?;
        let rename = r["properties"]["title"].as_str().filter(|t| !created && *t != row.title);
        if let Some(title) = rename.filter(|_| row.folder.is_some()) {
            vault.check_rename(&row.item, title).map_err(|e| vault_failure(&vault,e))?;
        }
        let result = services::edit_clip(
            &vault,
            request,
            Some(&*s.classifier.lock().map_err(failure)?),
        )?;
        s.library.vault_changed();
        if !created {
            let mut path = doc.card.relative_path;
            let mut relinked = 0;
            if let Some(title) = rename {
                // The edit is committed. Report its real path even if a later
                // rename or backlink repair races an external editor.
                if let Some(folder) = &row.folder {
                    if let Ok(moved) = vault.rename_saved_clip(id, folder, title, &result.revision) {
                        path = moved.relative_path;
                    }
                }
                if rows.iter().filter(|x| x.title == row.title).count() == 1 {
                    let old = format!("[[{}]]", row.title);
                    let new = format!("[[{title}]]");
                    for source in rows.iter().filter(|x| x.id != id && points_to(x, row)) {
                        let Ok(linked) = services::read_clip(&vault, &source.id) else { continue };
                        if linked.read_only
                            || linked.revision != source.item.revision
                            || !linked.markdown.contains(&old)
                        {
                            continue;
                        }
                        let Ok(request) = serde_json::from_value(json!({"id":source.id,"expected_relative_path":source.relative_path,"expected_revision":linked.revision,"body":linked.markdown.replace(&old,&new),"properties":{}})) else { continue };
                        let Ok(classifier) = s.classifier.lock() else { continue };
                        if services::edit_clip(&vault, request, Some(&classifier)).is_err() { continue; }
                        relinked += 1;
                    }
                }
            }
            if rename.is_some() { s.library.paths_changed(&vault); }
            // The edit is in the file: the draft it came from has done its work. Only that one goes.
            if let Some(draft) = r["draft"].as_str() {
                let _ = drop_draft(s, &vault, row, Some(draft));
            }
            return Ok(
                json!({"revision":revision(&result.revision),"relativePath":path,"relinked":relinked}),
            );
        }
        doc = services::read_clip(&vault, id)?;
    }
    if *marked {
        s.library
            .store
            .set_clips_read(
                &vault.read_vault_id().map_err(storage)?,
                &[id.to_owned()],
                true,
            )
            .map_err(storage)?;
    }
    let fm = &doc.frontmatter;
    let names = hub::category_names(s)?;
    let progress = hub::metadata(s, "progress", id)?["progress"]
        .as_f64()
        .unwrap_or_default();
    let suggested = hub::suggestions(s, &vault, &rows)?;
    // Pictures of the file, and those the unsaved edit added: a draft that is continued shows its
    // new pictures before it is saved.
    let draft = draft_of(s, &vault, row)?;
    let mut attachments = hub::attachments(&vault, row, &doc.markdown);
    if let Some(unsaved) = draft["markdown"].as_str() {
        for extra in hub::attachments(&vault, row, unsaved) {
            if !attachments.iter().any(|known| known["target"] == extra["target"]) {
                attachments.push(extra);
            }
        }
    }
    let mut result = json!({"id":id,"relativePath":row.relative_path,"folder":row.folder,"revision":revision(&doc.revision),"properties":{"title":fm.title,"source":(!fm.url.is_empty()).then_some(&fm.url),"author":fm.author,"published":fm.published,"lang":fm.lang,"site":fm.site,"dir":fm.dir,"saved":fm.date,"categoryId":fm.category.as_ref().and_then(|n|names.get(n)),"tags":fm.tags,"feedSource":fm.feed_source},"markdown":doc.markdown,"readOnly":doc.read_only,"origin":if row.folder.is_some(){"app"}else{"other"},"encrypted":row.relative_path.ends_with(".age"),"read":was_read || *marked,"rtl":row.rtl,"minutes":row.minutes,"words":doc.markdown.split_whitespace().count(),"progress":progress,"suggestedCategoryId":suggested.get(id),"links":links(&rows,row),"attachments":attachments,"draft":draft});
    if row.sealed() { result["sealed"] = json!(true); }
    Ok(result)
}

// Clone first, then validate the session that supplied the snapshot. The
// private handle cannot follow a switch while a command waits on I/O.
fn bound(handle: &AppStateHandle, catalog: &crate::catalog::Catalog, request: &Value, epoch: i64) -> Reply<AppStateHandle> {
    let state = handle.clone_state().map_err(|_| crate::catalog::changed())?;
    catalog.check(request)?;
    if request["vaultId"].as_str() != catalog.active().as_deref() || epoch != catalog.epoch() || state.feed.stop.is_cancelled() {
        return Err(crate::catalog::changed());
    }
    Ok(AppStateHandle(Arc::new(Mutex::new(Some(state)))))
}

async fn command(handle: &AppStateHandle, cmd: &'static str, mut r: Value) -> Reply<(Value, bool)> {
    let mut metadata = Default::default();
    if cmd == "clip_pictures_get" {
        // The downloads run here, off the vault; the write takes the vault and checks the clip again.
        let state = handle.clone_state().map_err(failure)?;
        return Ok((keep_pictures::get(state, r).await?, false));
    }
    if cmd == "clip_from_address" {
        let original = handle.clone_state().map_err(failure)?;
        use clipperfeed_core::{discovery, web_page};
        let page = web_page::read_capture(
            &discovery::default_fetcher(web_page::MAX_PAGE_BYTES),
            key(&r, "url")?,
            settings(&original)?["whatToSave"] == "page",
        )
        .await
        .map_err(storage)?;
        r["title"] = json!(page.title.unwrap_or_else(|| "Web clip".into()));
        metadata = page.metadata;
        r["markdown"] = json!(page.markdown);
        r["properties"] = json!({"source":page.url});
    }
    run(handle, move |s| {
        let mut marked = false;
        let value = match cmd {
        "clips_page" | "clips_groups" | "folders_tree" => listing(s, cmd, &r),
        "searches_list" | "search_save" | "search_delete" => searches::run(s, cmd, &r),
        _ if cmd.starts_with("clip_") || cmd.starts_with("draft_") => {
            let answer = clip_command(s, cmd, &r, &mut marked, metadata)?;
            if matches!(cmd, "clip_create" | "clip_from_address") {
                if let Some(id) = answer["id"].as_str() {
                    keep_pictures::start(s, id);
                }
            }
            Ok(answer)
        }
        _ => records(s, cmd, &r),
        }?;
        Ok((value, marked))
    })
    .await
}
macro_rules! data_commands{($($cmd:ident),*)=>{$(
 #[tauri::command]
 pub(crate) async fn $cmd(app:tauri::AppHandle,handle:tauri::State<'_,AppStateHandle>,request:Value)->Reply<Value>{
 let cmd=stringify!($cmd);
 let c=tauri::Manager::state::<crate::catalog::Catalog>(&app);
 let epoch=c.epoch();
  let handle=bound(&handle,&c,&request,epoch)?;
  let notify=matches!(cmd,"clip_create"|"clip_save"|"clip_from_address"|"clip_pictures_get"|"vault_settings_set"|"view_save"|"view_delete"|"views_order"|"canvas_save"|"canvas_create"|"canvas_rename"|"canvas_delete");
  let (result,marked)=command(&handle,cmd,request).await.map_err(ClipError::contract)?;
 if epoch!=c.epoch() || c.locked(){return Err(crate::catalog::changed())}
 if notify||marked{hub::changed(&app,&["clips","folders","tags","views","canvases","settings","home"])}
 Ok(result)
 }
)*}}

data_commands!(
    views_list,
    view_save,
    view_delete,
    views_order,
    canvases_list,
    canvas_create,
    canvas_get,
    canvas_save,
    canvas_rename,
    canvas_delete,
    vault_settings_get,
    vault_settings_set,
    folders_tree,
    clips_page,
    clips_groups,
    clip_titles,
    clip_by_title,
    clip_links,
    clip_create,
    clip_from_address,
    clip_get,
    clip_save,
    clip_pictures_get,
    draft_keep,
    draft_drop,
    searches_list,
    search_save,
    search_delete,
    layout_get,
    layout_set
);
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layout_removes_private_tabs_history_and_peeks() {
        let private = json!({"view":"clips.clip","params":{"id":"secret"}});
        let mut layout = json!({"cur":0,"panes":[{"active":"a","tabs":[
            {"id":"a","title":"secret","pos":0,"hist":[private]},
            {"id":"b","pos":1,"hist":[private,{"view":"home","peek":private}]}
        ]}]});
        trim_layout(&mut layout, |id| id != "secret");
        assert!(!layout.to_string().contains("secret"));
        assert_eq!(layout["panes"][0]["active"], "b");
        assert_eq!(layout["panes"][0]["tabs"][0]["pos"], 0);
    }

    #[test]
    fn links_and_pictures_as_obsidian_writes_them_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::build_state(dir.path().join("vault.db"), Some(dir.path().join("config.json"))).unwrap();
        let root = dir.path().join("notes");
        state.vault.lock().unwrap().choose_vault(&root, None).unwrap();
        let note = |n: u8, title: &str, body: &str| format!("---\nid: 3b241101-e2bb-4255-8caf-4136c566a96{n}\ntitle: {title}\n---\n{body}");
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0";
        for (path, data) in [
            ("clips/Work/Start.md", note(1, "Start", "[[Plan B]] [[Home/List]] [[Nowhere]] ![[Shot.png|200]] ![[Files/deep.png]] ![[doc.pdf]]").into_bytes()),
            ("clips/Plans/Plan B.md", note(2, "Another title", "x").into_bytes()),
            ("clips/Home/List.md", note(3, "Shopping", "x").into_bytes()),
            ("clips/Attachments/shot.png", png.to_vec()), ("clips/Files/deep.png", png.to_vec()),
        ] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), data).unwrap();
        }
        let start = clip(&state, "clip_get", &json!({"id":"3b241101-e2bb-4255-8caf-4136c566a961"})).unwrap();
        let from: Vec<_> = start["links"]["from"].as_array().unwrap().iter().map(|link| link["title"].as_str().unwrap()).collect();
        assert_eq!((from.len(), from.contains(&"Shopping"), from.contains(&"Another title")), (2, true, true), "{start}");
        assert_eq!(start["links"]["unresolved"], json!(["Nowhere"]));
        let shown: Vec<_> = start["attachments"].as_array().unwrap().iter().map(|item| item["target"].as_str().unwrap()).collect();
        assert_eq!(shown, ["Shot.png", "Files/deep.png"]);
        assert_eq!(clip(&state, "clip_by_title", &json!({"title":"plan b"})).unwrap()["id"], "3b241101-e2bb-4255-8caf-4136c566a962");
    }

    #[test]
    fn notes_of_an_imported_folder_keep_to_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::build_state(dir.path().join("vault.db"), Some(dir.path().join("config.json"))).unwrap();
        let root = dir.path().join("notes");
        state.vault.lock().unwrap().choose_vault(&root, None).unwrap();
        let id = |n: u8| format!("3b241101-e2bb-4255-8caf-4136c566a96{n}");
        let note = |n: u8, title: &str, body: &str| format!("---\nid: {}\ntitle: {title}\n---\n{body}", id(n)).into_bytes();
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0";
        for (path, data) in [
            ("clips/A/Brain/Work/Start.md", note(1, "Start", "[[Home/List]] [[Other/List]] ![[pic.png]] ![[Files/deep.png]]")),
            ("clips/A/Brain/Home/List.md", note(2, "Shopping", "x")),
            ("clips/Plan.md", note(3, "Plan", "x")), ("clips/A/Brain/Plans/Plan.md", note(4, "Plan", "x")),
            ("clips/0/pic.png", png.to_vec()), ("clips/A/Brain/Files/pic.png", png.to_vec()), ("clips/A/Brain/Files/deep.png", png.to_vec()),
        ] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), data).unwrap();
        }
        let start = clip(&state, "clip_get", &json!({"id":id(1)})).unwrap();
        let from: Vec<_> = start["links"]["from"].as_array().unwrap().iter().map(|link| link["title"].as_str().unwrap()).collect();
        assert_eq!((from, &start["links"]["unresolved"]), (vec!["Shopping"], &json!(["Other/List"])), "{start}");
        let shown: Vec<_> = start["attachments"].as_array().unwrap().iter().map(|item| item["path"].as_str().unwrap_or_default()).collect();
        assert_eq!(shown.len(), 2, "{start}");
        let pic = hub::embedded_picture(&state.vault.lock().unwrap(), "clips/A/Brain/Work", "pic.png").unwrap().0;
        assert_eq!(pic, "clips/A/Brain/Files/pic.png");
        let named = |from: Value| clip(&state, "clip_by_title", &json!({"title":"Plan","from":from})).unwrap()["id"].clone();
        assert_eq!((named(json!("clips/A/Brain/Work/Start.md")), named(json!("clips/Plan.md"))), (json!(id(4)), json!(id(3))));
    }

    #[test]
    fn pages_and_search_keep_folder_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::build_state(
            dir.path().join("vault.db"),
            Some(dir.path().join("config.json")),
        )
        .unwrap();
        state
            .vault
            .lock()
            .unwrap()
            .choose_vault(&dir.path().join("notes"), None)
            .unwrap();
        create(
            &state,
            "اختبار".into(),
            Some("Work".into()),
            "[[report]]".into(),
            String::new(),
            Default::default(),
        )
        .unwrap();
        let vault = state.vault.lock().unwrap();
        let first = state.library.rows(&vault).unwrap();
        assert!(first[0].links.contains("clips/Work/report"));
        let path = first[0].relative_path.clone();
        drop(vault);
        let hit = clip(&state, "clip_by_title", &json!({"title":"different filename","relativePath":path})).unwrap();
        assert_eq!(hit["id"], first[0].id);
        let title = &first[0].title;
        assert_eq!(clip(&state, "clip_by_title", &json!({"title":title})).unwrap()["id"], first[0].id);
        assert!(clip(&state, "clip_by_title", &json!({"title":title,"relativePath":"missing/report.md"})).unwrap().is_null());
        let vault = state.vault.lock().unwrap();
        let rows: Rows = Arc::new(
            (0..5000)
                .map(|n| {
                    let mut row = (*first[0]).clone();
                    row.id = n.to_string();
                    row.folder = Some(if n % 2 == 0 {
                        "Work/Sub".into()
                    } else {
                        "Workshop".into()
                    });
                    row.tags = vec!["research".into()];
                    Arc::new(row)
                })
                .collect(),
        );
        let mut query =
            json!({"limit":200,"query":{"folder":"Work","search":"اختبار","tag":"research"}});
        let timer = Instant::now();
        let first = page(&rows, &BTreeSet::new(), "clips_page", &query).unwrap();
        query["cursor"] = first["nextCursor"].clone();
        let result = page(&rows, &BTreeSet::new(), "clips_page", &query).unwrap();
        println!(
            "5000 clips, two filtered pages of 200: {:?}",
            timer.elapsed()
        );
        assert_eq!(result["total"], 2500);
        assert_eq!(result["items"][0]["id"], "400");
        query["query"]["folder"] = json!("Workshop");
        assert!(page(&rows, &BTreeSet::new(), "clips_page", &query).is_err());
        drop(vault);
        let canvas = records(&state, "canvas_create", &json!({"name":"test"})).unwrap();
        let request = json!({"canvas":canvas,"expectedRevision":1});
        assert_eq!(
            records(&state, "canvas_save", &request).unwrap()["revision"],
            2
        );
        assert!(records(&state, "canvas_save", &request).is_err());
        let note = clip(
            &state,
            "clip_create",
            &json!({"title":"Second","markdown":"[[اختبار]]","properties":{"author":"Example"}}),
        )
        .unwrap();
        assert_eq!(note["properties"]["author"], "Example");
        let matches = listing(&state, "clips_page", &json!({"query":{"search":"Example"}})).unwrap();
        assert_eq!(matches["total"], 1);
        assert_eq!(note["links"]["from"].as_array().unwrap().len(), 1);
        let save =
            json!({"id":note["id"],"expectedRevision":note["revision"],"markdown":"changed"});
        clip(&state, "clip_save", &save).unwrap();
        assert!(clip(&state, "clip_save", &save).is_err());
        records(&state, "canvas_delete", &json!({"id":canvas["id"]})).unwrap();
        for kind in ["view", "canvas", "settings"] {
            let saved = put(&state, kind, json!({"name":"أبحاث"})).unwrap();
            assert_eq!(list(&state, kind).unwrap(), vec![saved.clone()]);
            remove(&state, kind, saved["id"].as_str().unwrap()).unwrap();
            assert!(list(&state, kind).unwrap().is_empty());
        }
    }
    #[test]
    fn a_canvas_is_deleted_only_at_the_revision_that_was_named() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::build_state(dir.path().join("vault.db"), Some(dir.path().join("config.json"))).unwrap();
        state.vault.lock().unwrap().choose_vault(&dir.path().join("notes"), None).unwrap();
        let code = |e: &ClipError| serde_json::to_value(e).unwrap()["code"].clone();
        let ids = |state: &crate::AppState| -> Vec<Value> {
            list(state, "canvas").unwrap().iter().map(|c| c["id"].clone()).collect()
        };
        // Made empty at revision 1; another pane saves a note on it, which makes it revision 2.
        let made = records(&state, "canvas_create", &json!({"name":"Map (my changes)"})).unwrap();
        let mut theirs = made.clone();
        theirs["nodes"] = json!([{"id":"n1","type":"note","ref":null,"x":0,"y":0,"w":200,"h":90,"text":"theirs"}]);
        records(&state, "canvas_save", &json!({"canvas":theirs,"expectedRevision":1})).unwrap();
        // Deleting the empty canvas that was made: it is another one by now, and nothing is deleted.
        let refused = records(&state, "canvas_delete", &json!({"id":made["id"],"expectedRevision":1})).unwrap_err();
        assert_eq!(code(&refused), "conflict");
        let kept = records(&state, "canvas_get", &json!({"id":made["id"]})).unwrap();
        assert_eq!(kept["revision"], 2);
        assert_eq!(kept["nodes"][0]["text"], "theirs");
        // A revision that is no number is not "no revision".
        assert!(records(&state, "canvas_delete", &json!({"id":made["id"],"expectedRevision":"1"})).is_err());
        assert_eq!(ids(&state), vec![made["id"].clone()]);
        // The right revision deletes.
        assert_eq!(records(&state, "canvas_delete", &json!({"id":made["id"],"expectedRevision":2})).unwrap(), Value::Null);
        assert!(ids(&state).is_empty());
        assert_eq!(code(&records(&state, "canvas_delete", &json!({"id":made["id"],"expectedRevision":2})).unwrap_err()), "not_found");
        // Without a revision, and with null for it, the canvas is deleted whatever its revision, as before.
        for request in [json!({}), json!({"expectedRevision":null})] {
            let other = records(&state, "canvas_create", &json!({"name":"Board"})).unwrap();
            records(&state, "canvas_save", &json!({"canvas":other,"expectedRevision":1})).unwrap();
            let mut request = request;
            request["id"] = other["id"].clone();
            assert_eq!(records(&state, "canvas_delete", &request).unwrap(), Value::Null);
            assert!(ids(&state).is_empty());
        }
    }
    #[test]
    fn clips_of_the_same_second_follow_their_titles_and_pages_stay_stable() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::build_state(dir.path().join("vault.db"), Some(dir.path().join("config.json"))).unwrap();
        state.vault.lock().unwrap().choose_vault(&dir.path().join("notes"), None).unwrap();
        create(&state, "Seed".into(), Some("Work".into()), "text".into(), String::new(), Default::default()).unwrap();
        let seed = {
            let vault = state.vault.lock().unwrap();
            state.library.rows(&vault).unwrap()[0].clone()
        };
        let make = |id: &str, title: &str, at: &str| {
            let mut row = (*seed).clone();
            row.id = id.into();
            row.title = title.into();
            row.saved_at = Some(at.into());
            Arc::new(row)
        };
        let same = "2026-12-25T10:00:00Z";
        // Ids are in the order the owner saw: 34, 32, 33, 28.
        let mut list = vec![
            make("a", "Notebook 34", same), make("b", "Notebook 32", same), make("c", "Notebook 33", same),
            make("d", "Notebook 28", same), make("e", "Notebook 4", same), make("f", "notebook 100", same),
            make("g", "Notebook 4", same), make("h", "Earlier", "2026-12-24T10:00:00Z"), make("i", "Later", "2026-12-26T10:00:00Z"),
        ];
        list.sort_by(newest_first);
        let rows: Rows = Arc::new(list);
        let titles = |sort: &str| {
            // Read in pages of two, each from the cursor of the one before.
            let (mut out, mut cursor) = (Vec::new(), Value::Null);
            loop {
                let answer = page(&rows, &BTreeSet::new(), "clips_page", &json!({"limit":2,"cursor":cursor,"query":{"sort":sort}})).unwrap();
                for item in answer["items"].as_array().unwrap() {
                    out.push(format!("{}:{}", item["title"].as_str().unwrap(), item["id"].as_str().unwrap()));
                }
                cursor = answer["nextCursor"].clone();
                if cursor.is_null() {
                    return out;
                }
            }
        };
        let tied = ["Notebook 4:e", "Notebook 4:g", "Notebook 28:d", "Notebook 32:b", "Notebook 33:c", "Notebook 34:a", "notebook 100:f"];
        let around = |first: &str, last: &str| std::iter::once(first).chain(tied).chain(std::iter::once(last)).map(String::from).collect::<Vec<_>>();
        assert_eq!(titles("new"), around("Later:i", "Earlier:h"));
        assert_eq!(titles("old"), around("Earlier:h", "Later:i"));
        assert_eq!(titles("title"), ["Earlier:h", "Later:i"].into_iter().chain(tied).map(String::from).collect::<Vec<_>>());
        // Sorting by something every clip shares keeps the same order, and so does asking twice.
        assert_eq!(titles("minutes"), titles("new"));
        assert_eq!(titles("new"), titles("new"));
    }
}

fn trim_layout(layout: &mut Value, keep: impl Fn(&str) -> bool) {
    let allowed = |loc: &Value| loc["view"] != "clips.clip" || loc["params"]["id"].as_str().is_some_and(&keep);
    let Some(panes) = layout.get_mut("panes").and_then(Value::as_array_mut) else { return };
    panes.retain_mut(|pane| {
        let active = pane["active"].clone();
        let Some(tabs) = pane.get_mut("tabs").and_then(Value::as_array_mut) else { return true };
        let index = tabs.iter().position(|t| t["id"] == active).unwrap_or_default();
        tabs.retain_mut(|tab| {
            let pos = tab["pos"].as_u64().unwrap_or(0) as usize;
            let Some(hist) = tab.get_mut("hist").and_then(Value::as_array_mut) else { return true };
            if hist.get(pos).is_some_and(|loc| !allowed(loc)) { return false; }
            let next = hist.iter().take(pos).filter(|loc| allowed(loc)).count();
            hist.retain(&allowed);
            for loc in hist.iter_mut() {
                if !allowed(&loc["peek"]) { loc["peek"] = Value::Null; }
            }
            if hist.is_empty() { return false; }
            tab["pos"] = json!(next);
            true
        });
        if tabs.is_empty() { return false; }
        if !tabs.iter().any(|t| t["id"] == active) {
            let next = tabs[index.min(tabs.len()-1)]["id"].clone();
            pane["active"] = next;
        }
        true
    });
    let count = panes.len();
    if count == 0 { *layout = Value::Null; }
    else if layout["cur"].as_u64().unwrap_or(0) >= count as u64 { layout["cur"] = json!(count-1); }
}

/// Called with the vault held after conversion, while the folder key is still available.
/// Restartable: only plaintext drafts need wrapping, and a busy checkpoint fails the job.
pub(crate) fn scrub(s: &AppState, vault: &VaultService, path: &str) -> Reply<()> {
    use rusqlite::OptionalExtension;
    let root = services::vault_root(vault)?;
    let dir = root.join(CLIPS_DIR).join(path);
    if clipperfeed_core::folder_keys::folder_state(root,path) != clipperfeed_core::folder_keys::FolderState::Open
        || clipperfeed_core::storage::folder_ticket(&dir).is_none() { return Err(missing()); }
    let scope = vault.classifier_scope().ok_or_else(missing)?;
    let report = vault.scan().map_err(storage)?;
    if report.issues.iter().any(|issue| issue.path.starts_with(&dir)) { return Err(conflict()); }
    let mut ids = BTreeSet::new();
    for item in report.items.into_iter().filter(|item| item.path.starts_with(&dir)) {
        ids.insert(item.id.clone());
        let doc = services::document(vault,item)?;
        for picture in keep_pictures::web_pictures(&doc.markdown) {
            s.library.pictures.discard(&picture.address).map_err(storage)?;
        }
    }
    let db = db(s)?;
    let tx = index_transaction(&db).map_err(failure)?;
    let exists = |table:&str| tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name=?)",[table],|r|r.get::<_,bool>(0)).map_err(failure);
    let indexed = exists("clip_index")?;
    let filed = exists("filed")?;
    let bridge = exists("bridge_operations")?;
    let mut labels = Vec::new();
    for id in &ids {
        if indexed {
            tx.execute("DELETE FROM folded_clips_v2 WHERE rowid IN (SELECT rowid FROM clip_index WHERE id=?)",[id]).map_err(failure)?;
            tx.execute("DELETE FROM clip_index WHERE id=?",[id]).map_err(failure)?;
            tx.execute("DELETE FROM clip_history WHERE id=?",[id]).map_err(failure)?;
        }
        if filed { tx.execute("DELETE FROM filed WHERE json_extract(data,'$.clipId')=?",[id]).map_err(failure)?; }
        if bridge {
            tx.execute("DELETE FROM bridge_operations WHERE json_extract(result_json,'$.itemId')=? OR json_extract(result_json,'$.clipId')=?", [id,id]).map_err(failure)?;
        }
        labels.push(format!("{scope}{id}"));
        let draft: Option<String> = tx.query_row("SELECT value FROM library_documents WHERE kind='draft' AND id=?",[id],|r|r.get(0)).optional().map_err(failure)?;
        if let Some(raw) = draft {
            let draft: Value = serde_json::from_str(&raw).map_err(failure)?;
            if draft["sealed"].is_null() {
                let wrapped = wrap_draft(&dir.join("draft.age"),&draft)?;
                tx.execute("UPDATE library_documents SET value=? WHERE kind='draft' AND id=?",params![wrapped.to_string(),id]).map_err(failure)?;
            }
        }
    }
    let layout: Option<String> = tx.query_row("SELECT value FROM library_documents WHERE kind='layout' AND id='window'",[],|r|r.get(0)).optional().map_err(failure)?;
    if let Some(raw) = layout {
        let mut value:Value = serde_json::from_str(&raw).map_err(failure)?;
        trim_layout(&mut value["layout"],|id| !ids.contains(id));
        tx.execute("UPDATE library_documents SET value=? WHERE kind='layout' AND id='window'",[value.to_string()]).map_err(failure)?;
    }
    if indexed {
        tx.execute("INSERT INTO folded_clips_v2(folded_clips_v2) VALUES('optimize')",[]).map_err(failure)?;
    }
    tx.commit().map_err(failure)?;
    // Classification builds its model from the remaining evidence on each call.
    s.classifier.lock().map_err(failure)?.reconcile_vault(std::iter::empty(),&labels,&[]).map_err(failure)?;
    s.library.purge_folders();
    db.execute_batch("VACUUM").map_err(failure)?;
    let busy: i64 = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)",[],|r|r.get(0)).map_err(failure)?;
    if busy != 0 { return Err(failure("busy")); }
    Ok(())
}
