//! Which folders of a vault a key for AI agents reaches. Pure rules, no
//! database: the store hands over a `KeyScope`, and a `Reach` answers for one
//! folder at a time. Whatever is unknown, damaged or oddly spelled is outside.
use std::fs;
use std::io;
use std::path::Path;

use crate::folder_keys::FolderState;
use crate::vault::path_key;

/// The Memory folder under `clips/`. Only the memory choice of a key opens it.
pub const MEMORY_FOLDER: &str = "Memory";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderMode {
    /// Every folder that is not protected, and clips outside any folder.
    All,
    /// Only the chosen folders and what is inside them.
    Only,
}

impl FolderMode {
    pub fn stored(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Only => "only",
        }
    }

    /// Unknown text is no mode at all. It must never be read as `All`.
    pub fn from_stored(value: &str) -> Option<Self> {
        match value {
            "all" => Some(Self::All),
            "only" => Some(Self::Only),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryChoice {
    No,
    Yes,
    /// Yes, and the owner chose it while Memory was protected.
    YesAlsoProtected,
}

impl MemoryChoice {
    pub fn stored(self) -> i64 {
        match self {
            Self::No => 0,
            Self::Yes => 1,
            Self::YesAlsoProtected => 2,
        }
    }

    /// An unknown number is no choice at all.
    pub fn from_stored(value: i64) -> Option<Self> {
        match value {
            0 => Some(Self::No),
            1 => Some(Self::Yes),
            2 => Some(Self::YesAlsoProtected),
            _ => None,
        }
    }
}

/// One folder the owner chose for a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenFolder {
    /// Path under `clips/`, '/' separators, spelled as on disk.
    pub path: String,
    /// True when the owner chose it while it was protected. Only such a
    /// choice reaches a protected folder that is open.
    pub as_protected: bool,
}

/// What the owner allowed one key in one vault. Holds only chosen folders
/// that are still the folders the owner chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyScope {
    pub mode: FolderMode,
    pub memory: MemoryChoice,
    pub folders: Vec<ChosenFolder>,
}

impl KeyScope {
    /// Reaches nothing. The answer for every key whose scope is missing or damaged.
    pub fn nothing() -> Self {
        Self { mode: FolderMode::Only, memory: MemoryChoice::No, folders: Vec::new() }
    }

    /// All folders and Memory: a key from before scopes existed.
    pub fn everything() -> Self {
        Self { mode: FolderMode::All, memory: MemoryChoice::Yes, folders: Vec::new() }
    }
}

/// The segments of a folder path under `clips/`, or `None` when the path is
/// not spelled the one canonical way: an empty segment, "." or "..", a
/// backslash, a ':', a control character, a segment that ends in a dot or a
/// space or starts with a space. Such a path is never cleaned up, it is
/// outside everything. The empty path is the clips folder itself.
pub fn canonical_segments(path: &str) -> Option<Vec<&str>> {
    if path.is_empty() {
        return Some(Vec::new());
    }
    path.split('/').map(|segment| canonical_segment(segment).then_some(segment)).collect()
}

fn canonical_segment(segment: &str) -> bool {
    !segment.is_empty()
        && !segment.ends_with(['.', ' '])
        && !segment.starts_with(' ')
        && !segment.chars().any(|ch| ch.is_control() || matches!(ch, '\\' | ':'))
}

/// The segments as the file system compares names. No Unicode normalisation:
/// NTFS keeps composed and decomposed names apart, and so does this.
pub(crate) fn segment_keys(path: &str) -> Option<Vec<String>> {
    Some(canonical_segments(path)?.into_iter().map(path_key).collect())
}

/// True for the Memory folder and everything inside it.
pub fn is_memory(folder: &str) -> bool {
    segment_keys(folder).is_some_and(|keys| keys.first().is_some_and(|first| *first == path_key(MEMORY_FOLDER)))
}

/// A scope together with the state of folders, ready to answer.
/// The state is asked again on every question, so locking a folder counts at once.
pub struct Reach<'a> {
    mode: FolderMode,
    memory: MemoryChoice,
    /// Chosen folders as comparison keys, with their `as_protected`.
    chosen: Vec<(Vec<String>, bool)>,
    state: Box<dyn Fn(&str) -> FolderState + Send + Sync + 'a>,
}

