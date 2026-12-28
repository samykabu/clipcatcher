//! The one place that decides what a key for AI agents reaches in the vault.
//!
//! A tool never opens the vault itself. It gets a `Scoped` for the key that
//! called it and asks that for clips, folders and places to write. What the
//! key does not reach is not there: no row, no count, no folder name, and the
//! same refusal as for an id or a folder that does not exist.
//!
//! `agent_tools.rs` may not name the vault, the clip list or the functions
//! that read and move clips. A test reads that file and fails if it does.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clipperfeed_core::agent_access::Grant;
use clipperfeed_core::agent_scope::{self, KeyScope, Reach};
use clipperfeed_core::folder_keys::FolderState;
use clipperfeed_core::{web_page, VaultRevision, WriteClipInput, WriteClipResult};
use serde_json::{json, Value};

use super::agent_tools::{in_memory, refuse, AgentHub, Refusal, MEMORY_DIR};
use super::*;

/// How the folder limit of a key applies to a tool. Every tool names one, so
/// a new tool cannot be added without the decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Limit {
    /// Works on clips. Sees and changes only folders the key reaches.
    Clips,
    /// Works on Clips/Memory. Offered only to a key that reaches Memory.
    Memory,
    /// Feeds and their articles lie in no folder. "Manage feeds" is its own right.
    Feeds,
}

const MAX_FOLDER_CHARS: usize = 300;

/// A folder a key may write into, spelled as on disk. Only `Scoped` makes one.
pub(crate) struct Target(String);

impl Target {
    pub(crate) fn folder(&self) -> &str {
        &self.0
    }
}

/// The vault as one key sees it, for one call.
pub(crate) struct Scoped<'a> {
    hub: &'a AgentHub,
    reach: Reach<'static>,
    /// The clips folder of the open vault. `None` when there is no vault to use.
    clips: Option<PathBuf>,
}

/// The answer for an id the key does not reach, and for an id nobody has.
fn no_clip() -> Refusal {
    ClipError::unavailable().into()
}

/// The answer for a folder the key does not reach, and for one that cannot be made.
pub(super) fn no_folder() -> Refusal {
    refuse("folder_unavailable", "This folder is not available to this key. Use list_clip_folders to see the folders you can use.")
}

/// The folder under `clips/` of a path in the vault. `None` outside `clips/`.
fn folder_of(relative_path: &str) -> Option<String> {
    let path = relative_path.replace('\\', "/");
    let (top, rest) = path.split_once('/')?;
    top.eq_ignore_ascii_case(CLIPS_DIR).then(|| rest.rsplit_once('/').map_or("", |(folder, _)| folder).to_owned())
}

impl AgentHub {
    /// Refresh the registry with the guarded walk. Only a root owns its id,
    /// never a descendant or an old path left behind by an Explorer rename.
    pub(crate) fn protected(&self) -> Vec<(String, String)> {
        use clipperfeed_core::{folder_keys, storage};
        let Ok(vault) = self.state.vault.lock() else { return vec![] };
        let Some(root) = vault.vault_path() else { return vec![] };
        let clips = root.join(CLIPS_DIR);
        vault.list_folders().unwrap_or_default().into_iter().filter_map(|folder| {
            let path = clips.join(&folder);
            let owner = storage::folder_root(&path)?;
            if !storage::within(&owner, &path) { return None; }
            Some((folder, folder_keys::folder_id_at(&path)?.to_string()))
        }).collect()
    }

    /// What this key reaches right now. Read again for every call, so a
    /// change in Settings, a deleted folder or a locked one counts at once.
    pub(crate) fn scoped(&self, grant: &Grant) -> Scoped<'_> {
        let root = self.state.vault.lock().ok()
            .and_then(|vault| services::vault_root(&vault).ok().map(Path::to_path_buf));
        let Some(root) = root else {
            return Scoped { hub: self, reach: Reach::new(KeyScope::nothing(), |_| FolderState::Locked), clips: None };
        };
        let clips = root.join(CLIPS_DIR);
        let live = self.access.live_scope(&grant.key_id, &clips, &self.protected());
        let state = Arc::clone(&self.folder_state);
        Scoped { hub: self, reach: Reach::new(live.scope, move |folder| state(&root, folder)), clips: Some(clips) }
    }
}

