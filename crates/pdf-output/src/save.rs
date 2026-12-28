//! Names and saves the finished file.

use std::io;
use std::path::{Path, PathBuf};

const EXTENSION: &str = ".pdf";
/// Longest file name in UTF-16 units. Windows allows 255; the rest is room for " (2)".
const MAX_NAME: usize = 180;
/// Longest full path that every Windows program can open.
const MAX_PATH: usize = 259;
const PART_PREFIX: &str = ".clipperfeed-";
const PART_SUFFIX: &str = ".part";
/// Between the name and `.pdf` of a file that is being replaced, followed by
/// the mark of the file that takes its place. `Report.pdf` waits as
/// `Report.clipperfeed-old-1f2e-3d4c.pdf`: a name the user sees and can open.
const ASIDE: &str = ".clipperfeed-old-";

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Turn what the user typed into a file name Windows accepts, ending in `.pdf`.
pub fn file_name(typed: &str) -> String {
    let typed = typed.trim();
    let cut = typed.len().saturating_sub(EXTENSION.len());
    let stem = match typed.get(cut..) {
        Some(end) if end.eq_ignore_ascii_case(EXTENSION) => &typed[..cut],
        _ => typed,
    };
    let mut name: String = stem
        .chars()
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') { ' ' } else { c })
        // Direction marks can make a name look like another one.
        .filter(|c| !c.is_control() && !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    while units(&name) > MAX_NAME {
        name.pop();
    }
    let name = name.trim_matches(|c: char| c == '.' || c == ' ');
    let device = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || device.strip_prefix("COM").or(device.strip_prefix("LPT")).is_some_and(|n| {
            matches!(n, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
        });
    match (name.is_empty(), reserved) {
        (true, _) => format!("Clips{EXTENSION}"),
        (_, true) => format!("_{name}{EXTENSION}"),
        _ => format!("{name}{EXTENSION}"),
    }
}

/// The full path for `name` in `folder`, shortened when the path would be too long.
pub fn full_path(folder: &Path, name: &str) -> io::Result<PathBuf> {
    let room = MAX_PATH.saturating_sub(units(&folder.to_string_lossy()) + 1 + EXTENSION.len());
    let mut stem = name.strip_suffix(EXTENSION).unwrap_or(name).to_owned();
    if room < 8 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the folder's path is too long"));
    }
    while units(&stem) > room {
        stem.pop();
    }
    Ok(folder.join(format!("{}{EXTENSION}", stem.trim_end_matches(['.', ' ']))))
}

/// The first of `name.pdf`, `name (2).pdf`, `name (3).pdf` that is free.
pub fn free_path(folder: &Path, name: &str) -> io::Result<PathBuf> {
    let wanted = full_path(folder, name)?;
    if !wanted.exists() {
        return Ok(wanted);
    }
    let mut stem = name.strip_suffix(EXTENSION).unwrap_or(name).to_owned();
    for number in 2..1000 {
        let ending = format!(" ({number}){EXTENSION}");
        while units(&folder.to_string_lossy()) + 1 + units(&stem) + ending.len() > MAX_PATH {
            if stem.pop().is_none() {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "the folder's path is too long"));
            }
        }
        let path = folder.join(format!("{stem}{ending}"));
        if !path.exists() {
            return Ok(path);
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "too many files with this name"))
}

/// An unfinished file beside the final one. It is deleted unless it is published.
pub struct Part(PathBuf);

