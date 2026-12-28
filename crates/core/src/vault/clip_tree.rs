//! Read-only walks of `clips/` for the browser bridge: the folder tree with
//! counts, and "is this page already clipped". Both open every directory as a
//! validated capability and never follow a link or another reparse point.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::time::Instant;

use super::*;

/// Keeps a full reply under Chrome's 1 MiB limit: 2,000 paths of 256 bytes.
pub const MAX_FOLDERS: usize = 2_000;
const MAX_DEPTH: usize = 16;
const MAX_ENTRIES: usize = 200_000;
/// Enough for the frontmatter of any clip. The body is never read.
const HEAD_BYTES: u64 = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipFolder {
    /// Clips-relative, slash-separated. A valid `clip.save` target folder.
    pub path: String,
    /// Clips in this folder and every folder below it.
    pub clips: usize,
    /// The folder has a key of its own. It is named and never looked into,
    /// locked or open: no count, and no clip in it is found by its page.
    pub sealed: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ClipFolderTree {
    /// Breadth first: every first-level folder, then every second-level one.
    pub folders: Vec<ClipFolder>,
    pub clips: usize,
    /// A limit or an unreadable folder cut the tree short.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedClip {
    pub id: String,
    pub title: String,
    pub relative_path: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PageMatches {
    /// The most recently captured match.
    pub latest: Option<SavedClip>,
    pub count: usize,
    /// False when time ran out or a file could not be read.
    pub complete: bool,
}

/// `clips/` of the current vault, held open. It borrows nothing from the
/// service, so a caller can release the vault lock before walking.
pub struct ClipsReader {
    vault: PathBuf,
    clips: Option<ValidatedDirectory>,
}

struct CachedHead {
    modified: i64,
    len: u64,
    key: Option<String>,
    captured: i64,
    clip: SavedClip,
}

/// Page addresses of clips already read, kept between lookups.
#[derive(Default)]
pub struct ClipPageIndex {
    files: HashMap<PathBuf, CachedHead>,
}

struct Visit {
    parent: Option<usize>,
    path: String,
    depth: usize,
    dir: ValidatedDirectory,
}

impl ClipsReader {
    pub fn open(vault: &VaultService) -> Result<Self> {
        let root = vault.require_root_capability(false)?;
        let path = root.path().join(CLIPS_DIR);
        if is_reparse_point(&path)? {
            return Err(Error::VaultReparsePoint(path));
        }
        let clips = match open_validated_dir(&path) {
            Ok(dir) => Some(dir),
            Err(Error::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Self { vault: root.path().to_path_buf(), clips })
    }

    /// Calls `file` for each clip with the index of its folder (None = the
    /// clips root). Returns the folders and whether anything was left out.
    fn walk(
        self,
        mut file: impl FnMut(Option<usize>, &fs::DirEntry) -> bool,
    ) -> (Vec<ClipFolder>, Vec<Option<usize>>, bool) {
        let (mut folders, mut parents) = (Vec::new(), Vec::new());
        let (mut truncated, mut entries) = (false, 0);
        let mut queue = VecDeque::new();
        queue.extend(self.clips.map(|dir| Visit { parent: None, path: String::new(), depth: 0, dir }));
        while let Some(visit) = queue.pop_front() {
            let Ok(mut listing) = read_dir_guarded(&visit.dir) else {
                truncated = true;
                continue;
            };
            listing.sort_by_key(|entry| entry.file_name());
            for entry in listing {
                entries += 1;
                if entries > MAX_ENTRIES {
                    return (folders, parents, true);
                }
                let Ok(kind) = entry.file_type() else {
                    truncated = true;
                    continue;
                };
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                if kind.is_file() {
                    if is_markdown(Path::new(name))
                        && !is_recovery_artifact_name(name)
                        && !file(visit.parent, &entry)
                    {
                        return (folders, parents, true);
                    }
                    continue;
                }
                // `is_dir` is false for links and junctions, so they end here.
                if !kind.is_dir() {
                    continue;
                }
                let path = if visit.path.is_empty() {
                    name.to_owned()
                } else {
                    format!("{}/{name}", visit.path)
                };
                if validate_bridge_destination_segments(Some(&path)).is_err() {
                    continue;
                }
                if visit.depth >= MAX_DEPTH || folders.len() >= MAX_FOLDERS {
                    truncated = true;
                    continue;
                }
                let full = entry.path();
                if is_reparse_point_at(&full) {
                    continue;
                }
                let Ok(dir) = open_validated_dir(&full) else {
                    truncated = true;
                    continue;
                };
                let sealed = crate::folder_keys::enter(&full) != crate::folder_keys::FolderState::Normal;
                folders.push(ClipFolder { path: path.clone(), clips: 0, sealed });
                parents.push(visit.parent);
                if sealed {
                    continue;
                }
                queue.push_back(Visit {
                    parent: Some(folders.len() - 1),
                    path,
                    depth: visit.depth + 1,
                    dir,
                });
            }
        }
        (folders, parents, truncated)
    }

    pub fn folder_tree(self) -> ClipFolderTree {
        let mut own = HashMap::<Option<usize>, usize>::new();
        let (mut folders, parents, truncated) = self.walk(|folder, _| {
            *own.entry(folder).or_default() += 1;
            true
        });
        for (index, folder) in folders.iter_mut().enumerate() {
            folder.clips = own.get(&Some(index)).copied().unwrap_or(0);
        }
        // Children always come after their parent, so one pass from the end
        // carries every count up to the top.
        let mut clips = own.get(&None).copied().unwrap_or(0);
        for index in (0..folders.len()).rev() {
            let count = folders[index].clips;
            match parents[index] {
                Some(parent) => folders[parent].clips += count,
                None => clips += count,
            }
        }
        ClipFolderTree { folders, clips, truncated }
    }

    /// Find clips of the same page. Only new or changed files are opened, and
    /// only their first 32 KiB is read.
    pub fn find_page(self, url: &str, index: &mut ClipPageIndex, deadline: Instant) -> PageMatches {
        let Some(wanted) = page_key(url) else {
            return PageMatches { complete: true, ..Default::default() };
        };
        let vault = self.vault.clone();
        let mut seen = HashMap::new();
        let mut unread = false;
        let (_, _, cut) = self.walk(|_, entry| {
            if Instant::now() >= deadline {
                return false;
            }
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                unread = true;
                return true;
            };
            if is_online_only(&meta) {
                unread = true;
                return true;
            }
            let (modified, len) = (mtime_ms_of(&meta), meta.len());
            let head = match index.files.remove(&path) {
                Some(head) if head.modified == modified && head.len == len => Some(head),
                _ => read_head(&vault, &path, modified, len),
            };
            match head {
                Some(head) => {
                    seen.insert(path, head);
                }
                None => unread = true,
            }
            true
        });
        if cut {
            // Keep what an interrupted walk did not reach.
            for (path, head) in index.files.drain() {
                seen.entry(path).or_insert(head);
            }
        }
        index.files = seen;
        let matches = index
            .files
            .iter()
            .filter(|(path, head)| head.key.as_deref() == Some(&wanted) && path.starts_with(&vault))
            // An interrupted walk keeps entries it did not check again.
            .filter(|(path, _)| !cut || path.exists());
        let count = matches.clone().count();
        let latest = matches
            .max_by(|(_, a), (_, b)| {
                (a.captured, &a.clip.relative_path).cmp(&(b.captured, &b.clip.relative_path))
            })
            .map(|(_, head)| head.clip.clone());
        PageMatches { latest, count, complete: !cut && !unread }
    }
}

/// Reading a cloud placeholder would download it, so those are left alone.
#[cfg(windows)]
fn is_online_only(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x0004_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    meta.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

#[cfg(not(windows))]
fn is_online_only(_: &fs::Metadata) -> bool {
    false
}

fn read_head(vault: &Path, path: &Path, modified: i64, len: u64) -> Option<CachedHead> {
    let mut bytes = Vec::new();
    fs::File::open(path).ok()?.take(if crate::storage::sealed_at(path) {32*1024*1024} else {HEAD_BYTES}).read_to_end(&mut bytes).ok()?;
    let bytes = crate::storage::decode(path,&bytes).ok()?;
    // The limit can split a character, which only matters after the frontmatter.
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(error) => std::str::from_utf8(&bytes[..error.valid_up_to()]).unwrap_or_default(),
    };
    let fm = Frontmatter::parse_preserving_body(text).map(|(fm, _, _)| fm).unwrap_or_default();
    let relative_path = relative_path(vault, path);
    let title = if fm.title.trim().is_empty() {
        path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
    } else {
        fm.title
    };
    Some(CachedHead {
        modified,
        len,
        key: page_key(&fm.url),
        captured: DateTime::parse_from_rfc3339(&fm.date).map_or(modified, |date| date.timestamp_millis()),
        clip: SavedClip {
            id: fm.id.filter(|id| !id.trim().is_empty()).unwrap_or_else(|| synthetic_id(&relative_path)),
            title,
            relative_path,
        },
    })
}

/// The part of an address that names the page: no scheme, no
/// fragment (unless it is a route) and no known tracking parameters.
fn page_key(raw: &str) -> Option<String> {
    let mut url = url::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    strip_tracking(&mut url);
    let path = url.path().trim_end_matches('/');
    let port = url.port().map(|port| format!(":{port}")).unwrap_or_default();
    let query = url.query().map(|q| format!("?{q}")).unwrap_or_default();
    let fragment = url.fragment().map(|f| format!("#{f}")).unwrap_or_default();
    Some(format!("{}{port}{path}{query}{fragment}", url.host_str()?))
}

/// Keep article routes and meaningful query parameters intact.
pub(crate) fn strip_tracking(url: &mut url::Url) {
    if !url.fragment().is_some_and(|f| f.starts_with('/') || f.starts_with('!')) {
        url.set_fragment(None);
    }
    let kept: Vec<_> = url
        .query()
        .unwrap_or_default()
        .split('&')
        .filter(|pair| {
            let name = pair.split('=').next().unwrap_or_default().to_ascii_lowercase();
            !name.is_empty()
                && !name.starts_with("utm_")
                && !matches!(name.as_str(), "fbclid" | "gclid" | "dclid" | "msclkid" | "mc_cid" | "mc_eid" | "igshid")
        })
        .map(str::to_owned)
        .collect();
    url.set_query((!kept.is_empty()).then(|| kept.join("&")).as_deref());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn fixture() -> (tempfile::TempDir, VaultService, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let mut vault = VaultService::new(Some(&config)).unwrap();
        vault.choose_vault(&dir.path().join("vault"), Some(&config)).unwrap();
        let clips = dir.path().join("vault").join(CLIPS_DIR);
        (dir, vault, clips)
    }

    fn note(path: &Path, title: &str, url: &str, date: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let fm = Frontmatter {
            id: Some(format!("id-{title}")),
            title: title.into(),
            url: url.into(),
            date: date.into(),
            ..Default::default()
        };
        fs::write(path, fm.to_document("Body")).unwrap();
    }

    fn tree(vault: &VaultService) -> ClipFolderTree {
        ClipsReader::open(vault).unwrap().folder_tree()
    }

    fn find(vault: &VaultService, url: &str, index: &mut ClipPageIndex) -> PageMatches {
        ClipsReader::open(vault)
            .unwrap()
            .find_page(url, index, Instant::now() + Duration::from_secs(30))
    }

    #[test]
    fn tree_nests_breadth_first_and_counts_subfolders() {
        let (_dir, vault, clips) = fixture();
        for path in ["root.md", "AI/a.md", "AI/Papers/b.md", "AI/Papers/Deep/c.markdown", "Work/d.txt", ".hidden/e.md"] {
            fs::create_dir_all(clips.join(path).parent().unwrap()).unwrap();
            fs::write(clips.join(path), "x").unwrap();
        }
        fs::write(clips.join("AI/clipperfeed-a.md.backup-00000000-0000-4000-8000-000000000000"), "x").unwrap();
        let tree = tree(&vault);
        let shape: Vec<_> = tree.folders.iter().map(|f| (f.path.as_str(), f.clips)).collect();
        assert_eq!(shape, [("AI", 3), ("Work", 0), ("AI/Papers", 2), ("AI/Papers/Deep", 1)]);
        assert_eq!((tree.clips, tree.truncated), (4, false));
    }

    #[test]
    fn tree_stops_at_the_depth_and_folder_limits() {
        let (_dir, vault, clips) = fixture();
        fs::create_dir_all(clips.join(vec!["d"; MAX_DEPTH + 3].join("/"))).unwrap();
        let deep = tree(&vault);
        assert_eq!(deep.folders.len(), MAX_DEPTH);
        assert!(deep.truncated);
        for i in 0..MAX_FOLDERS {
            fs::create_dir(clips.join(format!("n{i}"))).unwrap();
        }
        let wide = tree(&vault);
        assert_eq!(wide.folders.len(), MAX_FOLDERS);
        assert!(wide.truncated);
    }

    #[cfg(windows)]
    #[test]
    fn links_are_neither_listed_nor_followed() {
        let (dir, vault, clips) = fixture();
        let outside = dir.path().join("outside");
        note(&outside.join("secret.md"), "Secret", "https://example.org/secret", "2026-01-01T00:00:00Z");
        fs::create_dir(clips.join("Real")).unwrap();
        // A junction needs no special privilege, unlike a symbolic link.
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(clips.join("Linked"))
            .arg(&outside)
            .output()
            .unwrap();
        assert!(made.status.success());
        let tree = tree(&vault);
        assert_eq!(tree.folders.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["Real"]);
        assert_eq!(tree.clips, 0);
        let found = find(&vault, "https://example.org/secret", &mut ClipPageIndex::default());
        assert_eq!(found.count, 0);
    }

    #[test]
    fn finds_the_latest_clip_of_the_same_page() {
        let (_dir, vault, clips) = fixture();
        note(&clips.join("a.md"), "Old", "https://example.org/post?id=1&utm_source=x", "2026-01-01T00:00:00Z");
        note(&clips.join("AI/b.md"), "New", "http://EXAMPLE.org/post/?id=1#part", "2026-03-01T00:00:00+03:00");
        note(&clips.join("c.md"), "Other", "https://example.org/post?id=2", "2026-04-01T00:00:00Z");
        fs::write(clips.join("broken.md"), "---\ntitle: [\n---\nurl: https://example.org/post?id=1").unwrap();
        fs::write(clips.join("binary.md"), [0xff, 0xfe, 0x00]).unwrap();
        let mut index = ClipPageIndex::default();
        let found = find(&vault, "https://example.org/post?id=1&fbclid=z", &mut index);
        assert_eq!((found.count, found.complete), (2, true));
        let latest = found.latest.unwrap();
        assert_eq!((latest.title.as_str(), latest.relative_path.as_str()), ("New", "clips/AI/b.md"));
        assert_eq!(latest.id, "id-New");

        // The kept index follows edits and removals.
        fs::remove_file(clips.join("AI/b.md")).unwrap();
        note(&clips.join("a.md"), "Renamed title", "https://example.org/post?id=1", "2026-01-01T00:00:00Z");
        let found = find(&vault, "https://example.org/post?id=1", &mut index);
        assert_eq!((found.count, found.latest.unwrap().title.as_str()), (1, "Renamed title"));
        assert_eq!(find(&vault, "https://example.org/none", &mut index).count, 0);
        assert_eq!(find(&vault, "file:///C:/x", &mut index).count, 0);
    }

    #[test]
    fn an_expired_deadline_reports_an_incomplete_search() {
        let (_dir, vault, clips) = fixture();
        note(&clips.join("a.md"), "A", "https://example.org/a", "2026-01-01T00:00:00Z");
        let found = ClipsReader::open(&vault)
            .unwrap()
            .find_page("https://example.org/a", &mut ClipPageIndex::default(), Instant::now());
        assert!(!found.complete);
        assert_eq!(found.count, 0);
    }

    #[test]
    fn page_keys_ignore_only_what_does_not_name_a_page() {
        let key = |url| page_key(url).unwrap();
        assert_eq!(key("https://a.example/x#top"), key("http://a.example/x/"));
        assert_ne!(key("https://a.example/#/one"), key("https://a.example/#/two"));
        assert_ne!(key("https://a.example/x?a=1"), key("https://a.example/x"));
        assert_ne!(key("https://a.example:8443/x"), key("https://a.example/x"));
        assert_eq!(page_key("javascript:alert(1)"), None);
        assert_eq!(page_key(""), None);
    }
}
