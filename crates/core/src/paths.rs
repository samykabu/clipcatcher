//! App-data paths: config file and SQLite database location.
//!
//! Config lives at `<app data>/ClipperFeed/config.json`, database at
//! `<app data>/ClipperFeed/clipperfeed.db`. Both keep the old product name on
//! purpose: the app is ClipCatcher now, its data stays where it was. On
//! Windows app data is `%APPDATA%`,
//! on Linux `$XDG_DATA_HOME` (fallback `~/.local/share`), on macOS
//! `~/Library/Application Support`.

use std::path::PathBuf;

use crate::error::{Error, Result};

/// Name of the app-data subdirectory under the OS app-data root. The old
/// product name, kept so that existing data is still found.
pub const APP_DIR_NAME: &str = "ClipperFeed";

/// File name of the persisted config inside the app dir.
pub const CONFIG_FILE_NAME: &str = "config.json";

/// File name of the SQLite database inside the app dir.
pub const DB_FILE_NAME: &str = "clipperfeed.db";

/// OS app-data root (e.g. `%APPDATA%` on Windows).
pub fn app_data_root() -> Result<PathBuf> {
    if let Ok(dir) = std::env::var("APPDATA") {
        return Ok(PathBuf::from(dir));
    }
    if let Ok(dir) = std::env::var("XDG_DATA_HOME") {
        return Ok(PathBuf::from(dir));
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map_err(|_| Error::NotSupported("no home directory env var".into()))?;
    #[cfg(target_os = "macos")]
    let suffix = "Library/Application Support";
    #[cfg(not(target_os = "macos"))]
    let suffix = ".local/share";
    Ok(PathBuf::from(home).join(suffix))
}

/// A second, separate copy of the app, for checking the real program without
/// touching the user's data. It has its own folder, instance lock and pipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub dir: PathBuf,
    /// The folder's own name; it also names the lock and the pipe.
    pub name: String,
}

/// The profile named by `CLIPPERFEED_PROFILE_DIR`. A value that cannot be used
/// is an error, so a typing mistake never opens the user's data instead.
pub fn profile() -> Result<Option<Profile>> {
    std::env::var_os("CLIPPERFEED_PROFILE_DIR").map(|dir| parse_profile(dir.into())).transpose()
}

fn parse_profile(dir: PathBuf) -> Result<Profile> {
    let name = dir.file_name().and_then(|name| name.to_str()).unwrap_or_default().to_owned();
    let usable = (1..=40).contains(&name.len())
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if !dir.is_absolute() || !usable {
        return Err(Error::NotSupported(
            "CLIPPERFEED_PROFILE_DIR must be a full path that ends in letters, digits or '-'".into(),
        ));
    }
    Ok(Profile { dir, name })
}

/// Full app-data directory for ClipCatcher (`<root>/ClipperFeed`, the old name), or the
/// folder of the profile, or the one named by `CLIPPERFEED_APP_DIR` (set for
/// builds run from the repo).
pub fn app_dir() -> Result<PathBuf> {
    let named = std::env::var_os("CLIPPERFEED_APP_DIR").filter(|dir| !dir.is_empty());
    match choose_app_dir(profile()?, named.map(PathBuf::from)) {
        Some(dir) => Ok(dir),
        None => Ok(app_data_root()?.join(APP_DIR_NAME)),
    }
}

fn choose_app_dir(profile: Option<Profile>, named: Option<PathBuf>) -> Option<PathBuf> {
    profile.map(|profile| profile.dir).or(named)
}

/// Path of the persisted config file.
pub fn config_path() -> Result<PathBuf> {
    Ok(app_dir()?.join(CONFIG_FILE_NAME))
}

/// Path of the SQLite database file.
pub fn db_path() -> Result<PathBuf> {
    Ok(app_dir()?.join(DB_FILE_NAME))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_profile_the_folder_is_the_usual_one() {
        // CI may set an isolated profile. Never mutate process-wide state in a parallel test.
        assert_eq!(
            profile().unwrap().map(|p| p.dir),
            std::env::var_os("CLIPPERFEED_PROFILE_DIR").map(PathBuf::from),
        );
        assert_eq!(APP_DIR_NAME, "ClipperFeed");
        let named = PathBuf::from("named");
        assert_eq!(choose_app_dir(None, None), None);
        assert_eq!(choose_app_dir(None, Some(named.clone())), Some(named.clone()));
        let profile = Profile { dir: "copy".into(), name: "copy".into() };
        assert_eq!(choose_app_dir(Some(profile), Some(named)), Some("copy".into()));
    }

    #[test]
    fn a_profile_needs_a_full_path_and_a_plain_name() {
        let dir = std::env::temp_dir().join("check-1");
        assert_eq!(parse_profile(dir.clone()).unwrap(), Profile { dir, name: "check-1".into() });
        for bad in [PathBuf::new(), "check-1".into(), std::env::temp_dir().join("a b"), std::env::temp_dir().join("a_b")] {
            assert!(parse_profile(bad).is_err());
        }
    }
}
