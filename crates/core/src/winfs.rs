//! Windows filesystem primitives for the vault's directory capability
//! (round-4 strategy #2/#3). All native calls and their error mapping are
//! isolated here; the vault logic consumes owned handles and typed results.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

/// Win32 constants used below.
pub const OPEN_EXISTING: u32 = 3;
pub const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
pub const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
pub const FILE_SHARE_READ: u32 = 0x0000_0001;
pub const FILE_SHARE_WRITE: u32 = 0x0000_0002;
/// Deliberately NO FILE_SHARE_DELETE: an ordinary rename/delete open of a
/// guarded directory fails with a sharing violation while we hold it.
pub const FILE_SHARE_MODE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
pub const FILE_READ_ATTRIBUTES: u32 = 0x0080;
pub const FILE_LIST_DIRECTORY: u32 = 0x0000_0001;
pub const FILE_ADD_FILE: u32 = 0x0000_0002;
pub const FILE_ADD_SUBDIRECTORY: u32 = 0x0000_0004;
pub const FILE_READ_EA: u32 = 0x0000_0008;
pub const GENERIC_READ: u32 = 0x8000_0000;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
pub const INVALID_HANDLE_VALUE: isize = -1;

// ERROR_UNABLE_TO_MOVE_REPLACEMENT_2: ReplaceFileW partially completed.
pub const ERROR_UNABLE_TO_MOVE_REPLACEMENT_2: i32 = 1177;

#[link(name = "Kernel32")]
extern "system" {
    pub fn CreateFileW(
        name: *const u16,
        access: u32,
        share_mode: u32,
        security: *const u8,
        creation: u32,
        flags: u32,
        template: *const u8,
    ) -> *mut u8;
    pub fn CloseHandle(handle: *mut u8) -> i32;
    pub fn GetFileInformationByHandleEx(
        handle: *mut u8,
        class: u32,
        buffer: *mut u8,
        buffer_size: u32,
    ) -> i32;
    pub fn GetFileInformationByHandle(
        handle: *mut u8,
        info: *mut ByHandleFileInformation,
    ) -> i32;
    pub fn ReplaceFileW(
        replaced: *const u16,
        replacement: *const u16,
        backup: *const u16,
        flags: u32,
        exclude: *mut u8,
        reserved: *mut u8,
    ) -> i32;
    pub fn LockFileEx(
        handle: *mut u8,
        flags: u32,
        reserved: u32,
        low_offset: u32,
        high_offset: u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    pub fn UnlockFileEx(
        handle: *mut u8,
        reserved: u32,
        low_offset: u32,
        high_offset: u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    pub fn ReadFile(
        handle: *mut u8,
        buffer: *mut u8,
        bytes_to_read: u32,
        bytes_read: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    pub fn SetFilePointerEx(
        handle: *mut u8,
        distance: i64,
        new_position: *mut i64,
        move_method: u32,
    ) -> i32;
}

/// Encode a path as a NUL-terminated wide string.
pub fn to_wide(path: &Path) -> Vec<u16> {
    let mut w: Vec<u16> = path.as_os_str().encode_wide().collect();
    w.push(0);
    w
}

/// Open a directory handle: BACKUP_SEMANTICS (directory access) +
/// OPEN_REPARSE_POINT (inspect the link itself, never follow), WITHOUT
/// FILE_SHARE_DELETE. Returns the handle or the last OS error.
pub fn open_dir_guard(path: &Path) -> io::Result<*mut u8> {
    let wide = to_wide(path);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | FILE_READ_EA,
            FILE_SHARE_MODE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null(),
        )
    };
    if handle.is_null() || handle as isize == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(handle)
}

/// Open an EXISTING file for reading under a guard: no reparse following,
/// share mode that still allows our own replacement (read/write share).
pub fn open_file_read_guard(path: &Path) -> io::Result<*mut u8> {
    let wide = to_wide(path);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | FILE_READ_ATTRIBUTES | FILE_READ_EA,
            FILE_SHARE_MODE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null(),
        )
    };
    if handle.is_null() || handle as isize == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(handle)
}

/// Open an existing FILE without delete-sharing so a competing rename of
/// the leaf fails while the guard is held (used to pin a replacement
/// target through the final commit).
pub fn open_file_no_delete_guard(path: &Path) -> io::Result<*mut u8> {
    let wide = to_wide(path);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE_FILE | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE, // no FILE_SHARE_DELETE
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null(),
        )
    };
    if handle.is_null() || handle as isize == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(handle)
}

const GENERIC_WRITE_FILE: u32 = 0x4000_0000;

