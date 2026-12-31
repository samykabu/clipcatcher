use crate::{
    catalog::{changed, directory, failed, field, summary, Catalog, Entry},
    services::ClipError,
    AppStateHandle,
};
use clipperfeed_core::{storage, VaultService};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, AtomicI64, Ordering},
    Arc, Mutex,
};
use tauri::{Emitter, Manager};
use vault_crypto::{Vault, VaultInfo, MAX_WRAP};
use zeroize::Zeroizing;
type Result<T> = std::result::Result<T, ClipError>;

#[derive(Default)]
pub(crate) struct Privacy {
    pub serial: Mutex<()>,
    pub locked: AtomicBool,
    pub generation: AtomicI64,
    pub key: Mutex<Option<Arc<Vault>>>,
    pending: Mutex<Option<(String, Vec<u8>)>>,
    pub inbox: Mutex<()>,
    pub listener: crate::agents::AgentAccess,
    /// A lock that must still happen (see [`owe`]). While it is set the vault counts as closed for
    /// everything that reads it, the window is told to hide it, and nobody is told "locked": the
    /// keys are still in memory. `forget` clears it, when the keys go.
    pub owed: AtomicBool,
    /// A lock that came by itself could not get the turn of the session. Whoever holds the turn
    /// only to wait for a PDF gives it up.
    pub urgent: AtomicBool,
    /// A session whose work was ended but whose vault was still in use (`close_session`).
    pub(crate) parting: Mutex<Option<crate::AppState>>,
    /// How often protected folders were locked while this session stayed open. Each lock gives the
    /// window a higher generation ([`Catalog::epoch`]) and leaves the session what it is
    /// ([`Catalog::session_epoch`]).
    pub folder_locks: AtomicI64,
    pub(crate) folder_recovery: Mutex<std::collections::HashMap<String,Vec<u8>>>,
    /// Serializes folder locks with the final step of a folder unlock.
    pub(crate) folder_turn: Mutex<()>,
}
impl Privacy {
    /// The turn of the session, if it is free now. A turn that its holder lost in a panic is
    /// free: the lock guards nothing but the turn, so nothing can be half done behind it, and
    /// calling it busy for ever would keep the vault from ever being locked.
    pub(crate) fn turn(&self) -> Option<std::sync::MutexGuard<'_, ()>> {
        match self.serial.try_lock() {
            Ok(turn) => Some(turn),
            Err(std::sync::TryLockError::Poisoned(lost)) => {
                self.serial.clear_poison();
                Some(lost.into_inner())
            }
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }
    /// The turn of the session, waited for. See [`turn`](Self::turn) for one lost in a panic.
    pub(crate) fn wait_turn(&self) -> std::sync::MutexGuard<'_, ()> {
        self.serial.lock().unwrap_or_else(|lost| {
            self.serial.clear_poison();
            lost.into_inner()
        })
    }
}
/// `switching`, given back when this goes: also when the closing that set it ends in a panic. A
/// flag that stayed set would close the vault to everything and let no later lock begin.
pub(crate) struct Switching<'a>(pub(crate) &'a AtomicBool);
impl Drop for Switching<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
/// How long the end of a session waits for work that still uses the vault, each time it tries.
pub(crate) const REST: std::time::Duration = std::time::Duration::from_secs(3);
/// A turn at `lock` that is waited for until `until` and no longer. `None`: it did not come.
pub(crate) fn turn_by<T>(lock: &Mutex<T>, until: std::time::Instant) -> Option<std::sync::MutexGuard<'_, T>> {
    loop {
        match lock.try_lock() {
            Ok(guard) => return Some(guard),
            Err(std::sync::TryLockError::Poisoned(error)) => return Some(error.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) if std::time::Instant::now() >= until => return None,
            Err(std::sync::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(5)),
        }
    }
}
/// Whether the inbox and the vault of the open session come to rest by `until`, asked in the order
/// of the locks. Nothing is held afterwards. Asked before anything of a session is ended, so that a
/// closing that cannot happen leaves the session as it was.
pub(crate) fn rests(c: &Catalog, state: Option<&crate::AppState>, until: std::time::Instant) -> bool {
    let Some(_inbox) = turn_by(&c.privacy.inbox, until) else { return false };
    state.is_none_or(|state| turn_by(&state.vault, until).is_some())
}
/// What a command is told while a lock is owed.
pub(crate) fn locking() -> ClipError {
    ClipError::new("vault_busy", "This vault is locking. A file is still being written, and it locks as soon as that is done.")
}
pub(crate) fn locked() -> ClipError {
    ClipError::new("vault_locked", "Unlock the vault first.")
}
fn wrong() -> ClipError {
    ClipError::new("wrong_secret", "Could not unlock this vault.")
}
fn busy() -> ClipError {
    ClipError::new("vault_busy", "Wait for the current operation.")
}
pub(crate) fn lock_blocker(kind: &str) -> ClipError {
    busy().detail(json!({"kind":"busy","blockers":[kind]}))
}
/// A lock that is owed: closed for everything that reads the vault, but never called "locked".
#[test]
fn owed_lock_hides_the_vault_and_is_not_called_locked() {
    let tmp = tempfile::tempdir().unwrap();
    let c = Catalog::open(tmp.path()).unwrap();
    let e = c.register(&tmp.path().join("A"), None).unwrap();
    *c.active.lock().unwrap() = Some(e.vault_id.clone());
    c.privacy.locked.store(false, Ordering::Release);
    assert_eq!(c.stand(true).0, "open");
    assert!(c.check(&json!({"vaultId":e.vault_id})).is_ok());
    c.privacy.owed.store(true, Ordering::Release);
    assert!(c.locked());
    let (state, problem) = c.stand(true);
    assert_eq!((state, &problem["code"]), ("unavailable", &json!("vault_busy")));
    assert_eq!(json!(c.check(&json!({"vaultId":e.vault_id})).unwrap_err())["code"], "vault_busy");
    assert_eq!(crate::catalog::session(&c).unwrap()["state"], "unavailable");
    // A closing that runs is "switching", also over a lock: "locked" is said only by the keys' end.
    c.privacy.owed.store(false, Ordering::Release);
    c.switching.store(true, Ordering::Release);
    assert_eq!(c.stand(true).0, "switching");
    c.switching.store(false, Ordering::Release);
    c.privacy.owed.store(true, Ordering::Release);
    c.forget();
    assert!(!c.privacy.owed.load(Ordering::Acquire));
    assert_eq!(c.stand(true).0, "locked");
}
/// A panic while somebody has the turn, or while a closing has set `switching`, must not keep
/// the vault from being locked afterwards.
#[test]
fn a_panic_leaves_the_turn_and_switching_free() {
    let tmp = tempfile::tempdir().unwrap();
    let c = Catalog::open(tmp.path()).unwrap();
    let lost = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _serial = c.privacy.serial.lock().unwrap();
        c.switching.store(true, Ordering::Release);
        let _switching = Switching(&c.switching);
        panic!("a closing failed (wanted by the test)");
    }));
    assert!(lost.is_err() && c.privacy.serial.is_poisoned());
    assert!(!c.switching.load(Ordering::Acquire));
    assert!(c.privacy.turn().is_some());
    assert!(!c.privacy.serial.is_poisoned());
    // Taken means busy, as before.
    let held = c.privacy.turn().unwrap();
    assert!(c.privacy.turn().is_none());
    drop(held);
    drop(c.privacy.wait_turn());
}
#[test]
fn a_turn_is_waited_for_with_an_end() {
    let lock = Mutex::new(1);
    let until = || std::time::Instant::now() + std::time::Duration::from_millis(200);
    assert!(turn_by(&lock, until()).is_some());
    let held = lock.lock().unwrap();
    let started = std::time::Instant::now();
    assert!(turn_by(&lock, until()).is_none());
    assert!(started.elapsed() >= std::time::Duration::from_millis(200));
    drop(held);
    let tmp = tempfile::tempdir().unwrap();
    let c = Catalog::open(tmp.path()).unwrap();
    assert!(rests(&c, None, until()));
    let inbox = c.privacy.inbox.lock().unwrap();
    assert!(!rests(&c, None, until()));
    drop(inbox);
    assert!(c.privacy.inbox.try_lock().is_ok());
}
#[test]
fn lock_offers_wait_or_stop() {
    for kind in ["pdf", "saving"] {
        assert_eq!(serde_json::to_value(lock_blocker(kind)).unwrap()["detail"], json!({"kind":"busy","blockers":[kind]}));
    }
}
fn unsupported() -> ClipError {
    ClipError::new("unsupported", "This vault does not support that action.")
}
/// Why Windows Hello was not turned on while a vault got its passphrase, for the answer of that command.
static HELLO_PROBLEM: Mutex<Option<(String, String)>> = Mutex::new(None);
/// The Windows Hello copy if it was made. If not, the reason is kept for `hello_problem`: Windows
/// Hello is an extra, and setting the passphrase goes on without it.
pub(crate) fn hello_or_note(id: &str, made: Result<Vec<u8>>) -> Option<Vec<u8>> {
    let mut problem = HELLO_PROBLEM.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    match made {
        Ok(blob) => {
            if problem.as_ref().is_some_and(|(vault, _)| vault == id) {
                problem.take();
            }
            Some(blob)
        }
        Err(error) => {
            *problem = Some((id.to_owned(), error.message().to_owned()));
            None
        }
    }
}
/// What the person is told when Windows Hello was asked for and not turned on. Told once.
pub(crate) fn hello_problem(id: &str) -> Option<String> {
    let mut problem = HELLO_PROBLEM.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if problem.as_ref().is_some_and(|(vault, _)| vault == id) {
        return problem.take().map(|(_, message)| message);
    }
    None
}
pub(crate) fn strong(s: &str) -> Result<()> {
    let words: std::collections::HashSet<_> = s.split_whitespace().collect();
    if words.len() < 5 || s.chars().count() < 20 || s.len() > 1024 {
        return Err(ClipError::new(
            "weak_passphrase",
            "Use at least five different random words and 20 characters.",
        ));
    }
    Ok(())
}
impl Catalog {
    /// Closed for everything that reads the vault: locked, being closed, or owed a lock.
    pub fn locked(&self) -> bool {
        self.privacy.locked.load(Ordering::Acquire) || self.switching.load(Ordering::Acquire) || self.privacy.owed.load(Ordering::Acquire)
    }
    /// Why a command is refused while `locked()`.
    pub(crate) fn refusal(&self) -> ClipError {
        if self.privacy.owed.load(Ordering::Acquire) { locking() } else { locked() }
    }
    /// What the window is told about the session: its state and, if there is one, the problem.
    /// "locked" is said only when the keys are gone. A lock that is owed hides the vault as
    /// "unavailable" with the reason; a closing that still runs is "switching".
    pub(crate) fn stand(&self, chosen: bool) -> (&'static str, Value) {
        if self.privacy.owed.load(Ordering::Acquire) {
            ("unavailable", json!(locking()))
        } else if self.switching.load(Ordering::Acquire) {
            ("switching", Value::Null)
        } else if self.privacy.locked.load(Ordering::Acquire) {
            ("locked", Value::Null)
        } else if chosen {
            ("open", Value::Null)
        } else {
            ("none", Value::Null)
        }
    }
    /// The generation the window is told and sends back with every request. It rises when the
    /// session changes and when a protected folder is locked: answers that were on their way
    /// from before are dropped, and the window rebuilds itself.
    pub fn epoch(&self) -> i64 {
        self.session_epoch() + self.privacy.folder_locks.load(Ordering::Acquire)
    }
    /// Which session this is: it changes with a vault lock, unlock or switch, and not when a
    /// protected folder is locked. For work that belongs to the session and goes on through a
    /// folder lock: the lock timers, an owed lock, feed checks, vault jobs, saves from the browser.
    pub fn session_epoch(&self) -> i64 {
        self.generation + self.privacy.generation.load(Ordering::Acquire)
    }
    /// As [`check`](Self::check) without a generation of the window, for work of the session `session`.
    pub(crate) fn check_session(&self, vault: &str, session: i64) -> Result<()> {
        self.check(&json!({"vaultId":vault}))?;
        if self.session_epoch() != session {
            return Err(changed());
        }
        Ok(())
    }
    /// A protected folder was locked: the window gets a higher generation, the session stays.
    pub(crate) fn bump_folders(&self) -> Result<()> {
        self.privacy.folder_locks.fetch_add(1, Ordering::AcqRel);
        self.db
            .lock()
            .map_err(failed)?
            .execute("UPDATE session SET generation=generation+1", [])
            .map_err(failed)?;
        Ok(())
    }
    pub fn pin(&self, id: &str) -> Result<Option<VaultInfo>> {
        let raw: Option<Vec<u8>> = self
            .db
            .lock()
            .map_err(failed)?
            .query_row("SELECT manifest FROM pins WHERE id=?", [id], |r| r.get(0))
            .optional()
            .map_err(failed)?;
        raw.map(|v| VaultInfo::parse(&v).map_err(failed))
            .transpose()
    }
    pub fn protected(&self, e: &Entry) -> bool {
        !matches!(self.pin(&e.vault_id), Ok(None))
    }
    /// The open vault is encrypted, or partly so while a conversion runs: the web pictures of its clips
    /// stay off the disk. A vault that cannot be looked up counts as one.
    pub fn guards_pictures(&self) -> bool {
        self.active().is_some_and(|id| self.entry(&id).map_or(true, |e| {
            !storage::folders_under(&e.path).is_empty() || self.protected(&e) || crate::migration::partial(self, &e).is_some()
        }))
    }
    pub fn entry_locked(&self, e: &Entry) -> bool {
        // Not `locked()`: a lock that is owed is not called locked yet.
        self.protected(e) && (self.active().as_ref() != Some(&e.vault_id) || self.privacy.locked.load(Ordering::Acquire) || self.switching.load(Ordering::Acquire))
    }
    pub fn waiting(&self, e: &Entry) -> i64 {
        self.db
            .lock()
            .ok()
            .and_then(|db| {
                db.query_row(
                    "SELECT count(*) FROM inbox WHERE vault=? AND folder IS NULL AND state='waiting'",
                    [&e.vault_id],
                    |r| r.get(0),
                )
                .ok()
            })
            .unwrap_or_default()
    }
    pub fn entry(&self, id: &str) -> Result<Entry> {
        self.list()?
            .into_iter()
            .find(|e| e.vault_id == id)
            .ok_or_else(changed)
    }
    pub fn service(&self, e: &Entry) -> Result<VaultService> {
        let config = directory(&self.base, &e.vault_id)?.join("config.json");
        let v = VaultService::new(Some(&config)).map_err(failed)?;
        if v.vault_path() != Some(e.path.as_path()) {
            return Err(changed());
        }
        Ok(v)
    }
    pub fn checked(&self, e: &Entry) -> Result<(VaultService, VaultInfo)> {
        let pin = self.pin(&e.vault_id)?.ok_or_else(unsupported)?;
        let v = self.service(e)?;
        let disk = v
            .private_directory("keys")
            .map_err(failed)?
            .manifest()
            .map_err(failed)?;
        pin.check_pin(&disk).map_err(failed)?;
        Ok((v, pin))
    }
    pub fn initialize_with_hello(&self,e:&Entry,phrase:Option<&str>,hello:bool)->Result<Option<Zeroizing<String>>>{
        let v = self.service(e)?;
        if self.protected(e) {
            self.checked(e)?;
            return Ok(None);
        }
        let keys = v.private_directory("keys").map_err(failed)?;
        let mut recovery = None;
        let mut made = None;
        let info = if let Some(phrase) = phrase {
            strong(phrase)?;
            let key = Vault::generate(uuid::Uuid::parse_str(&e.vault_id).map_err(failed)?)
                .map_err(failed)?;
            recovery = Some(v.initialize_encryption(&key, phrase).map_err(failed)?);
            let info = key.info().clone();
            made = Some(key);
            info
        } else {
            let disk = keys.manifest().map_err(failed)?;
            if let Ok(info) = VaultInfo::parse(&disk) {
                info
            } else {
                return Ok(None);
            }
        };
        if info.id().to_string() != e.vault_id {
            return Err(changed());
        }
        self.db
            .lock()
            .map_err(failed)?
            .execute(
                "INSERT INTO pins VALUES(?,?)",
                params![e.vault_id, info.json()],
            )
            .map_err(failed)?;
        // Windows Hello comes last and is an extra: the vault is made with its passphrase and
        // recovery key whatever the prompt of Windows answers.
        if let (true, Some(key)) = (hello, made) {
            if let Some(blob) = hello_or_note(&e.vault_id, crate::migration::hello_blob(&key)) {
                let stored = self.db.lock().map_err(failed).and_then(|db| {
                    db.execute("INSERT OR REPLACE INTO hello VALUES(?,?)", params![e.vault_id, blob]).map_err(failed)
                });
                if stored.is_err() {
                    hello_or_note(&e.vault_id, Err(ClipError::new("storage_failure", "Windows Hello could not be turned on. Nothing was stored; your passphrase works as before.")));
                    crate::hello::forget(&e.vault_id);
                }
            }
        }
        Ok(recovery)
    }
    pub(crate) fn authenticate(&self, e: &Entry, how: &Value) -> Result<Vault> {
        let (service, info) = self.checked(e)?;
        let keys = service.private_directory("keys").map_err(failed)?;
        match how["kind"].as_str() {
            Some("hello") => return crate::migration::hello_unlock(self,e,&info),
            Some("passphrase") => info.unlock_passphrase(
                field(how, "passphrase")?,
                &keys.read("passphrase.age", MAX_WRAP).map_err(failed)?,
            ),
            Some("recovery") => info.unlock_recovery(
                field(how, "recoveryKey")?.trim(),
                &keys.read("recovery.age", MAX_WRAP).map_err(failed)?,
            ),
            _ => return Err(unsupported()),
        }
        .map_err(|_| wrong())
    }
    pub fn forget(&self) {
        crate::migration::forget();
        self.privacy.locked.store(true, Ordering::Release);
        if let Some(id) = &self.active() {
            if let Ok(e) = self.entry(id) {
                // Protected folders lock with their vault, whatever the vault is.
                storage::lock_folders(&e.path);
                if self.protected(&e) {
                    storage::bind(
                        &e.path,
                        &self.base.join("vaults").join(id).join("vault.db"),
                        None,
                    );
                }
            }
        }
        self.privacy.key.lock().unwrap().take();
        self.privacy.pending.lock().unwrap().take();
        self.privacy.folder_recovery.lock().unwrap_or_else(|e|e.into_inner()).clear();
        self.privacy.owed.store(false, Ordering::Release);
    }
    pub(crate) fn bump(&self) -> Result<()> {
        self.db
            .lock()
            .map_err(failed)?
            .execute("UPDATE session SET generation=generation+1", [])
            .map_err(failed)?;
        self.privacy.generation.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
}
pub(crate) fn session(app: &tauri::AppHandle, c: &Catalog, e: &Entry) -> Value {
    let (state, problem) = c.stand(true);
    let v = json!({"state":state,"generation":c.epoch(),"vault":summary(e,c),"next":null,"problem":problem});
    let _ = app.emit("session-changed", &v);
    v
}
fn session_entry(c: &Catalog, id: &str, epoch: i64) -> Result<Entry> {
    if c.switching.load(Ordering::Acquire) || c.session_epoch() != epoch || c.active().as_deref() != Some(id) {
        return Err(changed());
    }
    c.entry(id)
}

#[test]
fn review_stale_unlock() {
    let tmp=tempfile::tempdir().unwrap();
    let c=Catalog::open(tmp.path()).unwrap();
    let a=c.register(&tmp.path().join("A"),None).unwrap();
    let b=c.register(&tmp.path().join("B"),None).unwrap();
    let epoch=c.epoch();
    *c.active.lock().unwrap()=Some(b.vault_id);
    let _serial=c.privacy.serial.lock().unwrap();
    assert!(session_entry(&c,&a.vault_id,epoch).is_err());
    *c.active.lock().unwrap()=Some(a.vault_id.clone());
    c.bump().unwrap();
    assert!(session_entry(&c,&a.vault_id,epoch).is_err());
}

#[cfg(test)]
pub(crate) fn lock(app: &tauri::AppHandle, policy: &str) -> Result<Value> {
    let c = app.state::<Catalog>();
    lock_session(app, policy, c.active().as_deref().ok_or_else(changed)?, c.session_epoch(), None, true, "lock")
}
/// `anyway`: the lock goes on also when the window says that something could not be written. Always
/// so for locks that come by themselves (idle, Win+L, sleep): protecting the vault wins there. A lock
/// the person asked for stays open instead (blocker "unsaved") until they say "close anyway".
fn lock_session(app: &tauri::AppHandle, policy: &str, id: &str, epoch: i64, idle_since: Option<std::time::Instant>, anyway: bool, reason: &str) -> Result<Value> {
    let c = app.state::<Catalog>();
    let _serial = match c.privacy.turn() {
        Some(serial) => serial,
        None => {
            // Somebody has the turn, perhaps a lock, switch or migration the person asked for that
            // waits for the window to finish writing. A lock that comes by itself does not wait
            // behind that: the wait is cut short, that closing does not happen, and the next
            // attempt (a second later) gets the turn and locks.
            if reason == "auto" {
                c.privacy.urgent.store(true, Ordering::Release);
                crate::flush::hurry(app);
            }
            return Err(busy());
        }
    };
    // Whoever has the turn starts with nobody asking for it.
    c.privacy.urgent.store(false, Ordering::Release);
    let e = session_entry(&c, id, epoch)?;
    if !c.protected(&e) {
        return Err(unsupported());
    }
    if c.privacy.locked.load(Ordering::Acquire) || c.switching.load(Ordering::Acquire) {
        return Ok(session(app, &c, &e));
    }
    // A lock is owed: an earlier try told the window, let it write and perhaps ended the session's
    // work already. This try only finishes that.
    let owed = c.privacy.owed.load(Ordering::Acquire);
    // The timer may have changed while a previous attempt was busy.
    if let Some(unlocked) = idle_since.filter(|_| !owed) {
        let prefs = settings(&c, &e, "lock_settings_get", &Value::Null)?;
        let idle = idle_seconds(unlocked, *LAST_ACTIVITY.lock().map_err(failed)?);
        if prefs["lockAfterMinutes"].as_u64().is_none_or(|m| idle < m * 60) {
            return Err(busy());
        }
    }
    let state = match app.state::<AppStateHandle>().clone_state() {
        Ok(state) => Some(state),
        // Its work was ended by an earlier try and it waits in `privacy.parting`, or a closing
        // broke off half way. Either way the lock goes on: what is left is ended and the keys go.
        Err(_) => None,
    };
    if !owed && policy == "ask" && state.as_ref().is_some_and(|state| state.vault.try_lock().is_err()) {
        return Err(lock_blocker("saving"));
    }
    if let Some(pdf) = crate::session::Current::<crate::pdf::PdfJobs>::get(app) {
        while pdf.status().is_some_and(|job| job.running()) {
            match policy {
                "ask" => return Err(lock_blocker("pdf")),
                // This wait is as long as the PDF, and it holds the turn of the session. A lock
                // that comes by itself does not wait behind it: it asks for the turn (`urgent`),
                // this lock gives up, and that one stops the PDF.
                "wait" if c.privacy.urgent.load(Ordering::Acquire) => return Err(lock_blocker("pdf")),
                "wait" => std::thread::sleep(std::time::Duration::from_millis(100)),
                _ => break,
            }
        }
        pdf.stop();
    }
    // Every lock, by hand or by itself (idle, Win+L, sleep), lets the window write its drafts into the
    // open vault as the last thing before it closes: after a refusal ("ask") and after a wait for a
    // PDF, during which the person can still type. The window takes no input from this moment. The
    // wait has an end: a window that is gone holds no lock back, one that is still writing is waited
    // for (see flush.rs), and a lock that comes by itself locks after a few seconds whatever happens.
    // The window is told when this closing ends, with the session changed or not: `closing` lives
    // to the end of this function, and its end unfreezes the window.
    let _closing = if owed {
        None
    } else {
        let closing = crate::flush::closing(app, reason, anyway);
        if closing.held(anyway) {
            return Err(lock_blocker("unsaved"));
        }
        Some(closing)
    };
    if c.switching.swap(true, Ordering::AcqRel) {
        return Err(busy());
    }
    let _switching = Switching(&c.switching);
    // From here every worker sees the vault as closing and stops after the file it is at. No wait
    // below is without an end: this function holds the turn of the session and `switching`, and
    // whoever holds the vault may be stuck for long (a slow disk, a file kept by another program).
    // First, with nothing ended yet: does the vault come to rest? Then the session's work is ended
    // and the keys go (`close_session`), which waits once more, as shortly.
    let rest = rests(&c, state.as_ref(), std::time::Instant::now() + REST);
    drop(state);
    if !(rest && crate::close_session(app, &c, std::time::Instant::now() + REST)) {
        // Given back in this order: `switching` here, then the closing (the window takes input
        // again) and the turn of the session, when this function ends.
        c.switching.store(false, Ordering::Release);
        if rest || owed || reason == "auto" {
            // The session's work is ended and cannot be taken up again, or the lock came by itself
            // (idle, Win+L, sleep) and protecting the vault wins: the lock stays owed.
            owe(app, &c, &e, epoch);
        } else {
            // A lock the person asked for, and nothing was ended: the vault stays open as it was.
            // Workers that saw `switching` and stopped are started again where that is this
            // function's to do; a migration that paused says so itself and can be resumed.
            crate::inbox::resume(app.clone());
            session(app, &c, &e);
        }
        return Err(lock_blocker("saving"));
    }
    let bumped = c.bump();
    c.privacy.listener.start(app.state::<crate::BridgeFallback>().0.clone());
    c.switching.store(false, Ordering::Release);
    bumped?;
    Ok(session(app,&c,&e))
}

/// A lock that could not finish because somebody still uses the vault, and that must not be
/// dropped: one that came by itself, or one whose session is already half closed. From now on
/// - the vault counts as closed for every command, worker and agent (`Catalog::locked`), so
///   nothing of it is read or shown any more;
/// - the window is told "unavailable" with the reason (`locking`), which takes the vault off the
///   screen. It is not told "locked": the keys are still in memory, and it says so honestly;
/// - a thread of its own tries again every second, with no further event needed, until the lock
///   happens. Between tries nothing is held: not the turn of the session, not `switching`.
/// The window is told again on every try that fails, in case it missed the first word.
pub(crate) fn owe(app: &tauri::AppHandle, c: &Catalog, e: &Entry, epoch: i64) {
    let first = !c.privacy.owed.swap(true, Ordering::AcqRel);
    session(app, c, e);
    if !first {
        return;
    }
    let (app, id) = (app.clone(), e.vault_id.clone());
    std::thread::spawn(move || {
        let c = app.state::<Catalog>();
        // `forget` ends this: the keys are gone, whoever closed the session.
        while c.privacy.owed.load(Ordering::Acquire) {
            std::thread::sleep(std::time::Duration::from_secs(1));
            if c.privacy.owed.load(Ordering::Acquire) {
                let _ = lock_session(&app, "stop", &id, epoch, None, true, "auto");
            }
        }
    });
}

fn note_problems(vault: &VaultService, root: &std::path::Path) -> Result<Vec<Value>> {
    Ok(vault.scan().map_err(failed)?.issues.into_iter().filter_map(|issue| {
        use clipperfeed_core::ScanIssueKind;
        let code = match issue.kind {
            ScanIssueKind::ReadFailed if issue.reason == "Unknown origin" => "unknown_origin",
            ScanIssueKind::ReadFailed => "unreadable",
            ScanIssueKind::FrontmatterParseFailed => "frontmatter",
            _ => return None,
        };
        let relative = issue.path.strip_prefix(root).ok()?;
        Some(json!({"path":relative.to_str()?,"code":code}))
    }).collect())
}

#[test]
fn read_clip_survives_unrelated_note_failures() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vault");
    std::fs::create_dir(&root).unwrap();
    let config = dir.path().join("config.json");
    let mut vault = VaultService::new(Some(&config)).unwrap();
    vault.choose_vault(&root, Some(&config)).unwrap();
    std::fs::write(root.join("report.md"), "---\nid: report\n---\n# Report\n").unwrap();
    std::fs::write(root.join("notepad.md"), [0xff, 0xfe, b'A', 0]).unwrap();
    std::fs::write(root.join("template.md"), "---\ntags: [broken\n---\n").unwrap();
    assert_eq!(crate::services::read_clip(&vault, "report").unwrap().markdown, "# Report\n");
    let problems = note_problems(&vault, vault.vault_path().unwrap()).unwrap();
    assert_eq!(problems.len(), 2);
    assert!(problems.contains(&json!({"path":"notepad.md","code":"unreadable"})));
    assert!(problems.contains(&json!({"path":"template.md","code":"frontmatter"})));
}

