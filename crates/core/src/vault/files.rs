//! Folder and file actions the user takes in the Clips screen: list, create,
//! move, remove and restore. All paths are relative to `clips/`. Every write
//! holds the vault writer lock and validated directory capabilities, and never
//! replaces an existing file.
use super::*;

type VerifiedMove<'a> = (&'a VaultRevision, &'a std::collections::HashMap<String, String>);

/// Where a clip ended up. A clip without its own id is identified by its path,
/// so its id changes when it moves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedClip {
    pub id: String,
    pub relative_path: String,
}

/// A clip taken out of the vault, with everything needed to put it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedClip {
    pub relative_path: String,
    pub bytes: Vec<u8>,
    /// The folder with its own key the clip lay in. `bytes` are sealed with
    /// that folder's key, so the copy belongs with that folder's deleted
    /// clips and goes back into that folder only.
    pub folder: Option<Uuid>,
}

/// Rename that fails when `to` exists.
#[cfg(windows)]
pub(super) fn rename_no_clobber(from: &Path, to: &Path) -> std::io::Result<()> {
    #[link(name = "Kernel32")]
    extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    const WRITE_THROUGH: u32 = 8;
    let (from, to) = (crate::winfs::to_wide(from), crate::winfs::to_wide(to));
    // Both buffers are NUL-terminated and outlive the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), WRITE_THROUGH) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
pub(super) fn rename_no_clobber(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::hard_link(from, to)?;
    fs::remove_file(from)
}

/// Opened to read and then delete. While it is open, no other program can
/// write to the file or put another one in its place.
#[cfg(windows)]
pub(super) fn open_to_remove(path: &Path) -> std::io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE: u32 = 0x0001_0000;
    fs::OpenOptions::new()
        .access_mode(crate::winfs::GENERIC_READ | DELETE)
        .share_mode(crate::winfs::FILE_SHARE_READ)
        .custom_flags(crate::winfs::FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

/// Delete exactly the opened file. It is gone when the handle closes.
#[cfg(windows)]
pub(super) fn remove_open(file: fs::File, _path: &Path) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "Kernel32")]
    extern "system" {
        fn SetFileInformationByHandle(
            file: *mut std::ffi::c_void, class: i32, info: *const std::ffi::c_void, size: u32,
        ) -> i32;
    }
    const FILE_DISPOSITION_INFO: i32 = 4;
    let delete = 1u8;
    // The handle is open, and `delete` is the one-byte structure of this class.
    if unsafe { SetFileInformationByHandle(file.as_raw_handle().cast(), FILE_DISPOSITION_INFO, (&raw const delete).cast(), 1) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
pub(super) fn open_to_remove(path: &Path) -> std::io::Result<fs::File> {
    fs::File::open(path)
}

#[cfg(not(windows))]
pub(super) fn remove_open(_file: fs::File, path: &Path) -> std::io::Result<()> {
    fs::remove_file(path)
}

/// Open every folder below the vault root, so none of them can be swapped or
/// lead out of the vault while the result is held.
pub(super) fn open_parents(root: &ValidatedDirectory, folder: &str) -> Result<Vec<ValidatedDirectory>> {
    let mut path = root.path().to_path_buf();
    let mut open = Vec::new();
    for part in Path::new(folder).components() {
        let std::path::Component::Normal(name) = part else {
            return Err(Error::VaultPathOutside(folder.into()));
        };
        path.push(name);
        // A second name of a folder, as `PRIVAT~1` is for `Private`, is not a way into it.
        if crate::storage::second_name(&path) {
            return Err(Error::VaultPathOutside(path));
        }
        open.push(open_validated_dir(&path)?);
    }
    Ok(open)
}

fn suffixed(name: &std::ffi::OsStr, n: usize) -> std::ffi::OsString {
    if n < 2 {
        return name.to_owned();
    }
    let path = Path::new(name);
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("age")) {
        let mut out = suffixed(path.file_stem().unwrap(), n);
        out.push(".age");
        return out;
    }
    let mut out = path.file_stem().unwrap_or(name).to_owned();
    out.push(format!("-{n}"));
    if let Some(ext) = path.extension() {
        out.push(".");
        out.push(ext);
    }
    out
}

fn dated_name(item: &VaultItem, title: &str) -> String {
    let folder = item.path.parent().unwrap();
    let base = create_base_name(folder, &WriteClipInput { title: title.into(), ..Default::default() }, Utc::now());
    let suffix = if item.relative_path.ends_with(".md.age") { ".md.age" } else { ".md" };
    format!("{base}{suffix}")
}

pub(super) fn managed_picture(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(id, ext)| is_uuid_shape(id)
        && matches!(ext, "png" | "jpg" | "gif" | "webp" | "bmp" | "ico" | "avif"))
}

/// The name a file has in `dir`: with `.age` where files are stored sealed.
fn stored_name(dir: &Path, name: &str) -> String {
    if crate::storage::sealed_at(dir) { format!("{name}.age") } else { name.to_owned() }
}

/// A picture a clip links to, as it is stored in its own folder.
struct LinkedPicture {
    src: PathBuf,
    stored: Vec<u8>,
    /// Its file name without `.age`.
    name: String,
    ext: String,
    /// The link names a file beside the clip.
    beside: bool,
}

fn copy_picture(bytes: &[u8], dest: &Path) -> Result<()> {
    if dest.try_exists().map_err(|e| Error::io(dest,e))? {
        let (_, existing) = snapshot_at(dest, EditAccess::Read)?;
        if existing.bytes != bytes { return Err(edit_conflict(dest)); }
        return Ok(());
    }
    crate::config::create_file_staged(dest, bytes).map_err(|e| Error::io(dest,e))
}

/// Keep verified files pinned until source removal. Only new entries belong to this move.
#[derive(Default)]
struct MoveCopies {
    created: Vec<(PathBuf, String, String)>,
    guards: Vec<fs::File>,
}

impl MoveCopies {
    fn publish(&mut self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        use sha2::{Digest, Sha256};
        let identity = retry_transient_io(|| crate::config::create_file_tracked(path, bytes))?;
        self.created.push((path.into(), identity, format!("{:x}", Sha256::digest(bytes))));
        Ok(())
    }
}

impl Drop for MoveCopies {
    fn drop(&mut self) {
        self.guards.clear();
        for (path, identity, hash) in self.created.iter().rev() {
            let Ok(mut file) = retry_transient_io(|| open_to_remove(path)) else { continue };
            if file_identity(&file).is_ok_and(|id| id == *identity)
                && read_edit_snapshot(path, &mut file).is_ok_and(|now| now.revision.content_hash == *hash) {
                let _ = remove_open(file, path);
            }
        }
    }
}

