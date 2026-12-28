//! "What's new": which version this profile last saw, so the window can tell once what changed.
//!
//! The app keeps the version whose notes the person has seen in a row of `app.db`. At a start
//! with a newer version the window shows the notes of every version after that one, once the
//! vault is open, and then says "seen". It does not matter how the newer version came: through
//! the app's own update or by running the setup file.
//!
//! Versions up to 0.2.1 kept no such row. A profile that was in use before and has no row is
//! taken as coming from 0.2.1; a new profile has nothing to be told and gets the row at once.
//! The notes themselves ship inside the window (`apps/desktop/release-notes`).
use crate::{catalog::Catalog, services::ClipError};
use serde_json::{json, Value};
use std::sync::Mutex;
use tauri::Manager;

/// The version that runs.
pub(crate) const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// The last version that kept no record of itself.
const BEFORE_RECORDS: &str = "0.2.1";
const ROW: &str = "version_seen";

/// The version the person last saw the notes of, while there is something newer to tell.
pub(crate) struct News(Mutex<Option<String>>);

/// What to tell at this start, and whether the row is written now.
/// `known`: the profile was in use before this start.
fn since(recorded: Option<&str>, known: bool, current: &str) -> (Option<String>, bool) {
    let parse = |version: &str| semver::Version::parse(version).ok();
    let Some(now) = parse(current) else { return (None, false) };
    let seen = match recorded {
        Some(recorded) => parse(recorded),
        None if known => parse(BEFORE_RECORDS),
        None => None,
    };
    match seen {
        Some(seen) if seen < now => (Some(seen.to_string()), false),
        // The same version: nothing to do. An older version is running than was seen (someone
        // went back): it becomes the one seen, so the way forward is told again.
        Some(seen) => (None, seen > now),
        // A new profile, or a row nobody can read.
        None => (None, true),
    }
}

/// Reads the row at the start. A row that cannot be read or written shows nothing: no start
/// fails over release notes.
pub(crate) fn begin(catalog: &Catalog, known: bool) -> News {
    let recorded = catalog.kept(ROW).ok().flatten();
    let (from, write) = since(recorded.as_deref(), known, CURRENT);
    if write {
        let _ = catalog.keep(ROW, Some(CURRENT));
    }
    News(Mutex::new(from))
}

impl News {
    fn view(&self) -> Value {
        let since = self.0.lock().unwrap_or_else(|lost| lost.into_inner()).clone();
        json!({"current": CURRENT, "since": since})
    }
    fn seen(&self, catalog: &Catalog) -> Result<(), ClipError> {
        catalog.keep(ROW, Some(CURRENT))?;
        *self.0.lock().unwrap_or_else(|lost| lost.into_inner()) = None;
        Ok(())
    }
}

/// The version that runs and, when there is news to show, the version the person last saw.
#[tauri::command]
pub(crate) async fn whats_new(app: tauri::AppHandle) -> Result<Value, ClipError> {
    Ok(app.state::<News>().view())
}
/// The person has seen the notes: they are not shown by themselves again.
#[tauri::command]
pub(crate) async fn whats_new_seen(app: tauri::AppHandle) -> Result<Value, ClipError> {
    app.state::<News>().seen(&app.state::<Catalog>())?;
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn news_is_told_once_to_whoever_comes_from_an_older_version() {
        let some = |v: &str| Some(v.to_string());
        // The usual update.
        assert_eq!(since(Some("0.2.2"), true, "0.3.0"), (some("0.2.2"), false));
        // Several versions skipped: the window lists everything after the one seen.
        assert_eq!(since(Some("0.2.2"), true, "0.5.1"), (some("0.2.2"), false));
        // Seen already.
        assert_eq!(since(Some("0.3.0"), true, "0.3.0"), (None, false));
        // From a version that kept no record: in use before, no row.
        assert_eq!(since(None, true, "0.2.2"), (some("0.2.1"), false));
        // A new profile is told nothing, and the row is written so that it stays that way.
        assert_eq!(since(None, false, "0.2.2"), (None, true));
        // Back on an older version: no notes, and the row follows.
        assert_eq!(since(Some("0.4.0"), true, "0.3.0"), (None, true));
        // A row that is not a version does not stop the start and is replaced.
        assert_eq!(since(Some("soon"), true, "0.3.0"), (None, true));
        // Pre-releases order as versions do.
        assert_eq!(since(Some("0.3.0-beta.1"), true, "0.3.0"), (some("0.3.0-beta.1"), false));
    }

    #[test]
    fn the_row_is_kept_in_the_app_database_and_seen_ends_it() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(dir.path()).unwrap();
        // A new profile.
        let news = begin(&catalog, false);
        assert_eq!(news.view(), json!({"current": CURRENT, "since": null}));
        assert_eq!(catalog.kept(ROW).unwrap().as_deref(), Some(CURRENT));
        // The same profile, last seen on an older version: told at every start until seen.
        catalog.keep(ROW, Some("0.0.9")).unwrap();
        for _ in 0..2 {
            assert_eq!(begin(&catalog, true).view()["since"], "0.0.9");
            assert_eq!(catalog.kept(ROW).unwrap().as_deref(), Some("0.0.9"));
        }
        let news = begin(&catalog, true);
        news.seen(&catalog).unwrap();
        assert_eq!(news.view()["since"], Value::Null);
        assert_eq!(begin(&catalog, true).view()["since"], Value::Null);
        // In use before 0.2.2 and never recorded.
        catalog.keep(ROW, None).unwrap();
        let from = begin(&catalog, true).view()["since"].clone();
        assert_eq!(from, if semver::Version::parse(CURRENT).unwrap() > semver::Version::parse(BEFORE_RECORDS).unwrap() { json!(BEFORE_RECORDS) } else { Value::Null });
    }

    #[test]
    fn the_package_version_is_a_version_newer_than_the_last_one_without_records() {
        assert!(semver::Version::parse(CURRENT).unwrap() > semver::Version::parse(BEFORE_RECORDS).unwrap());
    }
}