pub(crate) fn run(app: &tauri::AppHandle, cmd: &str, r: Value) -> Result<Value> {
    let c = app.state::<Catalog>();
    if cmd == "passphrase_check" {
        let s = r["passphrase"].as_str().unwrap_or("");
        let ok = strong(s).is_ok();
        return Ok(
            json!({"ok":ok,"strength":if ok{4}else{s.split_whitespace().count().min(3)},"hint":if ok{None}else{Some("Use at least five different random words and 20 characters.")}}),
        );
    }
    // The session, not the window's generation: a folder lock in between changes neither the
    // vault that is asked about nor whether its lock may go on.
    let epoch = c.session_epoch();
    let id = field(&r, "vaultId")?;
    let e = c.entry(id)?;
    if cmd == "encryption_status" {
        let mut status=crate::migration::status(&c,&e)?;
        let problems = if c.active().as_ref() == Some(&e.vault_id) && !c.entry_locked(&e) {
            let vault = c.service(&e)?;
            note_problems(&vault, &e.path)?
        } else { Vec::new() };
        status["problems"]=json!(problems);
        return Ok(status);
    }
    if cmd == "recovery_key_confirm" {
        if crate::migration::confirm(app,&c,&e,&r)? {return Ok(Value::Null)}
        let _serial = c.privacy.turn().ok_or_else(busy)?;
        let e = c.entry(id)?;
        let mut pending = c.privacy.pending.lock().map_err(failed)?;
        let (service, info) = c.checked(&e)?;
        let keys = service.private_directory("keys").map_err(failed)?;
        let wrap = match pending.as_ref() {
            Some((v, b)) if v == id => b.clone(),
            _ => keys.read("recovery.age", MAX_WRAP).map_err(failed)?,
        };
        info.unlock_recovery(field(&r, "recoveryKey")?.trim(), &wrap)
            .map_err(|_| wrong())?;
        if pending.as_ref().is_some_and(|(v, _)| v == id) {
            keys.replace_wrap(&crate::migration::db_for(&c, &e)?, "recovery.age", &wrap).map_err(failed)?;
            pending.take();
        }
        return Ok(Value::Null);
    }
    if c.active().as_deref() != Some(id)
        || r.get("generation")
            .is_some_and(|g| g.as_i64() != Some(c.epoch()))
    {
        return Err(changed());
    }
    if cmd == "vault_lock" {
        return lock_session(app, r["whenBusy"].as_str().unwrap_or("ask"), id, epoch, None, r["unsaved"] == "close", "lock");
    }
    if cmd == "vault_unlock" {
        let _serial = c.privacy.turn().ok_or_else(busy)?;
        let e = session_entry(&c,id,epoch)?;
        return unlock_session(app, &c, &e, &r["with"]);
    }
    c.check(&r)?;
    if cmd.starts_with("waiting_") {
        return crate::inbox::command(app, &e, cmd, &r);
    }
    // The lock timers are read and written in a few milliseconds: a second call waits its turn
    // instead of failing, so two quick changes in Settings both count. Whoever waited through a
    // lock or a switch is told by the session check below.
    let _serial = if cmd.starts_with("lock_settings") {
        c.privacy.wait_turn()
    } else {
        c.privacy.turn().ok_or_else(busy)?
    };
    let e = session_entry(&c,id,epoch)?;
    c.check(&r)?;
    if !c.protected(&e) {
        return Err(unsupported());
    }
    if cmd.starts_with("lock_settings"){return settings(&c,&e,cmd,&r)}
    if cmd == "recovery_key_cancel" {
        c.privacy.pending.lock().map_err(failed)?.take();
        return Ok(Value::Null);
    }
    if cmd == "device_unlock_set" {
        set_device_unlock(&c, &e, &r, || c.check(&r))?;
        let _ = app.emit("vaults-changed", json!({"vaults":crate::catalog::summaries(&c)?}));
        return settings(&c, &e, "lock_settings_get", &r);
    }
    let key = c.authenticate(&e, &r["current"])?;
    c.check(&r)?;
    if cmd == "passphrase_change" {
        change_passphrase(&c, &e, &key, &r)
    } else {
        let (text, wrap) = key.wrap_recovery().map_err(failed)?;
        *c.privacy.pending.lock().map_err(failed)? = Some((id.to_owned(), wrap));
        Ok(json!({"recoveryKey":text.as_str()}))
    }
}
/// A new passphrase for the key `key`, which the caller opened with the current secret. The copy
/// for "never on this computer" goes first: whoever changes the passphrase decides again who may
/// open the vault without it.
pub(crate) fn change_passphrase(c: &Catalog, e: &Entry, key: &Vault, r: &Value) -> Result<Value> {
    let phrase = field(r, "next")?;
    strong(phrase)?;
    let wrap = key.wrap_passphrase(phrase).map_err(failed)?;
    crate::device::remove(c, &e.vault_id)?;
    c.checked(e)?
        .0
        .private_directory("keys")
        .map_err(failed)?
        .replace_wrap(&crate::migration::db_for(c, e)?, "passphrase.age", &wrap)
        .map_err(failed)?;
    Ok(Value::Null)
}
/// "Never on this computer", on or off. On needs the passphrase itself: Windows Hello, a recovery
/// key or the copy are not enough (`wrong_secret`). Off needs nothing and removes the copy.
/// `still`: asked after the passphrase was checked (that takes a moment) and before anything is kept.
pub(crate) fn set_device_unlock(c: &Catalog, e: &Entry, r: &Value, still: impl FnOnce() -> Result<()>) -> Result<()> {
    if !r["enabled"].as_bool().ok_or_else(unsupported)? {
        return crate::device::remove(c, &e.vault_id);
    }
    if r["current"]["kind"] != "passphrase" || r["current"]["passphrase"].as_str().is_none() {
        return Err(wrong());
    }
    let key = c.authenticate(e, &r["current"])?;
    still()?;
    crate::device::enable(c, e, &key)
}
/// Opens the session of the active vault `e`, which is locked. The caller has the turn of the
/// session. `with` is how: a passphrase, a recovery key, Windows Hello, or `{"kind":"device"}` for
/// the copy of "never on this computer" (`unsupported` when that is off or cannot be read; it is
/// accepted here only, never as a proof for a change of secrets).
fn unlock_session(app: &tauri::AppHandle, c: &Catalog, e: &Entry, with: &Value) -> Result<Value> {
    // Not while a lock is owed: that session is still open and about to close.
    if c.privacy.owed.load(Ordering::Acquire) || !c.locked() {
        return Ok(session(app, c, e));
    }
    #[cfg(windows)]
    SESSION_STOP.store(false, Ordering::Release);
    let key = Arc::new(if with["kind"] == "device" { crate::device::open(c, e)? } else { c.authenticate(e, with)? });
    if c.switching.load(Ordering::Acquire) {
        return Err(changed());
    }
    let dir = directory(&c.base, &e.vault_id)?;
    let db = dir.join("vault.db");
    c.bump()?;
    storage::bind(&e.path, &db, Some(key.clone()));
    match crate::migration::unlock(c,e,&key) {
        Err(error)=>{c.forget(); return Err(error)}
        Ok(true)=>{c.forget();crate::restart_after_migration(app);return Ok(session(app,c,e))}
        Ok(false)=>{}
    }
    if let Err(error) = crate::activate(app, &c.base, &dir, db, dir.join("config.json")) {
        c.forget();
        return Err(failed(error));
    }
    *c.privacy.key.lock().map_err(failed)? = Some(key);
    c.privacy.locked.store(false, Ordering::Release);
    crate::inbox::resume(app.clone());
    let state = app
        .state::<AppStateHandle>()
        .clone_state()
        .map_err(failed)?;
    std::thread::spawn(move || {
        if let Ok(vault) = state.vault.lock() {
            let _ = state.library.rows(&vault);
        }
    });
    // A failed resume must not leave an open session without its lock monitor.
    if let Err(error) = crate::migration::resume(app, c, e) {
        owe(app, c, e, c.epoch());
        return Err(error);
    }
    monitor(app.clone());
    Ok(session(app, c, e))
}
/// "Never on this computer": the hub opens the active vault by itself with the copy this Windows
/// account can read, so the session is "open" with no lock screen. Asked when the app starts and
/// when a vault is chosen, once each, by a caller that has the turn of the session (or, at the
/// start, runs before anybody else can ask for it). Whatever fails, the vault stays locked as it
/// would be without the copy, and the passphrase opens it.
pub(crate) fn open_by_itself(app: &tauri::AppHandle, c: &Catalog) -> bool {
    let Some(e) = c.active().and_then(|id| c.entry(&id).ok()) else { return false };
    if !c.privacy.locked.load(Ordering::Acquire) || c.switching.load(Ordering::Acquire) || !crate::device::enabled(c, &e.vault_id) {
        return false;
    }
    unlock_session(app, c, &e, &json!({"kind":"device"})).is_ok() && !c.locked()
}
pub(crate) fn settings(c:&Catalog,e:&Entry,cmd:&str,r:&Value)->Result<Value>{
    let db=storage::open(&directory(&c.base, &e.vault_id)?.join("vault.db")).map_err(failed)?;
    let mut settings=preferences(&db,cmd,r)?;
    settings["helloAvailable"]=json!(crate::hello::check());
    settings["hello"]=json!(crate::migration::hello_enabled(c,&e.vault_id));
    settings["deviceUnlock"]=json!(crate::device::enabled(c,&e.vault_id));
    Ok(settings)
}
/// The lock choice of a vault that has none saved: it asks for unlocking only when the app starts.
/// No idle timer and no lock with Windows. A choice that was saved stays exactly as it was saved,
/// and it holds both values, so a vault whose person once changed either one keeps the other too.
fn lock_defaults() -> Value {
    json!({"lockAfterMinutes":null,"lockWithWindows":false,"hello":false,"helloAvailable":false})
}
fn preferences(db: &rusqlite::Connection, cmd: &str, r: &Value) -> Result<Value> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS secure_settings(id TEXT PRIMARY KEY,data TEXT)")
        .map_err(failed)?;
    let mut value=load(db,"lock")?.unwrap_or_else(lock_defaults);
    if cmd == "lock_settings_get" {
        return Ok(value);
    }
    let name = if cmd == "lock_settings_set" {
        let change = &r["change"];
        if let Some(v) = change.get("lockAfterMinutes") {
            if !v.is_null() && !matches!(v.as_u64(), Some(5 | 15 | 60)) {
                return Err(unsupported());
            }
            value["lockAfterMinutes"] = v.clone()
        }
        if let Some(b) = change.get("lockWithWindows") {
            value["lockWithWindows"] = json!(b.as_bool().ok_or_else(unsupported)?)
        }
        "lock".to_string()
    } else {
        return Err(unsupported());
    };
    db.execute(
        "INSERT OR REPLACE INTO secure_settings VALUES(?,?)",
        [name, value.to_string()],
    )
    .map_err(failed)?;
    Ok(value)
}
fn load(db: &rusqlite::Connection, id: &str) -> Result<Option<Value>> {
    let raw: Option<String> = db
        .query_row("SELECT data FROM secure_settings WHERE id=?", [id], |row| {
            row.get(0)
        })
        .optional()
        .map_err(failed)?;
    raw.map(|v| serde_json::from_str(&v).map_err(failed))
        .transpose()
}
macro_rules! commands{($($name:ident),*)=>{$(
#[tauri::command]
pub(crate) async fn $name(app:tauri::AppHandle,request:Value)->Result<Value>{
 tauri::async_runtime::spawn_blocking(move||run(&app,stringify!($name),request)).await.map_err(failed)?
}
)*}}
commands!(
    vault_lock,
    vault_unlock,
    passphrase_check,
    passphrase_change,
    recovery_key_new,
    recovery_key_confirm,
    recovery_key_cancel,
    lock_settings_get,
    lock_settings_set,
    device_unlock_set,
    waiting_clips,
    waiting_clip_get,
    waiting_clip_accept,
    waiting_clip_discard,
    encryption_status
);