impl LinkedPicture {
    // The key is chosen by the folder the picture lies in, which need not be the clip's.
    fn read(root: &ValidatedDirectory, from: &str, link: &str, allowed: &dyn Fn(&str) -> bool) -> Result<Option<Self>> {
        let Some(source) = crate::text::resolve_link(from, link) else { return Ok(None) };
        if !allowed(&source) { return Ok(None); }
        let (folder, name) = source.rsplit_once('/').unwrap_or(("", &source));
        let dir = root.path().join(folder);
        // A link alone is never permission to export another folder's picture.
        if crate::storage::folder_root(&dir).is_some()
            && !crate::storage::same_key(&dir, &root.path().join(from)) {
            return Ok(None);
        }
        let name = if crate::storage::sealed_at(&dir) { name.strip_suffix(".age").unwrap_or(name) } else { name };
        let src = dir.join(stored_name(&dir, name));
        let _parents = open_parents(root, folder)?;
        let mut file = open_edit_file(&src, EditAccess::Verify).map_err(|e| Error::io(&src,e))?;
        let meta = file.metadata().map_err(|e| Error::io(&src,e))?;
        if !meta.is_file() || meta.len() > 4 * crate::pictures::MAX_PICTURE_BYTES as u64 {
            return Ok(None);
        }
        let stored = read_edit_snapshot(&src, &mut file)?.bytes;
        let ext = if managed_picture(name) {
            name.rsplit_once('.').unwrap().1
        } else {
            match crate::pictures::picture_type(&crate::storage::decode(&src, &stored)?) {
                Some("image/jpeg") => "jpg",
                Some("image/x-icon") => "ico",
                Some(mime) => mime.trim_start_matches("image/"),
                None => return Ok(None),
            }
        };
        let beside = crate::text::resolve_link("", link).as_deref() == Some(name)
            && name.to_ascii_lowercase().ends_with(&format!(".{ext}"));
        Ok(Some(Self { src, stored, name: name.to_owned(), ext: ext.to_owned(), beside }))
    }

    /// Put a copy into `dir` as `name`. Kept pictures may be shared by several
    /// clips, so an existing file is accepted only when it shows the same picture.
    ///
    /// Where `dir` has the key of the picture's own folder, the stored bytes
    /// are copied with their envelope. Anywhere else the picture is opened
    /// with the key it has and sealed with the key of `dir`: a copy with the
    /// old envelope would lie under a key that does not open it.
    fn put(&self, dir: &Path, name: &str, copies: &mut MoveCopies) -> Result<()> {
        let dest = dir.join(stored_name(dir, name));
        let same = crate::storage::same_key(&self.src, &dest);
        let picture = if same { None } else { Some(crate::storage::decode(&self.src, &self.stored)?) };
        let mut pending = MoveCopies::default();
        if !dest.try_exists().map_err(|e| Error::io(&dest,e))? {
            let sealed;
            let bytes = if let Some(bytes) = &picture {
                sealed = crate::storage::encode(&dest, bytes)?;
                &sealed
            } else { &self.stored };
            pending.publish(&dest, bytes).map_err(|e| Error::io(&dest,e))?;
        }
        // What is there, old or new, opens with the key of its place and is this picture.
        let (guard, existing) = snapshot_at(&dest, EditAccess::Verify)?;
        let matches = match picture {
            Some(bytes) => crate::storage::decode(&dest, &existing.bytes)? == bytes,
            None => existing.bytes == self.stored,
        };
        if !matches { return Err(edit_conflict(&dest)); }
        copies.created.append(&mut pending.created);
        copies.guards.push(guard);
        Ok(())
    }
}

// A new sibling works both before and after the rename. Publish the copies
// before the guarded Markdown edit so a crash never leaves a dangling link.
fn preserve_picture(root: &ValidatedDirectory, from: &str, target: Option<&ValidatedDirectory>,
    subtree: Option<&str>, link: &str, allowed: &dyn Fn(&str) -> bool, has_draft: bool, published: &mut MoveCopies) -> Result<Option<String>> {
    if let Some(dir) = subtree {
        // Only links that never climb out of the moving directory travel unchanged.
        if crate::text::resolve_link(from, link).is_none() { return Ok(None); }
        let inside = from.split('/').skip(dir.split('/').count()).collect::<Vec<_>>().join("/");
        if crate::text::resolve_link(&inside, link).is_some() { return Ok(None); }
    }
    let Some(picture) = LinkedPicture::read(root, from, link, allowed)? else {
        if has_draft && crate::text::resolve_link(from, link).is_some() { return Err(Error::DraftNeedsSave); }
        return Ok(None);
    };
    if let Some(target) = target {
        if picture.beside && picture.put(target.path(), &picture.name, published).is_ok() {
            return Ok(None);
        }
    }
    // A same-key rewrite changes the source revision before the rename.
    if has_draft { return Err(Error::DraftNeedsSave); }
    let unique = format!("{}.{}", Uuid::new_v4(), picture.ext);
    // prepare_pictures holds the note's parent guards.
    let mut sibling = MoveCopies::default();
    picture.put(&root.path().join(from), &unique, &mut sibling)?;
    if let Some(target) = target { picture.put(target.path(), &unique, published)?; }
    // The rewritten source may need this sibling even if the rename fails.
    sibling.created.clear();
    Ok(Some(unique))
}

/// For a clip on its way to a place with another key: a copy of the picture
/// in `target`, sealed with the key of that place. Returns the picture and,
/// when the copy has another name than the link says, that name.
fn carry_picture(root: &ValidatedDirectory, from: &str, target: &Path, link: &str, allowed: &dyn Fn(&str) -> bool,
    published: &mut MoveCopies) -> Result<Option<(LinkedPicture, Option<String>)>> {
    if crate::text::resolve_link(from, link).is_none() { return Ok(None); }
    let picture = LinkedPicture::read(root, from, link, allowed)?.ok_or_else(|| edit_conflict(target))?;
    if picture.beside && picture.put(target, &picture.name, published).is_ok() {
        return Ok(Some((picture, None)));
    }
    let unique = format!("{}.{}", Uuid::new_v4(), picture.ext);
    picture.put(target, &unique, published)?;
    Ok(Some((picture, Some(unique))))
}

#[cfg(test)]
thread_local! {
    /// Called with the name of each point of a move to another key, so a test can stop there.
    pub(super) static MOVE_HOOK: std::cell::RefCell<Option<Box<dyn FnMut(&str)>>> =
        const { std::cell::RefCell::new(None) };
}

fn move_point(_name: &str) {
    #[cfg(test)]
    MOVE_HOOK.with_borrow_mut(|hook| {
        if let Some(hook) = hook {
            hook(_name);
        }
    });
}