impl Part {
    /// Also clears unfinished files that a crash left in `folder`. Only one PDF
    /// is made at a time, so none of them is in use.
    pub fn new(folder: &Path) -> Self {
        recover(folder);
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(PART_PREFIX) && name.ends_with(PART_SUFFIX) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Self(folder.join(format!("{PART_PREFIX}{}{PART_SUFFIX}", uuid::Uuid::new_v4())))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Move the finished file into place in one step. An existing file makes
    /// this fail with `AlreadyExists` and stays as it is.
    pub fn publish(&self, target: &Path) -> io::Result<()> {
        move_file(&self.0, target)
    }

    /// Put the finished file in the place of the file at `target`, when
    /// `approved` says that file is the one the user agreed to lose.
    ///
    /// The file is held open from the check to the end, without sharing it for
    /// deleting or writing, so nobody can put another file under the name in
    /// between. It is then moved aside by its handle, not by its name, and the
    /// new file takes the free name without replacing anything.
    ///
    /// At every moment, also after a kill, the old or the new PDF is in the
    /// folder under a name that ends in `.pdf`: the old one waits beside its
    /// name (`ASIDE`) until the new one has it. `recover` ends what a kill
    /// left: the old file goes back to its name, or goes for good when the new
    /// one got there.
    pub fn replace(&self, target: &Path, approved: impl FnOnce(&std::fs::File) -> bool) -> io::Result<Replaced> {
        self.replace_in_steps(target, approved, |_| ())
    }

    /// `step` hears "aside" and "placed" as they are done; tests stop there.
    #[cfg(windows)]
    fn replace_in_steps(
        &self, target: &Path, approved: impl FnOnce(&std::fs::File) -> bool, mut step: impl FnMut(&str),
    ) -> io::Result<Replaced> {
        use std::os::windows::fs::OpenOptionsExt;
        const DELETE: u32 = 0x0001_0000;
        const FILE_READ_ATTRIBUTES: u32 = 0x80;
        const FILE_SHARE_READ: u32 = 1;
        // A link is checked as itself, not as the file it points to.
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let old = std::fs::OpenOptions::new()
            .access_mode(DELETE | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(target);
        let old = match old {
            Ok(old) => old,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Replaced::Kept),
            Err(error) => return Err(error),
        };
        if !approved(&old) {
            return Ok(Replaced::Kept);
        }
        // It could be moved aside but not deleted afterwards.
        if old.metadata()?.permissions().readonly() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let aside = aside_path(target, mark(&std::fs::File::open(&self.0)?)?)?;
        rename_open(&old, &aside)?;
        step("aside");
        match move_file(&self.0, target) {
            Ok(()) => {
                step("placed");
                drop(old);
                let _ = std::fs::remove_file(aside);
                Ok(Replaced::Done)
            }
            // Someone took the name in that instant. Their file stays, and the
            // old one is kept until the caller has the new one somewhere.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                Ok(Replaced::Taken(Aside { old: Some(old), path: aside, target: target.to_owned() }))
            }
            Err(error) => {
                // Where that fails too, it stays beside its name, to be seen.
                let _ = rename_open(&old, target);
                Err(error)
            }
        }
    }

    /// As on Windows, but the check and the move are two steps here: this
    /// system has no way to hold the name. ClipCatcher ships for Windows only.
    #[cfg(not(windows))]
    fn replace_in_steps(
        &self, target: &Path, approved: impl FnOnce(&std::fs::File) -> bool, _step: impl FnMut(&str),
    ) -> io::Result<Replaced> {
        match std::fs::File::open(target) {
            Ok(old) if approved(&old) => std::fs::rename(&self.0, target).map(|()| Replaced::Done),
            Ok(_) => Ok(Replaced::Kept),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Replaced::Kept),
            Err(error) => Err(error),
        }
    }
}

/// How `Part::replace` ended.
pub enum Replaced {
    /// The new file has the name and the old one is gone.
    Done,
    /// Another file is there, or none: nothing changed.
    Kept,
    /// The old file was moved aside, and in that instant someone else took the
    /// name. Their file stays. Place the new file elsewhere, then `discard`
    /// this; dropped instead, the old file goes back to its name if that is
    /// free again, and otherwise stays beside it.
    Taken(Aside),
}

/// The file that was to be replaced, waiting beside its name.
pub struct Aside {
    old: Option<std::fs::File>,
    path: PathBuf,
    target: PathBuf,
}

impl Aside {
    /// The new file is safe under another name: the old one goes, as the user asked.
    pub fn discard(mut self) {
        self.old = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for Aside {
    fn drop(&mut self) {
        if let Some(old) = self.old.take() {
            #[cfg(windows)]
            let _ = rename_open(&old, &self.target);
            let _ = (&old, &self.target);
        }
    }
}

/// `Report.pdf` and a mark give `Report.clipperfeed-old-<index>-<length>.pdf`.
fn aside_path(target: &Path, (index, len): (u64, u64)) -> io::Result<PathBuf> {
    let name = target.file_name().and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(EXTENSION))
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    Ok(target.with_file_name(format!("{name}{ASIDE}{index:x}-{len:x}{EXTENSION}")))
}

/// The name a waiting file belongs to, and the mark of the file that was to take it.
fn aside_of(name: &str) -> Option<(String, (u64, u64))> {
    let (stem, mark) = name.strip_suffix(EXTENSION)?.rsplit_once(ASIDE)?;
    let (index, len) = mark.split_once('-')?;
    let hex = |text: &str| u64::from_str_radix(text, 16).ok().filter(|_| !text.starts_with('+'));
    Some((format!("{stem}{EXTENSION}"), (hex(index)?, hex(len)?)))
}

/// What tells one file from every other on its drive, for as long as it
/// exists: its index there and its length. A rename keeps both.
#[cfg(windows)]
fn mark(file: &std::fs::File) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.map_err(|_| io::Error::last_os_error())?;
    let wide = |high: u32, low: u32| (u64::from(high) << 32) | u64::from(low);
    Ok((wide(info.nFileIndexHigh, info.nFileIndexLow), wide(info.nFileSizeHigh, info.nFileSizeLow)))
}

