//! The hub's side of one job: reads the granted clips from the vault, cleans
//! what the plugin hands back and resolves its pictures. It never writes to
//! the vault.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use base64::Engine;
use clipperfeed_core::VaultService;
use clipperfeed_pdf_output::pictures::Pictures;
use clipperfeed_pdf_output::sanitize::{check_style, clean_html, PictureResolver};
use clipperfeed_plugin_host::{DocumentSection, HostError, JobHost};

use crate::library::{percent_decoded, resolve_link, vault_picture, ClipRow};
use crate::services;

/// The most picture bytes one preview carries.
const PREVIEW_PICTURES: usize = 12 * 1024 * 1024;

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where the pictures go: files the print engine reads, or into the page itself.
pub(super) enum PicturePlace {
    Files(Pictures),
    Inline { left: usize },
}

impl PicturePlace {
    pub(super) fn files(folder: PathBuf) -> std::io::Result<Self> {
        Pictures::new(folder).map(Self::Files)
    }

    pub(super) fn inline() -> Self {
        Self::Inline { left: PREVIEW_PICTURES }
    }
}

struct Album {
    vault: Arc<Mutex<VaultService>>,
    place: Mutex<PicturePlace>,
    /// Folder in the vault of the clip that is being read.
    folder: Mutex<Option<String>>,
    /// References that could not be used, in the step that is running.
    missing: Mutex<HashSet<String>>,
}

impl Album {
    fn address(&self, reference: &str) -> Option<String> {
        let target = percent_decoded(reference);
        let found = self.look_up(&target);
        if found.is_none() {
            lock(&self.missing).insert(target);
        }
        found
    }

    /// A file in the vault, next to the clip or counted from the vault's top.
    /// Addresses on the web never match: they are not fetched for a PDF.
    fn look_up(&self, target: &str) -> Option<String> {
        if target.contains("://") {
            return None;
        }
        let target = percent_decoded(target);
        let folder = lock(&self.folder).clone()?;
        [folder.as_str(), ""].iter().find_map(|folder| {
            let path = resolve_link(folder, &target)?;
            if let PicturePlace::Files(pictures) = &*lock(&self.place) {
                if let Some(number) = pictures.known(&path) {
                    return Some(served(number));
                }
            }
            let picture = vault_picture(&lock(&self.vault), &path)?;
            match &mut *lock(&self.place) {
                PicturePlace::Files(pictures) => pictures.add(&path, &picture.bytes).map(served),
                PicturePlace::Inline { left } => {
                    *left = left.checked_sub(picture.bytes.len())?;
                    let data = base64::engine::general_purpose::STANDARD.encode(&picture.bytes);
                    Some(format!("data:{};base64,{data}", picture.mime))
                }
            }
        })
    }
}

fn served(number: u32) -> String {
    format!("https://document.invalid/pictures/{number}")
}

#[derive(Default)]
pub(super) struct Draft {
    pub(super) style: String,
    pub(super) cover: String,
    pub(super) contents: String,
    pub(super) body: String,
    pub(super) missing_pictures: usize,
}

pub(super) struct Desk {
    vault: Arc<Mutex<VaultService>>,
    clips: HashMap<String, Arc<ClipRow>>,
    cancelled: Arc<AtomicBool>,
    album: Arc<Album>,
    draft: Mutex<Draft>,
    /// Pieces of the step that is running. They count only if it succeeds.
    pieces: Mutex<Vec<(DocumentSection, String)>>,
    /// Why the hub could not do what the plugin asked, for the user.
    reason: Mutex<Option<String>>,
}

impl Desk {
    pub(super) fn new(
        vault: Arc<Mutex<VaultService>>,
        clips: impl IntoIterator<Item = Arc<ClipRow>>,
        cancelled: Arc<AtomicBool>,
        place: PicturePlace,
    ) -> Self {
        Self {
            album: Arc::new(Album {
                vault: Arc::clone(&vault),
                place: Mutex::new(place),
                folder: Default::default(),
                missing: Default::default(),
            }),
            vault,
            clips: clips.into_iter().map(|row| (row.id.clone(), row)).collect(),
            cancelled,
            draft: Default::default(),
            pieces: Default::default(),
            reason: Default::default(),
        }
    }

    pub(super) fn begin(&self) {
        lock(&self.pieces).clear();
        lock(&self.album.missing).clear();
        *lock(&self.album.folder) = None;
        *lock(&self.reason) = None;
    }

    /// Keep what the step that just worked handed over.
    pub(super) fn keep(&self) {
        let mut draft = lock(&self.draft);
        draft.missing_pictures += lock(&self.album.missing).len();
        for (section, html) in lock(&self.pieces).drain(..) {
            match section {
                DocumentSection::Style => draft.style.push_str(&html),
                DocumentSection::Cover => draft.cover.push_str(&html),
                DocumentSection::Contents => draft.contents.push_str(&html),
                DocumentSection::Body => draft.body.push_str(&html),
            }
        }
    }

    pub(super) fn reason(&self) -> Option<String> {
        lock(&self.reason).take()
    }

    pub(super) fn take(&self) -> Draft {
        std::mem::take(&mut *lock(&self.draft))
    }

    fn because(&self, reason: impl Into<String>, error: HostError) -> HostError {
        *lock(&self.reason) = Some(reason.into());
        error
    }
}

impl JobHost for Desk {
    fn read_clip(&self, clip_id: &str, with_body: bool) -> Result<String, HostError> {
        let row = self.clips.get(clip_id).ok_or(HostError::NotFound)?;
        let document = {
            let vault = lock(&self.vault);
            services::document(&vault, row.item.clone())
        }
        .map_err(|_| {
            if row.item.path.exists() {
                self.because("The file changed or can’t be read right now.", HostError::VaultUnavailable)
            } else {
                self.because(super::GONE, HostError::NotFound)
            }
        })?;
        *lock(&self.album.folder) = Some(document.card.folder);
        let mut clip = serde_json::json!({
            "itemId": row.id,
            "title": row.title,
            "url": row.url,
            "savedAt": row.item.modified_unix.saturating_mul(1000),
        });
        if with_body {
            clip["body"] = document.markdown.into();
        }
        Ok(clip.to_string())
    }

    fn write_document(&self, section: DocumentSection, html: &str) -> Result<(), HostError> {
        let cleaned = if section == DocumentSection::Style {
            check_style(html).map_err(|e| self.because("The plugin’s styling is not allowed.", HostError::PluginError(e.to_string())))?;
            html.to_owned()
        } else {
            let album = Arc::clone(&self.album);
            let pictures: PictureResolver = Arc::new(move |reference| album.address(reference));
            clean_html(html, pictures).map_err(|e| {
                self.because("The layout of this clip is too complex.", HostError::PluginError(e.to_string()))
            })?
        };
        lock(&self.pieces).push((section, cleaned));
        Ok(())
    }

    fn report_progress(&self, _done: u32, _total: u32) {
        // The hub calls the plugin once per clip, so it knows how far it is.
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}