impl VaultService {
    fn prepare_pictures(&self, root: &ValidatedDirectory, item: &VaultItem,
        target: Option<&ValidatedDirectory>, subtree: Option<&str>, allowed: &dyn Fn(&str) -> bool, has_draft: bool,
        published: &mut MoveCopies) -> Result<()> {
        let _parents = revalidate_existing_leaf(root, item)?;
        let (_, snapshot) = snapshot_at(&item.path, EditAccess::Read)?;
        if snapshot.revision != item.revision {
            return Err(edit_conflict(&item.path));
        }
        let plain = crate::storage::decode(&item.path, &snapshot.bytes)?;
        let Ok(text) = std::str::from_utf8(&plain) else { return Ok(()) };
        let body = Frontmatter::parse_preserving_body(text).map_or(text, |(_,_,body)|body);
        if !body.contains("![") { return Ok(()); }
        let from = relative_path(root.path(), item.path.parent().unwrap());
        let mut copies = std::collections::HashMap::new();
        let mut rewritten = text.to_owned();
        let offset = text.len() - body.len();
        for (span, link) in crate::web_page::destinations(body, true).into_iter().rev() {
            let link = crate::text::percent_decoded(&link);
            // Ordinary moves without drafts still tolerate broken links.
            let replacement = copies.entry(link.clone()).or_insert_with(||
                preserve_picture(root, &from, target, subtree, &link, allowed, has_draft, published));
            if has_draft && replacement.is_err() { return Err(Error::DraftNeedsSave); }
            if let Ok(Some(name)) = replacement {
                rewritten.replace_range(offset+span.start..offset+span.end, name);
            }
        }
        if rewritten == text { return Ok(()); }
        self.refuse_recovery(&item.id)?;
        edit_ownership(&plain, item, &item.id)?;
        let mut file = open_edit_file(&item.path, EditAccess::Write)
            .map_err(|e| edit_open_error(&item.id, &item.path, e, true))?;
        let original = read_edit_snapshot(&item.path, &mut file)?;
        if original.revision != item.revision || original.revision != snapshot.revision {
            return Err(edit_conflict(&item.path));
        }
        self.publish_edit(item, file, &original, &rewritten)?;
        Ok(())
    }

    fn refuse_recovery(&self, id: &str) -> Result<()> {
        let recovery = crate::config::load_vault_recovery(self.config_path.as_deref())?;
        match recovery.records.iter().find(|record| record.id == id) {
            None => Ok(()),
            Some(record) => Err(Error::VaultRecoveryRequired {
                live: record.live.clone(),
                recoveries: vec![record.backup.clone(), record.stage.clone()],
                detail: record.detail.clone(),
            }),
        }
    }

    pub(super) fn destination(&self, root: &ValidatedDirectory, folder: &str) -> Result<ValidatedDirectory> {
        let folder = (!folder.is_empty()).then_some(folder);
        validate_bridge_destination_segments(folder)?;
        self.resolve_subdir_capability(root, folder)
    }