/// A symlink or junction: a reparse point whose tag says that it stands for another name. A
/// cloud file (OneDrive) carries a reparse tag too, also when it is on this disk, and is no link.
pub fn is_link(handle: *mut u8, attributes: u32) -> io::Result<bool> {
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok(false);
    }
    // FILE_ATTRIBUTE_TAG_INFO (class 9): FileAttributes, ReparseTag.
    let mut info = [0u32; 2];
    if unsafe { GetFileInformationByHandleEx(handle, 9, info.as_mut_ptr() as *mut u8, 8) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(name_surrogate(info[1]))
}
/// Marks the error for a symlink or junction found on an open handle, so that it is never taken
/// for an access problem that passes: both say `PermissionDenied`.
#[derive(Debug)]
struct Link(&'static str);
impl std::fmt::Display for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Link {}
pub fn link_error(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, Link(what))
}
pub fn is_link_error(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<Link>())
}
pub fn name_surrogate(tag: u32) -> bool {
    tag & 0x2000_0000 != 0
}

/// Inspect an OPENED directory handle: must be a directory and must NOT be
/// a reparse point. Returns the raw identity (volume serial + 128-bit file
/// id).
pub fn inspect_dir_handle(handle: *mut u8) -> io::Result<(u64, [u8; 16])> {
    let mut basic = FileBasicInfo::default();
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            0, // FileBasicInformation
            &mut basic as *mut _ as *mut u8,
            std::mem::size_of::<FileBasicInfo>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if is_link(handle, basic.file_attributes)? {
        return Err(link_error("directory is a reparse point (symlink/junction)"));
    }
    if basic.file_attributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is not a directory",
        ));
    }
    let mut id = FileIdInfo::default();
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            18, // FileIdInfo
            &mut id as *mut _ as *mut u8,
            std::mem::size_of::<FileIdInfo>() as u32,
        )
    };
    if ok != 0 {
        return Ok((id.volume_serial_number, id.file_id));
    }
    // Fallback: classic BY_HANDLE_FILE_INFORMATION (volumes where
    // FileIdInfo is unavailable).
    let mut bh = ByHandleFileInformation::default();
    let ok = unsafe { GetFileInformationByHandle(handle, &mut bh as *mut _) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut file_id = [0u8; 16];
    let index = ((bh.index_identifier_high as u64) << 32) | bh.index_identifier_low as u64;
    file_id[8..16].copy_from_slice(&index.to_be_bytes());
    Ok((bh.volume_serial_number as u64, file_id))
}

#[repr(C)]
#[derive(Default)]
pub struct FileBasicInfo {
    pub creation_time: i64,
    pub last_access_time: i64,
    pub last_write_time: i64,
    pub change_time: i64,
    pub file_attributes: u32,
    pub _padding: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct FileIdInfo {
    pub volume_serial_number: u64,
    pub file_id: [u8; 16],
}

/// Classic BY_HANDLE_FILE_INFORMATION layout (fallback identity source for
/// volumes where FileIdInfo is unavailable).
#[repr(C)]
#[derive(Default)]
pub struct ByHandleFileInformation {
    pub file_attributes: u32,
    pub creation_time_low: u32,
    pub creation_time_high: u32,
    pub last_access_time_low: u32,
    pub last_access_time_high: u32,
    pub last_write_time_low: u32,
    pub last_write_time_high: u32,
    pub volume_serial_number: u32,
    pub file_size_high: u32,
    pub file_size_low: u32,
    pub number_of_links: u32,
    pub index_identifier_high: u32,
    pub index_identifier_low: u32,
}

/// Raw identity of the directory at `path` with the FileIdInfo → classic
/// fallback (same policy as `config::root_identity::directory_identity`).
/// Kept as the module's public identity entry point even though the vault
/// currently reads identity through `inspect_dir_handle` on an already-open
/// guard handle.
#[allow(dead_code)]
pub fn directory_identity(path: &Path) -> io::Result<(u64, [u8; 16])> {
    let handle = open_dir_guard(path)?;
    let result = (|| -> io::Result<(u64, [u8; 16])> {
        // Directory type + reparse check on the OPENED object.
        let mut basic = FileBasicInfo::default();
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle,
                0,
                &mut basic as *mut _ as *mut u8,
                std::mem::size_of::<FileBasicInfo>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if is_link(handle, basic.file_attributes)? {
            return Err(link_error("directory is a reparse point (symlink/junction)"));
        }
        if basic.file_attributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path is not a directory",
            ));
        }
        let mut id = FileIdInfo::default();
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle,
                18,
                &mut id as *mut _ as *mut u8,
                std::mem::size_of::<FileIdInfo>() as u32,
            )
        };
        if ok != 0 {
            return Ok((id.volume_serial_number, id.file_id));
        }
        let mut bh = ByHandleFileInformation::default();
        let ok = unsafe { GetFileInformationByHandle(handle, &mut bh as *mut _) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut file_id = [0u8; 16];
        let index = ((bh.index_identifier_high as u64) << 32) | bh.index_identifier_low as u64;
        file_id[8..16].copy_from_slice(&index.to_be_bytes());
        Ok((bh.volume_serial_number as u64, file_id))
    })();
    unsafe {
        CloseHandle(handle);
    }
    result
}