/// End the replaces that a kill interrupted in `folder`. Every export into a
/// folder begins with this, and the app does it at its next start for the
/// folder it was replacing in.
///
/// A file waits beside the name it had. When the name is free, the kill came
/// before the new file was placed: the old file gets its name back. When the
/// file under the name is the very one that was to take it, the replace was as
/// good as done: the old file goes. When any other file has the name, both
/// stay as they are, for the user to see.
pub fn recover(folder: &Path) {
    #[cfg(windows)]
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let Some((name, new)) = entry.file_name().to_str().and_then(aside_of) else { continue };
        let target = folder.join(name);
        match std::fs::File::open(&target).and_then(|there| mark(&there)) {
            Ok(there) if there == new => {
                let _ = std::fs::remove_file(entry.path());
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let _ = move_file(&entry.path(), &target);
            }
            Err(_) => {}
        }
    }
    #[cfg(not(windows))]
    let _ = (folder, aside_of);
}

impl Drop for Part {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Never replaces: an existing `to` is `AlreadyExists`.
#[cfg(windows)]
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
    unsafe { MoveFileExW(&HSTRING::from(from), &HSTRING::from(to), MOVEFILE_WRITE_THROUGH) }.map_err(|_| io::Error::last_os_error())
}

#[cfg(not(windows))]
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    // A hard link refuses an existing name; the unfinished name goes with `Part`.
    std::fs::hard_link(from, to)
}

/// Give an open file another name in its folder. Fails when the name is taken.
#[cfg(windows)]
fn rename_open(file: &std::fs::File, to: &Path) -> io::Result<()> {
    use std::os::windows::{ffi::OsStrExt, io::AsRawHandle};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{FileRenameInfo, SetFileInformationByHandle, FILE_RENAME_INFO};
    let name: Vec<u16> = to.as_os_str().encode_wide().collect();
    let at = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let size = at + (name.len() + 1) * 2;
    // Zeroed: do not replace, no root folder, and the name ends with a zero.
    let mut buffer = vec![0u64; size.div_ceil(8)];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    unsafe {
        (*info).FileNameLength = (name.len() * 2) as u32;
        std::ptr::copy_nonoverlapping(name.as_ptr(), buffer.as_mut_ptr().cast::<u8>().add(at).cast::<u16>(), name.len());
        SetFileInformationByHandle(HANDLE(file.as_raw_handle()), FileRenameInfo, info.cast(), size as u32)
    }
    .map_err(|_| io::Error::last_os_error())
}