    /// Every folder under `clips/`, at any depth, parents before children.
    pub fn list_folders(&self) -> Result<Vec<String>> {
        let root = self.require_root_capability(false)?;
        let clips = root.path().join(CLIPS_DIR);
        let mut stack = match open_validated_dir(&clips) {
            Ok(dir) => vec![(String::new(), dir)],
            Err(Error::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => vec![],
            Err(error) => return Err(error),
        };
        let mut folders = Vec::new();
        while let Some((prefix, dir)) = stack.pop() {
            for entry in read_dir_guarded(&dir).map_err(|e| Error::io(dir.path(), e))? {
                let Ok(name) = entry.file_name().into_string() else { continue };
                let path = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
                if !entry.file_type().is_ok_and(|kind| kind.is_dir())
                    || validate_bridge_destination_segments(Some(&path)).is_err()
                {
                    continue;
                }
                // Redirected or unreadable folders are not offered.
                if let Ok(child) = open_validated_dir(&entry.path()) {
                    folders.push(path.clone());
                    // A locked folder is named and nothing below it.
                    if crate::folder_keys::enter(&entry.path()) != crate::folder_keys::FolderState::Locked {
                        stack.push((path, child));
                    }
                }
            }
        }
        folders.sort_by_cached_key(|path| path.to_lowercase().replace('/', "\0"));
        Ok(folders)
    }

    /// Create a folder, with any missing parents. An existing one is an error.
    pub fn create_folder(&self, folder: &str) -> Result<()> {
        validate_bridge_destination_segments(Some(folder))?;
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        self.require_storage(&root)?;
        let path = root.path().join(CLIPS_DIR).join(folder);
        if path.exists() {
            return Err(Error::io(&path, std::io::ErrorKind::AlreadyExists.into()));
        }
        self.destination(&root, folder).map(|_| ())
    }

    pub fn relocate_folder(&self, from: &str, to: &str) -> Result<()> {
        validate_bridge_destination_segments(Some(from))?;
        validate_bridge_destination_segments(Some(to))?;
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        self.require_storage(&root)?;
        let mut source = open_parents(&root, &format!("{CLIPS_DIR}/{from}"))?;
        let (parent, name) = to.rsplit_once('/').unwrap_or(("",to));
        let target = self.destination(&root,parent)?;
        let dest = target.path().join(name);
        let src = root.path().join(CLIPS_DIR).join(from);
        if dest.try_exists().map_err(|e| Error::io(&dest,e))? {
            return Err(Error::io(&dest, std::io::ErrorKind::AlreadyExists.into()));
        }
        // A folder keeps its key wherever it goes, but it does not move into
        // or out of a folder that has one: its clips would need another key.
        let above = from.rsplit_once('/').map_or("", |(above, _)| above);
        // Asked of the disk first, so the answer does not depend on an earlier walk.
        crate::folder_keys::folder_state(root.path(), above);
        crate::folder_keys::folder_state(root.path(), parent);
        if !crate::storage::same_key(src.parent().unwrap_or(&src), target.path()) {
            return Err(Error::NotSupported("A folder cannot move into or out of a protected folder. Move the clips instead.".into()));
        }
        let subtree = relative_path(root.path(), &src);
        let prefix = path_key(&subtree);
        for item in self.scan()?.items {
            if Path::new(&path_key(&item.relative_path)).starts_with(&prefix) {
                self.prepare_pictures(&root, &item, None, Some(&subtree), &|_| true, false, &mut MoveCopies::default())?;
            }
        }
        self.prepare_paths(root.path(), Some(&src), Some(&dest))?;
        drop(source.pop());
        #[cfg(windows)]
        let result = rename_no_clobber(&src, &dest);
        #[cfg(not(windows))]
        let result = if dest.exists() { Err(std::io::ErrorKind::AlreadyExists.into()) }
                     else { fs::rename(&src,&dest) };
        result.map_err(|e| Error::io(&src,e))?;
        crate::storage::move_folders(&src, &dest);
        Ok(())
    }

    /// After filing all the clips, preserve even unreferenced managed pictures.
    /// Unknown files stay in place and prevent removal of their directory.
    pub fn finish_filing_folder(&self, folder: &str) -> Result<()> {
        validate_bridge_destination_segments(Some(folder))?;
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        self.require_storage(&root)?;
        let mut parents = open_parents(&root, &format!("{CLIPS_DIR}/{folder}"))?;
        let dir = parents.last().unwrap();
        // Its pictures are sealed with its key and would be unreadable in Inbox.
        if crate::folder_keys::folder_state(root.path(), folder) != crate::folder_keys::FolderState::Normal {
            return Err(Error::NotSupported("Remove the folder's protection before deleting it.".into()));
        }
        let inbox = self.destination(&root, "Inbox")?;
        if !crate::storage::same_key(dir.path(), inbox.path()) {
            return Err(Error::NotSupported("Move the clips instead.".into()));
        }
        for entry in read_dir_guarded(dir).map_err(|e| Error::io(dir.path(), e))? {
            let Ok(name) = entry.file_name().into_string() else { continue };
            let plain = if crate::storage::sealed_at(dir.path()) {
                name.strip_suffix(".age").unwrap_or("")
            } else { &name };
            if !managed_picture(plain) { continue; }
            let src = entry.path();
            let dest = inbox.path().join(name);
            let (_, picture) = snapshot_at(&src, EditAccess::Read)?;
            copy_picture(&picture.bytes, &dest)?;
            let (_guard, copy) = snapshot_at(&dest,EditAccess::Read)?;
            let mut original = open_to_remove(&src).map_err(|e| Error::io(&src,e))?;
            if read_edit_snapshot(&src,&mut original)?.bytes != copy.bytes { return Err(edit_conflict(&src)); }
            remove_open(original,&src).map_err(|e| Error::io(&src,e))?;
        }
        let path = dir.path().to_owned();
        drop(parents.pop());
        fs::remove_dir(&path).map_err(|e| Error::io(&path,e))
    }

    /// Remove a folder that holds nothing at all.
    pub fn remove_empty_folder(&self, folder: &str) -> Result<()> {
        validate_bridge_destination_segments(Some(folder))?;
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        self.require_storage(&root)?;
        let mut parents = open_parents(&root, &format!("{CLIPS_DIR}/{folder}"))?;
        let path = root.path().join(CLIPS_DIR).join(folder);
        // Only the folder itself is let go; the ones above it stay held.
        crate::folder_keys::refuse_locked(&root.path().join(CLIPS_DIR), &path)?;
        drop(parents.pop());
        fs::remove_dir(&path).map_err(|e| Error::io(&path, e))
    }

    /// Move a clip to another folder. A taken file name gets `-2`, `-3` and so on.
    ///
    /// Into a folder with its own key, or from one such folder to another, the
    /// clip and its pictures are sealed again with the key of the new place.
    /// Out of such a folder into a place without one the move is refused with
    /// [`Error::FolderLeave`]: see [`Self::move_clip_out_if`].
    pub fn move_clip(&self, id: &str, folder: &str) -> Result<MovedClip> {
        self.move_clip_if(id, folder, |_| true)
    }

    /// Move a clip only when `allowed` accepts the path it has now, seen under
    /// the vault's writer lock. Only pictures accepted by the same check are copied.
    pub fn move_clip_if(&self, id: &str, folder: &str, allowed: impl Fn(&str) -> bool) -> Result<MovedClip> {
        self.move_clip_with(id, folder, allowed, false, |_, _, _| Ok(false))
    }

    /// [`Self::move_clip_if`], and the clip may also leave a folder with its
    /// own key for a place without one, where it is no longer protected. Only
    /// for the desktop after asking the owner. The predicate verifies the
    /// source clip, while pictures retain ordinary desktop access.
    pub fn move_clip_out_if(&self, id: &str, folder: &str, allowed: impl Fn(&str) -> bool) -> Result<MovedClip> {
        self.move_clip_with(id, folder, allowed, true, |_, _, _| Ok(false))
    }

    /// Prepare related records under the writer lock, after authorization and
    /// destination validation, before publication even for the same key.
    /// Return whether a draft needs a stable source revision. Across keys, stage
    /// the verified revision and renamed links before source removal.
    pub fn move_clip_with(&self, id: &str, folder: &str, allowed: impl Fn(&str) -> bool, leave: bool,
        prepare: impl FnMut(&VaultItem, &Path, Option<VerifiedMove<'_>>) -> Result<bool>) -> Result<MovedClip> {
        self.relocate(id, folder, allowed, None, leave, prepare)
    }

    pub fn check_rename(&self, item: &VaultItem, title: &str) -> Result<()> {
        let parent = item.path.parent().ok_or_else(|| Error::VaultPathOutside(item.path.clone()))?;
        let name = dated_name(item, title);
        for n in 1..=1000 {
            let path = parent.join(suffixed(name.as_ref(), n));
            if path == item.path { return Ok(()); }
            if path.as_os_str().to_string_lossy().encode_utf16().count() > MAX_PATH { break; }
            if !path.try_exists().map_err(|e| Error::io(&path,e))? { return Ok(()); }
        }
        Err(Error::VaultDestinationReadOnly { path: parent.into() })
    }

    pub fn rename_saved_clip(&self, id: &str, folder: &str, title: &str, revision: &VaultRevision) -> Result<MovedClip> {
        self.relocate(id, folder, |_| true, Some((title, revision)), false, |_, _, _| Ok(false))
    }

    fn relocate(&self, id: &str, folder: &str, allowed: impl Fn(&str) -> bool, rename: Option<(&str, &VaultRevision)>, leave: bool,
        mut prepare: impl FnMut(&VaultItem, &Path, Option<VerifiedMove<'_>>) -> Result<bool>) -> Result<MovedClip> {
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        self.require_storage(&root)?;
        self.refuse_recovery(id)?;
        let (report, item) = self.scan_readable(id, true)?;
        let item = item
            .ok_or_else(|| Error::FileNotFound(id.into()))?;
        if !allowed(&item.relative_path) {
            return Err(Error::VaultPathOutside(item.path));
        }
        // Only a confirmed desktop exit checks the source folder separately from pictures.
        let pictures: &dyn Fn(&str) -> bool = if leave { &|_| true } else { &allowed };
        let _parents = revalidate_existing_leaf(&root, &item)?;
        let target = self.destination(&root, folder)?;
        // Refuse a stale rename before copying pictures or rewriting links.
        if let Some((_, revision)) = rename {
            if &item.revision != revision || item.path.parent() != Some(target.path()) {
                return Err(Error::VaultRevisionConflict { path: item.path });
            }
        }
        // A file is renamed as it is only where both places have one key.
        if !crate::storage::same_key(&item.path, target.path()) {
            if rename.is_none() && (leave || crate::storage::folder_root(target.path()).is_some()) {
                prepare(&item, target.path(), None)?;
            }
            // A new name is given in the clip's own folder, never on the way to another key.
            if rename.is_some() {
                return Err(Error::VaultRevisionConflict { path: item.path });
            }
            return self.carry_across(&root, &report, item, &target, leave, pictures, prepare);
        }
        let has_draft = rename.is_none() && prepare(&item, target.path(), None)?;
        let mut published = MoveCopies::default();
        if item.path.parent() != Some(target.path()) {
            self.prepare_pictures(&root, &item, Some(&target), None, pictures, has_draft, &mut published)?;
        }
        let mut name = item.path.file_name().ok_or_else(|| Error::FileNotFound(id.into()))?;
        let renamed;
        if let Some((title, _)) = rename {
            if !item.synthetic_id && (item.relative_path.ends_with(".md") || item.relative_path.ends_with(".md.age")) {
                renamed = dated_name(&item, title);
                name = std::ffi::OsStr::new(&renamed);
            }
        }
        if item.path == target.path().join(name) {
            return Ok(MovedClip { id: item.id, relative_path: item.relative_path });
        }
        for n in 1..=1000 {
            let path = target.path().join(suffixed(name, n));
            if path.try_exists().map_err(|e| Error::io(&path,e))? { continue; }
            self.prepare_paths(root.path(), Some(&item.path), Some(&path))?;
            match rename_no_clobber(&item.path, &path) {
                Ok(()) => {
                    published.created.clear();
                    let relative_path = relative_path(root.path(), &path);
                    let id = if item.synthetic_id { synthetic_id(&relative_path) } else { item.id };
                    return Ok(MovedClip { id, relative_path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(Error::io(&item.path, e)),
            }
        }
        Err(Error::VaultDestinationReadOnly { path: target.path().into() })
    }

    /// Move a clip to a place with another key. It is read with the key it
    /// has, sealed with the key of the new place, published there without
    /// replacing anything and read back; only then is the source taken away.
    /// Its pictures go the same way. A stop at any point leaves the source,
    /// or both, never neither.
    fn carry_across(&self, root: &ValidatedDirectory, report: &ScanReport, item: VaultItem,
        target: &ValidatedDirectory, leave: bool, allowed: &dyn Fn(&str) -> bool,
        mut prepare: impl FnMut(&VaultItem, &Path, Option<VerifiedMove<'_>>) -> Result<bool>) -> Result<MovedClip> {
        let protected = |path: &Path| crate::storage::folder_root(path).is_some();
        if !leave && protected(&item.path) && !protected(target.path()) {
            return Err(Error::FolderLeave(item.path));
        }
        // From here on no other program can change the source or put another file in its place.
        let mut file = retry_transient_io(|| open_to_remove(&item.path)).map_err(|e| Error::io(&item.path, e))?;
        let original = read_edit_snapshot(&item.path, &mut file)?;
        if original.revision != item.revision {
            return Err(edit_conflict(&item.path));
        }
        let plain = crate::storage::decode(&item.path, &original.bytes)?;
        let (text, _) = edit_ownership(&plain, &item, &item.id)?;

        // The pictures first: a clip never arrives before what it shows.
        let from = relative_path(root.path(), item.path.parent().unwrap());
        let body = Frontmatter::parse_preserving_body(text).map_or(text, |(_,_,body)|body);
        let offset = text.len() - body.len();
        let mut moved = text.to_owned();
        let mut publication = MoveCopies::default();
        let mut copies = std::collections::HashMap::new();
        if body.contains("![") {
            for (span, link) in crate::web_page::destinations(body, true).into_iter().rev() {
                let link = crate::text::percent_decoded(&link);
                let copy = match copies.entry(link.clone()) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) =>
                        entry.insert(carry_picture(root, &from, target.path(), &link, allowed, &mut publication)?),
                };
                if let Some((_, Some(name))) = copy {
                    moved.replace_range(offset+span.start..offset+span.end, name);
                }
            }
        }
        move_point("pictures");

        let name = item.path.file_name().ok_or_else(|| Error::FileNotFound(item.id.clone().into()))?.to_string_lossy();
        let name = stored_name(target.path(), name.strip_suffix(".age").unwrap_or(&name));
        for n in 1..=1000 {
            let path = target.path().join(suffixed(name.as_ref(), n));
            if path.try_exists().map_err(|e| Error::io(&path,e))? { continue; }
            self.prepare_paths(root.path(), Some(&item.path), Some(&path))?;
            let sealed = crate::storage::encode(&path, moved.as_bytes())?;
            match publication.publish(&path, &sealed) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(Error::io(&path, e)),
            }
            // What was published is on the disk and opens with the key of its place.
            let (published, copy) = snapshot_at(&path, EditAccess::Verify)?;
            if copy.bytes != sealed || crate::storage::decode(&path, &copy.bytes)? != moved.as_bytes() {
                return Err(edit_conflict(&path));
            }
            move_point("published");
            let renamed = copies.iter().filter_map(|(link, copy)| {
                let (_, name) = copy.as_ref()?;
                Some((link.clone(), name.clone()?))
            }).collect();
            prepare(&item, target.path(), Some((&copy.revision, &renamed)))?;
            remove_open(file, &item.path).map_err(|e| Error::io(&item.path, e))?;
            publication.created.clear();
            drop(published);
            move_point("removed");
            self.drop_carried_pictures(report, &item, copies.into_values().flatten().map(|(picture, _)| picture));
            let relative_path = relative_path(root.path(), &path);
            let id = if item.synthetic_id { synthetic_id(&relative_path) } else { item.id };
            return Ok(MovedClip { id, relative_path });
        }
        Err(Error::VaultDestinationReadOnly { path: target.path().into() })
    }

    /// After a clip went to a place with another key: take away the pictures
    /// it left behind, so that nothing of a clip that is now protected stays
    /// readable beside its old place. Only pictures the app made itself
    /// (named by a random id), lying beside the clip, and only when no other
    /// clip that can be read mentions them. A picture that cannot be removed
    /// stays; the move has happened.
    fn drop_carried_pictures(&self, report: &ScanReport, moved: &VaultItem, pictures: impl Iterator<Item = LinkedPicture>) {
        // A note missing from an incomplete scan may still reference any of these pictures.
        if !report.issues.is_empty() { return; }
        let mut left: Vec<_> = pictures.filter(|p| p.beside && managed_picture(&p.name)).collect();
        if left.is_empty() { return; }
        for other in report.items.iter().filter(|other| other.path != moved.path) {
            // A clip that cannot be read may use any of them.
            let Some(text) = snapshot_at(&other.path, EditAccess::Read).ok()
                .and_then(|(_, snapshot)| crate::storage::decode(&other.path, &snapshot.bytes).ok()) else { return };
            let text = crate::text::percent_decoded(&String::from_utf8_lossy(&text)).to_ascii_lowercase();
            left.retain(|picture| !text.contains(&picture.name.to_ascii_lowercase()));
            if left.is_empty() { return; }
        }
        for picture in left {
            let Ok(mut file) = open_to_remove(&picture.src) else { continue };
            if read_edit_snapshot(&picture.src, &mut file).is_ok_and(|now| now.bytes == picture.stored) {
                let _ = remove_open(file, &picture.src);
            }
        }
    }

    /// Take a clip out of the vault. `keep` must store the bytes safely first;
    /// the file is only removed when it succeeds. With `expected`, a file that
    /// changed since that revision is left alone.
    pub fn remove_clip(
        &self,
        id: &str,
        expected: Option<&VaultRevision>,
        keep: impl FnOnce(&RemovedClip) -> std::io::Result<()>,
    ) -> Result<RemovedClip> {
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        self.require_storage(&root)?;
        self.refuse_recovery(id)?;
        let item = self.scan_readable(id, true)?.1
            .ok_or_else(|| Error::FileNotFound(id.into()))?;
        let _parents = revalidate_existing_leaf(&root, &item)?;
        // An edit saved from here on would be missing from the copy, so the
        // file stays closed to other programs until it is gone.
        let mut file = retry_transient_io(|| open_to_remove(&item.path)).map_err(|e| Error::io(&item.path, e))?;
        let revision = VaultRevision::of_path(&item.path)?;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut bytes).map_err(|e| Error::io(&item.path, e))?;
        if revision != item.revision || expected.is_some_and(|expected| *expected != revision) {
            return Err(Error::VaultRevisionConflict { path: item.path });
        }
        if crate::storage::sealed_at(&item.path) && !item.path.extension().is_some_and(|e|e.eq_ignore_ascii_case("age")) {
            return Err(Error::NotSupported("Leave external notes in place.".into()));
        }
        // A clip of a folder with its own key keeps that key: the vault's keys do not open it.
        let folder = crate::storage::folder_id(&item.path);
        let bytes = if folder.is_some() { bytes }
            else { crate::storage::retain_for_undo(root.path(), bytes)? };
        let removed = RemovedClip { relative_path: item.relative_path, bytes, folder };
        self.prepare_paths(root.path(), Some(&item.path), None)?;
        keep(&removed).map_err(|e| Error::io(&item.path, e))?;
        remove_open(file, &item.path).map_err(|e| Error::io(&item.path, e))?;
        Ok(removed)
    }

    /// Put a removed clip back where it was. A taken name gets a suffix.
    ///
    /// A clip of a folder with its own key goes back into that folder only,
    /// and only while it is open. When the folder is not there, or is not
    /// that folder any more, the answer is [`Error::FolderGone`] and nothing
    /// is made: its key files are put back first ([`Self::revive_folder`]).
    pub fn restore_clip(&self, removed: &RemovedClip) -> Result<MovedClip> {
        let root = self.require_root_capability(true)?;
        let _writer = acquire_edit_writer(root.identity())?;
        self.require_storage(&root)?;
        let outside = || Error::VaultPathOutside(removed.relative_path.clone().into());
        let (folder, name) = removed.relative_path.rsplit_once('/').unwrap_or(("", &removed.relative_path));
        let (top, rest) = folder.split_once('/').unwrap_or((folder, ""));
        if name.is_empty() || name == ".." || removed.relative_path.contains(['\\', ':']) {
            return Err(outside());
        }
        if let Some(id) = removed.folder {
            if !top.eq_ignore_ascii_case(CLIPS_DIR) || rest.is_empty() {
                return Err(outside());
            }
            validate_bridge_destination_segments(Some(rest))?;
            // Asked of the disk, before any folder is made in its place.
            let state = crate::folder_keys::folder_state(root.path(), rest);
            let folder = root.path().join(CLIPS_DIR).join(rest);
            if crate::storage::folder_id(&folder) != Some(id) {
                return Err(Error::FolderGone(folder));
            }
            if state != crate::folder_keys::FolderState::Open {
                return Err(Error::FolderLocked(folder));
            }
        }
        // A missing clip folder is made again. Other folders belong to the
        // user's own notes, so they must still be there.
        let held = if top.eq_ignore_ascii_case(CLIPS_DIR) {
            vec![self.destination(&root, rest)?]
        } else {
            open_parents(&root, folder)?
        };
        let target = held.last().unwrap_or(&root).path();
        let age = Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case("age"));
        // A clip that was deleted as plain text, from a folder that got a
        // key of its own since: it is sealed with that key on its way back.
        let seal = !age && removed.folder.is_none() && crate::storage::folder_root(target).is_some();
        let name = if seal { format!("{name}.age") } else { name.to_owned() };
        if !crate::storage::sealed_at(target) && age {
            return Err(Error::NotSupported("This clip is encrypted with a key that is not used here any more.".into()));
        }
        for n in 1..=1000 {
            let path = target.join(suffixed(name.as_ref(), n));
            let bytes = if seal {
                std::borrow::Cow::Owned(crate::storage::encode(&path, &removed.bytes)?)
            } else {
                std::borrow::Cow::Borrowed(&removed.bytes)
            };
            if crate::storage::sealed_at(&path) {
                if !path.extension().is_some_and(|e|e.eq_ignore_ascii_case("age")) {return Err(outside())}
                // Only what opens with the key of this place goes into it.
                crate::storage::decode(&path, &bytes)?;
            }
            self.prepare_paths(root.path(), None, Some(&path))?;
            match crate::config::create_file_staged(&path, &bytes) {
                Ok(()) => {
                    let (item, _) = index_markdown_file(&path, root.path())
                        .map_err(|issue| Error::io(&path, std::io::Error::other(issue.reason)))?;
                    return Ok(MovedClip { id: item.id, relative_path: item.relative_path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(Error::io(&path, e)),
            }
        }
        Err(Error::VaultDestinationReadOnly { path: target.into() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> (tempfile::TempDir, VaultService) {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let root = dir.path().join("vault");
        fs::create_dir(&root).unwrap();
        let mut vault = VaultService::new(Some(&config)).unwrap();
        vault.choose_vault(&root, Some(&config)).unwrap();
        (dir, vault)
    }

    fn clip(vault: &VaultService, title: &str, folder: Option<&str>) -> WriteClipResult {
        vault.write_clip(&WriteClipInput {
            title: title.into(),
            url: "https://example.com/a".into(),
            body: "text".into(),
            subdir: folder.map(Into::into),
            ..Default::default()
        }).unwrap()
    }

    #[test]
    fn interrupted_publication() {
        use std::process::{Command, exit};
        use std::sync::Arc;
        use vault_crypto::{Opened, Vault};
        const CASE: &str = "CLIPPERFEED_TEST_PUBLICATION";
        if let Ok(case) = std::env::var(CASE) {
            let config = std::env::current_dir().unwrap().join("config.json");
            let mut v = VaultService::new(Some(&config)).unwrap();
            v.choose_vault(&config.with_file_name("vault"), Some(&config)).unwrap();
            let root = v.vault_path().unwrap();
            let outer = Arc::new(Vault::generate(v.portable_id().unwrap().parse().unwrap()).unwrap());
            let encrypted = case.starts_with("encrypted");
            if encrypted {
                fs::write(root.join(".clipperfeed/vault.json"), outer.info().json()).unwrap();
                crate::storage::bind(root, &config.with_file_name("vault.db"), Some(outer.clone()));
            }
            v.create_folder("Private").unwrap();
            let key = Arc::new(Vault::generate(Uuid::new_v4()).unwrap());
            let (_, wrap) = key.wrap_recovery().unwrap();
            v.seal_folder("Private", key.clone(), &wrap, &wrap).unwrap();
            let protected = case.contains("private");
            let folder = if protected { "Private" } else { "Normal" };
            let saved = clip(&v, "Interrupt", Some(folder));
            if case.ends_with("move") {
                MOVE_HOOK.with_borrow_mut(|hook| *hook = Some(Box::new(|point| {
                    if point == "published" { exit(77); }
                })));
                v.move_clip(&saved.id, "Private").unwrap();
            } else {
                EDIT_PUBLICATION_HOOK.with_borrow_mut(|hook| *hook = Some(Box::new(move |point, path| {
                    let suffix = match point {
                        EditPublicationPoint::BeforePublish if case.ends_with("stage") => ".stage-",
                        EditPublicationPoint::BeforeVerify if case.ends_with("backup") => ".backup-",
                        _ => return,
                    };
                    let mut found = false;
                    for file in fs::read_dir(path.parent().unwrap()).unwrap() {
                        let file = file.unwrap();
                        if !file.file_type().unwrap().is_file() { continue; }
                        found |= file.file_name().to_string_lossy().contains(suffix);
                        let bytes = fs::read(file.path()).unwrap();
                        assert_eq!(matches!(key.open(&bytes), Ok(Opened::Verified(_))), protected);
                        assert_eq!(matches!(outer.open(&bytes), Ok(Opened::Verified(_))), encrypted && !protected);
                        if !encrypted && !protected { assert!(std::str::from_utf8(&bytes).is_ok()); }
                    }
                    assert!(found);
                    exit(77);
                })));
                v.edit_clip(&saved.id, &saved.relative_path, &saved.revision, "changed", &Default::default()).unwrap();
            }
            panic!("publication point not reached");
        }
        for mode in ["plain", "encrypted"] {
            for action in ["move", "private-stage", "private-backup", "normal-stage", "normal-backup"] {
                let temp = tempfile::tempdir().unwrap();
                let status = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "vault::files::tests::interrupted_publication"])
                    .current_dir(temp.path()).env(CASE, format!("{mode}-{action}")).status().unwrap();
                assert_eq!(status.code(), Some(77), "{mode}-{action}");
                if action == "move" {
                    for name in ["Normal", "Private"] {
                        let files = fs::read_dir(temp.path().join("vault/clips").join(name)).unwrap();
                        assert_eq!(files.filter(|e| e.as_ref().unwrap().file_type().unwrap().is_file()).count(), 1);
                    }
                }
            }
        }
    }

    #[test]
    fn round_two_trash_during_rekey() {
        use crate::storage;
        use std::sync::Arc;
        let (dir, v) = vault();
        let root = v.vault_path().unwrap();
        let db = dir.path().join("vault.db");
        let id = v.portable_id().unwrap().parse().unwrap();
        let old = Arc::new(vault_crypto::Vault::generate(id).unwrap());
        let new = Arc::new(vault_crypto::Vault::generate(id).unwrap());
        let manifest = root.join(".clipperfeed/vault.json");
        fs::write(&manifest, old.info().json()).unwrap();
        storage::bind(root, &db, Some(old.clone()));
        let saved = clip(&v, "Archived", None);
        fs::write(manifest, new.info().json()).unwrap();
        storage::bind(root, &db, Some(new.clone()));
        storage::rotating(root, Some(old));
        let path = dir.path().join("deleted.md.age");
        let undo = v.remove_clip(&saved.id, None, |clip| fs::write(&path, &clip.bytes)).unwrap();
        storage::rotating(root, None);
        assert!(new.open(&fs::read(path).unwrap()).is_ok());
        v.restore_clip(&undo).unwrap();
    }

    #[test]
    fn move_picture_rollback_skips_replaced_and_edited_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut copies = MoveCopies::default();
        let replaced = dir.path().join("replaced.png");
        let edited = dir.path().join("edited.png");
        let ours = dir.path().join("ours.png");
        for path in [&replaced, &edited, &ours] {
            copies.publish(path, b"original").unwrap();
        }
        fs::rename(&replaced, dir.path().join("moved.png")).unwrap();
        fs::write(&replaced, b"original").unwrap();
        fs::write(&edited, b"modified").unwrap();
        drop(copies);
        assert_eq!(fs::read(replaced).unwrap(), b"original");
        assert_eq!(fs::read(edited).unwrap(), b"modified");
        assert!(!ours.exists());
    }

    #[test]
    fn incomplete_scan_keeps_carried_pictures() {
        let (_dir, v) = vault();
        let saved = clip(&v, "Moved", None);
        let name = format!("{}.png", uuid::Uuid::new_v4());
        let src = saved.path.with_file_name(&name);
        fs::write(&src, b"picture").unwrap();
        let picture = || LinkedPicture {
            src: src.clone(), stored: b"picture".to_vec(), name: name.clone(), ext: "png".into(), beside: true,
        };
        let mut report = v.scan().unwrap();
        let moved = report.items.pop().unwrap();
        report.issues.push(ScanIssue {
            path: src.with_file_name("unreadable.md"), kind: ScanIssueKind::ReadFailed,
            reason: "unreadable".into(), recovery_id: None,
        });
        v.drop_carried_pictures(&report, &moved, std::iter::once(picture()));
        assert!(src.exists());
        report.issues.clear();
        v.drop_carried_pictures(&report, &moved, std::iter::once(picture()));
        assert!(!src.exists());
    }

    #[test]
    fn scoped_move_checks_resolved_pictures_under_the_writer_lock() {
        let (dir, v) = vault();
        let root = dir.path().join("vault");
        let name = format!("{}.png", Uuid::new_v4());
        fs::write(root.join(&name), b"picture").unwrap();
        let saved = v.write_clip(&WriteClipInput {
            title: "Picture".into(), body: format!("![](%2E%2E/{name})"), ..Default::default()
        }).unwrap();
        v.move_clip_if(&saved.id, "Archive", |path| path.starts_with("clips/")).unwrap();
        let clips = root.join("clips");
        assert_eq!(fs::read_dir(&clips).unwrap().count(), 1);
        assert_eq!(fs::read_dir(clips.join("Archive")).unwrap().count(), 1);
    }

    #[test]
    fn review_move_picture() {
        let (dir, v) = vault();
        let name = format!("{}.ico", uuid::Uuid::new_v4());
        let saved = v.write_clip(&WriteClipInput {
            title:"Picture".into(), body:format!("![]({name})"), ..Default::default()
        }).unwrap();
        let clips = dir.path().join("vault/clips");
        fs::write(clips.join(&name), b"icon").unwrap();
        v.move_clip(&saved.id, "Archive").unwrap();
        assert_eq!(fs::read(clips.join("Archive").join(&name)).unwrap(), b"icon");
    }

    #[test]
    fn folders_nest_and_sort_parents_first() {
        let (_dir, vault) = vault();
        assert!(vault.list_folders().unwrap().is_empty());
        for folder in ["عربي/تقنية", "Design", "Design-old", "Design/Type"] {
            vault.create_folder(folder).unwrap();
        }
        assert_eq!(vault.list_folders().unwrap(), ["Design", "Design/Type", "Design-old", "عربي", "عربي/تقنية"]);
        assert!(vault.create_folder("design").is_err() || cfg!(not(windows)));
        for bad in ["", "..", "a/../b", "/a", "C:x", "a\\b", ".hidden", "clips/a"] {
            assert!(vault.create_folder(bad).is_err(), "{bad}");
        }
        assert!(vault.remove_empty_folder("Design").is_err());
        vault.remove_empty_folder("Design/Type").unwrap();
        assert!(!vault.list_folders().unwrap().contains(&"Design/Type".to_string()));
    }

    #[test]
    fn a_move_keeps_the_id_and_never_replaces_a_file() {
        let (_dir, vault) = vault();
        let first = clip(&vault, "Same", None);
        let taken = clip(&vault, "Same", Some("Research/Notes"));
        let moved = vault.move_clip(&first.id, "Research/Notes").unwrap();
        assert_eq!(moved.id, first.id);
        assert!(moved.relative_path.starts_with("clips/Research/Notes/"));
        assert_ne!(moved.relative_path, taken.relative_path);
        assert_eq!(vault.scan().unwrap().items.len(), 2);
        assert!(!first.path.exists());
        assert_eq!(vault.move_clip(&first.id, "Research/Notes").unwrap(), moved);
        assert!(vault.move_clip("absent", "Research").is_err());
    }

    #[test]
    fn a_clip_with_an_arabic_name_moves_goes_and_comes_back() {
        let (_dir, vault) = vault();
        let input = WriteClipInput {
            id: Some("arabic".into()),
            title: "كيف تقرأ أكثر؟".into(),
            url: "https://example.com/a".into(),
            body: "نص".into(),
            ..Default::default()
        };
        let first = vault.write_clip(&input).unwrap();
        assert!(first.relative_path.ends_with("-كيف-تقرأ-أكثر.md"), "{}", first.relative_path);
        let taken = vault.write_clip(&WriteClipInput {
            id: None, subdir: Some("مقالات".into()), ..input.clone()
        }).unwrap();
        let moved = vault.move_clip("arabic", "مقالات").unwrap();
        assert_eq!(moved.relative_path, taken.relative_path.replace(".md", "-2.md"));
        assert_eq!(vault.find_by_id("arabic").unwrap().unwrap().relative_path, moved.relative_path);

        let removed = vault.remove_clip("arabic", None, |_| Ok(())).unwrap();
        assert!(vault.find_by_id("arabic").unwrap().is_none());
        assert_eq!(vault.restore_clip(&removed).unwrap(), moved);
    }

    #[test]
    fn a_clip_saved_under_an_older_name_keeps_it() {
        let (_dir, vault) = vault();
        let folder = vault.vault_path().unwrap().join(CLIPS_DIR);
        let old = folder.join("clip-2026-12-22.md");
        fs::write(&old, "---\nid: old\ntitle: كيف تقرأ أكثر؟\nurl: https://example.com/a\n---\nنص\n").unwrap();
        let again = vault.write_clip(&WriteClipInput {
            id: Some("old".into()),
            title: "كيف تقرأ أكثر؟".into(),
            url: "https://example.com/a".into(),
            body: "نص جديد".into(),
            overwrite: true,
            ..Default::default()
        }).unwrap();
        assert!(again.replaced && again.relative_path == "clips/clip-2026-12-22.md");
        assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
    }

    #[test]
    fn a_removed_clip_comes_back_with_the_same_bytes() {
        let (_dir, vault) = vault();
        let saved = clip(&vault, "Keep", Some("A"));
        let refused = vault.remove_clip(&saved.id, None, |_| Err(std::io::Error::other("disk full")));
        assert!(refused.is_err() && saved.path.exists());
        fs::write(&saved.path, [fs::read(&saved.path).unwrap(), b"more".to_vec()].concat()).unwrap();
        assert!(vault.remove_clip(&saved.id, Some(&saved.revision), |_| Ok(())).is_err());
        assert!(saved.path.exists());
        let removed = vault.remove_clip(&saved.id, None, |_| Ok(())).unwrap();
        assert!(!saved.path.exists());
        let back = vault.restore_clip(&removed).unwrap();
        assert_eq!((back.id, back.relative_path), (saved.id, saved.relative_path));
        assert_eq!(fs::read(&saved.path).unwrap(), removed.bytes);
        for path in ["../x.md", "Notes/../../x.md", "..", "C:/x.md", "Absent/x.md"] {
            let elsewhere = RemovedClip { relative_path: path.into(), bytes: vec![], folder: None };
            assert!(vault.restore_clip(&elsewhere).is_err(), "{path}");
        }
    }

    #[test]
    fn notes_outside_the_clip_folder_come_back_too() {
        let (dir, vault) = vault();
        let root = dir.path().join("vault");
        fs::create_dir(root.join("Journal")).unwrap();
        for name in ["top.md", "Journal/day.md"] {
            fs::write(root.join(name), "---\nid: note-1\ntitle: Mine\n---\nwords\n").unwrap();
            let removed = vault.remove_clip("note-1", None, |_| Ok(())).unwrap();
            assert!(!root.join(name).exists());
            assert_eq!(vault.restore_clip(&removed).unwrap().relative_path, name);
            fs::remove_file(root.join(name)).unwrap();
        }
    }

    #[test]
    fn a_clip_is_not_moved_from_a_place_the_caller_protects() {
        let (_dir, vault) = vault();
        let saved = clip(&vault, "Memory", Some("Memory"));
        assert!(vault.move_clip_if(&saved.id, "A", |path| !path.contains("/Memory/")).is_err());
        assert!(saved.path.exists());
        assert!(vault.move_clip_if(&saved.id, "A", |path| path.contains("/Memory/")).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn nothing_can_change_a_clip_while_it_is_being_deleted() {
        let (_dir, vault) = vault();
        let saved = clip(&vault, "Busy", None);
        vault.remove_clip(&saved.id, None, |_| {
            assert!(fs::write(&saved.path, "a late edit").is_err());
            assert!(fs::rename(&saved.path, saved.path.with_extension("bak")).is_err());
            Ok(())
        }).unwrap();
        assert!(!saved.path.exists());
    }
}
