//! Window adapters. All vault requests pass catalog::gate before dispatch.
use super::*;
use crate::{catalog::Catalog, undo};
use tauri::{Emitter, Manager};
pub(crate) mod output;
mod reader;
pub(crate) mod search;
pub(crate) mod snapshot;

fn strings(r: &Value, k: &str) -> Reply<Vec<String>> {
    serde_json::from_value(r[k].clone()).map_err(|_| invalid())
}
fn boolean(r: &Value, k: &str) -> Reply<bool> {
    r[k].as_bool().ok_or_else(invalid)
}
fn uuid(v: &str) -> Reply<uuid::Uuid> {
    v.parse().map_err(|_| invalid())
}
fn token(r: &Value, cmd: &'static str, v: Value) -> Reply<Value> {
    undo::keep(key(r, "vaultId")?, cmd, v)
}
fn restore_token(r: &Value, cmd: &str, work: impl FnOnce(&mut Value) -> Reply<Value>) -> Reply<Value> {
    undo::attempt(key(r, "vaultId")?, cmd, key(r, "token")?, work)
}
fn failed(ids: Vec<String>) -> Vec<Value> {
    ids.into_iter()
        .map(|id| json!({"id":id,"code":"storage_failure"}))
        .collect()
}

fn folders(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    let path = r["path"].as_str().ok_or_else(invalid)?;
    let mut default = settings(s)?["defaultFolder"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let mut changed = false;
    let undo;
    {
        let vault = s.vault.lock().map_err(failure)?;
        let paths = vault.list_folders().map_err(failure)?;
        if cmd != "folder_add" && !path.is_empty() && !paths.iter().any(|p| p == path) {
            return Err(missing());
        }
        match cmd {
            "folder_add" => {
                if paths.iter().any(|p| p == path) {
                    return Err(ClipError::new("already_exists", "Choose another name."));
                }
                vault
                    .create_folder(path)
                    .map_err(|e| vault_failure(&vault, e))?;
                undo = token(r, "clips_remove_undo", json!({"paths":[],"moves":[],"remove":[path]}))?
            }
            "folder_reveal" => {
                open::that(services::vault_root(&vault)?.join(CLIPS_DIR).join(path))
                    .map_err(failure)?;
                return Ok(Value::Null);
            }
            "folder_set_default" => {
                undo = token(r, "clips_remove_undo", json!({"paths":[],"moves":[],"default":default}))?;
                default = path.into();
                changed = true
            }
            _ => {
                if path.is_empty() {
                    return Err(invalid());
                }
                if let Some(c) = s.ui.current().and_then(|app| app.try_state::<Catalog>()) {
                    crate::migration::folder_job::guard_move(&c, key(r, "vaultId")?, path)?;
                }
                if let Some(app) = s.ui.current() {
                    if let Some(import) = app.try_state::<crate::obsidian_import::Import>() {
                        import.guard_move(key(r, "vaultId")?, path)?;
                    }
                }
                let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
                let join = |p: &str, n: &str| {
                    if p.is_empty() {
                        n.to_owned()
                    } else {
                        format!("{p}/{n}")
                    }
                };
                let dest = match cmd {
                    "folder_rename" => {
                        let name = key(r, "name")?;
                        if name.contains(['/', '\\']) {
                            return Err(invalid());
                        }
                        join(parent, name)
                    }
                    "folder_move" => join(r["parent"].as_str().ok_or_else(invalid)?, name),
                    "folder_delete" => {
                        // The ordinary delete path would move every clip to Inbox.
                        let dir = services::vault_root(&vault)?.join(CLIPS_DIR).join(path);
                        if !clipperfeed_core::storage::folders_under(&dir).is_empty() {
                            return Err(conflict());
                        }
                        if path.eq_ignore_ascii_case("Inbox") {
                            return Err(invalid());
                        }
                        if !paths.iter().any(|p| p == "Inbox") {
                            vault.create_folder("Inbox").map_err(failure)?;
                        }
                        String::new()
                    }
                    _ => return Err(invalid()),
                };
                if !dest.is_empty() {
                    if within(&dest.to_lowercase(), &path.to_lowercase())
                        || paths.iter().any(|p| p.eq_ignore_ascii_case(&dest))
                    {
                        return Err(conflict());
                    }
                    vault.relocate_folder(path, &dest).map_err(|e| vault_failure(&vault,e))?;
                    s.library.folder_relocated(path, &dest);
                    s.library.paths_changed(&vault);
                    undo = token(r,"clips_remove_undo",json!({"rename":[dest,path],"default":default}))?;
                } else {
                    let mut affected: Vec<_> = paths.iter().filter(|p| within(p, path)).collect();
                    affected.sort_by_key(|p| p.len());
                    let rows = s.library.rows(&vault)?;
                    drop(vault);
                    let mut action = json!({"paths":affected,"moves":[],"default":default});
                    let result = (|| -> Reply<()> {
                        for p in affected.iter().rev() {
                            let ids: Vec<_> = rows.iter().filter(|x| x.folder.as_ref() == Some(*p))
                                .map(|x| x.id.clone()).collect();
                            if !ids.is_empty() {
                                let moved = move_clips(s, &ids, "Inbox", |_| true)?;
                                action["moves"].as_array_mut().unwrap().push(json!({"folder":p,"ids":moved.ids,"from":"Inbox"}));
                                if !moved.failed.is_empty() { return Err(conflict()); }
                            }
                            s.vault.lock().map_err(failure)?.finish_filing_folder(p).map_err(|_| conflict())?;
                            s.library.folder_removed(p);
                        }
                        Ok(())
                    })();
                    if let Err(error) = result {
                        if restore_action(s,&mut action).is_err() {
                            let undo = token(r,"clips_remove_undo",action)?;
                            return Err(error.detail(json!({"undo":undo})));
                        }
                        return Err(error);
                    }
                    undo = token(r,"clips_remove_undo",action)?;
                }
                if within(&default, path) {
                    default = if dest.is_empty() { "Inbox".into() } else { format!("{dest}{}", &default[path.len()..]) };
                    changed = true
                }
            }
        }
    }
    if changed {
        records(
            s,
            "vault_settings_set",
            &json!({"change":{"defaultFolder":default}}),
        ).map_err(|e| e.detail(json!({"undo":undo})))?;
    }
    let mut tree = listing(s, "folders_tree", r).map_err(|e| e.detail(json!({"undo":undo})))?;
    if !undo.is_null() {
        tree["undo"] = undo;
    }
    Ok(tree)
}

pub(super) fn category_names(s: &AppState) -> Reply<BTreeMap<String, String>> {
    Ok(s.classifier
        .lock()
        .map_err(failure)?
        .list_categories()
        .map_err(failure)?
        .into_iter()
        .map(|c| (c.name, c.id.to_string()))
        .collect())
}
pub(super) fn category_name(s: &AppState, id: &Value) -> Reply<Option<String>> {
    if id.is_null() {
        return Ok(None);
    }
    category_names(s)?
        .into_iter()
        .find(|(_, v)| id == v)
        .map(|(k, _)| Some(k))
        .ok_or_else(missing)
}
fn set_labels(s: &AppState, ids: &[String], category: Option<uuid::Uuid>) -> Reply<()> {
    let vault = s.vault.lock().map_err(failure)?;
    let rows = s.library.rows(&vault)?;
    let scope = vault.classifier_scope().ok_or_else(missing)?;
    let classifier = s.classifier.lock().map_err(failure)?;
    s.library.vault_changed();
    for id in ids {
        let row = rows.iter().find(|x| &x.id == id).ok_or_else(missing)?;
        let outcome = services::change_clip_label(
            &vault,
            &classifier,
            &format!("{scope}{id}"),
            &row.item.revision,
            category,
        )?;
        if let Some(label) = outcome.label.filter(|l| agent_tools::in_clips(&l.clip_path)) {
            let key = format!("{scope}{id}");
            let payload = clipperfeed_plugin_host::ClipClassifiedPayload {
                item_id: id.clone(),
                vault_id: crate::plugin_commands::classifier_key_parts(&key).map_or("", |(v, _)| v).into(),
                classification: clipperfeed_plugin_host::ClipClassification {
                    source: "user".into(), category_id: Some(label.category_id.to_string()),
                    category_name: classifier.list_categories().ok().and_then(|all|
                        all.into_iter().find(|c| c.id == label.category_id).map(|c| c.name)),
                    confidence: Some(1.0),
                },
                classified_at: crate::now_unix_millis(),
            };
            s.plugin_bus.emit(clipperfeed_plugin_host::PluginEventType::ClipClassified, json!(payload));
        }
    }
    // Undo clears the label. Recompute with the new file and evidence revisions.
    if category.is_none() {
        for id in ids {
            let key = format!("{scope}{id}");
            let Ok(doc) = services::read_clip(&vault, id) else { continue };
            if doc.sealed { continue; }
            let stamp = crate::classify_document(&vault, &classifier, key.clone(), doc);
            if let Ok(mut pending) = s.inference.pending.lock() {
                pending.retain(|(k, _)| k != &key);
                if pending.len() >= 128 { pending.pop_front(); }
                pending.push_back((key, tokio::sync::watch::channel(Some(stamp)).1));
            }
        }
    }
    Ok(())
}
fn categories(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    let _lock = s.library.settings.lock().map_err(failure)?;
    let pending = list(s, "category_rename")?;
    let mut id = None;
    if cmd == "category_add" {
        id = Some(
            s.classifier
                .lock()
                .map_err(failure)?
                .create_category(key(r, "name")?)
                .map_err(|_| invalid())?
                .id,
        );
    }
    if matches!(cmd, "category_rename" | "category_delete") {
        let current = category_name(s, &r["id"])?.ok_or_else(invalid)?;
        let cid = uuid(key(r, "id")?)?;
        let work = pending.iter().find(|v| v["id"] == r["id"]);
        if let Some(work) = work {
            if cmd != "category_rename" || work["next"] != key(r, "name")?.trim() {
                return Err(conflict());
            }
        }
        let prev = work.and_then(|v| v["old"].as_str()).unwrap_or(&current).to_owned();
        let ids = {
            let vault = s.vault.lock().map_err(failure)?;
            let rows = s.library.rows(&vault)?;
            let mut ids = Vec::new();
            for row in rows.iter().filter(|x| x.category.as_ref() == Some(&prev)) {
                let doc = services::read_clip(&vault, &row.id)?;
                if doc.read_only || doc.revision != row.item.revision {
                    return Err(conflict());
                }
                ids.push(row.id.clone());
            }
            ids
        };
        let to = if cmd == "category_rename" {
            let name = key(r, "name")?.trim();
            if work.is_none() {
                put(s, "category_rename", json!({"id":cid,"old":prev,"next":name}))?;
            }
            let renamed = s.classifier.lock().map_err(failure)?.rename_category(cid, name);
            let next = match renamed {
                Ok(next) => next,
                Err(_) => {
                    if work.is_none() { remove(s, "category_rename", key(r,"id")?)?; }
                    return Err(conflict());
                }
            };
            id = Some(cid);
            set_labels(s, &ids, id)?;
            Some(next.name)
        } else {
            if r["moveFeedsTo"] == r["id"] {
                return Err(invalid());
            }
            let next = category_name(s, &r["moveFeedsTo"])?;
            set_labels(s, &ids, None)?;
            s.classifier
                .lock()
                .map_err(failure)?
                .delete_category(cid)
                .map_err(failure)?;
            next
        };
        s.library
            .store
            .rename_feed_category(&prev, to.as_deref())
            .map_err(failure)?;
        if cmd == "category_rename" {
            remove(s, "category_rename", key(r,"id")?)?;
        }
    }
    let mut all = categories_now(s)?;
    let counts = s.library.store.counts(None).map_err(failure)?;
    let mut unread = BTreeMap::new();
    for sub in s
        .subscriptions
        .lock()
        .map_err(failure)?
        .list()
        .map_err(failure)?
    {
        if let Some(topic) = sub.topic {
            *unread.entry(topic).or_insert(0u64) +=
                counts.get(&sub.id).map_or(0, |c| c.unread as u64)
        }
    }
    let mut result = vec![];
    for cat in &mut all {
        if cat.id.is_none() {
            // Do not recreate the old classifier row while a rename is being retried.
            if pending.iter().any(|v| v["old"] == cat.name) { continue; }
            cat.id = Some(
                s.classifier
                    .lock()
                    .map_err(failure)?
                    .create_category(&cat.name)
                    .map_err(failure)?
                    .id,
            )
        }
        let mut v = json!(cat);
        v["unread"] = json!(unread.get(&cat.name).copied().unwrap_or_default());
        if id.is_some() && cat.id == id {
            return Ok(v);
        }
        result.push(v)
    }
    if id.is_some() {
        return Err(missing());
    }
    Ok(json!(result))
}
pub(super) fn metadata(s: &AppState, kind: &str, id: &str) -> Reply<Value> {
    use rusqlite::OptionalExtension;
    let data: Option<String> = db(s)?
        .query_row(
            "SELECT value FROM library_documents WHERE kind=?1 AND id=?2",
            params![kind, id],
            |r| r.get(0),
        )
        .optional()
        .map_err(failure)?;
    Ok(data
        .map(|x| serde_json::from_str(&x))
        .transpose()
        .map_err(failure)?
        .unwrap_or_default())
}
fn restore_action(s: &AppState, action: &mut Value) -> Reply<Value> {
    if let Some(t) = action.as_str() {
        return Ok(json!({"restored":restore_clips(s,t)?}));
    }
    let mut count = 0;
    if let Some(rename) = action["rename"].as_array() {
        let vault = s.vault.lock().map_err(failure)?;
        let from = rename[0].as_str().ok_or_else(invalid)?;
        let to = rename[1].as_str().ok_or_else(invalid)?;
        count = s.library.rows(&vault)?.iter().filter(|row| row.folder.as_deref().is_some_and(|p| within(p,from))).count();
        vault.relocate_folder(from,to).map_err(|_|conflict())?;
        s.library.folder_relocated(from,to);
        s.library.paths_changed(&vault);
        action["rename"] = Value::Null;
    }
    if let Some(moves) = action["moves"].as_array() {
        let vault = s.vault.lock().map_err(failure)?;
        let rows = s.library.rows(&vault)?;
        for m in moves {
            for id in strings(m,"ids")? {
                if !rows.iter().any(|x| x.id == id && x.folder.as_deref() == m["from"].as_str()) {
                    return Err(conflict());
                }
            }
        }
        let existing = vault.list_folders().map_err(failure)?;
        for p in strings(action,"paths")? {
            if !existing.contains(&p) { vault.create_folder(&p).map_err(|_|conflict())?; }
        }
        drop(vault);
        for m in action["moves"].as_array_mut().unwrap() {
            let ids = strings(m,"ids")?;
            if ids.is_empty() { continue; }
            let mut confirmed = HashMap::new();
            if m["leave"] == true {
                let from = m["from"].as_str().ok_or_else(invalid)?;
                for id in &ids { confirmed.insert(id.clone(), from.to_owned()); }
            }
            let moved = move_clips_checked(s, &ids, m["folder"].as_str().ok_or_else(invalid)?, |_| true, &confirmed, Some(m))?;
            m["ids"] = json!(moved.failed);
            if !moved.failed.is_empty() { return Err(conflict()); }
            count += moved.ids.len();
        }
    }
    if action["remove"].is_array() {
        let vault = s.vault.lock().map_err(failure)?;
        for path in strings(action,"remove")? {
            vault.remove_empty_folder(&path).map_err(|_|conflict())?;
            s.library.folder_removed(&path);
        }
    }
    if action["default"].is_string() {
        records(s,"vault_settings_set",&json!({"change":{"defaultFolder":action["default"]}}))?;
    }
    Ok(json!({"restored":count}))
}

fn bulk(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    match cmd {
        "clips_mark" => {
            let read = boolean(r, "read")?;
            let vault = s.vault.lock().map_err(failure)?;
            let seen = read_clips(s, &vault)?;
            let wanted: BTreeSet<_> = strings(r, "ids")?.into_iter().collect();
            let ids: Vec<_> = s
                .library
                .rows(&vault)?
                .iter()
                .filter(|row| wanted.contains(&row.id) && seen.contains(&row.id) != read)
                .map(|row| row.id.clone())
                .collect();
            s.library
                .store
                .set_clips_read(&vault.read_vault_id().map_err(failure)?, &ids, read)
                .map_err(failure)?;
            Ok(json!({"changed":ids}))
        }
        "clips_set_category" => {
            let _lock = s.library.settings.lock().map_err(failure)?;
            let ids = strings(r, "ids")?;
            let category = r["categoryId"].as_str().map(uuid).transpose()?;
            if !r["categoryId"].is_null() && category.is_none() {
                return Err(invalid());
            }
            set_labels(s, &ids, category)?;
            Ok(json!({"changed":ids}))
        }
        "clips_move_to" => {
            let dest = r["folder"].as_str().ok_or_else(invalid)?;
            let ids = strings(r, "ids")?;
            let confirmed = match r.get("confirmedFrom") {
                Some(value) => serde_json::from_value(value.clone()).map_err(|_| invalid())?,
                None => HashMap::new(),
            };
            let moved = move_clips_checked(s, &ids, dest, |_| true, &confirmed, None)?;
            let moves = moved.undo;
            let undo = if moves.is_empty() {
                Value::Null
            } else {
                token(r, "clips_remove_undo", json!({"paths":[],"moves":moves}))?
            };
            let failures: Vec<_> = moved.failed.iter().map(|id| {
                let code = if moved.draft_failures.contains(id) { "draft_needs_save" } else { "storage_failure" };
                json!({"id":id,"code":code})
            }).collect();
            Ok(json!({"moved":moved.ids,"failed":failures,"undo":undo}))
        }
        "clips_remove" => {
            let deleted = delete_clips(s, &strings(r, "ids")?)?;
            let undo = if deleted.deleted > 0 {
                token(r, "clips_remove_undo", json!(deleted.token))?
            } else {
                Value::Null
            };
            Ok(json!({"deleted":deleted.deleted,"failed":failed(deleted.failed),"undo":undo}))
        }
        "clips_remove_undo" => undo::attempt(key(r,"vaultId")?, cmd, key(r,"token")?, |action| restore_action(s,action)),
        "tags_list" => {
            let mut tags = BTreeMap::new();
            for row in s.library.rows(&*s.vault.lock().map_err(failure)?)?.iter() {
                for tag in &row.tags {
                    *tags.entry(tag.clone()).or_insert(0) += 1
                }
            }
            Ok(Value::Array(
                tags.into_iter()
                    .map(|(tag, clips)| json!({"tag":tag,"clips":clips}))
                    .collect(),
            ))
        }
        _ => {
            let vault = s.vault.lock().map_err(failure)?;
            let rows = s.library.rows(&vault)?;
            let note = |x: &ClipRow| json!({"id":x.id,"title":x.title,"path":x.relative_path});
            if cmd == "other_notes" {
                return Ok(Value::Array(
                    rows.iter()
                        .filter(|x| x.folder.is_none())
                        .map(|x| note(x))
                        .collect(),
                ));
            }
            let id = key(r, "id")?;
            let row = rows.iter().find(|x| x.id == id).ok_or_else(missing)?;
            match cmd {
                "other_note_get" if row.folder.is_none() => Ok(
                    json!({"note":note(row),"markdown":services::read_clip(&vault,id)?.markdown}),
                ),
                "clip_progress_set" => {
                    let progress = r["progress"]
                        .as_f64()
                        .filter(|p| (0.0..=100.0).contains(p))
                        .ok_or_else(invalid)?;
                    put(
                        s,
                        "progress",
                        json!({"id":id,"progress":progress,"at":chrono::Utc::now().timestamp()}),
                    )?;
                    Ok(Value::Null)
                }
                "clip_suggestion_dismiss" => {
                    put(
                        s,
                        "dismiss",
                        json!({"id":id,"revision":revision(&row.item.revision)}),
                    )?;
                    Ok(Value::Null)
                }
                "clip_picture_add" | "clip_picture_save_copy" => attachment(s, &vault, row, cmd, r),
                _ => Err(missing()),
            }
        }
    }
}

pub(super) fn picture_url(target: Option<&str>) -> Value {
    json!(target.map(|t| format!(
        "{}{}",
        if cfg!(windows) { "http://picture.localhost/" } else { "picture://localhost/" },
        url::form_urlencoded::byte_serialize(t.as_bytes())
            .collect::<String>()
            .replace('+', "%20")
    )))
}
fn write_new(s: &AppState, path: &Path, bytes: &[u8]) -> Reply<()> {
    use std::io::Write;
    let catalog = s.ui.0.get().map(|app| tauri::Manager::state::<Catalog>(app));
    crate::services::check_destination(catalog.as_deref(), path)?;
    let mut file = std::fs::File::create_new(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            ClipError::new("already_exists", "Choose a new file name.")
        } else {
            failure(e)
        }
    })?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(failure)
}
fn attachment(s: &AppState, vault: &VaultService, row: &ClipRow, cmd: &str, r: &Value) -> Reply<Value> {
    use base64::Engine;
    let folder = row.relative_path.rsplit_once('/').map_or("", |p| p.0);
    if cmd == "clip_picture_save_copy" {
        let target =
            resolve_link(folder, &percent_decoded(key(r, "target")?)).ok_or_else(invalid)?;
        let picture = vault_picture(vault, &target).ok_or_else(missing)?;
        let path = Path::new(key(r, "path")?);
        if !path.is_absolute() {
            return Err(invalid());
        }
        write_new(s, path, &picture.bytes)?;
        return Ok(Value::Null);
    }
    let raw = key(r, "data")?;
    if raw.len() > MAX_PICTURE_BYTES as usize * 2 {
        return Err(invalid());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(raw.split_once(";base64,").map_or(raw, |x| x.1))
        .map_err(|_| invalid())?;
    if bytes.len() > MAX_PICTURE_BYTES as usize {
        return Err(invalid());
    }
    let ext = match picture_type(&bytes) {
        Some("image/png") => "png",
        Some("image/jpeg") => "jpg",
        Some("image/gif") => "gif",
        Some("image/webp") => "webp",
        _ => return Err(invalid()),
    };
    let target = format!("{}.{}", uuid::Uuid::new_v4(), ext);
    vault.save_attachment(row.folder.as_deref().ok_or_else(invalid)?, &target, &bytes).map_err(failure)?;
    Ok(
        json!({"target":target,"sizeBytes":bytes.len(),"url":picture_url(Some(&format!("vault:{folder}/{target}")))}),
    )
}
/// `![[picture.png]]` and `![[picture.png|200]]`, as Obsidian writes them.
fn embedded(body: &str) -> impl Iterator<Item = (usize, &str)> {
    body.match_indices("![[").filter_map(|(at, _)| {
        let target = body[at + 3..].split_once("]]")?.0.split(['|', '#']).next()?.trim();
        (!target.is_empty() && !target.contains(['\n', ':'])).then_some((at, target))
    })
}
/// Obsidian finds such a picture beside the note, by its path from the top, or by its name alone
/// wherever it is. The top may be any folder above the note, where a vault of Obsidian was brought to;
/// the nearest picture wins.
pub(super) fn embedded_picture(vault: &VaultService, folder: &str, target: &str) -> Option<(String, crate::library::Picture)> {
    clipperfeed_core::vault::picture_name(target).then_some(())?;
    let above = || std::iter::successors(Some(folder), |dir| dir.rsplit_once('/').map(|(dir, _)| dir));
    for path in above().chain([""]).filter_map(|dir| resolve_link(dir, target)) {
        if let Some(pic) = vault_picture(vault, &path) {
            return Some((path, pic));
        }
    }
    if target.contains('/') {
        return None;
    }
    let root = crate::services::vault_root(vault).ok()?;
    // From the folder of the note outwards. What was looked through is not looked through again.
    let mut done = None;
    for top in above().filter(|dir| *dir == "clips" || dir.starts_with("clips/")).map(|dir| root.join(dir)) {
        let mut dirs = vec![top.clone()];
        while let Some(dir) = dirs.pop() {
            if done.as_ref() == Some(&dir) {
                continue;
            }
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let Ok(kind) = entry.file_type() else { continue };
                if kind.is_dir() {
                    dirs.push(entry.path());
                    continue;
                }
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                let name = name.strip_suffix(".age").unwrap_or(name);
                if kind.is_file() && name.to_lowercase() == target.to_lowercase() {
                    let path = entry.path().with_file_name(name);
                    let path = path.strip_prefix(&root).ok()?.to_str()?.replace('\\', "/");
                    if let Some(pic) = vault_picture(vault, &path) {
                        return Some((path, pic));
                    }
                }
            }
        }
        done = Some(top);
    }
    None
}
pub(super) fn attachments(vault: &VaultService, row: &ClipRow, body: &str) -> Vec<Value> {
    let folder = row.relative_path.rsplit_once('/').map_or("", |p| p.0);
    // A picture still on the web is shown through the app's guarded picture service, like the ones on cards,
    // and is what "Get pictures" can bring in. Found the way that action finds them.
    let mut found: Vec<(usize, Value)> = crate::library::keep_pictures::web_pictures(body).into_iter().map(|picture| {
        let target = picture.address;
        (picture.span.start, json!({"target":target,"sizeBytes":0,"url":picture_url(Some(&format!("clip:{target}"))),"remote":true}))
    }).collect();
    found.extend(clipperfeed_core::web_page::destinations(body, true).into_iter().filter_map(|(spot, target)| {
        if target.starts_with("http://") || target.starts_with("https://") {
            return None;
        }
        let path = resolve_link(folder, &percent_decoded(&target))?;
        let pic = vault_picture(vault, &path)?;
        Some((spot.start, json!({"target":target,"sizeBytes":pic.bytes.len(),"url":picture_url(Some(&format!("vault:{path}")))})))
    }));
    found.extend(embedded(body).filter_map(|(at, target)| {
        let (path, pic) = embedded_picture(vault, folder, target)?;
        Some((at, json!({"target":target,"sizeBytes":pic.bytes.len(),"url":picture_url(Some(&format!("vault:{path}")))})))
    }));
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, picture)| picture).collect()
}
pub(super) fn suggestions(
    s: &AppState,
    vault: &VaultService,
    rows: &Rows,
) -> Reply<HashMap<String, String>> {
    let mut result = HashMap::new();
    let Some(scope) = vault.classifier_scope() else {
        return Ok(result);
    };
    let rev = s
        .classifier
        .lock()
        .map_err(failure)?
        .evidence_revision()
        .map_err(failure)?
        .to_string();
    let pending = s.inference.pending.lock().map_err(failure)?;
    for (k, rx) in pending.iter().rev() {
        let Some(id) = k.strip_prefix(&scope) else {
            continue;
        };
        let current = rx.borrow();
        let Some(Ok(stamp)) = current.as_ref() else {
            continue;
        };
        let Some(cat) = &stamp.suggestion.category else {
            continue;
        };
        if stamp.evidence_revision == rev
            && rows
                .iter()
                .any(|x| !x.sealed() && x.id == id && x.item.revision == stamp.selection.revision)
            && metadata(s, "dismiss", id)?["revision"] != revision(&stamp.selection.revision)
        {
            result
                .entry(id.to_string())
                .or_insert_with(|| cat.category_id.clone());
        }
    }
    Ok(result)
}
pub(crate) fn changed(app: &tauri::AppHandle, kinds: &[&str]) {
    let Some(c) = app.try_state::<Catalog>() else {
        return;
    };
    let epoch = c.epoch();
    let Some(id) = &c.active() else { return };
    let _ = app.emit(
        "vault-data-changed",
        json!({"vaultId":id,"generation":epoch,"kinds":kinds}),
    );
    if kinds.contains(&"articles") || kinds.contains(&"feeds") {
        let app = app.clone();
        let id = id.clone();
        tauri::async_runtime::spawn_blocking(move || {
            if let Ok(s) = app.state::<AppStateHandle>().clone_state() {
                if let Ok(counts) = reader::counts(&s) {
                    if s.feed.stop.is_cancelled() || app.state::<Catalog>().epoch()!=epoch {return}
                    let _ = app.emit("feeds-counts", json!({"vaultId":id,"counts":counts}));
                }
            }
        });
    }
}
fn data(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    if cmd.starts_with("learning_") {
        snapshot::learning(s, cmd, r)
    } else if cmd.starts_with("folder_") {
        folders(s, cmd, r)
    } else if cmd.starts_with("categor") {
        categories(s, cmd, r)
    } else if cmd.starts_with("article") {
        reader::articles(s, cmd, r)
    } else if cmd.starts_with("feed") {
        reader::subscriptions(s, cmd, r)
    } else if cmd.starts_with("opml_") {
        reader::opml(s, cmd, r)
    } else if cmd.starts_with("home_") || cmd.starts_with("search_") || cmd == "switcher_find" {
        search::query(s, cmd, r)
    } else {
        bulk(s, cmd, r)
    }
}
fn found_feeds(s:&AppState,candidates:Vec<crate::services::FeedCandidate>)->Reply<Value> {
            let subs = s.subscriptions.lock().map_err(failure)?;
            let mut found = vec![];
            for f in candidates {
                let url = clipperfeed_core::subscriptions::normalize_feed_url(&f.url)
                    .map_err(|_| invalid())?;
                found.push(json!({"url":f.url,"title":f.title,"description":null,"format":f.format,"following":subs.get_by_normalized_url(&url).map_err(failure)?.is_some()}))
            }
            return Ok(Value::Array(found));
}
async fn dispatch(app: tauri::AppHandle, epoch: i64, cmd: &'static str, r: Value) -> Reply<Value> {
    let catalog = app.state::<Catalog>();
    let snapshot = || bound(&app.state::<AppStateHandle>(), &catalog, &r, epoch);
    let result = match cmd {
        "clip_show_in_folder" => {
            crate::clip_reveal(&snapshot()?, key(&r, "id")?.into()).await?;
            Value::Null
        }
        "trash_reveal" => {
            deleted_clips_reveal(&snapshot()?).await?;
            Value::Null
        }
        "feed_find" => {
            let handle = snapshot()?;
            let candidates = crate::discover(&handle, key(&r, "url")?.to_owned())
                .await
                .map_err(|_| ClipError::new("offline", "Could not check this address."))?;
            let s = handle.clone_state().map_err(failure)?;
            return found_feeds(&s,candidates);
        }
        "feeds_check" | "jobs_list" | "job_cancel" => {
            let mut request = r.clone();
            if r.get("vaultId").is_some() && r.get("generation").is_none() {
                request["generation"] = json!(epoch);
            }
            return output::job_command(&app, cmd, &request);
        }
        _ if cmd.starts_with("pdf_") => return output::pdf_bound(&app, cmd, &r, epoch).await,
        _ if cmd.starts_with("agent") => return crate::agents::window(&app, cmd, &r).await,
        _ if cmd.starts_with("app_") || cmd.starts_with("browser_") => {
            return tauri::async_runtime::spawn_blocking(move || output::application(&app, cmd, &r))
                .await
                .map_err(failure)?
        }
        _ => {
            let handle = snapshot()?;
            if matches!(cmd, "feed_follow" | "feed_change") {
                let change = if cmd == "feed_follow" {
                    &r
                } else {
                    &r["change"]
                };
                if cmd == "feed_follow" || change.get("url").is_some() {
                    if !crate::validate_candidate(&handle, key(change, "url")?.into())
                        .await
                        .map_err(|_| ClipError::new("offline", "Could not check the feed."))?
                    {
                        return Err(invalid());
                    }
                }
            }
            let mut r = r;
            // Followed without a name (first run, a pasted address): take the feed's own, so lists do not show an address.
            if cmd == "feed_follow" && r["title"].as_str().is_none_or(|t| t.trim().is_empty()) {
                let url = key(&r, "url")?.to_owned();
                if let Ok(found) = crate::discover(&handle, url.clone()).await {
                    let named = found.iter().find(|c| c.url == url).or(found.first());
                    if let Some(title) = named.and_then(|c| c.title.clone()).filter(|t| !t.trim().is_empty()) {
                        r["title"] = json!(title);
                    }
                }
            }
            if catalog.epoch() != epoch { return Err(crate::catalog::changed()); }
            run(&handle, move |s| data(s, cmd, &r)).await?
        }
    };
    match cmd {
        "articles_page"
        | "articles_groups"
        | "feeds_list"
        | "feeds_counts"
        | "search_page"
        | "search_words"
        | "switcher_find"
        | "home_overview"
        | "home_plan"
        | "tags_list"
        | "other_notes"
        | "other_note_get"
        | "categories_list"
        | "opml_preview"
        | "opml_export"
        | "clip_show_in_folder"
        | "trash_reveal"
        | "folder_reveal"
        | "clip_picture_save_copy" => {}
        _ => changed(
            &app,
            &[
                "clips",
                "folders",
                "tags",
                "categories",
                "articles",
                "feeds",
                "home",
            ],
        ),
    }
    Ok(result)
}
macro_rules! adapters{($($cmd:ident),*)=>{$(
 #[tauri::command]
 pub(crate) async fn $cmd(app:tauri::AppHandle,request:Value)->Reply<Value>{
 let catalog=app.state::<Catalog>();
 let epoch=catalog.epoch();
 let result=dispatch(app.clone(),epoch,stringify!($cmd),request).await.map_err(ClipError::contract);
 if epoch!=catalog.epoch() {return Err(crate::catalog::changed())}
 result
 }
)*}}
adapters!(
    app_info,
    app_open_address,
    app_reveal_data_folder,
    app_pick_folder,
    app_pick_file,
    browser_connections,
    browser_connect,
    browser_disconnect,
    jobs_list,
    job_cancel,
    folder_add,
    folder_rename,
    folder_move,
    folder_delete,
    folder_set_default,
    folder_reveal,
    clips_mark,
    clips_move_to,
    clips_remove,
    clips_remove_undo,
    clips_set_category,
    clip_suggestion_dismiss,
    clip_progress_set,
    clip_show_in_folder,
    clip_picture_add,
    clip_picture_save_copy,
    trash_reveal,
    tags_list,
    other_notes,
    other_note_get,
    categories_list,
    category_add,
    category_rename,
    category_delete,
    feeds_list,
    feeds_counts,
    feed_find,
    feed_follow,
    feed_change,
    feed_unfollow,
    feed_unfollow_undo,
    feeds_check,
    opml_preview,
    opml_import,
    opml_export,
    articles_page,
    articles_groups,
    article_get,
    articles_mark,
    articles_mark_all,
    articles_mark_undo,
    article_flag,
    article_clip,
    article_clip_undo,
    home_overview,
    home_plan,
    home_skip,
    search_page,
    search_words,
    switcher_find,
    learning_clear,
    learning_reset,
    learning_undo,
    pdf_plan,
    pdf_pages,
    pdf_make,
    pdf_job,
    pdf_stop,
    pdf_again,
    pdf_show,
    agents_get,
    agents_set,
    agent_key_add,
    agent_key_change,
    agent_key_remove,
    agent_key_remove_undo,
    agent_client_setup
);

/// What a command of the window answers, for the tests of other parts.
#[cfg(test)]
pub(crate) fn answer(s: &AppState, cmd: &str, r: &Value) -> Reply<Value> {
    match cmd {
        "clips_page" | "clips_groups" | "folders_tree" => listing(s, cmd, r),
        c if c.starts_with("vault_settings") => records(s, cmd, r),
        _ => data(s, cmd, r),
    }
}

#[cfg(test)]
mod tests;