impl<'a> Reach<'a> {
    /// `state` answers for one folder path, for the folder itself or any
    /// protected folder above it. The app passes `folder_state` of the
    /// vault, tests pass their own.
    pub fn new(scope: KeyScope, state: impl Fn(&str) -> FolderState + Send + Sync + 'a) -> Self {
        let memory_key = path_key(MEMORY_FOLDER);
        let chosen = scope.folders.iter()
            .filter_map(|folder| Some((segment_keys(&folder.path)?, folder.as_protected)))
            // The clips folder itself and Memory are never chosen through the list.
            .filter(|(keys, _)| keys.first().is_some_and(|first| *first != memory_key))
            .collect();
        Self { mode: scope.mode, memory: scope.memory, chosen, state: Box::new(state) }
    }

    /// Whether the key reaches `folder`: a path under `clips/`, "" for a clip
    /// that lies directly in `clips/`.
    pub fn reaches(&self, folder: &str) -> bool {
        let Some(segments) = canonical_segments(folder) else { return false };
        let keys: Vec<String> = segments.iter().map(|segment| path_key(segment)).collect();

        // The clips folder itself is no folder and is never protected.
        let open = match if keys.is_empty() { FolderState::Normal } else { (self.state)(folder) } {
            FolderState::Normal => false,
            // To every key a locked folder is as if it were not there.
            FolderState::Locked => return false,
            FolderState::Open => true,
        };
        // The first `depth` segments of the folder: is that folder protected and open?
        // A chosen folder that is normal lies above the protected one and does not open it.
        let open_at = |depth: usize| {
            let end = segments[..depth].iter().map(|segment| segment.len() + 1).sum::<usize>() - 1;
            (self.state)(&folder[..end]) == FolderState::Open
        };

        if keys.first().is_some_and(|first| *first == path_key(MEMORY_FOLDER)) {
            // The memory choice stands for the Memory folder itself: it opens a
            // protected Memory, never a protected folder inside a normal Memory.
            return match self.memory {
                MemoryChoice::No => false,
                _ if !open => true,
                MemoryChoice::YesAlsoProtected => open_at(1),
                MemoryChoice::Yes => false,
            };
        }
        match self.mode {
            FolderMode::All => !open,
            FolderMode::Only => self.chosen.iter().any(|(chosen, as_protected)| {
                chosen.len() <= keys.len()
                    && keys[..chosen.len()] == chosen[..]
                    // An open protected folder is reached only through a choice that
                    // was made as protected, of that folder or of one inside it.
                    && (!open || (*as_protected && open_at(chosen.len())))
            }),
        }
    }

    /// Whether the key reaches the Memory folder.
    pub fn memory(&self) -> bool {
        self.reaches(MEMORY_FOLDER)
    }
}

/// What tells one folder from every other, also after it is renamed or
/// moved: the volume, the file id and the creation time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderIdentity {
    pub volume: u64,
    pub file_id: [u8; 16],
    pub created: i64,
}

/// The identity of the directory at `dir`. Does not follow links: a symlink,
/// a junction or a file is an error.
pub fn folder_identity(dir: &Path) -> io::Result<FolderIdentity> {
    #[cfg(windows)]
    {
        let (volume, file_id, created) = crate::winfs::directory_identity_created(dir)?;
        Ok(FolderIdentity { volume, file_id, created })
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(dir)?;
        if meta.file_type().is_symlink() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "directory is a link"));
        }
        if !meta.is_dir() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "path is not a directory"));
        }
        let mut file_id = [0u8; 16];
        file_id[8..].copy_from_slice(&meta.ino().to_be_bytes());
        // The birth time where the file system has one. The change time moves on a rename.
        let created = meta.created().ok()
            .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_nanos() as i64);
        Ok(FolderIdentity { volume: meta.dev(), file_id, created })
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = dir;
        Err(io::Error::new(io::ErrorKind::Unsupported, "folder identity is not available here"))
    }
}