/// Identity of an OPENED file handle (volume serial + 128-bit file id).
pub fn file_identity(handle: *mut u8) -> io::Result<(u64, [u8; 16])> {
    let mut basic = FileBasicInfo::default();
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            0,
            &mut basic as *mut _ as *mut u8,
            std::mem::size_of::<FileBasicInfo>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if is_link(handle, basic.file_attributes)? {
        return Err(link_error("file is a reparse point"));
    }
    if basic.file_attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is a directory, not a file",
        ));
    }
    let mut id = FileIdInfo::default();
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            18,
            &mut id as *mut _ as *mut u8,
            std::mem::size_of::<FileIdInfo>() as u32,
        )
    };
    if ok != 0 {
        return Ok((id.volume_serial_number, id.file_id));
    }
    // Fallback: classic BY_HANDLE_FILE_INFORMATION.
    let mut bh = ByHandleFileInformation::default();
    let ok = unsafe { GetFileInformationByHandle(handle, &mut bh as *mut _) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut file_id = [0u8; 16];
    let index = ((bh.index_identifier_high as u64) << 32) | bh.index_identifier_low as u64;
    file_id[8..16].copy_from_slice(&index.to_be_bytes());
    Ok((bh.volume_serial_number as u64, file_id))
}

/// Read the ENTIRE content of an open file handle (for guarded reads).
/// The handle remains owned by the caller and is never consumed or closed.
pub fn read_handle_all(handle: *mut u8) -> io::Result<Vec<u8>> {
    let mut position = 0i64;
    if unsafe { SetFilePointerEx(handle, 0, &mut position, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut out = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let mut bytes_read = 0u32;
        let ok = unsafe {
            ReadFile(
                handle,
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                &mut bytes_read,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(109) {
                break;
            }
            return Err(err);
        }
        if bytes_read == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..bytes_read as usize]);
    }
    Ok(out)
}

/// ReplaceFileW outcome categories the vault distinguishes.
#[derive(Debug)]
pub enum ReplaceOutcome {
    /// Clean success: target now holds the replacement, backup (if any)
    /// holds the displaced original.
    Success,
    /// ERROR_UNABLE_TO_MOVE_REPLACEMENT_2: partial completion — the
    /// original may now carry its backup name.
    PartialMoveReplacement2,
    /// Any other failure: target is untouched by ReplaceFileW semantics.
    Failed(io::Error),
}