#[cfg(windows)]
static SESSION_STOP: AtomicBool = AtomicBool::new(false);
/// For the tests that drive a whole app: Windows says that the screen was locked.
#[cfg(all(test, windows))]
pub(crate) fn test_windows_lock() {
    SESSION_STOP.store(true, Ordering::Release);
}
#[cfg(windows)]
static ENDING: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

pub fn watch_session(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    use tauri::Listener;
    window.app_handle().listen("window-activity", |_| {
        if let Ok(mut last) = LAST_ACTIVITY.lock() {
            *last = Some(std::time::Instant::now());
        }
    });
    #[cfg(windows)]
    watch_windows_session(window)?;
    Ok(())
}

#[cfg(windows)]
fn watch_windows_session(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    type Proc = unsafe extern "system" fn(isize, u32, usize, isize, usize, usize) -> isize;
    #[link(name = "wtsapi32")]
    extern "system" {
        fn WTSRegisterSessionNotification(hwnd: isize, flags: u32) -> i32;
        fn WTSUnRegisterSessionNotification(hwnd: isize) -> i32;
    }
    #[link(name = "comctl32")]
    extern "system" {
        fn SetWindowSubclass(hwnd: isize, callback: Proc, id: usize, data: usize) -> i32;
        fn DefSubclassProc(hwnd: isize, msg: u32, w: usize, l: isize) -> isize;
    }
    unsafe extern "system" fn message(
        hwnd: isize,
        msg: u32,
        w: usize,
        l: isize,
        _: usize,
        _: usize,
    ) -> isize {
        // WM_WTSSESSION_CHANGE / WTS_SESSION_LOCK and WM_POWERBROADCAST / PBT_APMSUSPEND.
        if matches!((msg, w), (0x02b1, 7) | (0x0218, 4)) {
            SESSION_STOP.store(true, Ordering::Release);
        }
        // WM_QUERYENDSESSION: Windows shuts down, signs out or an installer closes the app. This
        // thread must not wait, so the window is only told to write what is unsaved.
        if msg == 0x0011 {
            if let Some(app) = ENDING.get() {
                crate::flush::hint(app);
            }
        }
        if msg == 0x0082 {
            unsafe {
                WTSUnRegisterSessionNotification(hwnd);
            }
        }
        unsafe { DefSubclassProc(hwnd, msg, w, l) }
    }
    let _ = ENDING.set(window.app_handle().clone());
    let hwnd = window.hwnd()?.0 as isize;
    // On the UI thread, with a static callback. Desktop polling also covers registration failure.
    unsafe {
        if SetWindowSubclass(hwnd, message, 1, 0) != 0 {
            WTSRegisterSessionNotification(hwnd, 0);
        }
    }
    Ok(())
}