/// How many pages a PDF written by the print engine has.
pub fn page_count(pdf: &[u8]) -> Option<u32> {
    let find = |from: usize, what: &[u8]| {
        pdf[from..].windows(what.len()).position(|part| part == what).map(|at| from + at)
    };
    let mut most = None;
    let mut at = 0;
    // The page tree may have branches; its root counts all pages.
    while let Some(tree) = find(at, b"/Type /Pages") {
        let end = find(tree, b"endobj").unwrap_or(pdf.len());
        if let Some(count) = find(tree, b"/Count ").filter(|count| *count < end) {
            let digits = pdf[count + 7..end].iter().take_while(|b| b.is_ascii_digit());
            let number = digits.fold(0u32, |n, b| n.saturating_mul(10).saturating_add(u32::from(b - b'0')));
            most = most.max(Some(number));
        }
        at = end;
    }
    most
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_names_become_safe_names() {
        for (typed, safe) in [
            ("Local-first.pdf", "Local-first.pdf"),
            ("Notes.PDF", "Notes.pdf"),
            ("a/b\\c:d*e?.pdf", "a b c d e.pdf"),
            ("..\\..\\Windows\\x", "Windows x.pdf"),
            ("  ... ", "Clips.pdf"),
            ("", "Clips.pdf"),
            ("CON", "_CON.pdf"),
            ("com1.txt", "_com1.txt.pdf"),
            ("report.\u{202e}fdp.exe", "report.fdp.exe.pdf"),
            ("ملفّاتك لك، فلا تتركها", "ملفّاتك لك، فلا تتركها.pdf"),
            ("tab\there\nand", "tabhereand.pdf"),
        ] {
            assert_eq!(file_name(typed), safe, "{typed:?}");
        }
    }

    #[test]
    fn long_names_are_cut_at_a_character() {
        let name = file_name(&"عنوان 😀 ".repeat(100));
        assert!(units(&name) <= MAX_NAME + 4 && name.ends_with(".pdf"));
        let folder = PathBuf::from(format!("C:\\{}", "d".repeat(200)));
        assert!(units(&full_path(&folder, &name).unwrap().to_string_lossy()) <= MAX_PATH);
        assert!(full_path(&PathBuf::from("d".repeat(255)), &name).is_err());
    }

    #[test]
    fn an_existing_file_is_kept_unless_replacing_was_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.pdf");
        std::fs::write(&target, "old").unwrap();
        assert_eq!(free_path(dir.path(), "a.pdf").unwrap(), dir.path().join("a (2).pdf"));

        let part = Part::new(dir.path());
        std::fs::write(part.path(), "new").unwrap();
        let error = part.publish(&target).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        drop(part);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "the unfinished file is gone");

        let part = Part::new(dir.path());
        std::fs::write(part.path(), "new").unwrap();
        assert!(matches!(part.replace(&target, |_| true).unwrap(), Replaced::Done));
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// Review 2, finding 1: from the check to the move nobody can put another
    /// file under the name, and a file that is not the approved one stays.
    #[cfg(windows)]
    #[test]
    fn review_the_checked_file_is_the_one_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (target, other) = (dir.path().join("a.pdf"), dir.path().join("other.pdf"));
        std::fs::write(&target, "old").unwrap();
        std::fs::write(&other, "theirs").unwrap();
        let part = Part::new(dir.path());
        std::fs::write(part.path(), "new").unwrap();
        assert!(matches!(part.replace(&target, |_| false).unwrap(), Replaced::Kept));
        assert_eq!(std::fs::read(&target).unwrap(), b"old");

        let replaced = part.replace(&target, |old| {
            assert_eq!(old.metadata().unwrap().len(), 3);
            assert!(std::fs::rename(&other, &target).is_err(), "another file took the name");
            assert!(std::fs::remove_file(&target).is_err(), "the file was deleted");
            assert!(std::fs::write(&target, "changed").is_err(), "the file was changed");
            true
        });
        assert!(matches!(replaced.unwrap(), Replaced::Done));
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert_eq!(std::fs::read(&other).unwrap(), b"theirs");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2, "nothing is left behind");

        // No file there: nothing to replace, and the new file is still ours to place.
        std::fs::remove_file(&target).unwrap();
        let part = Part::new(dir.path());
        std::fs::write(part.path(), "newer").unwrap();
        assert!(matches!(part.replace(&target, |_| true).unwrap(), Replaced::Kept));
        part.publish(&target).unwrap();
        // A file that can't be deleted is left where it is.
        let part = Part::new(dir.path());
        std::fs::write(part.path(), "newest").unwrap();
        let mut locked = std::fs::metadata(&target).unwrap().permissions();
        locked.set_readonly(true);
        std::fs::set_permissions(&target, locked.clone()).unwrap();
        assert_eq!(part.replace(&target, |_| true).err().unwrap().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read(&target).unwrap(), b"newer");
        #[allow(clippy::permissions_set_readonly_false)]
        locked.set_readonly(false);
        std::fs::set_permissions(&target, locked).unwrap();
    }

    #[cfg(windows)]
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    /// Stop a replace as a kill would: nothing after `stage` happens, and the
    /// unfinished file is not tidied away.
    #[cfg(windows)]
    fn killed_at(dir: &Path, stage: &'static str) {
        let part = Part::new(dir);
        std::fs::write(part.path(), "new").unwrap();
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            part.replace_in_steps(&dir.join("a.pdf"), |_| true, |done| if done == stage { panic!("killed") }).map(|_| ())
        }));
        assert!(stopped.is_err());
        std::mem::forget(part);
    }

    /// Review 3, finding 2: killed at any point of a replace, the old or the
    /// new PDF is there under a name that ends in `.pdf`, and the next export
    /// into the folder finishes the replace or undoes it.
    #[cfg(windows)]
    #[test]
    fn review_a_killed_replace_is_finished_or_undone() {
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| ()));
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.pdf");

        // Between moving the old file aside and placing the new one.
        std::fs::write(&target, "old").unwrap();
        killed_at(dir.path(), "aside");
        let left = names(dir.path());
        let waiting = left.iter().find(|name| name.ends_with(".pdf")).expect("a PDF the user can see").clone();
        assert!(waiting.starts_with("a.clipperfeed-old-") && left.len() == 2, "{left:?}");
        assert_eq!(std::fs::read(dir.path().join(&waiting)).unwrap(), b"old");
        drop(Part::new(dir.path()));
        assert_eq!(names(dir.path()), ["a.pdf"], "undone");
        assert_eq!(std::fs::read(&target).unwrap(), b"old");

        // After placing the new file, before the old one went.
        killed_at(dir.path(), "placed");
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert_eq!(names(dir.path()).len(), 2);
        recover(dir.path());
        assert_eq!(names(dir.path()), ["a.pdf"], "finished");
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        std::panic::set_hook(hook);
    }

    /// Review 3, finding 2: when someone takes the name between the two moves,
    /// the old file is kept until the new one is safe somewhere.
    #[cfg(windows)]
    #[test]
    fn review_the_old_file_outlives_a_name_taken_in_between() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.pdf");
        let taken = |part: &Part| {
            std::fs::write(&target, "old").unwrap();
            let replaced = part.replace_in_steps(&target, |_| true, |done| {
                if done == "aside" { std::fs::write(&target, "theirs").unwrap() }
            });
            match replaced.unwrap() {
                Replaced::Taken(aside) => aside,
                _ => panic!("the name was taken"),
            }
        };
        let part = Part::new(dir.path());
        std::fs::write(part.path(), "new").unwrap();

        // The new file can't be placed anywhere: the old one is still there,
        // under a name the user sees, and their file is untouched.
        let aside = taken(&part);
        assert_eq!(names(dir.path()).len(), 3);
        drop(aside);
        let left = names(dir.path());
        let waiting = left.iter().find(|name| name.starts_with("a.clipperfeed-old-") && name.ends_with(".pdf")).expect("the old PDF");
        assert_eq!(std::fs::read(dir.path().join(waiting)).unwrap(), b"old");
        assert_eq!(std::fs::read(&target).unwrap(), b"theirs");
        // Another file has the name, so recovery leaves both.
        recover(dir.path());
        assert_eq!(names(dir.path()), left);
        // The name is free again before the caller gives up: the old file returns.
        std::fs::remove_file(dir.path().join(waiting)).unwrap();
        let aside = taken(&part);
        std::fs::remove_file(&target).unwrap();
        drop(aside);
        assert_eq!(std::fs::read(&target).unwrap(), b"old");

        // The new file is placed under a free name: now the old one goes.
        let aside = taken(&part);
        part.publish(&dir.path().join("a (2).pdf")).unwrap();
        aside.discard();
        assert_eq!(names(dir.path()), ["a (2).pdf", "a.pdf"]);
        assert_eq!(std::fs::read(&target).unwrap(), b"theirs");
        assert_eq!(std::fs::read(dir.path().join("a (2).pdf")).unwrap(), b"new");
    }

    #[test]
    fn waiting_names_are_told_from_the_users_own() {
        assert_eq!(aside_of("Report.clipperfeed-old-1f-a0.pdf"), Some(("Report.pdf".into(), (0x1f, 0xa0))));
        assert_eq!(aside_of("a.b.clipperfeed-old-0-0.pdf"), Some(("a.b.pdf".into(), (0, 0))));
        for own in ["Report.pdf", "Report.clipperfeed-old-.pdf", "Report.clipperfeed-old-1f.pdf", "Report.clipperfeed-old-x-1.pdf",
            "Report.clipperfeed-old-1-+1.pdf", "Report.clipperfeed-old-1f-a0.txt", ".clipperfeed-1.old"] {
            assert_eq!(aside_of(own), None, "{own}");
        }
        let path = aside_path(Path::new("C:/x/Report.pdf"), (0x1f, 0xa0)).unwrap();
        assert_eq!(aside_of(path.file_name().unwrap().to_str().unwrap()), Some(("Report.pdf".into(), (0x1f, 0xa0))));
    }

    #[test]
    fn unfinished_files_from_a_crash_are_cleared() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".clipperfeed-x.part"), "").unwrap();
        std::fs::write(dir.path().join("other.part"), "").unwrap();
        Part::new(dir.path());
        assert!(!dir.path().join(".clipperfeed-x.part").exists());
        assert!(dir.path().join("other.part").exists());
    }

    #[test]
    fn the_root_of_the_page_tree_gives_the_page_count() {
        let pdf = b"1 0 obj<</Type /Pages\n/Count 8>>endobj 2 0 obj<</Type /Pages /Count 300>>endobj 3 0 obj<</Type /Outlines /Count 900>>endobj";
        assert_eq!(page_count(pdf), Some(300));
        assert_eq!(page_count(b"nothing"), None);
    }
}