/// Replace `replacement` onto `replaced`, keeping the displaced original in
/// `backup`. flags: 0 (no REPLACE_ON_CLOSE etc. — we verify immediately).
pub fn replace_file(replaced: &Path, replacement: &Path, backup: &Path) -> ReplaceOutcome {
    let a = to_wide(replaced);
    let b = to_wide(replacement);
    let c = to_wide(backup);
    let ok = unsafe {
        ReplaceFileW(
            a.as_ptr(),
            b.as_ptr(),
            c.as_ptr(),
            0u32,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok != 0 {
        return ReplaceOutcome::Success;
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(ERROR_UNABLE_TO_MOVE_REPLACEMENT_2) {
        return ReplaceOutcome::PartialMoveReplacement2;
    }
    ReplaceOutcome::Failed(err)
}

/// Acquire an exclusive LockFileEx lock on byte range [offset, offset+len)
/// of `handle`, WITHOUT blocking (LOCKFILE_FAIL_IMMEDIATELY). Returns true
/// when the lock was taken.
#[repr(C)]
#[derive(Default)]
pub struct Overlapped {
    pub internal: usize,
    pub internal_high: usize,
    pub offset: u32,
    pub offset_high: u32,
    pub event: *mut u8,
}

pub fn try_lock_range(handle: *mut u8, offset: u64, len: u32) -> io::Result<bool> {
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
    let mut overlapped = Overlapped {
        offset: offset as u32,
        offset_high: (offset >> 32) as u32,
        ..Default::default()
    };
    let ok = unsafe {
        LockFileEx(
            handle,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            len,
            0,
            &mut overlapped,
        )
    };
    if ok != 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    // ERROR_LOCK_VIOLATION (33): someone else holds it.
    if err.raw_os_error() == Some(33) {
        return Ok(false);
    }
    Err(err)
}

/// Release the lock on [offset, offset+len).
pub fn unlock_range(handle: *mut u8, offset: u64, len: u32) -> io::Result<()> {
    let mut overlapped = Overlapped {
        offset: offset as u32,
        offset_high: (offset >> 32) as u32,
        ..Default::default()
    };
    let ok = unsafe {
        UnlockFileEx(
            handle,
            0,
            len,
            0,
            &mut overlapped,
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Map an io::Error from CreateFileW-style opens to a bool: true when the
/// error is a sharing violation (ERROR_SHARING_VIOLATION = 32).
pub fn is_sharing_violation(err: &io::Error) -> bool {
    err.raw_os_error() == Some(32)
}

/// `SHFILEOPSTRUCTW`. shellapi.h packs it to one byte on 32-bit Windows only.
#[repr(C)]
#[cfg_attr(target_pointer_width = "32", repr(packed(1)))]
struct ShFileOperation {
    window: *mut u8,
    operation: u32,
    from: *const u16,
    to: *const u16,
    flags: u16,
    aborted: i32,
    name_mappings: *mut u8,
    progress_title: *const u16,
}

#[link(name = "shell32")]
extern "system" {
    fn SHFileOperationW(operation: *mut ShFileOperation) -> i32;
}

/// The shell does not accept the extended-length prefix: `\\?\C:\a` becomes
/// `C:\a`, and `\\?\UNC\server\share` becomes `\\server\share`.
fn drop_extended_prefix(path: &mut Vec<u16>) {
    let starts = |prefix: &str| prefix.encode_utf16().enumerate().all(|(at, unit)| path.get(at) == Some(&unit));
    if starts(r"\\?\UNC\") {
        path.drain(2..8);
    } else if starts(r"\\?\") {
        path.drain(..4);
    }
}

/// Move one file to the recycle bin without any window.
pub fn recycle_file(path: &Path) -> io::Result<()> {
    const FO_DELETE: u32 = 3;
    const FOF_SILENT: u16 = 0x0004;
    const FOF_NOCONFIRMATION: u16 = 0x0010;
    const FOF_ALLOWUNDO: u16 = 0x0040;
    const FOF_NOERRORUI: u16 = 0x0400;
    let mut from = to_wide(path);
    drop_extended_prefix(&mut from);
    // It reads a list of names that ends with an empty one, and it expands
    // wildcards. Neither character can appear in a real Windows file name.
    if from.iter().any(|unit| *unit == u16::from(b'*') || *unit == u16::from(b'?')) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    from.push(0);
    let mut operation = ShFileOperation {
        window: std::ptr::null_mut(),
        operation: FO_DELETE,
        from: from.as_ptr(),
        to: std::ptr::null(),
        flags: FOF_SILENT | FOF_NOCONFIRMATION | FOF_ALLOWUNDO | FOF_NOERRORUI,
        aborted: 0,
        name_mappings: std::ptr::null_mut(),
        progress_title: std::ptr::null(),
    };
    // SAFETY: `from` is a double-NUL-terminated list that outlives the call and
    // every other pointer may be null for a delete.
    let status = unsafe { SHFileOperationW(&mut operation) };
    let aborted = operation.aborted;
    if status != 0 || aborted != 0 {
        // These codes predate the Win32 ones, so report the number only.
        return Err(io::Error::other(format!("the recycle bin refused the file ({status})")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_shell_gets_ordinary_paths() {
        for (path, plain) in [
            (r"\\?\C:\Notes\a.md", r"C:\Notes\a.md"),
            (r"\\?\UNC\server\share\a.md", r"\\server\share\a.md"),
            (r"\\server\share\a.md", r"\\server\share\a.md"),
            (r"C:\a.md", r"C:\a.md"),
        ] {
            let mut wide: Vec<u16> = path.encode_utf16().collect();
            super::drop_extended_prefix(&mut wide);
            assert_eq!(String::from_utf16(&wide).unwrap(), plain);
        }
    }
}

/// Identity and creation time of the directory at `path`, read from one
/// handle that does not follow links. A link or a file is an error.
pub fn directory_identity_created(path: &Path) -> io::Result<(u64, [u8; 16], i64)> {
    let handle = open_dir_guard(path)?;
    let result = (|| {
        let mut basic = FileBasicInfo::default();
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle,
                0, // FileBasicInformation
                &mut basic as *mut _ as *mut u8,
                std::mem::size_of::<FileBasicInfo>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let (volume, file_id) = inspect_dir_handle(handle)?;
        Ok((volume, file_id, basic.creation_time))
    })();
    unsafe {
        CloseHandle(handle);
    }
    result
}