static LAST_ACTIVITY: Mutex<Option<std::time::Instant>> = Mutex::new(None);

fn idle_seconds(unlocked: std::time::Instant, last: Option<std::time::Instant>) -> u64 {
    last.unwrap_or(unlocked).max(unlocked).elapsed().as_secs()
}

#[test]
fn input_outside_clipperfeed_does_not_extend_unlock() {
    let now = std::time::Instant::now();
    let earlier = now - std::time::Duration::from_secs(300);
    assert!(idle_seconds(earlier, None) >= 300);
    assert!(idle_seconds(earlier, Some(now)) < 5);
    assert!(idle_seconds(now, Some(earlier)) < 5);
}

fn monitor(app: tauri::AppHandle) {
    #[cfg(windows)]
    #[link(name = "user32")]
    extern "system" {
        fn OpenInputDesktop(flags: u32, inherit: i32, access: u32) -> isize;
        fn CloseDesktop(desktop: isize) -> i32;
    }
    let epoch=app.state::<Catalog>().session_epoch();
    let Some(id) = app.state::<Catalog>().active() else { return };
    let unlocked = std::time::Instant::now();
    std::thread::spawn(move || {
        let c = app.state::<Catalog>();
        let Ok(dir) = directory(&c.base,&id) else { return };
        let mut pending = false;
        // Until the saved choice is read (in the first round below), nothing locks by itself.
        let mut settings = lock_defaults();
        let mut tick = 0;
        let mut alerted = false;
        // Not `c.locked()`: a closing that is refused sets `switching` for a moment, and that must
        // not end the watch over a session that stays open. An owed lock has its own thread.
        while !c.privacy.locked.load(Ordering::Acquire) && !c.privacy.owed.load(Ordering::Acquire) && c.session_epoch()==epoch {
            if tick % 5 == 0 {
                if let Ok(db) = storage::open(&dir.join("vault.db")) {
                    if let Ok(v) = preferences(&db, "lock_settings_get", &Value::Null) {
                        settings = v
                    }
                }
            }
            tick += 1;
            let idle = idle_seconds(unlocked, LAST_ACTIVITY.lock().ok().and_then(|last| *last));
            // A secure desktop is inaccessible to the interactive user. Treat it as locked.
            #[cfg(windows)]
            let secure = unsafe {
                let desk = OpenInputDesktop(0, 0, 0x0100);
                if desk != 0 {
                    CloseDesktop(desk);
                }
                desk == 0
            };
            #[cfg(windows)]
            let resumed = SESSION_STOP.swap(false, Ordering::AcqRel);
            let remaining = settings["lockAfterMinutes"]
                .as_u64()
                .map(|m| (60 * m).saturating_sub(idle))
                .unwrap_or(u64::MAX);
            if remaining <= 10 && !alerted {
                let _ = app.emit("lock-soon", json!({"vaultId":c.active(),"seconds":remaining}));
            }
            alerted = remaining <= 10;
            #[cfg(not(windows))]
            let windows = false;
            #[cfg(windows)]
            let windows = (secure || resumed) && settings["lockWithWindows"] == true;
            let idle_since = (!windows && !pending).then_some(unlocked);
            if monitor_due(&mut pending, windows, remaining == 0, || lock_session(&app, "stop", &id, epoch, idle_since, true, "auto")) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    });
}

fn monitor_due(pending: &mut bool, windows: bool, idle: bool, attempt: impl FnOnce() -> Result<Value>) -> bool {
    if *pending || windows {
        automatic_lock(pending, windows, attempt)
    } else {
        idle && attempt().is_ok()
    }
}

#[test]
fn last_round_timer_retry() {
    let mut pending = false;
    assert!(!monitor_due(&mut pending, false, true, || Err(busy())));
    assert!(!monitor_due(&mut pending, false, false, || panic!("idle cancelled")));
    assert!(!monitor_due(&mut pending, true, false, || Err(busy())));
    assert!(monitor_due(&mut pending, false, false, || Ok(Value::Null)));
}

fn automatic_lock(pending: &mut bool, due: bool, attempt: impl FnOnce() -> Result<Value>) -> bool {
    *pending |= due;
    *pending && attempt().is_ok()
}

#[test]
fn review_busy_lock() {
    let mut pending = false;
    assert!(!automatic_lock(&mut pending, false, || panic!("early lock")));
    assert!(!automatic_lock(&mut pending, true, || Err(busy())));
    assert!(automatic_lock(&mut pending, false, || Ok(Value::Null)));
}

/// A vault without a saved choice locks neither when idle nor with Windows. A saved choice stays,
/// also one that is the same as the earlier defaults (15 minutes, with Windows).
#[test]
fn a_vault_without_a_saved_lock_choice_asks_only_at_the_start() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    let fresh = preferences(&db, "lock_settings_get", &Value::Null).unwrap();
    assert_eq!((&fresh["lockAfterMinutes"], &fresh["lockWithWindows"]), (&Value::Null, &json!(false)));
    // Reading saves nothing: the vault still has no choice of its own.
    assert!(load(&db, "lock").unwrap().is_none());
    // One change saves both values, the other as it was shown.
    let one = preferences(&db, "lock_settings_set", &json!({"change":{"lockAfterMinutes":5}})).unwrap();
    assert_eq!((&one["lockAfterMinutes"], &one["lockWithWindows"]), (&json!(5), &json!(false)));
    // What a person saved under the earlier defaults is kept as it is.
    db.execute("INSERT OR REPLACE INTO secure_settings VALUES('lock',?)", [json!({"lockAfterMinutes":15,"lockWithWindows":true,"hello":false,"helloAvailable":false}).to_string()]).unwrap();
    let kept = preferences(&db, "lock_settings_get", &Value::Null).unwrap();
    assert_eq!((&kept["lockAfterMinutes"], &kept["lockWithWindows"]), (&json!(15), &json!(true)));
    let never = preferences(&db, "lock_settings_set", &json!({"change":{"lockAfterMinutes":null}})).unwrap();
    assert_eq!((&never["lockAfterMinutes"], &never["lockWithWindows"]), (&Value::Null, &json!(true)));
}