/// Where a write that an agent asked for would land. Returns the path with
/// the existing part spelled as on disk and the new segments as requested,
/// or `None` when the request must be treated as unavailable. "" is the
/// clips folder itself.
///
/// A segment stands for the one child directory with the same name as the
/// file system compares names. A segment with no such directory is new, and
/// so is everything after it. When something else answers to the name (a
/// file, a link, a short 8.3 name, a spelling only the file system folds),
/// the answer is `None`. An error is a directory that could not be read.
pub fn resolve_target(clips_dir: &Path, requested: &str) -> io::Result<Option<String>> {
    Ok(resolve(clips_dir, requested)?.map(|(path, _)| path))
}

/// `resolve_target`, with the number of leading segments that exist.
pub(crate) fn resolve(clips_dir: &Path, requested: &str) -> io::Result<Option<(String, usize)>> {
    let Some(segments) = canonical_segments(requested) else { return Ok(None) };
    let mut dir = clips_dir.to_path_buf();
    let mut resolved: Vec<String> = Vec::with_capacity(segments.len());
    for (index, segment) in segments.iter().enumerate() {
        let key = path_key(segment);
        let mut found = None;
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if path_key(name) != key {
                continue;
            }
            let kind = entry.file_type()?;
            // A file or a link by this name, or two folders that differ only in case.
            if !kind.is_dir() || kind.is_symlink() || found.is_some() {
                return Ok(None);
            }
            found = Some(name.to_owned());
        }
        match found {
            Some(name) => {
                dir.push(&name);
                resolved.push(name);
            }
            None => {
                // Nothing is listed under this name. If the file system still
                // finds something, the name is an alias of another one.
                match fs::symlink_metadata(dir.join(segment)) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    _ => return Ok(None),
                }
                let existing = resolved.len();
                resolved.extend(segments[index..].iter().map(|segment| (*segment).to_owned()));
                return Ok(Some((resolved.join("/"), existing)));
            }
        }
    }
    let existing = resolved.len();
    Ok(Some((resolved.join("/"), existing)))
}

