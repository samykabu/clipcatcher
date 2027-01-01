//! "Open at startup": the start at sign-in shows only the tray icon.
//!
//! The entry of the system starts the app with [`HIDDEN`]. A restart gets the same arguments as the
//! start before it, so a restart the person asked for says with a row in `app.db` that it shows
//! the window.
use crate::catalog::Catalog;
use std::ffi::OsStr;
use tauri_plugin_autostart::ManagerExt;

/// The argument of the start at sign-in.
pub(crate) const HIDDEN: &str = "--hidden";
/// Row in `app.db`: the next start shows the window.
const SHOW: &str = "show_next_start";
/// Row in `app.db`: the entry of the system has the argument. Entries made up to 0.2.7 do not.
const RENEWED: &str = "startup_hidden";

/// Was this start made by the entry of the system?
pub(crate) fn by_system<A: AsRef<OsStr>>(args: impl IntoIterator<Item = A>) -> bool {
    args.into_iter().skip(1).any(|arg| arg.as_ref() == HIDDEN)
}
/// Before a restart: the person is at the window and expects it back.
pub(crate) fn show_next(catalog: &Catalog) {
    let _ = catalog.keep(SHOW, Some("1"));
}
/// Does this start keep the window hidden? Asked once per start: it uses up [`show_next`].
pub(crate) fn hidden(catalog: &Catalog, by_system: bool) -> bool {
    let show = catalog.kept(SHOW).is_ok_and(|row| row.is_some());
    if show {
        let _ = catalog.keep(SHOW, None);
    }
    by_system && !show
}
/// Writes an entry of an older version anew, once, so it starts hidden too. One that is off, also
/// in Task Manager, stays as it is. Never in a development build: the entry would name that one.
pub(crate) fn renew(app: &tauri::AppHandle, catalog: &Catalog) {
    if cfg!(debug_assertions)
        || !matches!(clipperfeed_core::paths::profile(), Ok(None))
        || !matches!(catalog.kept(RENEWED), Ok(None))
    {
        return;
    }
    let entry = app.autolaunch();
    if entry.is_enabled().unwrap_or(false) && entry.enable().is_ok() {
        let _ = catalog.keep(RENEWED, Some("1"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_start_at_sign_in_is_hidden_and_a_restart_shows_the_window_once() {
        assert!(by_system(["app", HIDDEN]));
        assert!(!by_system(["app"]) && !by_system(["app", "--probe"]) && !by_system([HIDDEN]));

        let dir = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(dir.path()).unwrap();
        assert!(hidden(&catalog, true));
        assert!(!hidden(&catalog, false));
        show_next(&catalog);
        assert!(!hidden(&catalog, true), "a restart keeps the argument and shows the window");
        assert!(hidden(&catalog, true), "the sign-in after it is hidden again");
        // A start by hand uses it up as well.
        show_next(&catalog);
        assert!(!hidden(&catalog, false));
        assert!(hidden(&catalog, true));
    }
}
