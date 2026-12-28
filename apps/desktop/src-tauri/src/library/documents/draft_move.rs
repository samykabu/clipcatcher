use super::*;
use clipperfeed_core::{text::{percent_decoded, resolve_link}, web_page::destinations};
use clipperfeed_core::{folder_keys::folder_id_at, storage::folder_root_of, MovedClip};

fn replace(s: &AppState, id: &str, old: &Value, new: &Value) -> Reply<()> {
    let db = db(s)?;
    db.execute_batch("PRAGMA secure_delete=ON; PRAGMA synchronous=FULL").map_err(failure)?;
    let changed = db.execute(
        "UPDATE library_documents SET value=? WHERE kind='draft' AND id=? AND value=?",
        params![new.to_string(), id, old.to_string()],
    ).map_err(failure)?;
    if changed != 1 { return Err(conflict()); }
    Ok(())
}

// A crash can leave the sealed transition on either side of publication.
// Only the two authenticated endpoints can recover it, with the sealing key open.
pub(super) fn current(s: &AppState, vault: &VaultService, item: &VaultItem) -> Reply<Value> {
    let value = hub::metadata(s, "draft", &item.id)?;
    let Some(key) = value.get("moving") else { return Ok(value) };
    let key = serde_json::from_value(key.clone()).map_err(failure)?;
    let dir = folder_root_of(services::vault_root(vault)?, key)
        .filter(|dir| clipperfeed_core::storage::folder_key(dir).is_some())
        .ok_or_else(|| ClipError::new("folder_locked", "Unlock the folders used in the move to recover this draft."))?;
    if !value["sealed"].is_string() { return Err(conflict()); }
    let mut draft = read_draft(&item.id, &dir.join("draft.age"), value.clone())?;
    let here = folder_id_at(&item.path);
    if draft.get("moveFrom").is_none() || (here != Some(key) && draft["moveFrom"] != json!(here)) {
        return Err(conflict());
    }
    if let Some(destination) = draft.get("moveTo") {
        if destination == &json!(here) {
            draft = draft.get_mut("movedDraft").ok_or_else(conflict)?.take();
        }
    }
    let fields = draft.as_object_mut().ok_or_else(invalid)?;
    fields.remove("moveFrom");
    fields.remove("moveTo");
    fields.remove("movedDraft");
    let restored = if here.is_some() { wrap_draft(&item.path, &draft)? } else { draft };
    replace(s, &item.id, &value, &restored)?;
    Ok(restored)
}

// The editor keeps the Markdown twice. Never treat a picture example in YAML as a link.
fn picture_links(draft: &Value, field: &str) -> Vec<(std::ops::Range<usize>, String)> {
    let text = draft[field].as_str().unwrap_or_default();
    let body = if field == "text" {
        draft["markdown"].as_str().filter(|md| text.ends_with(md) && !md.is_empty()).unwrap_or(text)
    } else { text };
    let offset = text.len() - body.len();
    destinations(body, true).into_iter()
        .map(|(span, link)| (offset + span.start..offset + span.end, percent_decoded(&link))).collect()
}

pub(in crate::library) fn move_with_draft(
    s: &AppState, vault: &VaultService, id: &str, folder: &str,
    allowed: impl Fn(&str) -> bool, leave: bool,
    mut check: impl FnMut(&VaultItem, &Path) -> bool,
) -> clipperfeed_core::Result<MovedClip> {
    let mut pending: Option<(Value, Value, Value)> = None;
    let result = vault.move_clip_with(id, folder, allowed, leave, |item, target, verified| {
        if verified.is_none() && !check(item, target) {
            return Err(Error::VaultRevisionConflict { path: item.path.clone() });
        }
        let mut prepare = || -> Reply<bool> {
            let dest = target.join("draft.age");
            let into = folder_id_at(&dest);
            let path = if into.is_some() { &dest } else { &item.path };
            if let Some((published, renamed)) = verified {
                let Some((_, staged, draft)) = &mut pending else { return Ok(false) };
                let fresh = draft["baseRevision"] == revision(&item.revision);
                if !fresh && renamed.is_empty() {
                    if into.is_some() { *draft = wrap_draft(&dest, draft)?; }
                    return Ok(false);
                }
                let mut transition = read_draft(id, path, staged.clone())?;
                if fresh {
                    draft["baseRevision"] = revision(published);
                }
                for field in ["text", "markdown"] {
                    for (span, link) in picture_links(draft, field).into_iter().rev() {
                        if let (Some(name), Value::String(body)) = (renamed.get(&link), &mut draft[field]) {
                            body.replace_range(span, name);
                        }
                    }
                }
                // Keep both versions until the source is gone. Recovery chooses by folder key.
                transition["moveTo"] = json!(into);
                transition["movedDraft"] = draft.clone();
                let mut next = wrap_draft(path, &transition)?;
                next["moving"] = staged["moving"].clone();
                if into.is_some() { *draft = wrap_draft(&dest, draft)?; }
                replace(s, id, staged, &next)?;
                *staged = next;
                return Ok(false);
            }
            let old = current(s, vault, item)?;
            if old.is_null() { return Ok(false); }
            // A path-derived id would strand the edit at the old path.
            if item.synthetic_id || old["id"] != id { return Err(conflict()); }
            let draft = read_draft(id, &item.path, old.clone())?;
            let from = item.relative_path.rsplit_once('/').map_or("", |(dir, _)| dir);
            let local = ["markdown", "text"].into_iter()
                .flat_map(|field| picture_links(&draft, field))
                .map(|(_, link)| link)
                .filter(|link| resolve_link(from, link).is_some())
                .collect::<std::collections::HashSet<_>>();
            if !local.is_empty() {
                let saved = services::document(vault, item.clone())?;
                let carried = destinations(&saved.markdown, true).into_iter()
                    .map(|(_, link)| percent_decoded(&link)).collect();
                if !local.is_subset(&carried) { return Err(conflict()); }
            }
            if clipperfeed_core::storage::same_key(&item.path, target) {
                return Ok(true);
            }
            let mut transition = draft.clone();
            transition["moveFrom"] = json!(if into.is_some() { folder_id_at(&item.path) } else { None });
            let mut staged = wrap_draft(path, &transition)?;
            staged["moving"] = json!(folder_id_at(path).ok_or_else(invalid)?);
            replace(s, id, &old, &staged)?;
            let scrub = old["sealed"].is_null();
            pending = Some((old, staged, draft));
            if scrub {
                let db = db(s)?;
                db.execute_batch("VACUUM").map_err(failure)?;
                let busy: i64 = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0)).map_err(failure)?;
                if busy != 0 { return Err(conflict()); }
            }
            Ok(false)
        };
        prepare().map_err(|_| Error::DraftNeedsSave)
    });
    if let Some((old, staged, new)) = pending {
        // If this write fails, current() retries from the durable sealed row.
        let _ = replace(s, id, &staged, if result.is_ok() { &new } else { &old });
    }
    result
}
