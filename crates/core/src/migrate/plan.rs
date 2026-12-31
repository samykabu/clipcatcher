use super::*;
use std::collections::HashSet;
#[derive(serde::Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub path: String,
    pub size_bytes: u64,
    pub group: &'static str,
    #[serde(skip)]
    pub keep: bool,
    pub reason: Option<&'static str>,
    #[serde(skip)]
    pub read_only: bool,
    /// It could be ours and could not be looked at: nothing goes on until it can.
    #[serde(skip)]
    pub blocks: bool,
}
#[derive(Default)]
pub struct Plan {
    pub items: Vec<Item>,
    pub issues: HashSet<&'static str>,
    pub pictures: usize,
    /// Folders with a key of their own that were left out, each named once and never entered:
    /// their files, their inbox and whatever else lies in them belong to that key.
    pub own_key: Vec<String>,
    /// Pictures outside the folder asked for that its clips show. They stay where they are.
    pub outside_pictures: Vec<String>,
}
/// Which part of the vault a scan is about. Paths are relative to the vault's root, with `/`.
#[derive(Default, Clone, Copy)]
pub struct Scope<'a> {
    /// Only what lies in this folder is converted: a folder that gets or loses a key of its own.
    /// Its own key directory is not looked at.
    pub only: Option<&'a str>,
    /// Folders that are left out, besides every folder that says on disk that it has its own key.
    pub skip: &'a [String],
}
/// `rel` is `folder` or lies below it, without regard to case.
fn below(rel: &str, folder: &str) -> bool {
    let (rel, folder) = (rel.to_lowercase(), folder.trim_matches('/').to_lowercase());
    rel == folder || rel.strip_prefix(&folder).is_some_and(|rest| rest.starts_with('/'))
}
impl Plan {
    /// What stops the work, by name: the path and why.
    pub fn blocked(&self) -> Vec<(&str, &'static str)> {
        self.items.iter().filter_map(|i| {
            if i.blocks {
                Some((i.path.as_str(), i.reason.unwrap_or("unreadable")))
            } else {
                (i.reason.is_none() && i.read_only).then_some((i.path.as_str(), "read_only"))
            }
        }).collect()
    }
}
fn references(path: &str, text: &str, set: &mut HashSet<String>) {
    let base = Path::new(path).parent().unwrap();
    use pulldown_cmark::{Event, Parser, Tag};
    let links = Parser::new(text).filter_map(|event| match event {
        Event::Start(Tag::Image { dest_url, .. } | Tag::Link { dest_url, .. }) => Some(dest_url),
        _ => None,
    });
    let wiki = text.split("![[").skip(1).map(|s| s.split([']', '|']).next().unwrap().into());
    for part in links.chain(wiki) {
        let link = part.split(['?', '#']).next().unwrap()
            .trim()
            .trim_matches(['<', '>'])
            .replace("%20", " ");
        if link.contains(':') {
            continue;
        }
        // Obsidian finds a file that is named without a folder wherever it is in the vault.
        if !link.is_empty() && !link.contains(['/', '\\']) {
            set.insert(format!("*{}", link.to_lowercase()));
        }
        let mut p = base.to_owned();
        for component in Path::new(&link).components() {
            match component {
                std::path::Component::Normal(s) => p.push(s),
                std::path::Component::ParentDir => {
                    p.pop();
                }
                _ => {}
            }
        }
        set.insert(p.to_string_lossy().replace('\\', "/").to_lowercase());
    }
}
/// Why a file could not be looked at.
fn why(error: &io::Error) -> &'static str {
    match error.raw_os_error() {
        Some(5 | 32 | 33) => "in_use",
        _ if error.kind() == io::ErrorKind::FileTooLarge => "too_large",
        _ => "unreadable",
    }
}
/// Text that is not UTF-8 still shows which pictures it names.
fn loose(data: &[u8]) -> String {
    let wide = |order: fn([u8; 2]) -> u16| {
        String::from_utf16_lossy(&data[2..].chunks_exact(2).map(|c| order([c[0], c[1]])).collect::<Vec<_>>())
    };
    match data {
        [0xFF, 0xFE, ..] => wide(u16::from_le_bytes),
        [0xFE, 0xFF, ..] => wide(u16::from_be_bytes),
        _ => String::from_utf8_lossy(data).into_owned(),
    }
}
/// Only what this conversion replaces is opened for more than a look, and only what could be a
/// clip stops it. A file of another program that cannot be read, a link (never followed) and a
/// folder that does not open stay as they are and are listed with the reason.
pub fn scan(root: &Path, encrypted: bool, include: &[String]) -> Result<Plan> {
    scan_in(root, encrypted, include, Scope::default())
}
/// [`scan`] for a part of the vault. A folder with a key of its own is never entered, unless it is
/// the one asked for (`scope.only`): the vault's work leaves it as it is, and says so in
/// `Plan::own_key`.
///
/// With `scope.only` the paths are still relative to the vault's root. Looking for files that
/// are not yet encrypted (`encrypted == false`), the notes outside the folder are read too, for
/// the pictures they show: such a picture in the folder is kept readable beside its sealed copy.
pub fn scan_in(root: &Path, encrypted: bool, include: &[String], scope: Scope<'_>) -> Result<Plan> {
    let _root = open_validated_dir(root)?;
    let mut plan = Plan::default();
    let only = scope.only.map(|folder| folder.trim_matches('/'));
    let _held = only.map(|dir| parents(root, &format!("{dir}/file"), false)).transpose()?;
    let start = match only {
        Some(folder) if folder.is_empty() || folder.split('/').any(|part| matches!(part, "" | "." | "..")) || folder.contains(['\\', ':']) => {
            return Err("invalid folder".into())
        }
        // Encrypted files name no pictures that could be looked up: the folder alone is walked.
        Some(folder) if encrypted => root.join(folder),
        _ => root.to_owned(),
    };
    let scoped = |rel: &str| only.is_none_or(|folder| below(rel, folder));
    // Left out: asked for, or it says on disk that it has a key of its own.
    let own = |path: &Path, rel: &str| {
        !only.is_some_and(|folder| rel.eq_ignore_ascii_case(folder) || rel.to_lowercase() == folder.to_lowercase())
            && (scope.skip.iter().any(|folder| below(rel, folder))
                || crate::storage::folder_root(path).as_deref()==Some(path)
                || !matches!(crate::folder_keys::mark(path), crate::folder_keys::Mark::None))
    };
    let mut outside = vec![];
    let mut dirs = vec![start.clone()];
    let mut ours = HashSet::new();
    let mut other = HashSet::new();
    let mut pictures = vec![];
    // A note that could not be read may show any picture.
    let mut blind = false;
    let inside = |rel: &str| {
        let lower = rel.to_ascii_lowercase();
        lower == "clips" || lower.starts_with("clips/")
    };
    while let Some(dir) = dirs.pop() {
        let listed = open_validated_dir(&dir).map_err(|_| ()).and_then(|guard| {
            Ok((guard, fs::read_dir(&dir).and_then(|d| d.collect::<io::Result<Vec<_>>>()).map_err(|_| ())?))
        });
        let (_guard, entries) = match listed {
            Ok(found) => found,
            Err(()) if dir == start => return Err("the vault folder cannot be read".into()),
            Err(()) => {
                let rel = dir.strip_prefix(root)?.to_string_lossy().replace('\\', "/");
                if !scoped(&rel) {
                    blind = true;
                    continue;
                }
                // Encrypted files may be in it, or clips.
                let blocks = encrypted || inside(&rel);
                blind |= !blocks;
                plan.items.push(Item { path: rel, size_bytes: 0, group: "untouched", keep: false,
                    reason: Some("unreadable"), read_only: false, blocks });
                continue;
            }
        };
        for e in entries {
            let path = e.path();
            let rel = path.strip_prefix(root)?.to_string_lossy().replace('\\', "/");
            if !encrypted && rel.eq_ignore_ascii_case(".clipperfeed") {
                continue;
            }
            // The key files and the inbox of the folder asked for are not its content.
            if only.is_some_and(|folder| below(&rel, &format!("{folder}/.clipperfeed"))) {
                continue;
            }
            if !scoped(&rel) {
                // Outside the folder nothing is converted or listed. Its notes are read for the
                // pictures they show, and one that cannot be read may show any picture.
                let Ok(meta) = fs::symlink_metadata(&path) else { blind = true; continue };
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.is_dir() {
                    if !own(&path, &rel) {
                        dirs.push(path);
                    }
                    continue;
                }
                #[cfg(windows)]
                let online = {
                    use std::os::windows::fs::MetadataExt;
                    meta.file_attributes() & (0x1000 | 0x40000 | 0x400000) != 0
                };
                #[cfg(not(windows))]
                let online = false;
                if rel.to_lowercase().ends_with(".md") {
                    let data = if online || meta.len() > vault_crypto::MAX_FILE as u64 {
                        Err(io::ErrorKind::FileTooLarge.into())
                    } else {
                        open_edit_file(&path, EditAccess::Read).and_then(|mut f| read(&mut f))
                    };
                    match data {
                        Ok(data) => {
                            let exact = std::str::from_utf8(&data).ok();
                            let decoded = exact.is_none().then(|| loose(&data));
                            references(&rel, exact.or(decoded.as_deref()).unwrap_or_default(), &mut other);
                        }
                        Err(_) => blind = true,
                    }
                } else if path.extension().and_then(|s| s.to_str()).is_some_and(super::super::picture_extension) {
                    outside.push(rel);
                }
                continue;
            }
            let lower = rel.to_ascii_lowercase();
            let clip = lower.starts_with("clips/");
            let md = rel.to_lowercase().ends_with(".md");
            let aged = lower.ends_with(".age");
            let private = lower.starts_with(".clipperfeed/");
            let mut item = Item {
                path: rel.clone(),
                size_bytes: 0,
                group: "untouched",
                keep: false,
                reason: Some("not_ours"),
                read_only: false,
                blocks: false,
            };
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => {
                    item.reason = Some(why(&error));
                    item.blocks = if encrypted { aged } else { clip };
                    blind |= !item.blocks;
                    plan.items.push(item);
                    continue;
                }
            };
            item.size_bytes = meta.len();
            item.read_only = meta.permissions().readonly();
            if meta.file_type().is_symlink() {
                // Not followed, whatever it points at.
                if !encrypted {
                    item.reason = Some("link");
                    plan.items.push(item);
                }
                continue;
            }
            if meta.is_dir() && own(&path, &rel) {
                plan.own_key.push(rel);
                continue;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & (0x1000 | 0x40000 | 0x400000) != 0 {
                    if !encrypted {
                        plan.issues.insert("online_only_files");
                        item.reason = Some("online_only");
                        plan.items.push(item);
                        continue;
                    }
                    // Reading it would download it. One of ours by its name is downloaded by the job.
                    if !meta.is_dir() && !aged {
                        if !private {
                            item.reason = Some("online_only");
                            plan.items.push(item);
                        }
                        continue;
                    }
                }
            }
            if meta.is_dir() {
                dirs.push(path);
                continue;
            }
            let name = e.file_name();
            if super::super::is_recovery_artifact_name(name.to_str().unwrap_or("")) {
                plan.issues.insert("open_recovery_records");
                item.reason = Some("unfinished");
                item.blocks = true;
                plan.items.push(item);
                continue;
            }
            if encrypted {
                if matches!(
                    lower.as_str(),
                    ".clipperfeed/keys/passphrase.age" | ".clipperfeed/keys/recovery.age"
                ) {
                    // Never mistake a displaced signed document for a key wrap.
                    if meta.len() > vault_crypto::MAX_WRAP as u64 {
                        return Err("oversized key wrap".into());
                    }
                    let signed = open_edit_file(&path, EditAccess::Read).and_then(|mut f| read(&mut f)).is_ok_and(|data| {
                        data.windows(b"-> clipperfeed-auth".len()).any(|w| w == b"-> clipperfeed-auth")
                    });
                    if signed {
                        item.reason = Some("misplaced");
                        item.blocks = true;
                        plan.items.push(item);
                    }
                    continue;
                }
                // A sync client or Explorer can change both the folder and the suffix.
                let prefix = open_edit_file(&path, EditAccess::Read).and_then(|file| {
                    let mut prefix = Vec::new();
                    file.take(32).read_to_end(&mut prefix)?;
                    Ok(prefix)
                });
                match prefix {
                    Ok(prefix) if aged || prefix.starts_with(b"age-encryption.org/") => {}
                    // Another program keeps it to itself. By its name it is one of ours: the job
                    // says that it is in use and tries again.
                    Err(_) if aged => {}
                    Ok(_) => continue,
                    // Not needed for this work, and not known: it stays as it is, and is listed.
                    Err(error) => {
                        if !private {
                            item.reason = Some(why(&error));
                            plan.items.push(item);
                        }
                        continue;
                    }
                }
                if private {
                    item.reason = Some("misplaced");
                    item.blocks = true;
                } else {
                    item.group = "will_encrypt";
                    item.reason = None
                }
            } else if md {
                let data = if meta.len() > vault_crypto::MAX_FILE as u64 {
                    Err(io::ErrorKind::FileTooLarge.into())
                } else {
                    open_edit_file(&path, EditAccess::Read).and_then(|mut f| read(&mut f))
                };
                match data {
                    Ok(data) => {
                        let exact = std::str::from_utf8(&data).ok();
                        let decoded = exact.is_none().then(|| loose(&data));
                        let text = exact.or(decoded.as_deref()).unwrap_or_default();
                        if clip {
                            // A clip is converted byte for byte, so one whose text is damaged is still ours.
                            item.reason = Some("no_clip_id");
                            if let Ok((fm, _, _)) = crate::Frontmatter::parse_preserving_body(text) {
                                if fm.id.as_ref().is_some_and(|id| {
                                    Uuid::parse_str(id.strip_prefix("rss-").unwrap_or(id))
                                        .is_ok_and(|v| v.get_version_num() == 4)
                                        || id.strip_prefix("bridge-").is_some_and(|hash| {
                                            hash.len() == 64
                                                && hash.bytes().all(|b| b.is_ascii_hexdigit())
                                        })
                                }) {
                                    item.group = "will_encrypt";
                                    item.reason = None;
                                } else if fm.id.is_some() || !fm.url.is_empty() {
                                    item.group = "uncertain";
                                    item.reason = Some("left_by_choice");
                                    if include.contains(&rel) {
                                        item.reason = None;
                                        item.group = "will_encrypt"
                                    }
                                }
                            }
                        }
                        if only.is_some() && exact.is_some() && include.contains(&rel) {
                            item.group = "will_encrypt";
                            item.reason = None;
                        }
                        if exact.is_none() && item.reason.is_some() && item.group == "untouched" {
                            item.reason = Some("not_text");
                        }
                        references(
                            &rel,
                            text,
                            if item.reason.is_none() {
                                &mut ours
                            } else {
                                &mut other
                            },
                        );
                    }
                    Err(error) => {
                        item.reason = Some(why(&error));
                        // In the clips folder it may be a clip, and nobody can tell.
                        item.blocks = clip && item.reason != Some("too_large");
                        blind |= !item.blocks;
                    }
                }
            } else if path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(super::super::picture_extension)
            {
                pictures.push(item);
                continue;
            } else {
                continue;
            }
            plan.items.push(item)
        }
    }
    if blind {
        plan.issues.insert("unread_notes");
    }
    for mut item in pictures {
        let key = item.path.to_lowercase();
        let managed = key.starts_with("clips/")
            && key.rsplit_once('/').is_some_and(|(_, name)| files::managed_picture(name));
        if managed || ours.contains(&key) {
            item.group = "will_encrypt";
            item.reason = None;
            item.keep = other.contains(&key)
                || other.contains(&format!("*{}", key.rsplit('/').next().unwrap_or(&key)))
                || blind
                || plan.issues.contains("online_only_files");
            plan.pictures += 1;
        }
        plan.items.push(item)
    }
    for path in outside {
        let key = path.to_lowercase();
        if ours.contains(&key) || ours.contains(&format!("*{}", key.rsplit('/').next().unwrap_or(&key))) {
            plan.outside_pictures.push(path);
        }
    }
    plan.outside_pictures.sort();
    plan.own_key.sort();
    // Only a file this conversion replaces has to be writable. Another app's files are left as they are.
    if plan.items.iter().any(|i| i.reason.is_none() && i.read_only) {
        plan.issues.insert("read_only");
    }
    if plan.items.iter().any(|i| i.blocks && i.reason != Some("unfinished")) {
        plan.issues.insert("scan_problems");
    }
    plan.items.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(plan)
}
#[cfg(unix)]
pub fn space(root: &Path) -> io::Result<u64> {
    let stats = nix::sys::statvfs::statvfs(root)?;
    Ok((stats.blocks_available() as u64).saturating_mul(stats.fragment_size() as u64))
}

#[cfg(windows)]
pub fn space(root: &Path) -> io::Result<u64> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            path: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let mut bytes = 0;
    let path = crate::winfs::to_wide(root);
    // SAFETY: the terminated path and output remain live for this call.
    if unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut bytes,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(bytes)
}