impl Scoped<'_> {
    /// Whether the key reaches Clips/Memory, and so has the memory tools.
    pub(crate) fn memory(&self) -> bool {
        self.reach.memory()
    }

    /// Whether a tool with this limit exists for the key.
    pub(crate) fn offers(&self, limit: Limit) -> bool {
        limit != Limit::Memory || self.memory()
    }

    /// Whether the key reaches the clip at this path in the vault.
    fn holds(&self, relative_path: &str) -> bool {
        folder_of(relative_path).is_some_and(|folder| self.reach.reaches(&folder))
    }

    /// The clips the key reaches. Other notes in the vault are the user's own and are not offered.
    pub(crate) fn rows(&self) -> Result<Vec<Arc<ClipRow>>, Refusal> {
        let vault = self.hub.state.vault.lock().map_err(ClipError::other)?;
        let rows = self.hub.state.library.rows(&vault)?;
        let mut known = HashMap::<String, bool>::new();
        Ok(rows.iter().filter(|row| folder_of(&row.relative_path).is_some_and(|folder| {
            if let Some(reached) = known.get(&folder) {
                return *reached;
            }
            let reached = self.reach.reaches(&folder);
            known.insert(folder, reached);
            reached
        })).cloned().collect())
    }

    /// One clip by id, `memory` for one that must lie in Clips/Memory. An id
    /// outside the key's folders gets the answer of an id that does not exist,
    /// and its file is not opened.
    pub(crate) fn clip(&self, id: &str, memory: bool) -> Result<services::ClipDocument, Refusal> {
        check_ids(&[id.to_owned()], 1)?;
        let wanted = |path: &str| self.holds(path) && (!memory || in_memory(path));
        let vault = self.hub.state.vault.lock().map_err(ClipError::other)?;
        services::vault_root(&vault)?;
        let listed = self.hub.state.library.rows(&vault)?.iter().any(|row| row.id == id && wanted(&row.relative_path));
        if !listed {
            return Err(no_clip());
        }
        let clip = services::read_clip(&vault, id).map_err(|_| no_clip())?;
        // The list can be two seconds old. Where the file is now decides.
        wanted(&clip.card.relative_path).then_some(clip).ok_or_else(no_clip)
    }

    /// The folders the key reaches, each with the number of reached clips in
    /// it and below it.
    pub(crate) fn folders(&self) -> Result<Value, Refusal> {
        let rows = self.rows()?;
        let paths = {
            let vault = self.hub.state.vault.lock().map_err(ClipError::other)?;
            vault.list_folders().map_err(|error| vault_failure(&vault, error))?
        };
        let mut counts = HashMap::<&str, usize>::new();
        for folder in rows.iter().filter_map(|row| row.folder.as_deref()) {
            let mut path = folder;
            while !path.is_empty() {
                *counts.entry(path).or_default() += 1;
                path = path.rsplit_once('/').map_or("", |(parent, _)| parent);
            }
        }
        let folders: Vec<Value> = paths.iter().filter(|path| self.reach.reaches(path))
            .map(|path| json!({ "path": path, "count": counts.get(path.as_str()).copied().unwrap_or(0) })).collect();
        Ok(json!({ "total_clips": rows.len(), "folders": folders }))
    }

    /// Categories as the key may know them: every category of a feed, and of
    /// clips only those the key reaches. A name that only clips outside use is left out.
    pub(crate) fn categories(&self) -> Result<Vec<Value>, Refusal> {
        let mut reached = HashMap::<&str, usize>::new();
        let rows = self.rows().unwrap_or_default();
        for name in rows.iter().filter_map(|row| row.category.as_deref()) {
            *reached.entry(name).or_default() += 1;
        }
        Ok(categories_now(&self.hub.state)?.into_iter()
            .map(|category| (reached.get(category.name.as_str()).copied().unwrap_or(0), category))
            .filter(|(clips, category)| *clips > 0 || category.feeds > 0 || category.clips == 0)
            .map(|(clips, category)| json!({ "name": category.name, "feeds": category.feeds, "clips": clips })).collect())
    }

    /// A folder under Clips the agent named, to save or move into. Memory has
    /// its own tools: a clip moved there could be deleted with forget_memory.
    pub(crate) fn target(&self, requested: &str) -> Result<Target, Refusal> {
        if requested.chars().count() > MAX_FOLDER_CHARS {
            return Err(refuse("invalid_folder", "This folder path is too long."));
        }
        let top = requested.split(['/', '\\']).next().unwrap_or_default();
        if top.trim().trim_end_matches(['.', ' ']).eq_ignore_ascii_case(MEMORY_DIR) {
            return Err(refuse("memory_folder", "The Memory folder is only for memories. Use remember, or choose another folder."));
        }
        self.resolved(requested).filter(|path| !agent_scope::is_memory(path)).map(Target).ok_or_else(no_folder)
    }

    /// Clips/Memory, for a key that reaches it.
    pub(crate) fn memory_target(&self) -> Result<Target, Refusal> {
        self.resolved(MEMORY_DIR).filter(|path| agent_scope::is_memory(path)).map(Target).ok_or_else(no_folder)
    }

    /// The folder as it is spelled on disk, when the key reaches it. A name
    /// that is an alias, a link or oddly spelled is no folder at all.
    fn resolved(&self, requested: &str) -> Option<String> {
        let path = agent_scope::resolve_target(self.clips.as_deref()?, requested).ok().flatten()?;
        self.reach.reaches(&path).then_some(path)
    }

    /// Save a new clip into a folder the key reaches. The second value is the
    /// vault's scope for suggestions.
    pub(crate) fn write(&self, target: &Target, input: &mut WriteClipInput) -> Result<(WriteClipResult, Option<String>), Refusal> {
        input.subdir = (!target.0.is_empty()).then(|| target.0.clone());
        let state = &self.hub.state;
        let (saved, scope) = {
            let vault = state.vault.lock().map_err(ClipError::other)?;
            let saved = vault.write_clip(input).map_err(|error| match error {
                Error::FolderLocked(_) | Error::FolderDamaged(_) => no_folder(),
                error => vault_failure(&vault, error).into(),
            })?;
            let scope = if clipperfeed_core::storage::folder_root(&saved.path).is_some() {
                None
            } else {
                vault.classifier_scope()
            };
            (saved, scope)
        };
        state.library.vault_changed();
        if scope.is_some() { keep_pictures::start(state, &saved.id); }
        Ok((saved, scope))
    }

    /// Copy a feed article into a folder the key reaches.
    pub(crate) fn file_article(&self, article_id: &str, target: &Target) -> Result<FiledCopy, Refusal> {
        Ok(file_article(&self.hub.state, article_id, &target.0)?)
    }

    pub(crate) fn create_folder(&self, target: &Target) -> Result<(), Refusal> {
        let vault = self.hub.state.vault.lock().map_err(ClipError::other)?;
        Ok(vault.create_folder(&target.0).map_err(|error| vault_failure(&vault, error))?)
    }

    /// Move clips the key reaches into a folder it reaches. Nothing moves
    /// when one of them is out of reach, is a memory, or shows a picture that
    /// lies in a folder out of reach: a move copies such pictures along.
    pub(crate) fn move_clips(&self, ids: &[String], target: &Target) -> Result<Moved, Refusal> {
        for id in ids {
            let clip = self.clip(id, false)?;
            if in_memory(&clip.card.relative_path) {
                return Err(refuse("memory_folder", "Memories stay in the Memory folder. Nothing was moved."));
            }
            if !self.pictures_within(&clip) {
                return Err(refuse("picture_outside", "A clip shows a picture from a folder this key cannot use. Nothing was moved."));
            }
        }
        // The place of each clip is looked at again under the vault's writer lock.
        Ok(move_clips(&self.hub.state, ids, &target.0, |path| !in_memory(path) && self.holds(path))?)
    }

    /// Whether every local picture a clip links to lies in a folder
    /// the key reaches. Decided from the text of the link alone, so the answer
    /// does not tell whether a file is there.
    fn pictures_within(&self, clip: &services::ClipDocument) -> bool {
        let path = clip.card.relative_path.replace('\\', "/");
        let from = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        web_page::destinations(&clip.markdown, true).into_iter().all(|(_, link)| {
            let link = clipperfeed_core::text::percent_decoded(&link);
            if url::Url::parse(&link).is_ok() {
                return true;
            }
            match clipperfeed_core::text::resolve_link(from, &link) {
                // A link that climbs out of the vault is never followed by a move.
                None => true,
                Some(file) => self.holds(&file),
            }
        })
    }

    /// Change a memory the key reaches. Refused if the note is no longer at
    /// this path or this revision.
    pub(crate) fn edit_memory(
        &self, note: &services::ClipDocument, expected: VaultRevision, body: String, title: Option<String>, tags: Option<Vec<String>>,
    ) -> Result<VaultRevision, Refusal> {
        if !(self.holds(&note.card.relative_path) && in_memory(&note.card.relative_path)) {
            return Err(no_clip());
        }
        let edit = serde_json::from_value(json!({
            "id": note.card.id, "classifier_key": null, "expected_relative_path": note.card.relative_path,
            "expected_revision": expected, "body": body, "properties": { "title": title, "tags": tags },
        })).map_err(ClipError::other)?;
        let state = &self.hub.state;
        let outcome = {
            let vault = state.vault.lock().map_err(ClipError::other)?;
            let classifier = state.classifier.lock().map_err(ClipError::other)?;
            let outcome = services::edit_clip(&vault, edit, Some(&classifier));
            outcome?
        };
        state.library.vault_changed();
        Ok(outcome.revision)
    }

    /// Delete a memory the key reaches. A copy is kept with the deleted clips.
    pub(crate) fn forget_memory(&self, id: &str, expected: &VaultRevision) -> Result<(), Refusal> {
        let state = &self.hub.state;
        let dir = &state.library.deleted_dir;
        std::fs::create_dir_all(dir).map_err(ClipError::other)?;
        // As in the window: the copy is on disk before the original leaves the
        // vault. The place is checked again under the vault's writer lock.
        let keep = |note: &RemovedClip| {
            if !(in_memory(&note.relative_path) && self.holds(&note.relative_path)) {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            keep_deleted(dir, note, &uuid::Uuid::new_v4().to_string(), 0)
        };
        let vault = state.vault.lock().map_err(ClipError::other)?;
        vault.remove_clip(id, Some(expected), keep).map_err(|error| vault_failure(&vault, error))?;
        state.library.paths_changed(&vault);
        Ok(())
    }
}
