//! Windows Hello in the app: whether to offer it, and making, opening and dropping a vault's copy
//! of its key (`vault_crypto::hello`). The passphrase always works; everything here only adds a way in.
use crate::{
    catalog::{failed, Catalog, Entry},
    services::ClipError,
};
use rusqlite::OptionalExtension;
use std::{
    collections::HashSet,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use vault_crypto::{
    hello::{self, Error, Windows},
    Vault, VaultInfo,
};
type Result<T> = std::result::Result<T, ClipError>;

/// How long an answer of Windows is taken as it is. After that the next question asks again, so a
/// PIN set up while the app runs is noticed.
const FRESH: Duration = Duration::from_secs(3);
/// How long a command waits for Windows to say whether Hello is set up.
const PATIENCE: Duration = Duration::from_secs(2);

/// What Windows last said, asked on a thread of its own: the window's thread never waits for it.
#[derive(Default)]
struct Known {
    state: Mutex<State>,
    done: Condvar,
}
#[derive(Default)]
struct State {
    value: Option<bool>,
    at: Option<Instant>,
    asking: bool,
}
impl Known {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
    /// The last answer, or no before the first one. An answer older than `FRESH` is asked for again
    /// in the background; with `wait` the caller gets the new one if it comes in time.
    fn answer(
        self: &Arc<Self>,
        wait: Duration,
        ask: impl FnOnce() -> bool + Send + 'static,
        changed: impl FnOnce(bool) + Send + 'static,
    ) -> bool {
        let mut state = self.state();
        let fresh = state.at.is_some_and(|at| at.elapsed() < FRESH);
        if !fresh && !state.asking {
            state.asking = true;
            let known = self.clone();
            std::thread::spawn(move || {
                let now = ask();
                let mut state = known.state();
                let before = state.value.replace(now).unwrap_or(false);
                state.at = Some(Instant::now());
                state.asking = false;
                drop(state);
                known.done.notify_all();
                if before != now {
                    changed(now);
                }
            });
        }
        if !fresh && !wait.is_zero() {
            state = self
                .done
                .wait_timeout_while(state, wait, |state| state.asking)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
        state.value.unwrap_or(false)
    }
}

static APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();
/// Vaults whose stored copy failed for good in this run. Nothing is deleted for it: the copy is
/// only not offered again until the person turns Windows Hello on anew.
static DEAD: Mutex<Option<HashSet<String>>> = Mutex::new(None);

#[cfg(test)]
thread_local! {
    static PRETEND: std::cell::RefCell<Option<Arc<dyn Windows>>> = const { std::cell::RefCell::new(None) };
}
/// The Windows of this test thread. Without one, tests have no Windows Hello at all: a test never
/// reaches the real one.
#[cfg(test)]
pub(crate) fn pretend(windows: Option<Arc<dyn Windows>>) {
    PRETEND.with(|slot| *slot.borrow_mut() = windows);
}
fn windows() -> Option<Arc<dyn Windows>> {
    #[cfg(test)]
    {
        PRETEND.with(|slot| slot.borrow().clone())
    }
    #[cfg(all(windows, not(test)))]
    {
        Some(Arc::new(hello::System))
    }
    #[cfg(all(not(windows), not(test)))]
    {
        None
    }
}
/// The app's window, so that the prompt of Windows opens in front of it.
fn window() -> Option<hello::Window> {
    #[cfg(all(windows, not(test)))]
    {
        use tauri::Manager;
        APP.get()?.get_webview_window("main")?.hwnd().ok().map(|window| window.0 as isize)
    }
    #[cfg(not(all(windows, not(test))))]
    {
        None
    }
}
fn told(_now: bool) {
    if let Some(app) = APP.get() {
        crate::migration::refresh_vaults(app);
    }
}
fn asked(wait: Duration) -> bool {
    let Some(windows) = windows() else { return false };
    #[cfg(test)]
    {
        let _ = wait;
        hello::available(&*windows)
    }
    #[cfg(not(test))]
    {
        static KNOWN: std::sync::OnceLock<Arc<Known>> = std::sync::OnceLock::new();
        KNOWN.get_or_init(Arc::default).answer(wait, move || hello::available(&*windows), told)
    }
}
/// Whether Windows Hello is set up for this Windows account, as last known. Never waits and never
/// prompts, so the window's own thread may ask. The window hears `vaults-changed` when it changes.
pub fn available() -> bool {
    asked(Duration::ZERO)
}
/// The same from Windows now, for a command that runs beside the window. Never prompts.
pub fn check() -> bool {
    asked(PATIENCE)
}
/// Starts asking Windows as the app starts, and tells the window what changes.
pub fn watch(app: &tauri::AppHandle) {
    let _ = APP.set(app.clone());
    available();
}

fn dead() -> MutexGuard<'static, Option<HashSet<String>>> {
    DEAD.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}
const AGAIN: &str = "Unlock with your passphrase, then turn Windows Hello on again in Settings.";
/// What the person reads. `making`: a copy was to be stored; otherwise one was to be opened.
fn said(error: &Error, making: bool) -> ClipError {
    let nothing = if making { " Nothing was stored." } else { "" };
    match error {
        Error::Cancelled => ClipError::new(
            "cancelled",
            if making { "Windows Hello was cancelled. Nothing was stored; your passphrase works as before." } else { "Windows Hello was cancelled. Try again or use your passphrase." },
        ),
        Error::Unavailable => ClipError::new("unsupported", format!("Windows Hello is not set up on this computer.{nothing} Use your passphrase.")),
        Error::Unstable => ClipError::new(
            "unsupported",
            "Windows Hello gave two different answers on this computer, so it could not open the vault again later. Nothing was stored. Keep using your passphrase.",
        ),
        Error::Missing if !making => ClipError::new("unsupported", format!("Windows Hello no longer has the key for this vault, for example after a PIN reset. {AGAIN}")),
        Error::Unreadable if !making => ClipError::new("unsupported", format!("The Windows Hello copy of this vault's key does not open for this Windows account on this computer. {AGAIN}")),
        Error::WrongKey if !making => ClipError::new("unsupported", format!("Windows Hello holds an older key of this vault. {AGAIN}")),
        _ => ClipError::new("unsupported", format!("Windows Hello did not work.{nothing} Use your passphrase.")),
    }
}

/// Makes the copy of `key` that Windows Hello opens, proven by a second signature. On any error
/// nothing is to be stored.
pub(crate) fn enrol(key: &Vault) -> Result<hello::Enrolled> {
    let windows = windows().ok_or_else(|| said(&Error::Unavailable, true))?;
    let enrolled = hello::enrol(&*windows, key, window()).map_err(|error| said(&error, true))?;
    if let Some(dead) = dead().as_mut() {
        dead.remove(&key.info().id().to_string());
    }
    Ok(enrolled)
}
/// Whether the lock screen offers Windows Hello for this vault. Never waits.
pub fn enabled(c: &Catalog, id: &str) -> bool {
    c.db.lock().ok().and_then(|db| db.query_row("SELECT 1 FROM hello WHERE id=?", [id], |_| Ok(())).ok()).is_some()
        && !dead().as_ref().is_some_and(|dead| dead.contains(id))
        && available()
}
/// Opens the vault with its stored copy. Prompts. Every error leaves the passphrase as the way in.
pub fn unlock(c: &Catalog, e: &Entry, info: &VaultInfo) -> Result<Vault> {
    unlock_id(c, &e.vault_id, info)
}
/// The same for anything that has a key of its own and an id: a vault, or a protected folder. Its
/// stored copy and its key in Windows are named by `id`, so each has its own prompt.
pub fn unlock_id(c: &Catalog, id: &str, info: &VaultInfo) -> Result<Vault> {
    let blob: Option<Vec<u8>> =
        c.db.lock().map_err(failed)?.query_row("SELECT blob FROM hello WHERE id=?", [id], |row| row.get(0)).optional().map_err(failed)?;
    let blob = blob.ok_or_else(|| ClipError::new("unsupported", "Windows Hello is not turned on for this vault. Use your passphrase."))?;
    let windows = windows().ok_or_else(|| said(&Error::Unavailable, false))?;
    hello::unlock(&*windows, info, &blob, window()).map_err(|error| {
        // The copy cannot open again; a cancelled or refused prompt may work the next time.
        if matches!(error, Error::Missing | Error::Unreadable | Error::WrongKey) {
            dead().get_or_insert_with(HashSet::new).insert(id.to_owned());
            told(false);
        }
        said(&error, false)
    })
}
/// Removes the vault's Hello key from Windows, so that no copy made with it opens any more. Called
/// once the stored copy is gone. Never prompts; Windows is asked beside the caller.
pub fn forget(id: &str) {
    let (Some(windows), Ok(id)) = (windows(), id.parse::<uuid::Uuid>()) else { return };
    if let Some(dead) = dead().as_mut() {
        dead.remove(&id.to_string());
    }
    let forget = move || {
        let _ = hello::forget(&*windows, id);
    };
    #[cfg(test)]
    forget();
    #[cfg(not(test))]
    std::thread::spawn(forget);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{migration, privacy};
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use vault_crypto::hello::{Answer, Fake};

    const PHRASE: &str = "orange green blue violet magenta";
    /// A made-up encrypted vault in a folder of its own, and this thread's pretended Windows.
    struct World {
        _temp: tempfile::TempDir,
        c: Catalog,
        e: Entry,
        windows: Arc<Fake>,
        recovery: String,
    }
    impl Drop for World {
        fn drop(&mut self) {
            pretend(None);
        }
    }
    fn world(hello: bool) -> World {
        let windows = Arc::new(Fake::new());
        pretend(Some(windows.clone()));
        let temp = tempfile::tempdir().unwrap();
        let c = Catalog::open(temp.path()).unwrap();
        let e = c.register(&temp.path().join("notes"), None).unwrap();
        let recovery = c.initialize_with_hello(&e, Some(PHRASE), hello).unwrap().unwrap().to_string();
        World { _temp: temp, c, e, windows, recovery }
    }
    impl World {
        fn name(&self) -> String {
            format!("ClipperFeed-v1-{}", self.e.vault_id)
        }
        fn stored(&self) -> Option<Vec<u8>> {
            self.c.db.lock().unwrap().query_row("SELECT blob FROM hello WHERE id=?", [&self.e.vault_id], |row| row.get(0)).optional().unwrap()
        }
        fn with(&self, how: Value) -> Result<Vault> {
            self.c.authenticate(&self.e, &how)
        }
        fn hello(&self) -> Result<Vault> {
            self.with(json!({"kind":"hello"}))
        }
        fn passphrase(&self) -> Vault {
            self.with(json!({"kind":"passphrase","passphrase":PHRASE})).unwrap()
        }
        fn turn_on(&self) -> Result<()> {
            let key = self.passphrase();
            let blob = migration::hello_blob(&key)?;
            self.c.db.lock().unwrap().execute("INSERT OR REPLACE INTO hello VALUES(?,?)", rusqlite::params![self.e.vault_id, blob]).unwrap();
            Ok(())
        }
        fn shown(&self) -> bool {
            crate::catalog::summary(&self.e, &self.c)["hello"] == true
        }
    }
    fn refusal(result: Result<Vault>) -> (String, String) {
        let error = serde_json::to_value(result.err().expect("must fail")).unwrap();
        (error["code"].as_str().unwrap().to_owned(), error["message"].as_str().unwrap().to_owned())
    }
    fn same(a: &Vault, b: &Vault) -> bool {
        matches!(b.open(&a.seal(b"sample").unwrap()), Ok(vault_crypto::Opened::Verified(text)) if &text[..] == b"sample")
    }

    #[test]
    fn tests_have_no_windows_hello_unless_they_pretend_one() {
        pretend(None);
        assert!(!available() && !check());
        let key = Vault::generate(uuid::Uuid::new_v4()).unwrap();
        assert_eq!(serde_json::to_value(enrol(&key).err().unwrap()).unwrap()["code"], "unsupported");
        forget(&key.info().id().to_string());
    }
    #[test]
    fn a_vault_made_with_hello_opens_with_hello_and_with_the_passphrase() {
        let w = world(true);
        assert!(w.shown() && w.stored().is_some());
        // Made, sealed, proven: three prompts. Opening asks one more.
        assert_eq!(w.windows.prompts().len(), 3);
        assert!(same(&w.passphrase(), &w.hello().unwrap()));
        assert_eq!(w.windows.prompts().len(), 4);
        assert!(same(&w.hello().unwrap(), &w.with(json!({"kind":"recovery","recoveryKey":w.recovery})).unwrap()));
    }
    #[test]
    fn without_hello_on_the_computer_nothing_is_offered_and_the_passphrase_works() {
        let w = world(false);
        w.windows.set_up(false);
        assert!(!available() && !w.shown());
        let (code, message) = refusal(w.turn_on().map(|_| w.passphrase()));
        assert_eq!(code, "unsupported");
        assert!(message.contains("not set up") && message.contains("Nothing was stored"), "{message}");
        assert!(w.stored().is_none() && w.windows.prompts().is_empty());
        w.passphrase();
        // The person sets up a PIN later: it is offered, and turning it on works.
        w.windows.set_up(true);
        assert!(available());
        w.turn_on().unwrap();
        assert!(w.shown());
        w.hello().unwrap();
        // The PIN is removed again: the copy stays, the button goes, the passphrase works.
        w.windows.set_up(false);
        assert!(!w.shown() && w.stored().is_some());
        assert_eq!(refusal(w.hello()).0, "unsupported");
        w.passphrase();
    }
    #[test]
    fn a_vault_is_made_even_when_its_hello_prompt_is_cancelled() {
        let windows = Arc::new(Fake::new());
        pretend(Some(windows.clone()));
        let temp = tempfile::tempdir().unwrap();
        let c = Catalog::open(temp.path()).unwrap();
        let e = c.register(&temp.path().join("notes"), None).unwrap();
        windows.answer([Answer::Approve, Answer::Cancel]);
        let made = c.initialize_with_hello(&e, Some(PHRASE), true).unwrap();
        // The vault is there with its passphrase and recovery key; only the Hello copy is not.
        assert!(made.is_some() && c.protected(&e));
        assert_eq!(crate::catalog::summary(&e, &c)["hello"], false);
        let problem = privacy::hello_problem(&e.vault_id).expect("the person is told");
        assert!(problem.contains("cancelled") && problem.contains("Nothing was stored"), "{problem}");
        assert!(privacy::hello_problem(&e.vault_id).is_none());
        assert_eq!(windows.keys(), 0);
        c.authenticate(&e, &json!({"kind":"passphrase","passphrase":PHRASE})).unwrap();
        pretend(None);
    }
    #[test]
    fn a_cancelled_or_unstable_enrolment_stores_nothing_and_says_so() {
        let w = world(false);
        for step in 0..3 {
            let mut answers = vec![Answer::Approve; step];
            answers.push(Answer::Cancel);
            w.windows.answer(answers);
            let (code, message) = refusal(w.turn_on().map(|_| w.passphrase()));
            assert_eq!(code, "cancelled", "step {step}");
            assert!(message.contains("Nothing was stored"), "{message}");
            assert!(w.stored().is_none() && !w.shown() && !w.windows.has_key(&w.name()), "step {step}");
        }
        w.windows.sign_differently_each_time(true);
        let (code, message) = refusal(w.turn_on().map(|_| w.passphrase()));
        assert_eq!(code, "unsupported");
        assert!(message.contains("two different answers") && message.contains("Nothing was stored"), "{message}");
        assert!(w.stored().is_none() && !w.windows.has_key(&w.name()));
        w.windows.answer([Answer::Approve, Answer::Refuse]);
        w.windows.sign_differently_each_time(false);
        assert_eq!(refusal(w.turn_on().map(|_| w.passphrase())).0, "unsupported");
        assert!(w.stored().is_none());
        w.passphrase();
        w.turn_on().unwrap();
        w.hello().unwrap();
    }
    #[test]
    fn a_cancelled_unlock_keeps_the_button_and_the_next_try_works() {
        let w = world(true);
        w.windows.answer([Answer::Cancel, Answer::Refuse]);
        let (code_, message) = refusal(w.hello());
        assert_eq!(code_, "cancelled");
        assert!(message.contains("passphrase"), "{message}");
        assert!(w.shown());
        assert_eq!(refusal(w.hello()).0, "unsupported");
        assert!(w.shown() && w.stored().is_some());
        w.passphrase();
        w.hello().unwrap();
    }
    #[test]
    fn after_a_pin_reset_the_button_goes_the_passphrase_works_and_hello_can_be_turned_on_again() {
        let w = world(true);
        w.windows.reset_pin();
        let (code_, message) = refusal(w.hello());
        assert_eq!(code_, "unsupported");
        assert!(message.contains("PIN reset") && message.contains("passphrase"), "{message}");
        // The copy is not deleted, but it is not offered again in this run.
        assert!(!w.shown() && w.stored().is_some());
        w.passphrase();
        w.turn_on().unwrap();
        assert!(w.shown());
        assert!(same(&w.passphrase(), &w.hello().unwrap()));
    }
    #[test]
    fn a_copy_from_another_account_or_computer_is_refused_and_the_passphrase_works() {
        let w = world(true);
        w.windows.other_account();
        let (code_, message) = refusal(w.hello());
        assert_eq!(code_, "unsupported");
        assert!(message.contains("does not open for this Windows account"), "{message}");
        assert!(!w.shown());
        w.passphrase();
        // A damaged copy is refused the same way.
        let w = world(true);
        w.c.db.lock().unwrap().execute("UPDATE hello SET blob=x'00112233' WHERE id=?", [&w.e.vault_id]).unwrap();
        assert_eq!(refusal(w.hello()).0, "unsupported");
        assert!(!w.shown());
        w.passphrase();
    }
    #[test]
    fn a_copy_of_another_key_is_refused() {
        let w = world(true);
        // The copy of a key the vault does not have, as after a re-encryption that kept an old row.
        let other = Vault::generate(w.e.vault_id.parse().unwrap()).unwrap();
        let blob = enrol(&other).unwrap().blob;
        w.c.db.lock().unwrap().execute("UPDATE hello SET blob=? WHERE id=?", rusqlite::params![blob, w.e.vault_id]).unwrap();
        let (code_, message) = refusal(w.hello());
        assert_eq!(code_, "unsupported");
        assert!(message.contains("older key"), "{message}");
        assert!(!w.shown());
        w.passphrase();
    }
    #[test]
    fn hello_without_a_stored_copy_says_so_and_asks_nothing() {
        let w = world(false);
        let (code_, message) = refusal(w.hello());
        assert_eq!(code_, "unsupported");
        assert!(message.contains("not turned on"), "{message}");
        assert!(w.windows.prompts().is_empty());
    }
    #[test]
    fn a_changed_passphrase_keeps_hello_and_turning_it_off_removes_the_key_from_windows() {
        let w = world(true);
        let key = w.passphrase();
        // What `passphrase_change` does: the same vault key under a new passphrase.
        let wrap = key.wrap_passphrase("silver copper tin iron lead zinc").unwrap();
        let keys = w.c.checked(&w.e).unwrap().0.private_directory("keys").unwrap();
        keys.replace_wrap(&migration::db_for(&w.c, &w.e).unwrap(), "passphrase.age", &wrap).unwrap();
        assert!(w.with(json!({"kind":"passphrase","passphrase":PHRASE})).is_err());
        assert!(same(&key, &w.hello().unwrap()));
        // Turning Windows Hello off: no copy, and the Hello key is gone, so an old copy is dead too.
        let old = w.stored().unwrap();
        migration::hello_drop(&w.c, &w.e.vault_id).unwrap();
        assert!(w.stored().is_none() && !w.shown() && !w.windows.has_key(&w.name()));
        w.c.db.lock().unwrap().execute("INSERT INTO hello VALUES(?,?)", rusqlite::params![w.e.vault_id, old]).unwrap();
        assert_eq!(refusal(w.hello()).0, "unsupported");
    }

    fn known() -> Arc<Known> {
        Arc::default()
    }
    #[test]
    fn the_first_question_never_waits_and_the_answer_arrives_with_a_notice() {
        let known = known();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (notice, noticed) = std::sync::mpsc::channel();
        let started = Instant::now();
        // Windows is slow: the window's thread gets "no" at once.
        assert!(!known.answer(Duration::ZERO, move || held.recv().is_ok(), move |now| notice.send(now).unwrap()));
        assert!(started.elapsed() < Duration::from_millis(500));
        // While Windows is asked, it is not asked a second time.
        assert!(!known.answer(Duration::ZERO, || panic!("asked twice"), |_| panic!("no notice")));
        release.send(()).unwrap();
        assert_eq!(noticed.recv_timeout(Duration::from_secs(5)), Ok(true));
        assert!(known.answer(Duration::ZERO, || panic!("the answer is fresh"), |_| ()));
    }
    #[test]
    fn a_command_waits_for_the_answer_but_not_for_long() {
        let known = known();
        assert!(known.answer(PATIENCE, || true, |_| ()));
        // A Windows that never answers: the command gets the last known answer after its patience.
        known.state().at = Some(Instant::now() - FRESH);
        let (_keep, never) = std::sync::mpsc::channel::<()>();
        let started = Instant::now();
        assert!(known.answer(Duration::from_millis(200), move || never.recv().is_ok(), |_| ()));
        assert!(started.elapsed() >= Duration::from_millis(200) && started.elapsed() < Duration::from_secs(2));
    }
    #[test]
    fn a_pin_set_up_or_removed_later_is_noticed() {
        let known = known();
        let asks = Arc::new(AtomicUsize::new(0));
        let notices = Arc::new(Mutex::new(Vec::new()));
        let ask = |known: &Arc<Known>, now: bool| {
            let (asks, notices) = (asks.clone(), notices.clone());
            known.answer(PATIENCE, move || { asks.fetch_add(1, Ordering::AcqRel); now }, move |now| notices.lock().unwrap().push(now))
        };
        let wait = || std::thread::sleep(Duration::from_millis(50));
        // No PIN: no, and nothing to tell since "no" is what the window assumed.
        assert!(!ask(&known, false));
        // Within the fresh time Windows is not asked again.
        assert!(!ask(&known, true));
        assert_eq!(asks.load(Ordering::Acquire), 1);
        known.state().at = Some(Instant::now() - FRESH);
        assert!(ask(&known, true));
        wait();
        known.state().at = Some(Instant::now() - FRESH);
        assert!(!ask(&known, false));
        wait();
        assert_eq!(asks.load(Ordering::Acquire), 3);
        assert_eq!(*notices.lock().unwrap(), [true, false]);
    }
}