/// Makes a junction for a test. False when this computer cannot make one.
#[cfg(test)]
pub(crate) fn test_link(link: &Path, target: &Path) -> bool {
    #[cfg(windows)]
    {
        // mklink reads a forward slash as the start of an option.
        let plain = |path: &Path| path.components().collect::<std::path::PathBuf>();
        std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(plain(link)).arg(plain(target))
            .output().is_ok_and(|done| done.status.success())
            && fs::symlink_metadata(link).is_ok_and(|meta| meta.file_type().is_symlink())
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (link, target);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FolderState::{Locked, Normal, Open};

    fn chosen(path: &str) -> ChosenFolder {
        ChosenFolder { path: path.into(), as_protected: false }
    }

    fn chosen_protected(path: &str) -> ChosenFolder {
        ChosenFolder { path: path.into(), as_protected: true }
    }

    fn only(folders: &[ChosenFolder]) -> KeyScope {
        KeyScope { mode: FolderMode::Only, memory: MemoryChoice::No, folders: folders.to_vec() }
    }

    fn all() -> KeyScope {
        KeyScope { mode: FolderMode::All, memory: MemoryChoice::No, folders: Vec::new() }
    }

    fn open(scope: KeyScope) -> Reach<'static> {
        Reach::new(scope, |_| Normal)
    }

    /// States from a list of protected folders. Like the real thing it answers
    /// for a folder and for everything inside it, and a locked one wins.
    fn protected(scope: KeyScope, states: &'static [(&'static str, FolderState)]) -> Reach<'static> {
        Reach::new(scope, move |folder| {
            let above = |path: &str| folder == path || folder.strip_prefix(path).is_some_and(|rest| rest.starts_with('/'));
            let found = |state| states.iter().any(|(path, listed)| *listed == state && above(path));
            if found(Locked) { Locked } else if found(Open) { Open } else { Normal }
        })
    }

    #[test]
    fn agent_scope_rule_a_folders_are_compared_segment_by_segment() {
        let reach = open(only(&[chosen("Work")]));
        assert!(reach.reaches("Work"));
        assert!(reach.reaches("Work/A/B"));
        assert!(!reach.reaches("Workshop"));
        assert!(!reach.reaches("Workshop/A"));
        assert!(!reach.reaches("Wor"));
        assert!(!reach.reaches("Other/Work"));
        // The file system's own notion of equal names.
        assert_eq!(reach.reaches("work/a"), cfg!(windows));
        assert_eq!(reach.reaches("WORK"), cfg!(windows));

        // A deeper choice does not open its parent or its siblings.
        let deep = open(only(&[chosen("Work/A")]));
        assert!(deep.reaches("Work/A") && deep.reaches("Work/A/x"));
        assert!(!deep.reaches("Work") && !deep.reaches("Work/AB") && !deep.reaches("Work/B"));
    }

    #[test]
    fn agent_scope_rule_a_composed_and_decomposed_names_stay_different() {
        let composed = "Caf\u{e9}";
        let decomposed = "Cafe\u{301}";
        let reach = open(only(&[chosen(composed)]));
        assert!(reach.reaches(composed));
        assert!(!reach.reaches(decomposed));
        assert!(!open(only(&[chosen(decomposed)])).reaches(composed));
    }

    #[test]
    fn agent_scope_rule_b_a_path_that_is_not_canonical_is_outside_everything() {
        let bad = [
            "/Work", "Work/", "Work//A", ".", "..", "Work/..", "Work/../Work", "Work/./A", "Work\\A",
            "Work.", "Work/A.", "Work ", " Work", "Work/ A", "Work/A ", "Wo\u{7}rk", "Work\n", "Work/\0",
            "C:", "Work:stream", "Work/A:b", "/", "\\",
        ];
        for scope in [all(), only(&[chosen("Work")]), KeyScope::everything()] {
            let reach = open(scope);
            for path in bad {
                assert!(!reach.reaches(path), "{path:?} was reached");
            }
        }
        // A chosen folder that is spelled oddly is no choice either.
        for path in ["Work/", "Work/..", "Work.", " Work", "Work\\A", ""] {
            let reach = open(only(&[chosen(path)]));
            for folder in ["Work", "Work/A", "A", ""] {
                assert!(!reach.reaches(folder), "{path:?} opened {folder:?}");
            }
        }
        for path in bad {
            assert!(canonical_segments(path).is_none(), "{path:?}");
        }
        assert_eq!(canonical_segments(""), Some(vec![]));
        assert_eq!(canonical_segments("Work/A b/.c"), Some(vec!["Work", "A b", ".c"]));
    }

    #[test]
    fn agent_scope_rule_c_memory_follows_only_the_memory_choice() {
        // Neither "All" nor the folder list opens Memory.
        for scope in [all(), only(&[chosen("Memory")]), only(&[chosen_protected("Memory/Notes")])] {
            let reach = open(scope);
            assert!(!reach.memory());
            assert!(!reach.reaches("Memory") && !reach.reaches("Memory/Notes") && !reach.reaches("Memory/Notes/x"));
        }
        for mode in [FolderMode::All, FolderMode::Only] {
            for memory in [MemoryChoice::Yes, MemoryChoice::YesAlsoProtected] {
                let reach = open(KeyScope { mode, memory, folders: Vec::new() });
                assert!(reach.memory());
                assert!(reach.reaches("Memory") && reach.reaches("Memory/Notes/x"));
                assert_eq!(reach.reaches("memory/notes"), cfg!(windows));
                // A folder that only starts like Memory is an ordinary folder.
                assert_eq!(reach.reaches("Memory2"), mode == FolderMode::All);
                assert_eq!(reach.reaches("Work/Memory"), mode == FolderMode::All);
            }
        }
        assert!(is_memory("Memory") && is_memory("Memory/a") && !is_memory("Memory2") && !is_memory("a/Memory"));
        assert!(!is_memory("") && !is_memory("Memory/"));
    }

    #[test]
    fn agent_scope_rule_d_all_is_every_folder_that_is_not_protected() {
        let reach = open(all());
        assert!(reach.reaches("") && reach.reaches("Work") && reach.reaches("Work/A/B") && reach.reaches("Workshop"));
        assert!(!reach.memory());

        static STATES: &[(&str, FolderState)] = &[("Private", Open), ("Work/Sealed", Locked)];
        // A chosen folder changes nothing in this mode, also when chosen as protected.
        let mut scope = all();
        scope.folders = vec![chosen_protected("Private"), chosen_protected("Work/Sealed")];
        let reach = protected(scope, STATES);
        assert!(reach.reaches("") && reach.reaches("Work") && reach.reaches("Work/A"));
        for path in ["Private", "Private/Deep/er", "Work/Sealed", "Work/Sealed/x"] {
            assert!(!reach.reaches(path), "{path}");
        }
    }

    #[test]
    fn agent_scope_rule_e_only_reaches_chosen_folders_and_never_everything() {
        let reach = open(only(&[chosen("Work"), chosen("Read/Later")]));
        assert!(reach.reaches("Work") && reach.reaches("Work/A") && reach.reaches("Read/Later/x"));
        assert!(!reach.reaches("") && !reach.reaches("Read") && !reach.reaches("Other"));

        // A key with no folders left reaches nothing.
        for scope in [only(&[]), KeyScope::nothing()] {
            let reach = open(scope);
            for path in ["", "Work", "Work/A", "Memory"] {
                assert!(!reach.reaches(path), "{path:?}");
            }
            assert!(!reach.memory());
        }
    }

    #[test]
    fn agent_scope_rule_f_a_locked_folder_is_closed_to_every_key() {
        static STATES: &[(&str, FolderState)] = &[("Private", Locked), ("Memory", Locked)];
        let scopes = [
            all(),
            KeyScope::everything(),
            only(&[chosen_protected("Private")]),
            only(&[chosen_protected("Private/Deep")]),
            KeyScope { mode: FolderMode::Only, memory: MemoryChoice::YesAlsoProtected, folders: vec![chosen_protected("Private")] },
        ];
        for scope in scopes {
            let reach = protected(scope, STATES);
            for path in ["Private", "Private/Deep", "Private/Deep/er", "Memory", "Memory/x"] {
                assert!(!reach.reaches(path), "{path}");
            }
            assert!(!reach.memory());
        }
        // A locked ancestor closes an open folder inside it.
        static NESTED: &[(&str, FolderState)] = &[("Private", Locked), ("Private/Inner", Open)];
        assert!(!protected(only(&[chosen_protected("Private/Inner")]), NESTED).reaches("Private/Inner"));
    }

    #[test]
    fn agent_scope_rule_f_an_open_folder_is_reached_only_when_chosen_as_protected() {
        static STATES: &[(&str, FolderState)] = &[("Private", Open)];
        let named = protected(only(&[chosen_protected("Private")]), STATES);
        assert!(named.reaches("Private") && named.reaches("Private/Deep/er"));

        // Chosen while it was normal, protected later: the key lost it.
        let later = protected(only(&[chosen("Private")]), STATES);
        assert!(!later.reaches("Private") && !later.reaches("Private/Deep"));

        // A choice inside the protected folder reaches its own part of it.
        let inner = protected(only(&[chosen_protected("Private/Deep")]), STATES);
        assert!(inner.reaches("Private/Deep") && inner.reaches("Private/Deep/er"));
        assert!(!inner.reaches("Private") && !inner.reaches("Private/Other"));
        assert!(!protected(only(&[chosen("Private/Deep")]), STATES).reaches("Private/Deep"));

        // Once the folder is normal again, both kinds of choice reach it.
        assert!(open(only(&[chosen("Private")])).reaches("Private/Deep"));
        assert!(open(only(&[chosen_protected("Private")])).reaches("Private/Deep"));
    }

    #[test]
    fn agent_scope_rule_f_a_chosen_parent_does_not_open_a_protected_child() {
        static STATES: &[(&str, FolderState)] = &[("Work/Private", Open)];
        for parent in [chosen("Work"), chosen_protected("Work")] {
            let reach = protected(only(&[parent]), STATES);
            assert!(reach.reaches("Work") && reach.reaches("Work/Open"));
            assert!(!reach.reaches("Work/Private") && !reach.reaches("Work/Private/x"));
        }
        // With the child itself chosen as protected, both are reached.
        let both = protected(only(&[chosen("Work"), chosen_protected("Work/Private")]), STATES);
        assert!(both.reaches("Work/Open") && both.reaches("Work/Private/x"));

        // A normal parent chosen as protected changes nothing either: it is not in the protected folder.
        let parent = protected(only(&[chosen_protected("Work"), chosen("Work/Private")]), STATES);
        assert!(!parent.reaches("Work/Private") && !parent.reaches("Work/Private/x"));
    }

    #[test]
    fn agent_scope_rule_f_a_protected_memory_needs_the_matching_choice() {
        static STATES: &[(&str, FolderState)] = &[("Memory", Open)];
        let memory = |memory| protected(KeyScope { mode: FolderMode::All, memory, folders: Vec::new() }, STATES);
        assert!(!memory(MemoryChoice::No).memory());
        assert!(!memory(MemoryChoice::Yes).memory() && !memory(MemoryChoice::Yes).reaches("Memory/x"));
        assert!(memory(MemoryChoice::YesAlsoProtected).memory());
        assert!(memory(MemoryChoice::YesAlsoProtected).reaches("Memory/x"));

        // A protected folder inside Memory is not opened by the memory choice.
        static INNER: &[(&str, FolderState)] = &[("Memory/Private", Open)];
        for choice in [MemoryChoice::Yes, MemoryChoice::YesAlsoProtected] {
            let scope = KeyScope { mode: FolderMode::Only, memory: choice, folders: vec![chosen_protected("Memory/Private")] };
            let reach = protected(scope, INNER);
            assert!(reach.memory() && reach.reaches("Memory/Notes"));
            assert!(!reach.reaches("Memory/Private") && !reach.reaches("Memory/Private/x"));
        }
    }

    #[test]
    fn agent_scope_rule_g_unknown_stored_values_are_no_scope() {
        assert_eq!(FolderMode::from_stored("all"), Some(FolderMode::All));
        assert_eq!(FolderMode::from_stored("only"), Some(FolderMode::Only));
        for bad in ["", "All", "ALL", "all ", " all", "everything", "*", "0", "null", "only\0"] {
            assert_eq!(FolderMode::from_stored(bad), None, "{bad:?}");
        }
        for mode in [FolderMode::All, FolderMode::Only] {
            assert_eq!(FolderMode::from_stored(mode.stored()), Some(mode));
        }
        for choice in [MemoryChoice::No, MemoryChoice::Yes, MemoryChoice::YesAlsoProtected] {
            assert_eq!(MemoryChoice::from_stored(choice.stored()), Some(choice));
        }
        for bad in [-1, 3, 255, i64::MAX, i64::MIN] {
            assert_eq!(MemoryChoice::from_stored(bad), None);
        }
    }

    fn clips() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let clips = dir.path().join("clips");
        fs::create_dir(&clips).unwrap();
        (dir, clips)
    }

    #[test]
    fn agent_scope_target_takes_the_spelling_on_disk() {
        let (_dir, clips) = clips();
        fs::create_dir_all(clips.join("Work/Deep")).unwrap();
        assert_eq!(resolve_target(&clips, "").unwrap(), Some(String::new()));
        assert_eq!(resolve_target(&clips, "Work/Deep").unwrap(), Some("Work/Deep".into()));
        assert_eq!(resolve_target(&clips, "Work/New/er").unwrap(), Some("Work/New/er".into()));
        assert_eq!(resolve_target(&clips, "Fresh").unwrap(), Some("Fresh".into()));
        assert_eq!(resolve_target(&clips, "Workshop").unwrap(), Some("Workshop".into()));
        if cfg!(windows) {
            // "work" and "Work" are one folder, and it is spelled "Work".
            assert_eq!(resolve_target(&clips, "work").unwrap(), Some("Work".into()));
            assert_eq!(resolve_target(&clips, "WORK/deep/New").unwrap(), Some("Work/Deep/New".into()));
            // After the first new segment nothing is looked up any more.
            assert_eq!(resolve_target(&clips, "work/new/DEEP").unwrap(), Some("Work/new/DEEP".into()));
        }
        assert_eq!(resolve(&clips, "Work/Deep/a/b").unwrap(), Some(("Work/Deep/a/b".into(), 2)));
        assert!(resolve_target(&clips.join("missing"), "Work").is_err());
    }

    #[test]
    fn agent_scope_target_refuses_odd_spellings() {
        let (_dir, clips) = clips();
        fs::create_dir_all(clips.join("Work/Deep")).unwrap();
        for bad in ["..", "Work/..", "Work/../Work", "Work.", "Work ", "Work/Deep.", "Work/Deep ", " Work",
            "Work\\Deep", "Work//Deep", "/Work", "Work/", "Work/.", "C:", "Work:x", "New/..", "New\\er"] {
            assert_eq!(resolve_target(&clips, bad).unwrap(), None, "{bad:?}");
        }
    }

    #[test]
    fn agent_scope_target_keeps_composed_and_decomposed_names_apart() {
        let (_dir, clips) = clips();
        let composed = "Caf\u{e9}";
        let decomposed = "Cafe\u{301}";
        fs::create_dir(clips.join(composed)).unwrap();
        if fs::create_dir(clips.join(decomposed)).is_err() {
            return; // A file system that treats them as one name.
        }
        assert_eq!(resolve_target(&clips, composed).unwrap().as_deref(), Some(composed));
        assert_eq!(resolve_target(&clips, decomposed).unwrap().as_deref(), Some(decomposed));
        assert_ne!(folder_identity(&clips.join(composed)).unwrap(), folder_identity(&clips.join(decomposed)).unwrap());
    }

    #[test]
    fn agent_scope_target_refuses_a_file_a_link_and_a_short_name() {
        let (dir, clips) = clips();
        fs::create_dir(clips.join("Work")).unwrap();
        fs::write(clips.join("Work/notes"), b"x").unwrap();
        assert_eq!(resolve_target(&clips, "Work/notes").unwrap(), None);
        assert_eq!(resolve_target(&clips, "Work/notes/New").unwrap(), None);

        let outside = dir.path().join("outside");
        fs::create_dir(&outside).unwrap();
        if test_link(&clips.join("Link"), &outside) {
            assert_eq!(resolve_target(&clips, "Link").unwrap(), None);
            assert_eq!(resolve_target(&clips, "Link/New").unwrap(), None);
            assert!(folder_identity(&clips.join("Link")).is_err());
        } else {
            eprintln!("no link could be made here: the link checks did not run");
        }

        // The short 8.3 name of a folder is another name for it, not a new folder.
        fs::create_dir(clips.join("Private Papers Folder")).unwrap();
        fs::create_dir(clips.join("Private Papers Folder/Inner")).unwrap();
        if fs::symlink_metadata(clips.join("PRIVAT~1/Inner")).is_ok() {
            assert_eq!(resolve_target(&clips, "PRIVAT~1").unwrap(), None);
            assert_eq!(resolve_target(&clips, "PRIVAT~1/Inner").unwrap(), None);
            assert_eq!(resolve_target(&clips, "privat~1/New").unwrap(), None);
        } else {
            eprintln!("short names are off on this volume: the 8.3 check did not run");
        }
        assert_eq!(resolve_target(&clips, "PRIVAT~9").unwrap(), Some("PRIVAT~9".into()));
    }

    #[test]
    fn agent_scope_identity_follows_the_folder_not_the_name() {
        let (dir, clips) = clips();
        fs::create_dir(clips.join("A")).unwrap();
        fs::create_dir(clips.join("B")).unwrap();
        let a = folder_identity(&clips.join("A")).unwrap();
        let b = folder_identity(&clips.join("B")).unwrap();
        assert_ne!(a, b);
        assert_eq!(folder_identity(&clips.join("A")).unwrap(), a);

        fs::rename(clips.join("A"), clips.join("B/Moved")).unwrap();
        assert_eq!(folder_identity(&clips.join("B/Moved")).unwrap(), a);
        assert!(folder_identity(&clips.join("A")).is_err());

        fs::write(clips.join("file"), b"x").unwrap();
        assert!(folder_identity(&clips.join("file")).is_err());
        let _ = dir;
    }
}
