//! Shared by the desktop and the browser host. Keep the socket off shared /tmp.
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::PathBuf;

pub fn path() -> io::Result<PathBuf> {
    let home = std::env::home_dir().ok_or(io::ErrorKind::NotFound)?;
    let dir = home.join(".clipperfeed");
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.mode() & 0o077 != 0 || meta.uid() != home.metadata()?.uid() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let name = match std::env::var_os("CLIPPERFEED_PROFILE_DIR") {
        None => "hub.sock".to_owned(),
        Some(profile) => {
            let path = std::path::Path::new(&profile);
            let name = path.file_name().and_then(|s| s.to_str()).ok_or(io::ErrorKind::InvalidInput)?;
            format!("hub-{name}.sock")
        }
    };
    Ok(dir.join(name))
}
