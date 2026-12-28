//! Local durable state spans the restart needed to close every SQLite user.
use crate::{
    catalog::{changed, directory, failed, field, Catalog, Entry},
    privacy,
    services::ClipError,
};
use clipperfeed_core::{
    migrate::{self, Run},
    storage,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, TryLockError,
    },
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager};
use vault_crypto::{Vault, VaultInfo};
use zeroize::Zeroizing;
type Result<T> = std::result::Result<T, ClipError>;
#[path = "folder_job.rs"]
pub(crate) mod folder_job;
static RUNNING: AtomicBool = AtomicBool::new(false);
/// A job is changing the files of a vault right now (encrypt, decrypt, new key, plain export).
pub(crate) fn running() -> bool {
    RUNNING.load(Ordering::Acquire) || folder_job::running()
}
static PAUSE: AtomicBool = AtomicBool::new(false);
static CONTROL: Mutex<()> = Mutex::new(());
static RECOVERY: Mutex<Option<(String, Zeroizing<String>)>> = Mutex::new(None);
pub fn changing_keys(c: &Catalog, e: &Entry) -> Result<bool> {
    if !directory(&c.base, &e.vault_id)?
            .join("migration.db")
            .exists()
    {
        return Ok(false);
    }
    Ok(matches!(
        stage(&db_for(c, e)?)?.as_str(),
        "install" | "reverse" | "plain"
    ))
}
pub fn forget() {
    folder_job::forget();
    if let Ok(mut pending) = RECOVERY.lock() {
        pending.take();
    }
}
fn busy() -> ClipError {
    ClipError::new("vault_busy", "Finish the current conversion first.")
}
/// How long a command or the running job waits for work that is over in a moment: reading the vault
/// after an unlock, a refresh, a clip that arrives. Only then does it answer busy.
const WAIT: Duration = Duration::from_secs(3);
/// Never on the window's main thread: every caller is a blocking task or a thread of its own.
///
/// The order of the locks is `CONTROL`, `privacy.serial`, `privacy.inbox`, `vault`. Filing a clip
/// that waits holds the inbox while it writes into the vault, and so does the end of a session.
/// Whoever holds the vault and needs the inbox lets go of the vault first.
fn turn<T>(lock: &Mutex<T>, until: Instant) -> Result<MutexGuard<'_, T>> {
    loop {
        match lock.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(TryLockError::Poisoned(error)) => return Err(failed(error)),
            Err(TryLockError::WouldBlock) if Instant::now() >= until => return Err(busy()),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}
/// How long a job that starts waits for the vault. Longer than [`WAIT`]: after an unlock the
/// library is read first, and on a large vault that takes a while. The job's thread holds
/// nothing while it waits.
#[cfg(not(test))]
const START: Duration = Duration::from_secs(60);
/// Short for the tests, which hold the vault past it.
#[cfg(test)]
const START: Duration = Duration::from_secs(5);
/// Yield between batches. Scans and files already in flight can take longer than a turn.
const SLICE: Duration = Duration::from_secs(1);
const GAP: Duration = Duration::from_millis(40);
/// A turn at a lock that guards nothing but the turn itself (`CONTROL`, `privacy.serial`). One
/// that its holder lost in a panic is free: nothing can be half done behind it.
fn turn_only(lock: &Mutex<()>, until: Instant) -> Result<MutexGuard<'_, ()>> {
    privacy::turn_by(lock, until).inspect(|_| lock.clear_poison()).ok_or_else(busy)
}
/// The vault did not come free for a job that starts.
fn in_use() -> ClipError {
    busy().detail(json!({"kind":"busy","blockers":["saving"]}))
}
/// The vault, for a job that starts or is resumed. The wait has an end: somebody may hold the
/// vault for long (a slow disk, a file kept by another program), and a job that waited without an
/// end could not be paused, resumed or seen. It also ends at once when the session closes
/// (`gone`). The job then pauses and says that the vault is in use; Resume asks again.
fn first_turn<'a, V>(vault: &'a Mutex<V>, until: Instant, gone: impl Fn() -> bool) -> Result<MutexGuard<'a, V>> {
    loop {
        match vault.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(TryLockError::Poisoned(error)) => return Err(failed(error)),
            Err(TryLockError::WouldBlock) if gone() || Instant::now() >= until => return Err(in_use()),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}
/// The inbox and the vault, both at rest, in the order above. `until` is the one deadline of the
/// whole command: what the turns before this one used up is not given again.
fn at_rest<'a, V>(c: &'a Catalog, vault: &'a Mutex<V>, until: Instant) -> Result<(MutexGuard<'a, ()>, MutexGuard<'a, V>)> {
    let inbox = turn(&c.privacy.inbox, until)?;
    Ok((inbox, turn(vault, until)?))
}
/// The turns at the end of a decryption, when every file is done: the turn of the session
/// (`privacy.serial`), the window's last write (`write`), then the vault again. `current` says
/// whether this is still the session the job was started in.
///
/// Each turn has an end, `wait` long. The vault's turn is counted from the window's answer: the
/// window may take long to write, and whoever holds the vault after that is a stranger to this
/// job. When a turn does not come the caller gets "busy" and holds nothing: the turn of the
/// session is given back, so a lock that comes by itself is not kept out, and what `write` gave
/// (the closing the window was told of) is dropped, so the window takes input again.
/// Never called with the vault's mutex held: the window writes into the vault while this waits.
fn last_turns<'a, V, W>(
    serial: &'a Mutex<()>,
    vault: &'a Mutex<V>,
    wait: Duration,
    current: impl Fn() -> Result<()>,
    write: impl FnOnce() -> Result<W>,
) -> Result<(MutexGuard<'a, ()>, W, MutexGuard<'a, V>)> {
    let serial = turn_only(serial, Instant::now() + wait)?;
    current()?;
    let written = write()?;
    let vault = turn(vault, Instant::now() + wait)?;
    current()?;
    Ok((serial, written, vault))
}
/// The window holds work that is not in the vault. Nothing that cannot be taken back happens then.
fn unsaved() -> ClipError {
    ClipError::new("vault_busy", "Some changes could not be saved. Save or discard them, then try again.")
        .detail(json!({"kind":"busy","blockers":["unsaved"]}))
}
/// What the window said to the last question before a restart. Work that could not be written, or
/// that was still being written when the wait ended, stops the step. A window that is gone holds
/// nothing.
fn written(answer: crate::flush::Answer) -> Result<()> {
    if crate::flush::held(answer, false) {
        return Err(unsaved());
    }
    Ok(())
}
/// Before a stage that cannot be taken back and the restart that follows it, the window writes what
/// it holds, and the step stops here when it could not: the migration stays where it was and the
/// same step can be asked for again. The window takes no input while the answer lives; when it is
/// dropped the window is told that nothing closed. Before the restart itself, `keep` it.
/// Never with the vault's mutex held: the window writes into the vault while this waits.
fn last_write(app: &tauri::AppHandle) -> Result<crate::flush::Closing> {
    let closing = crate::flush::closing(app, "restart", false);
    written(closing.answer)?;
    Ok(closing)
}
/// Why a job stopped, for the person: unwritten work in the window, or the folder.
fn paused_by(error: &ClipError) -> Value {
    let said = json!(error);
    if said["detail"]["files"].is_array() {
        said
    } else if said["detail"]["blockers"] == json!(["unsaved"]) {
        json!({"code":"vault_busy","message":"Some changes could not be saved. Save or discard them, then resume.","detail":said["detail"]})
    } else if said["detail"]["blockers"] == json!(["saving"]) {
        // The job could not begin (`first_turn`): other work holds the vault.
        json!({"code":"vault_busy","message":"The vault is in use by other work. Nothing is lost: resume when that is done.","detail":said["detail"]})
    } else if said["code"] == "vault_busy" {
        // A turn at the end did not come (`last_turns`). Nothing is wrong with the folder.
        json!({"code":"vault_busy","message":"The vault was in use at the last step. Every file is done: resume to finish."})
    } else {
        json!({"code":"storage_failure","message":"Check the folder and resume."})
    }
}
/// A job says that it is done or paused a moment before its thread ends (`launch`). One that still
/// works is refused at once.
fn ended(db: &Connection, running: &AtomicBool, until: Instant) -> Result<()> {
    while running.load(Ordering::Acquire) {
        if value(db, "job")?["phase"] == "running" || Instant::now() >= until {
            return Err(busy());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}
/// The files that stop the work, by name, with what is wrong and what to do. `after` is the way
/// on: "check again", "try again" or "resume".
fn stopped(p: &migrate::Plan, encrypted: bool, after: &str) -> Option<ClipError> {
    // A file that stays encrypted or is written anew elsewhere need not be writable.
    let found: Vec<_> = p.blocked().into_iter().filter(|(_, why)| !(encrypted && *why == "read_only")).collect();
    let (_, why) = *found.first()?;
    let same: Vec<&str> = found.iter().filter(|f| f.1 == why).map(|f| f.0).collect();
    let more = same.len().saturating_sub(3);
    let mut names = same[..same.len() - more].join(", ");
    if more > 0 {
        names += &format!(" and {more} more");
    }
    let be = if same.len() == 1 { "is" } else { "are" };
    let (wrong, to_do) = match why {
        "in_use" => (format!("{be} in use by another program"), "Close that program"),
        "read_only" => (format!("{be} read-only"), "Allow changes in the file’s properties"),
        "unfinished" => (format!("{be} left over from a save that did not finish"), "Save that clip again or move the leftover out of the vault"),
        "misplaced" => (format!("{be} encrypted and in ClipCatcher’s own folder, where no note belongs"), "Move it out of that folder"),
        _ => ("cannot be read".into(), "Check that it opens, or move it out of the clips folder"),
    };
    let files: Vec<Value> = found.iter().map(|(path, why)| json!({"path":path,"reason":why})).collect();
    Some(ClipError::new("conflict", format!("{names} {wrong}. {to_do}, then {after}."))
        .detail(json!({"kind":"files","files":files[..files.len().min(5)],"more":files.len().saturating_sub(5)})))
}
/// A scan that lets the work go on, or the reason by name.
fn clear(p: migrate::Plan, encrypted: bool, after: &str) -> Result<migrate::Plan> {
    if let Some(error) = stopped(&p, encrypted, after) {
        return Err(error);
    }
    if p.issues.iter().any(|s| matches!(*s, "open_recovery_records" | "scan_problems")) {
        return Err(conflict());
    }
    Ok(p)
}
fn conflict() -> ClipError {
    ClipError::new("conflict", "Check the vault and confirm the recovery key.")
}
fn unsupported() -> ClipError {
    ClipError::new("unsupported", "Use your passphrase on this computer.")
}
pub(crate) fn db_for(c: &Catalog, e: &Entry) -> Result<Connection> {
    let db =
        migrate::journal(&directory(&c.base, &e.vault_id)?.join("migration.db")).map_err(failed)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS own_keys(path TEXT PRIMARY KEY); CREATE TABLE IF NOT EXISTS migration(id INTEGER PRIMARY KEY, job TEXT, result TEXT, folder TEXT, stage TEXT DEFAULT 'idle',manifest BLOB, pass BLOB,recovery BLOB, prior BLOB,carry BLOB,hello BLOB);
 INSERT OR IGNORE INTO migration(id) VALUES(1);").map_err(failed)?;
    Ok(db)
}
fn stage(db: &Connection) -> Result<String> {
    db.query_row("SELECT stage FROM migration", [], |r| r.get(0))
        .map_err(failed)
}
fn value(db: &Connection, column: &str) -> Result<Value> {
    let text: Option<String> = db
        .query_row(&format!("SELECT {column} FROM migration"), [], |r| r.get(0))
        .map_err(failed)?;
    serde_json::from_str(text.as_deref().unwrap_or("null")).map_err(failed)
}
fn save(db: &Connection, job: &Value) -> Result<()> {
    db.execute("UPDATE migration SET job=?", [job.to_string()])
        .map_err(failed)?;
    Ok(())
}
fn credentials(db: &Connection) -> Result<(VaultInfo, Vec<u8>, Vec<u8>)> {
    let (info, p, r): (Vec<u8>, _, _) = db
        .query_row("SELECT manifest,pass,recovery FROM migration", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(failed)?;
    Ok((VaultInfo::parse(&info).map_err(failed)?, p, r))
}
fn proof(k: &Vault, opened: &Vault) -> Result<()> {
    let sample = k.seal(b"ClipperFeed migration").map_err(failed)?;
    match opened.open(&sample).map_err(failed)? {
        vault_crypto::Opened::Verified(v) if &v[..] == b"ClipperFeed migration" => Ok(()),
        _ => Err(conflict()),
    }
}
fn reused(c: &Catalog, e: &Entry, current: &Value, next: &str) -> Result<bool> {
    if current["kind"] == "passphrase" {
        return Ok(current["passphrase"] == next);
    }
    let (vault, info) = c.checked(e)?;
    let wrap = vault.private_directory("keys").map_err(failed)?
        .read("passphrase.age", vault_crypto::MAX_WRAP).map_err(failed)?;
    Ok(info.unlock_passphrase(next, &wrap).is_ok())
}
fn setup(
    db: &Connection,
    e: &Entry,
    phrase: &str,
    old: Option<&Vault>,
    hello: bool,
) -> Result<Zeroizing<String>> {
    privacy::strong(phrase)?;
    let key = Vault::generate(e.vault_id.parse().map_err(failed)?).map_err(failed)?;
    let pass = key.wrap_passphrase(phrase).map_err(failed)?;
    let (secret, recovery) = key.wrap_recovery().map_err(failed)?;
    let carry = old
        .map(|v| key.carry_previous(v))
        .transpose()
        .map_err(failed)?;
    // Windows Hello is an extra: without it the passphrase and the recovery key are set all the same.
    let blob = if hello { privacy::hello_or_note(&e.vault_id, hello_blob(&key)) } else { None };
    let tx = db.unchecked_transaction().map_err(failed)?;
    tx.execute(
        "UPDATE migration SET stage='setup', manifest=?,pass=?,recovery=?,prior=?,carry=?,hello=?",
        params![
            key.info().json(),
            pass,
            recovery,
            old.map(|v| v.info().json()),
            carry,
            blob
        ],
    )
    .map_err(failed)?;
    let (info, p, r) = credentials(&tx)?;
    proof(&key, &info.unlock_passphrase(phrase, &p).map_err(failed)?)?;
    proof(&key, &info.unlock_recovery(&secret, &r).map_err(failed)?)?;
    tx.commit().map_err(failed)?;
    Ok(secret)
}
pub fn confirm(app: &tauri::AppHandle, c: &Catalog, e: &Entry, r: &Value) -> Result<bool> {
    // One deadline for every turn this command waits for.
    let until = Instant::now() + WAIT;
    let _guard = turn_only(&CONTROL, until)?;
    let db = db_for(c, e)?;
    if !matches!(stage(&db)?.as_str(), "setup" | "confirmed") {
        return Ok(false);
    }
    let _serial = turn_only(&c.privacy.serial, until)?;
    c.check(r)?;
    let (info, _, wrap) = credentials(&db)?;
    let k = info
        .unlock_recovery(field(r, "recoveryKey")?, &wrap)
        .map_err(|_| ClipError::new("wrong_secret", "Check the recovery key."))?;
    proof(&k, &k)?;
    db.execute(
        "UPDATE migration SET stage=CASE WHEN carry IS NULL THEN 'confirmed' ELSE stage END",
        [],
    )
    .map_err(failed)?;
    if db
        .query_row("SELECT carry IS NOT NULL FROM migration", [], |r| {
            r.get::<_, bool>(0)
        })
        .map_err(failed)?
    {
        let state = app
            .state::<crate::AppStateHandle>()
            .clone_state()
            .map_err(failed)?;
        let epoch = c.session_epoch();
        // The new key is put in place after a restart. Work the window could not write stops here:
        // the key stays unconfirmed, and confirming it again is the way on.
        let asked = Instant::now();
        let closing = last_write(app)?;
        // The window's writing is no contention: the deadline goes on where it stopped.
        let (_inbox, _vault) = at_rest(c, &state.vault, until + asked.elapsed())?;
        c.check_session(&e.vault_id, epoch)?;
        c.checked(e)?;
        if c.waiting(e) > 0
            || !c
                .service(e)?
                .private_directory("inbox")
                .map_err(failed)?
                .names()
                .map_err(failed)?
                .is_empty()
        {
            return Err(busy());
        }
        let mut job = value(&db, "job")?;
        job["phase"] = json!("running");
        db.execute(
            "UPDATE migration SET stage='install',result=NULL,job=?",
            [job.to_string()],
        )
        .map_err(failed)?;
        c.switching.store(true, Ordering::Release);
        closing.keep();
        crate::restart_after_migration(app);
    }
    RECOVERY.lock().map_err(failed)?.take();
    Ok(true)
}
/// The Windows Hello copy of `k`, proven to open the vault. An error means nothing is to be stored.
pub(crate) fn hello_blob(k: &Vault) -> Result<Vec<u8>> {
    let enrolled = crate::hello::enrol(k)?;
    proof(k, &enrolled.opened)?;
    Ok(enrolled.blob)
}
pub fn hello_enabled(c: &Catalog, id: &str) -> bool {
    crate::hello::enabled(c, id)
}
pub fn hello_unlock(c: &Catalog, e: &Entry, info: &VaultInfo) -> Result<Vault> {
    crate::hello::unlock(c, e, info)
}
/// Turns Windows Hello off for a vault: the stored copy goes, and so does the key in Windows that
/// any copy of it needs.
pub(crate) fn hello_drop(c: &Catalog, id: &str) -> Result<()> {
    c.db.lock()
        .map_err(failed)?
        .execute("DELETE FROM hello WHERE id=?", [id])
        .map_err(failed)?;
    crate::hello::forget(id);
    Ok(())
}
fn previous(db: &Connection, k: &Vault) -> Result<Option<Arc<Vault>>> {
    let (prior, carry): (Option<Vec<u8>>, Option<Vec<u8>>) = db
        .query_row("SELECT prior,carry FROM migration", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .map_err(failed)?;
    prior
        .zip(carry)
        .map(|(p, b)| {
            k.previous(VaultInfo::parse(&p).map_err(failed)?, &b)
                .map(Arc::new)
                .map_err(failed)
        })
        .transpose()
}
fn point(_step: &str) {
    #[cfg(test)]
    crate::encrypted_tests::stop_at(_step);
}

pub fn recover(c: &Catalog, e: &Entry) -> Result<()> {
    folder_job::recover(c, e)?;
    let dir = directory(&c.base, &e.vault_id)?;
    if !dir.join("migration.db").exists() {
        return Ok(());
    }
    let db = db_for(c, e)?;
    c.service(e)?.private_directory("keys").map_err(failed)?.recover_wrap(&db).map_err(failed)?;
    let step = stage(&db)?;
    if step == "setup"
        && db
            .query_row("SELECT carry IS NOT NULL FROM migration", [], |r| {
                r.get::<_, bool>(0)
            })
            .map_err(failed)?
    {
        // An unconfirmed rotation has changed no files; discard its wraps after a crash.
        db.execute("UPDATE migration SET stage='idle',carry=NULL,prior=NULL,manifest=NULL,pass=NULL,recovery=NULL,result=NULL,job=NULL",[]).map_err(failed)?;
        return Ok(());
    }
    if !matches!(step.as_str(), "install" | "plain") {
        return Ok(());
    }
    // A crash can separate the reverse commit from actual wrap removal.
    if step == "plain" {
        let scan = clear(migrate::scan(&e.path, true, &[]).map_err(failed)?, true, "try again")?;
        if scan.items.iter().any(|i| i.reason.is_none()) {
            return Err(conflict());
        }
    }
    let v = c.service(e)?;
    let keys = v.private_directory("keys").map_err(failed)?;
    let plain = serde_json::to_vec(&json!({"version":1,"vaultId":e.vault_id})).map_err(failed)?;
    let mut catalog = c.db.lock().map_err(failed)?;
    let tx = catalog.transaction().map_err(failed)?;
    tx.execute("DELETE FROM hello WHERE id=?", [&e.vault_id])
        .map_err(failed)?;
    // The copy for "never on this computer" holds the key that is retired here (a new key is put in
    // place, or the encryption is removed). It goes in the same transaction as the Hello copy.
    crate::device::forget(&tx, &e.vault_id).map_err(failed)?;
    let mut copied = false;
    let next = if step == "install" {
        let (info, p, r) = credentials(&db)?;
        if info.id().to_string() != e.vault_id {
            return Err(changed());
        }
        let prior: Option<Vec<u8>> = db
            .query_row("SELECT prior FROM migration", [], |r| r.get(0))
            .map_err(failed)?;
        let disk = keys.manifest().map_err(failed)?;
        if disk != prior.as_deref().unwrap_or(&plain) && disk != info.json() {
            return Err(changed());
        }
        keys.replace_wrap(&db, "passphrase.age", &p).map_err(failed)?;
        point("pass");
        keys.replace_wrap(&db, "recovery.age", &r).map_err(failed)?;
        point("recovery");
        if keys
            .read("passphrase.age", vault_crypto::MAX_WRAP)
            .map_err(failed)?
            != p
            || keys
                .read("recovery.age", vault_crypto::MAX_WRAP)
                .map_err(failed)?
                != r
        {
            return Err(conflict());
        }
        keys.switch_manifest(prior.as_deref().unwrap_or(&plain), &info.json())
            .map_err(failed)?;
        point("manifest");
        tx.execute(
            "INSERT OR REPLACE INTO pins VALUES(?,?)",
            params![e.vault_id, info.json()],
        )
        .map_err(failed)?;
        if let Some(blob) = db
            .query_row("SELECT hello FROM migration", [], |r| {
                r.get::<_, Option<Vec<u8>>>(0)
            })
            .map_err(failed)?
        {
            tx.execute("INSERT INTO hello VALUES(?,?)", params![e.vault_id, blob])
                .map_err(failed)?;
            copied = true;
        }
        "database"
    } else {
        let prior: Vec<u8> = db
            .query_row("SELECT prior FROM migration", [], |r| r.get(0))
            .map_err(failed)?;
        keys.switch_manifest(&prior, &plain).map_err(failed)?;
        point("plain_manifest");
        for name in ["passphrase.age", "recovery.age"] {
            keys.remove_wrap(name).map_err(failed)?;
            point(name);
        }
        let local = Connection::open(dir.join("vault.db")).map_err(failed)?;
        local.execute_batch("BEGIN; DROP TABLE IF EXISTS restoring_json;
            DROP TABLE IF EXISTS private_json; COMMIT;").map_err(failed)?;
        point("snapshots");
        tx.execute("DELETE FROM pins WHERE id=?", [&e.vault_id])
            .map_err(failed)?;
        "idle"
    };
    tx.commit().map_err(failed)?;
    if !copied {
        // The vault has a new key or none: no copy of the old one may open with Windows Hello.
        crate::hello::forget(&e.vault_id);
    }
    point("pinned");
    db.execute(
        "UPDATE migration SET stage=?,manifest=NULL,pass=NULL,recovery=NULL,hello=NULL",
        [next],
    )
    .map_err(failed)?;
    Ok(())
}

fn clean(dir: &Path, db: &Connection, reverse: bool) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS private_json(name TEXT PRIMARY KEY,value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS settings_conflicts(name TEXT, data BLOB, PRIMARY KEY(name,data));
         CREATE TABLE IF NOT EXISTS restoring_json(name TEXT PRIMARY KEY)",
    )
    .map_err(failed)?;
    for name in ["favorites.json", "read-later.json", "pdf.json"] {
        let path = dir.join(name);
        let saved: Option<String> = db
            .query_row("SELECT value FROM private_json WHERE name=?", [name], |r| {
                r.get(0)
            })
            .optional()
            .map_err(failed)?;
        if reverse {
            if let Some(data) = saved {
                migrate::retire_stages(dir, name, data.as_bytes()).map_err(failed)?;
                if !path.try_exists().map_err(failed)? {
                    db.execute("INSERT OR IGNORE INTO restoring_json VALUES(?)",[name]).map_err(failed)?;
                    point("restoring");
                    clipperfeed_core::config::create_file_staged(&path,data.as_bytes()).map_err(failed)?;
                } else {
                    let disk = fs::read(&path).map_err(failed)?;
                    if disk != data.as_bytes() {
                        let ours:bool = db.query_row("SELECT EXISTS(SELECT 1 FROM restoring_json WHERE name=?)",[name],|r|r.get(0)).map_err(failed)?;
                        if !ours {
                            // Older restores wrote directly to the destination without a marker.
                            db.execute("INSERT OR IGNORE INTO settings_conflicts VALUES(?,?)",
                                params![name, disk]).map_err(failed)?;
                        } else if !data.as_bytes().starts_with(&disk) || serde_json::from_slice::<Value>(&disk).is_ok() {
                            return Err(conflict());
                        }
                        clipperfeed_core::config::atomic_write(&path,data.as_bytes()).map_err(failed)?;
                    }
                }
                if fs::read(&path).map_err(failed)? != data.as_bytes() {
                    return Err(conflict());
                }
            }
        } else if path.try_exists().map_err(failed)? {
            let raw = fs::read(&path).map_err(failed)?;
            if serde_json::from_slice::<Value>(&raw).is_err() {
                // A legacy plain write could stop halfway. Keep the last usable snapshot, and the
                // broken bytes beside it: a file that cannot be read must not keep the vault shut.
                db.execute("INSERT OR IGNORE INTO settings_conflicts VALUES(?,?)",
                    params![name, raw]).map_err(failed)?;
                fs::remove_file(path).map_err(failed)?;
                continue;
            }
            let data = String::from_utf8(raw).map_err(failed)?;
            serde_json::from_str::<Value>(&data).map_err(failed)?;
            // A completed decrypt on older versions left its snapshot behind.
            let tx = db.unchecked_transaction().map_err(failed)?;
            if let Some(old) = saved.filter(|old| old != &data) {
                tx.execute("INSERT OR IGNORE INTO settings_conflicts VALUES(?,?)",
                    params![name, old.as_bytes()]).map_err(failed)?;
            }
            tx.execute("DELETE FROM restoring_json WHERE name=?", [name]).map_err(failed)?;
            tx.execute("INSERT OR REPLACE INTO private_json VALUES(?,?)", [name, &data]).map_err(failed)?;
            tx.commit().map_err(failed)?;
            let check: String = db
                .query_row("SELECT value FROM private_json WHERE name=?", [name], |r| {
                    r.get(0)
                })
                .map_err(failed)?;
            if check != data {
                return Err(conflict());
            }
            fs::remove_file(path).map_err(failed)?;
            point("retired_json");
        }
    }
    if !reverse {
        for name in ["pictures", "pdf-work"] {
            let p = dir.join(name);
            if p.try_exists().map_err(failed)? {
                fs::remove_dir_all(p).map_err(failed)?
            }
        }
    }
    Ok(())
}
fn import_loose(c: &Catalog, e: &Entry, dir: &Path) -> Result<()> {
    let local = storage::open(&dir.join("vault.db")).map_err(failed)?;
    c.service(e)?.private_directory("keys").map_err(failed)?.archive_wrap_stages(&local).map_err(failed)?;
    if dir.join("pdf.json").try_exists().map_err(failed)? {
        clean(dir, &local, false)?;
    }
    Ok(())
}

pub fn unlock(c: &Catalog, e: &Entry, key: &Vault) -> Result<bool> {
    let dir = c.dir()?;
    if !dir.join("migration.db").exists() {
        import_loose(c, e, &dir)?;
        return Ok(false);
    }
    let db = db_for(c, e)?;
    c.service(e)?.private_directory("keys").map_err(failed)?.recover_wrap(&db).map_err(failed)?;
    let step = stage(&db)?;
    let file = dir.join("vault.db");
    if !matches!(step.as_str(), "database" | "reverse" | "plain") {
        import_loose(c, e, &dir)?;
    }
    if step == "reverse" {
        let _inbox = turn(&c.privacy.inbox, Instant::now() + WAIT)?;
        // A file that another program holds does not keep the vault shut: one of ours by its name
        // sends the job back to the files, any other is left as it is.
        let remaining = clear(migrate::scan(&e.path, true, &[]).map_err(failed)?, true, "unlock again")?;
        if remaining.items.iter().all(|i| i.reason.is_some())
            && c.waiting(e) == 0
            && c.service(e)?
                .private_directory("inbox")
                .map_err(failed)?
                .names()
                .map_err(failed)?
                .is_empty()
        {
            migrate::convert_database(&file, Some(key), None).map_err(failed)?;
            point("plain_db");
            let plain = Connection::open(&file).map_err(failed)?;
            migrate::deleted(&dir.join("deleted-clips"), &plain, Some(key), true)
                .map_err(failed)?;
            clean(&dir, &plain, true)?;
            point("restored");
            db.execute(
                "UPDATE migration SET stage='plain',prior=?",
                [key.info().json()],
            )
            .map_err(failed)?;
            recover(c, e)?;
            return Ok(true);
        }
        db.execute("UPDATE migration SET stage='files'", [])
            .map_err(failed)?;
    }
    if !matches!(step.as_str(), "database" | "files" | "retry") {
        return Ok(false);
    }
    let prior = previous(&db, key)?;
    if step == "database" {
        migrate::convert_database(&file, prior.as_deref(), Some(key)).map_err(failed)?;
        point("sealed_db");
        clipperfeed_core::clip_save::BridgeOperationStore::open(&file).map_err(failed)?;
        let local = storage::open(&file).map_err(failed)?;
        migrate::deleted(&dir.join("deleted-clips"), &local, prior.as_deref(), false)
            .map_err(failed)?;
        clean(&dir, &local, false)?;
        c.service(e)?.private_directory("keys").map_err(failed)?.archive_wrap_stages(&local).map_err(failed)?;
        point("cleaned");
        db.execute("UPDATE migration SET stage='files'", [])
            .map_err(failed)?;
    }
    storage::rotating(&e.path, prior);
    Ok(false)
}
fn count(db: &Connection, kind: &str) -> Result<i64> {
    db.query_row("SELECT count(*) FROM work WHERE outcome=?", [kind], |r| {
        r.get(0)
    })
    .map_err(failed)
}
fn report(db: &Connection, job: &Value) -> Result<Value> {
    let own = db.prepare("SELECT path FROM own_keys ORDER BY path").map_err(failed)?
        .query_map([], |r| r.get::<_,String>(0)).map_err(failed)?
        .collect::<rusqlite::Result<Vec<_>>>().map_err(failed)?;
    let folder: Option<String> = db
        .query_row("SELECT folder FROM migration", [], |r| r.get(0))
        .map_err(failed)?;
    let shared = db
        .query_row(
            "SELECT count(*) FROM work WHERE keep=1 AND outcome='converted'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .map_err(failed)?;
    // Left as they are, and possibly the person's own: everything but the notes of other programs.
    let attention = db
        .query_row("SELECT count(*) FROM work WHERE outcome='skipped' AND reason IS NOT 'not_ours'", [], |r| r.get::<_, i64>(0))
        .map_err(failed)?;
    Ok(
        json!({"kind":job["kind"],"protectedFolders":own,"converted":count(db,"converted")?,"failed":count(db,"failed")?,"skipped":count(db,"skipped")?+shared,"attention":attention+shared,
 "leftovers":["onedrive_history","onedrive_bin","recycle_bin","backups","shadow_copies","search_index"],"folder":folder,"recoveryKey":null,"finishedAt":chrono::Utc::now().timestamp()}),
    )
}
fn count_work(db: &Connection, which: &str) -> Result<i64> {
    db.query_row(&format!("SELECT count(*) FROM work WHERE {which}"), [], |r| r.get(0)).map_err(failed)
}
/// The files of a job, without the window: what is in the folder is compared with the journal,
/// each file is converted, and after an encryption the folder is looked at once more for what
/// arrived meanwhile. `progress` gets the files done, those of this run and the job's total; it
/// stops the work when it says no.
fn convert(e: &Entry, kind: &str, key: &Vault, prior: Option<&Vault>, folder: Option<&Path>, db: &mut Connection,
    progress: impl Fn(usize, usize, u64) -> bool + Sync,
    mut next_turn: impl FnMut() -> Result<bool>) -> Result<()> {
    let old = match kind {
        "encrypt" => None,
        "rekey" => Some(prior.ok_or_else(conflict)?),
        _ => Some(key),
    };
    let new = matches!(kind, "encrypt" | "rekey").then_some(key);
    let run = Run { root: &e.path, export: folder, old, new };
    let look = |db: &Connection| -> Result<migrate::Plan> {
        let scan = if kind == "encrypt" {
            let mut stmt = db.prepare("SELECT path FROM work WHERE (outcome IS NULL OR outcome!='skipped') AND path LIKE '%.md'").map_err(failed)?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(failed)?;
            let include = rows.collect::<rusqlite::Result<Vec<_>>>().map_err(failed)?;
            migrate::scan(&e.path, false, &include)
        } else {
            migrate::scan(&e.path, true, &[])
        };
        clear(scan.map_err(failed)?, kind != "encrypt", "resume")
    };
    // Reconcile arrivals during restart or pause before retiring a key.
    if kind != "export_plain" {
        let scan = look(db)?;
        run.reconcile(db, scan).map_err(failed)?;
    }
    let total = count_work(db, "outcome IS NULL OR outcome!='skipped'")? as u64;
    // Only a real resume needs the initial scan. Each turn drains its workers and drops
    // the writer lock before yielding. The journal and final checks cover intervening writes.
    loop {
        let until = Instant::now() + SLICE;
        run.execute(db, |done, n| {
            (done == 0 || Instant::now() < until) && progress(done, n, total)
        }).map_err(failed)?;
        if count_work(db, "outcome IS NULL")? == 0 || !next_turn()? {
            break;
        }
    }
    if kind == "encrypt" && count_work(db, "outcome IS NULL")? == 0 {
        let scan = look(db)?;
        run.reconcile(db, scan).map_err(failed)?;
        db.execute("UPDATE work SET outcome='failed',reason='changed_during' WHERE outcome IS NULL", []).map_err(failed)?;
    }
    Ok(())
}
fn check_turn(c: &Catalog, e: &Entry, epoch: i64) -> Result<()> {
    c.check_session(&e.vault_id, epoch)?;
    c.checked(e)?;
    Ok(())
}
fn execute(app: &tauri::AppHandle, e: &Entry, job: &mut Value, db: &mut Connection) -> Result<()> {
    let c = app.state::<Catalog>();
    let state = app
        .state::<crate::AppStateHandle>()
        .clone_state()
        .map_err(failed)?;
    // The session: a job of the vault goes on when a protected folder is locked meanwhile.
    let epoch = c.session_epoch();
    let vault = first_turn(&state.vault, Instant::now() + START, || c.locked())?;
    c.check(job)?;
    check_turn(&c, e, epoch)?;
    let key = c
        .privacy
        .key
        .lock()
        .map_err(failed)?
        .clone()
        .ok_or_else(privacy::locked)?;
    let prior = previous(db, &key)?;
    let folder: Option<String> = db
        .query_row("SELECT folder FROM migration", [], |r| r.get(0))
        .map_err(failed)?;
    let kind = field(job, "kind")?.to_owned();
    if let Some(out) = folder.as_deref() {
        let dest = Path::new(out).canonicalize().map_err(failed)?;
        if c.protected_destination(&dest)? || dest.starts_with(c.base.canonicalize().map_err(failed)?) {
            return Err(conflict());
        }
    }
    let snapshot = Mutex::new(job.clone());
    let mut vault = Some(vault);
    let stopped = || PAUSE.load(Ordering::Acquire) || c.locked();
    convert(e, &kind, &key, prior.as_deref(), folder.as_deref().map(Path::new), db, |done, n, total| {
        if stopped() {
            return false;
        }
        if done % 10 == 0 {
            let mut j = snapshot.lock().unwrap();
            j["total"] = json!(total);
            j["done"] = json!(total.saturating_sub((n - done) as u64));
            let _ = app.emit("job-changed", json!({"job":*j}));
        }
        true
    }, || {
        if stopped() {
            return Ok(false);
        }
        // Run::execute has joined the workers and released the writer lock.
        vault = None;
        std::thread::sleep(GAP);
        match first_turn(&state.vault, Instant::now() + START, stopped) {
            Ok(again) => vault = Some(again),
            // The session closed meanwhile (a lock, another vault): the job pauses below, as it
            // does when that happens during a file.
            Err(_) if stopped() => return Ok(false),
            Err(error) => return Err(error),
        }
        if stopped() {
            return Ok(false);
        }
        // Still the session and the keys the job began with, as at its start.
        check_turn(&c, e, epoch)?;
        Ok(true)
    })?;
    let total = count_work(db, "outcome IS NULL OR outcome!='skipped'")? as u64;
    job["total"] = json!(total);
    let left: i64 = db
        .query_row("SELECT count(*) FROM work WHERE outcome IS NULL", [], |r| {
            r.get(0)
        })
        .map_err(failed)?;
    job["done"] = json!(total.saturating_sub(left as u64));
    if left > 0 || c.locked() {
        job["phase"] = json!("paused");
        return save(db, job);
    }
    // Every file is done, so the last turn did not give the vault away.
    let mut vault = vault.ok_or_else(busy)?;
    if kind == "encrypt" {
        // A clip that arrived during the job holds the inbox and waits for the vault, so it goes first.
        drop(vault);
        let (_inbox, again) = at_rest(&c, &state.vault, Instant::now() + WAIT)?;
        vault = again;
        check_turn(&c, e, epoch)?;
        let dir = c.service(e)?.private_directory("inbox").map_err(failed)?;
        for name in dir.names().map_err(failed)? {
            let data = dir.read(&name, vault_crypto::MAX_FILE).map_err(failed)?;
            if key.open(&data).is_err() {
                return Err(conflict());
            }
        }
    }
    if kind == "rekey" && count(db, "failed")? == 0 {
        // Do not retire the previous key if an external writer restored an old ciphertext.
        let scan = clear(migrate::scan(&e.path, true, &[]).map_err(failed)?, true, "resume")?;
        for item in scan.items.into_iter().filter(|i| i.reason.is_none()) {
            let path = e.path.join(&item.path);
            if path.metadata().map_err(failed)?.len() > vault_crypto::MAX_FILE as u64
                || !matches!(
                    key.open(&fs::read(path).map_err(failed)?),
                    Ok(vault_crypto::Opened::Verified(_))
                )
            {
                db.execute("INSERT OR REPLACE INTO work(path,token,keep,outcome,reason) VALUES(?,?,0,'failed','changed_during')",params![item.path,uuid::Uuid::new_v4().to_string()]).map_err(failed)?;
            }
        }
    }
    let result = report(db, job)?;
    let next = if result["failed"] != 0 {
        "retry"
    } else if kind == "decrypt" {
        "reverse"
    } else {
        "idle"
    };
    let _serial;
    let mut closing = None;
    if next == "reverse" {
        drop(vault);
        // The files are readable again; the stage that follows restarts the app. Work the window
        // could not write stops here, and so does a turn that does not come (`last_turns`): the
        // job pauses with every file done, and Resume asks again.
        let (serial, asked, again) = last_turns(&c.privacy.serial, &state.vault, WAIT,
            || c.check_session(&e.vault_id, epoch), || last_write(app))?;
        _serial = serial;
        closing = Some(asked);
        vault = again;
        c.checked(e)?;
    }
    job["phase"] = json!("done");
    job["canPause"] = json!(false);
    db.execute("UPDATE migration SET stage=?1,result=?2,job=?3,prior=CASE WHEN ?1='idle' THEN NULL ELSE prior END,carry=CASE WHEN ?1='idle' THEN NULL ELSE carry END",params![next,result.to_string(),job.to_string()]).map_err(failed)?;
    if next == "idle" {
        storage::rotating(&e.path, None)
    }
    if next == "reverse" {
        c.switching.store(true, Ordering::Release);
        if let Some(closing) = closing {
            closing.keep();
        }
        crate::restart_after_migration(app)
    }
    drop(vault);
    Ok(())
}
pub(crate) fn refresh_vaults(app: &tauri::AppHandle) {
    if let Ok(vaults) = crate::catalog::summaries(&app.state::<Catalog>()) {
        let _ = app.emit("vaults-changed", json!({"vaults":vaults}));
    }
}
fn launch(app: &tauri::AppHandle, e: Entry, mut job: Value) -> Result<Value> {
    if RUNNING.swap(true, Ordering::AcqRel) {
        return Err(busy());
    }
    PAUSE.store(false, Ordering::Release);
    job["phase"] = json!("running");
    job["error"] = Value::Null;
    job["canPause"] = json!(true);
    let started = job.clone();
    let app = app.clone();
    std::thread::spawn(move || {
        let c = app.state::<Catalog>();
        if let Ok(mut db) = db_for(&c, &e) {
            if let Err(error) = save(&db, &job).and_then(|_| execute(&app, &e, &mut job, &mut db)) {
                job["phase"] = json!("paused");
                job["error"] = paused_by(&error);
                let _ = save(&db, &job);
            }
        }
        RUNNING.store(false, Ordering::Release);
        let _ = app.emit("job-changed", json!({"job":job}));
        if job["kind"] != "export_plain" {
            refresh_vaults(&app);
        }
    });
    Ok(started)
}
pub fn resume(app: &tauri::AppHandle, c: &Catalog, e: &Entry) -> Result<()> {
    folder_job::recover(c, e)?;
    if !c.dir()?.join("migration.db").exists() {
        return Ok(());
    }
    let db = db_for(c, e)?;
    if stage(&db)? == "setup" && RECOVERY.lock().map_err(failed)?.is_none() {
        recover(c, e)?;
    }
    let job = value(&db, "job")?;
    if stage(&db)? == "files" && job["phase"] != "paused" {
        launch(app, e.clone(), job)?;
    }
    Ok(())
}

pub fn current(c: &Catalog) -> Option<Value> {
    let id = c.active()?;
    if c.locked() || !c.dir().ok()?.join("migration.db").exists() {
        return None;
    }
    let db = db_for(c, &c.entry(&id).ok()?).ok()?;
    value(&db, "job").ok().filter(|v| !v.is_null())
}
pub fn partial(c: &Catalog, e: &Entry) -> Option<u64> {
    if !directory(&c.base, &e.vault_id)
        .ok()?
        .join("migration.db")
        .is_file()
    {
        return None;
    }
    let db = db_for(c, e).ok()?;
    let job = value(&db, "job").ok()?;
    if job["kind"] == "export_plain"
        || !matches!(
            stage(&db).ok()?.as_str(),
            "install" | "database" | "files" | "retry" | "reverse" | "plain"
        )
    {
        return None;
    }
    let n = job["total"].as_u64()?.max(1);
    let converted = count(&db, "converted").ok()? as u64;
    Some(if job["kind"] == "decrypt" {
        100 - 100 * converted.min(n) / n
    } else {
        100 * converted.min(n) / n
    })
}
pub fn status(c: &Catalog, e: &Entry) -> Result<Value> {
    let percent = partial(c, e);
    let state = if percent.is_some() {
        "partial"
    } else if c.protected(e) {
        "full"
    } else {
        "none"
    };
    let mut result = json!({"state":state,"encryptedPercent":percent,"job":null,"lastResult":null,"plainNotes":0});
    if c.entry_locked(e) || c.active().as_ref() != Some(&e.vault_id) {
        return Ok(result);
    }
    result["plainNotes"] = json!(crate::catalog::count_notes(&e.path));
    let db = db_for(c, e)?;
    let job = value(&db, "job")?;
    if matches!(
        job["phase"].as_str(),
        Some("running" | "paused" | "checking")
    ) {
        result["job"] = job
    }
    result["lastResult"] = value(&db, "result")?;
    if let Some((id, key)) = RECOVERY.lock().map_err(failed)?.as_ref() {
        if id == &e.vault_id && stage(&db)? == "setup" {
            result["lastResult"]["recoveryKey"] = json!(key.as_str())
        }
    }
    Ok(result)
}
fn page(r: &Value, group: &str, items: Vec<Value>) -> Result<Value> {
    use sha2::{Digest, Sha256};
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(json!([r["vaultId"], group, items]).to_string())
    );
    let stale = || ClipError::new("stale_cursor", "The file list changed. Start again.");
    let from = if let Some(cursor) = r["cursor"].as_str() {
        cursor
            .strip_prefix(&format!("{fingerprint}:"))
            .ok_or_else(stale)?
            .parse::<usize>()
            .map_err(|_| stale())?
    } else {
        0
    };
    let total = items.len();
    if from > total {
        return Err(stale());
    }
    let end = total.min(from + r["limit"].as_u64().unwrap_or(30).clamp(1, 200) as usize);
    Ok(
        json!({"items":items[from..end],"total":total,"nextCursor":(end<total).then(||format!("{fingerprint}:{end}"))}),
    )
}
fn plan(c: &Catalog, e: &Entry, include: &[String]) -> Result<(migrate::Plan, Value)> {
    let mut p = migrate::scan(&e.path, false, include).map_err(failed)?;
    if c.waiting(e) > 0
        || !c
            .service(e)?
            .private_directory("inbox")
            .map_err(failed)?
            .names()
            .map_err(failed)?
            .is_empty()
    {
        p.issues.insert("open_recovery_records");
    }
    let dir = c.dir()?;
    if !clipperfeed_core::config::load_vault_recovery(Some(&dir.join("config.json")))
        .map_err(failed)?
        .records
        .is_empty()
    {
        p.issues.insert("open_recovery_records");
    }
    if e.path.to_string_lossy().to_lowercase().contains("onedrive") {
        p.issues.insert("synced_folder");
    }
    let bytes = p
        .items
        .iter()
        .filter(|i| i.reason.is_none())
        .map(|i| i.size_bytes + 4096)
        .sum::<u64>();
    let free = migrate::space(&e.path).map_err(failed)?;
    let dbsize = dir.join("vault.db").metadata().map_err(failed)?.len();
    if free < bytes || migrate::space(&dir).map_err(failed)? < dbsize {
        p.issues.insert("low_space");
    }
    let count = |group: &str| p.items.iter().filter(|i| i.group == group).count();
    let blocked = p.blocked();
    let files: Vec<Value> = blocked.iter().take(5).map(|(path, why)| json!({"path":path,"reason":why})).collect();
    // Notes in the clips folder that are listed as clips and stay readable.
    let plain = p.items.iter().filter(|i| i.reason == Some("no_clip_id")).count();
    let info = json!({"issues":p.issues,"willEncrypt":count("will_encrypt"),"pictures":p.pictures,"uncertain":count("uncertain"),"untouched":count("untouched"),"bytes":bytes,"freeBytes":free,
        "blocked":files,"blockedMore":blocked.len().saturating_sub(5),"plainInClips":plain});
    Ok((p, info))
}
fn run(app: &tauri::AppHandle, cmd: &str, r: Value) -> Result<Value> {
    let c = app.state::<Catalog>();
    let epoch = c.epoch();
    let active = c.active();
    let id = active.as_deref().ok_or_else(changed)?;
    let e = c.entry(id)?;
    if cmd.starts_with("job_") {
        c.check(&json!({"vaultId":id}))?
    } else {
        c.check(&r)?
    }
    let mut db = db_for(&c, &e)?;
    if matches!(cmd, "encrypt_plan" | "encrypt_check") {
        let (p, info) = plan(&c, &e, &[])?;
        if cmd == "encrypt_check" {
            return Ok(info);
        }
        let group = field(&r, "group")?;
        // Among thousands of notes of other programs, the few that have something to say come first.
        let mut items: Vec<_> = p.items.iter().filter(|i| i.group == group).collect();
        items.sort_by_key(|i| i.reason == Some("not_ours"));
        return page(&r, group, items.into_iter().map(|i| json!(i)).collect());
    }
    if cmd == "migration_files" {
        let outcome = field(&r, "outcome")?;
        let mut stmt = db
            .prepare("SELECT path,reason FROM (SELECT path,reason FROM work WHERE outcome=?1 UNION ALL SELECT path,'shared_picture' FROM work WHERE ?1='skipped' AND keep=1 AND outcome='converted') ORDER BY reason IS 'not_ours',path")
            .map_err(failed)?;
        let rows=stmt.query_map([outcome],|row|Ok(json!({"path":row.get::<_,String>(0)?,"reason":row.get::<_,Option<String>>(1)?,"outcome":outcome}))).map_err(failed)?.collect::<rusqlite::Result<Vec<_>>>().map_err(failed)?;
        return page(&r, outcome, rows);
    }
    // One deadline for every turn this command waits for.
    let mut until = Instant::now() + WAIT;
    let _guard = turn_only(&CONTROL, until)?;
    // Before `serial`, which the end of a job may need.
    if cmd.starts_with("job_") {
        if let Some(answer) = folder_job::control(app, cmd, &r)? {
            return Ok(answer);
        }
    }
    if cmd != "job_pause" {
        ended(&db, &RUNNING, until)?;
    }
    let _serial = turn_only(&c.privacy.serial, until)?;
    c.check(&json!({"vaultId":id,"generation":epoch}))?;
    let mut job = value(&db, "job")?;
    let step = stage(&db)?;
    if cmd.starts_with("job_") {
        if field(&r, "jobId")? != job["id"].as_str().unwrap_or_default() || step != "files" {
            return Err(ClipError::new("not_found", "No such job."));
        }
        if cmd == "job_pause" {
            PAUSE.store(true, Ordering::Release);
            job["phase"] = json!("paused");
            save(&db, &job)?;
            return Ok(job);
        }
        return launch(app, e, job);
    }
    if RUNNING.load(Ordering::Acquire) {
        return Err(busy());
    }
    if cmd.ends_with("_start") || matches!(cmd, "encryption_setup" | "migration_retry") {
        folder_job::allow_vault(&c, &e)?;
    }
    if cmd == "migration_dismiss" {
        if step != "idle" {
            return Err(busy());
        }
        db.execute_batch(
            "BEGIN;DELETE FROM work;UPDATE migration SET result=NULL,job=NULL,folder=NULL;COMMIT;",
        )
        .map_err(failed)?;
        // A fast migration can finish before the window subscribes during unlock.
        refresh_vaults(app);
        return Ok(Value::Null);
    }
    if cmd == "migration_retry" {
        if step != "retry" {
            return Err(conflict());
        }
        let paths: Vec<String> = serde_json::from_value(r["paths"].clone()).map_err(failed)?;
        if paths.is_empty() {
            return Err(conflict());
        }
        let tx = db.transaction().map_err(failed)?;
        for p in paths {
            if tx
                .execute(
                    "UPDATE work SET outcome=NULL,reason=NULL WHERE outcome='failed' AND path=?",
                    [p],
                )
                .map_err(failed)?
                != 1
            {
                return Err(conflict());
            }
        }
        tx.execute("UPDATE migration SET stage='files',result=NULL", [])
            .map_err(failed)?;
        tx.commit().map_err(failed)?;
        return launch(app, e, job);
    }
    if !matches!(step.as_str(), "idle" | "setup" | "confirmed") {
        return Err(busy());
    }
    if step == "setup"
        && db
            .query_row("SELECT carry IS NOT NULL FROM migration", [], |r| {
                r.get::<_, bool>(0)
            })
            .map_err(failed)?
    {
        return Err(busy());
    }
    let protected = c.protected(&e);
    if cmd == "hello_set" {
        if !protected {
            return Err(unsupported());
        }
        let enabled = r["enabled"].as_bool().ok_or_else(conflict)?;
        if enabled {
            let key = c.authenticate(&e, &r["current"])?;
            let blob = hello_blob(&key)?;
            c.db.lock()
                .map_err(failed)?
                .execute(
                    "INSERT OR REPLACE INTO hello VALUES(?,?)",
                    params![id, blob],
                )
                .map_err(failed)?;
        } else {
            hello_drop(&c, id)?;
        }
        return privacy::settings(&c, &e, "lock_settings_get", &r);
    }
    if cmd == "encryption_setup" {
        if protected {
            return Err(ClipError::new(
                "already_exists",
                "This vault is already protected.",
            ));
        }
        let key = setup(&db, &e, field(&r, "passphrase")?, None, r["hello"] == true)?;
        return Ok(json!({"recoveryKey":key.as_str(),"helloProblem":privacy::hello_problem(id)}));
    }
    let kind = cmd.strip_suffix("_start").ok_or_else(conflict)?;
    if crate::library::documents::hub::output::checking()
        || crate::session::Current::<crate::pdf::PdfJobs>::get(app)
            .and_then(|p| p.status())
            .is_some_and(|j| j.running())
    {
        return Err(busy());
    }
    let state = app
        .state::<crate::AppStateHandle>()
        .clone_state()
        .map_err(failed)?;
    // Encryption restarts the app at once. Work the window could not write stops it here, before
    // anything is recorded: the vault stays plain, and starting again is the way on.
    let closing = if kind == "encrypt" {
        let asked = Instant::now();
        let closing = last_write(app)?;
        // The window's writing is no contention: the deadline goes on where it stopped.
        until += asked.elapsed();
        Some(closing)
    } else {
        None
    };
    let (_inbox, _vault) = at_rest(&c, &state.vault, until)?;
    c.check(&json!({"vaultId":id,"generation":epoch}))?;
    if c.service(&e)?.portable_id().map_err(failed)? != id {
        return Err(changed());
    }
    if kind == "encrypt" {
        if c.waiting(&e) > 0
            || !c
                .service(&e)?
                .private_directory("inbox")
                .map_err(failed)?
                .names()
                .map_err(failed)?
                .is_empty()
        {
            return Err(busy());
        }
        if protected || step != "confirmed" {
            return Err(conflict());
        }
    } else if !protected {
        return Err(conflict());
    }
    let mut folder = None;
    let p = if kind == "encrypt" {
        let include: Vec<String> = serde_json::from_value(r["include"].clone()).map_err(failed)?;
        let (p, _) = plan(&c, &e, &include)?;
        if let Some(error) = stopped(&p, false, "check again") {
            return Err(error);
        }
        if p.issues
            .iter()
            .any(|s| !matches!(*s, "synced_folder" | "online_only_files" | "unread_notes"))
        {
            return Err(conflict());
        }
        p
    } else {
        // Every file in the folder is looked at, so that no encrypted one is left behind. One that
        // another program keeps to itself is not needed unless its name says that it is ours.
        let p = clear(migrate::scan(&e.path, true, &[]).map_err(failed)?, true, "try again")?;
        if kind == "export_plain" {
            let dir = PathBuf::from(field(&r, "folder")?);
            if !dir.is_absolute() || dir.read_dir().map_err(failed)?.next().is_some() {
                return Err(ClipError::new("already_exists", "Choose an empty folder."));
            }
            let dest = dir.canonicalize().map_err(failed)?;
            if c.protected_destination(&dest)? || dest.starts_with(e.path.canonicalize().map_err(failed)?)
                || dest.starts_with(c.base.canonicalize().map_err(failed)?)
            {
                return Err(conflict());
            }
            folder = Some(dest.to_string_lossy().into_owned());
        } else {
            if c.waiting(&e) > 0
                || !c
                    .service(&e)?
                    .private_directory("inbox")
                    .map_err(failed)?
                    .names()
                    .map_err(failed)?
                    .is_empty()
            {
                return Err(busy());
            }
            let old = c.authenticate(&e, &r["current"])?;
            if kind == "rekey" {
                let next = field(&r, "next")?;
                if reused(&c, &e, &r["current"], next)? {
                    return Err(ClipError::new("weak_passphrase", "Choose a different passphrase."));
                }
                let secret = setup(&db, &e, next, Some(&old), false)?;
                *RECOVERY.lock().map_err(failed)? = Some((id.to_owned(), secret));
            }
        }
        p
    };
    c.check(&r)?;
    let total = p.items.iter().filter(|i| i.reason.is_none()).count();
    job = json!({"vaultId":id,"kind":kind,"phase":"running","id":uuid::Uuid::new_v4(),"done":0,"total":total,"canPause":true,"error":null,"current":null,"startedAt":chrono::Utc::now().timestamp()});
    migrate::prepare(&mut db, &p.items).map_err(failed)?;
    db.execute("DELETE FROM own_keys", []).map_err(failed)?;
    for path in &p.own_key {
        db.execute("INSERT INTO own_keys VALUES(?)",[path]).map_err(failed)?;
    }
    let next = match kind {
        "encrypt" => "install",
        "rekey" => "setup",
        _ => "files",
    };
    db.execute(
        "UPDATE migration SET stage=?,job=?,folder=?,result=NULL",
        params![next, job.to_string(), folder],
    )
    .map_err(failed)?;
    if kind == "encrypt" {
        c.switching.store(true, Ordering::Release);
        if let Some(closing) = closing {
            closing.keep();
        }
        crate::restart_after_migration(app);
        return Ok(job);
    }
    if kind == "rekey" {
        job["phase"] = json!("done");
        db.execute(
            "UPDATE migration SET result=?,job=?",
            params![report(&db, &job)?.to_string(), job.to_string()],
        )
        .map_err(failed)?;
        let handle = app.clone();
        let event = job.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(250));
            let _ = handle.emit("job-changed", json!({"job":event}));
        });
        return Ok(job);
    }
    launch(app, e, job)
}
/// For the tests that drive a whole app: a command as the window sends it, and the job as stored.
#[cfg(test)]
pub(crate) fn test_run(app: &tauri::AppHandle, cmd: &str, r: Value) -> Result<Value> {
    run(app, cmd, r)
}
#[cfg(test)]
pub(crate) fn test_job(c: &Catalog, e: &Entry) -> (bool, Value) {
    let job = db_for(c, e).and_then(|db| value(&db, "job")).unwrap_or(Value::Null);
    (RUNNING.load(Ordering::Acquire), job)
}
macro_rules! commands{($($name:ident),*)=>{$(
#[tauri::command]
pub(crate) async fn $name(app:tauri::AppHandle,request:Value)->Result<Value>{
 tauri::async_runtime::spawn_blocking(move||run(&app,stringify!($name),request)).await.map_err(failed)?
}
)*}}
commands!(
    hello_set,
    encryption_setup,
    encrypt_check,
    encrypt_plan,
    encrypt_start,
    decrypt_start,
    rekey_start,
    export_plain_start,
    migration_files,
    migration_retry,
    migration_dismiss,
    job_pause,
    job_resume
);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migration_worker() {
        use std::io::Read;
        if std::env::var_os("CF_CRASH_MODE").is_none() { return; }
        let mut secret = String::new();
        std::io::stdin().read_to_string(&mut secret).unwrap();
        let base = std::env::current_dir().unwrap();
        let c = Catalog::open(&base).unwrap();
        let e = c.entry(&c.active().unwrap()).unwrap();
        let key = Arc::new(c.authenticate(&e, &json!({"kind":"recovery","recoveryKey":secret})).unwrap());
        storage::bind(&e.path, &c.dir().unwrap().join("vault.db"), Some(key.clone()));
        unlock(&c, &e, &key).unwrap();
    }

    #[test]
    fn migration_kills() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let c = Catalog::open(base).unwrap();
        let e = c.register(&base.join("vault"), None).unwrap();
        c.select(&e.vault_id).unwrap();
        drop(c);
        let c = Catalog::open(base).unwrap();
        let dir = c.dir().unwrap();
        let file = dir.join("vault.db");
        drop(crate::build_state(file.clone(), Some(dir.join("config.json"))).unwrap());
        fs::write(dir.join("pdf.json"), b"{}").unwrap();
        let db = db_for(&c, &e).unwrap();
        let mut old = None;
        let mut secret = Zeroizing::new(String::new());
        for mode in ["encrypt", "rekey", "decrypt"] {
            let mut steps = Vec::new();
            if mode == "decrypt" {
                db.execute("UPDATE migration SET stage='reverse',carry=NULL", []).unwrap();
                steps.extend(["plain_db","restoring","restored","plain_manifest","passphrase.age","recovery.age","snapshots","pinned"]);
            } else {
                let phrase = if mode == "encrypt" { "violet grass blue ocean yellow" } else { "orchard bicycle pencil copper hillside" };
                secret = setup(&db, &e, phrase, old.as_ref(), false).unwrap();
                db.execute("UPDATE migration SET stage='install'", []).unwrap();
                steps.extend(["pass","recovery","manifest","pinned","sealed_db"]);
                if mode == "encrypt" { steps.push("retired_json"); }
                steps.push("cleaned");
            }
            for step in steps {
                crate::encrypted_tests::kill_at(base, "migration::tests::migration_worker", step, mode, secret.as_bytes());
            }
            let restarted = Catalog::open(base).unwrap();
            if mode == "decrypt" {
                assert_eq!(stage(&db).unwrap(), "idle");
                assert!(!restarted.protected(&e));
                assert_eq!(fs::read(dir.join("pdf.json")).unwrap(), b"{}");
            } else {
                let key = Arc::new(restarted.authenticate(&e, &json!({"kind":"recovery","recoveryKey":secret.as_str()})).unwrap());
                storage::bind(&e.path, &file, Some(key.clone()));
                unlock(&restarted, &e, &key).unwrap();
                assert_eq!(stage(&db).unwrap(), "files");
                assert!(!dir.join("pdf.json").exists());
                old = Some(restarted.authenticate(&e, &json!({"kind":"recovery","recoveryKey":secret.as_str()})).unwrap());
            }
        }
    }

    #[test]
    fn last_round_timer_authentication_and_loose_pdf() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let e = c.register(&tmp.path().join("vault"), None).unwrap();
        let phrase = "violet grass blue ocean yellow";
        c.initialize_with_hello(&e, Some(phrase), false).unwrap();
        c.select(&e.vault_id).unwrap();
        drop(c);
        let c = Catalog::open(tmp.path()).unwrap();
        let dir = c.dir().unwrap();
        let file = dir.join("vault.db");
        let auth = json!({"kind":"passphrase","passphrase":phrase});
        let keys = c.service(&e).unwrap().private_directory("keys").unwrap();
        let before = keys.read("passphrase.age", vault_crypto::MAX_WRAP).unwrap();
        let pdf = dir.join("pdf.json");
        for timer in [json!(5),json!(60),Value::Null] {
            let k = Arc::new(c.authenticate(&e, &auth).unwrap());
            storage::bind(&e.path, &file, Some(k.clone()));
            *c.privacy.key.lock().unwrap() = Some(k.clone());
            c.privacy.locked.store(false, Ordering::Release);
            let value = json!({"folder": format!("synthetic-{timer}")});
            fs::write(&pdf, value.to_string()).unwrap();
            unlock(&c, &e, &k).unwrap();
            assert!(!pdf.exists());
            assert_eq!(crate::read_json::<Value>(&pdf).unwrap(), value);
            privacy::settings(&c,&e,"lock_settings_set",&json!({"change":{"lockAfterMinutes":timer}})).unwrap();
            c.forget();
            assert_eq!(keys.read("passphrase.age", vault_crypto::MAX_WRAP).unwrap(), before);
            c.authenticate(&e, &auth).unwrap();
        }
    }

    #[test]
    fn last_round_wrap_interruption() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let e = c.register(&tmp.path().join("vault"), None).unwrap();
        let keys = c.service(&e).unwrap().private_directory("keys").unwrap();
        let key = Vault::generate(e.vault_id.parse().unwrap()).unwrap();
        let (_, first) = key.wrap_recovery().unwrap();
        let (_, next) = key.wrap_recovery().unwrap();
        let stage = e.path.join(".clipperfeed/keys").join(format!("clipperfeed-recovery.age.tmp-{}", uuid::Uuid::new_v4()));
        fs::write(&stage, first).unwrap();
        let db = db_for(&c, &e).unwrap();
        let local = Connection::open_in_memory().unwrap();
        keys.replace_wrap(&db, "recovery.age", &next).unwrap();
        keys.archive_wrap_stages(&local).unwrap();
        assert_eq!(local.query_row("SELECT count(*) FROM settings_conflicts", [], |r| r.get::<_,i64>(0)).unwrap(), 1);
        for length in [0, 5, next.len()] {
            let token = uuid::Uuid::new_v4();
            let temp = stage.with_file_name(format!(".{token}.wrap"));
            db.execute("INSERT INTO pending_wrap VALUES(1,?,?)", params![token.to_string(), next]).unwrap();
            fs::write(&temp, &next[..length]).unwrap();
            recover(&c, &e).unwrap();
            assert!(!temp.exists());
        }
        assert_eq!(keys.read("recovery.age", vault_crypto::MAX_WRAP).unwrap(), next);
        assert!(!stage.exists());
    }

    /// Filing a clip holds the inbox and then needs the vault. A command that comes meanwhile waits
    /// for it, and neither stands in the other's way.
    #[test]
    fn work_that_is_over_soon_is_waited_for() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let vault = Mutex::new(());
        let (holds, held) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let _inbox = c.privacy.inbox.lock().unwrap();
                holds.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(100));
                let _vault = vault.lock().unwrap();
                std::thread::sleep(Duration::from_millis(50));
            });
            held.recv().unwrap();
            assert!(at_rest(&c, &vault, Instant::now() + Duration::from_secs(20)).is_ok());
        });

        // The last moment of a job, after it said that it is done.
        let e = c.register(&tmp.path().join("vault"), None).unwrap();
        let db = db_for(&c, &e).unwrap();
        save(&db, &json!({"phase":"done"})).unwrap();
        let running = AtomicBool::new(true);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                running.store(false, Ordering::Release);
            });
            ended(&db, &running, Instant::now() + Duration::from_secs(20)).unwrap();
        });
    }

    #[test]
    fn work_that_goes_on_is_busy() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let code = |error: ClipError| json!(error)["code"].clone();
        let vault = Mutex::new(());
        let held = vault.lock().unwrap();
        let started = Instant::now();
        assert_eq!(code(at_rest(&c, &vault, started + Duration::from_millis(200)).err().unwrap()), "vault_busy");
        assert!(started.elapsed() >= Duration::from_millis(200));
        // Who gave up holds nothing.
        assert!(c.privacy.inbox.try_lock().is_ok());
        // One deadline for the whole command: what an earlier turn used up is not given again.
        let until = Instant::now() + Duration::from_millis(300);
        let control = Mutex::new(());
        let taken = control.lock().unwrap();
        assert_eq!(code(turn(&control, until).err().unwrap()), "vault_busy");
        drop(taken);
        let started = Instant::now();
        assert_eq!(code(at_rest(&c, &vault, until).err().unwrap()), "vault_busy");
        assert!(started.elapsed() < Duration::from_millis(200), "{:?}", started.elapsed());
        assert!(c.privacy.inbox.try_lock().is_ok());
        drop(held);

        // A job that still works is not waited for.
        let e = c.register(&tmp.path().join("vault"), None).unwrap();
        let db = db_for(&c, &e).unwrap();
        save(&db, &json!({"phase":"running"})).unwrap();
        let started = Instant::now();
        assert_eq!(code(ended(&db, &AtomicBool::new(true), started + Duration::from_secs(60)).unwrap_err()), "vault_busy");
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn last_round_flush_order() {
        let source = include_str!("migration.rs");
        // The stage that cannot be taken back, by the command that records it.
        for (entry, stage) in [("pub fn confirm(", "stage='install'"), ("fn execute(", "SET stage=?1"), ("fn run(", "SET stage=?,job=?")] {
            let body = source.split_once(entry).unwrap().1.split_once("crate::restart_after_migration").unwrap().0;
            // The answer of the window is not thrown away: `?` stops the step. At the end of a
            // job the question is asked inside `last_turns`, which hands the refusal on and takes
            // the vault and checks the session after it, as the other two do here.
            let asked = if entry == "fn execute(" { "last_turns(&c.privacy.serial" } else { "last_write(app)?" };
            let flush = body.rfind(asked).expect(entry);
            assert!(entry != "fn execute(" || body[flush..].contains("|| last_write(app))?"));
            let (before, after) = body.split_at(flush);
            // A running vault job survives a folder lock, but never a change of vault session.
            let check = if entry == "fn run(" {
                r#"c.check(&json!({"vaultId":id,"generation":epoch}))?;"#
            } else {
                assert!(before.contains("let epoch = c.session_epoch();"), "{entry}");
                "c.check_session(&e.vault_id, epoch)"
            };
            let (_, guarded) = after.split_once("state.vault").expect(entry);
            let (before_stage, _) = guarded.split_once(stage).expect(entry);
            assert!(before_stage.contains(check), "{entry}");
            assert!(!before.contains(stage) && after.contains(stage), "{entry}: the stage is recorded after the window wrote");
            assert!(after.contains("c.switching.store(true") && after.contains("closing.keep()"), "{entry}");
        }
        // Every turn has an end: nobody waits for `CONTROL` without one.
        assert!(!source.contains(concat!("CONTROL", ".lock()")));
        // Nor for the turn of the session, which a lock that comes by itself needs.
        assert!(!source.contains(concat!("privacy.serial", ".lock()")));
        let ends = source.split_once("fn last_turns").unwrap().1.split_once("\n}").unwrap().0;
        assert!(ends.contains("turn(") && !ends.contains(".lock()"), "the end of a job waits without an end");
        let (asks, after) = ends.split_once("write()?").unwrap();
        assert!(!asks.contains("turn(vault") && after.contains("turn(vault") && after.contains("current()?"));
    }

    /// The end of a decryption: the window has answered, and somebody else keeps the vault (or the
    /// turn of the session). The job gives up after its wait and holds nothing, so the window is
    /// free again and a lock that comes by itself gets its turn.
    #[test]
    fn the_end_of_a_decryption_gives_up_a_turn_that_does_not_come() {
        use std::sync::mpsc;
        struct Asked(Arc<AtomicBool>);
        impl Drop for Asked {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let code = |error: ClipError| json!(error)["code"].clone();
        let (serial, vault) = (Arc::new(Mutex::new(())), Arc::new(Mutex::new(0)));
        // The end on a thread of its own, as in the app. What it says, whether the window was
        // asked, and whether its closing has ended. None: it still waits after ten times its wait.
        let end = |wait: u64, alone: bool| -> Option<(Value, bool, bool)> {
            let (serial, vault) = (serial.clone(), vault.clone());
            let (asked, freed) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
            let (said, hears) = mpsc::channel();
            let (was_asked, was_freed) = (asked.clone(), freed.clone());
            std::thread::spawn(move || {
                let turns = last_turns(&serial, &vault, Duration::from_millis(wait), || Ok(()), || {
                    asked.store(true, Ordering::Release);
                    // The window writes into the vault now: the job holds the turn and not the vault.
                    assert!(serial.try_lock().is_err() && (!alone || vault.try_lock().is_ok()));
                    Ok(Asked(freed.clone()))
                });
                let _ = said.send(match turns {
                    Ok(_) => json!("done"),
                    Err(error) => json!(error)["code"].clone(),
                });
            });
            let said = hears.recv_timeout(Duration::from_millis(wait * 10)).ok()?;
            Some((said, was_asked.load(Ordering::Acquire), was_freed.load(Ordering::Acquire)))
        };
        // Somebody keeps the vault after the window answered.
        let stalled = vault.lock().unwrap();
        let started = Instant::now();
        let (said, asked, freed) = end(300, false).expect("the end of the job waits for the vault without an end");
        assert_eq!(said, "vault_busy");
        assert!(started.elapsed() >= Duration::from_millis(300), "{:?}", started.elapsed());
        assert!(asked && freed, "the window stays frozen");
        assert!(serial.try_lock().is_ok(), "a lock that comes by itself is kept out");
        drop(stalled);
        // Somebody keeps the turn of the session: the window is not even asked.
        let taken = serial.lock().unwrap();
        let (said, asked, _) = end(300, false).expect("the end of the job waits for the turn without an end");
        assert_eq!((said, asked), (json!("vault_busy"), false));
        drop(taken);
        // Nobody is in the way: the same call goes through.
        assert_eq!(end(300, true).unwrap().0, "done");
        // Another session by now: nothing is asked of the window.
        let gone = last_turns(&serial, &vault, WAIT, || Err(conflict()), || Ok(()));
        assert_eq!(code(gone.err().unwrap()), "conflict");

        // The job is paused with words that fit: the folder is not the problem, Resume is the way.
        let paused = paused_by(&busy());
        assert_eq!(paused["code"], "vault_busy");
        assert!(paused["message"].as_str().unwrap().contains("resume"), "{paused}");
        assert_eq!(paused["detail"], Value::Null);
    }

    #[test]
    fn unwritten_work_stops_the_step_before_a_restart() {
        use crate::flush::Answer;
        // The window said that something could not be written, or was still writing when the wait
        // ended: the step is refused, with the words and the blocker the window knows.
        for answer in [Answer::Unsaved, Answer::Writing] {
            let refused = json!(written(answer).unwrap_err());
            assert_eq!(refused["code"], "vault_busy", "{answer:?}");
            assert_eq!(refused["detail"], json!({"kind":"busy","blockers":["unsaved"]}));
            assert!(refused["message"].as_str().unwrap().contains("could not be saved"));
        }
        // Everything written, or no window at all: the step goes on.
        assert!(written(Answer::Written).is_ok());
        assert!(written(Answer::Silent).is_ok());
    }

    #[test]
    fn a_job_refused_at_its_end_stays_resumable() {
        // A decryption whose last stage was refused: every file is done, the stage is still "files",
        // the job is paused and says why. Resume is offered for exactly this state.
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let e = c.register(&tmp.path().join("vault"), None).unwrap();
        let db = db_for(&c, &e).unwrap();
        db.execute("UPDATE migration SET stage='files'", []).unwrap();
        let mut job = json!({"id":"j","kind":"decrypt","phase":"running","canPause":true,"error":null});
        let refused: Result<()> = written(crate::flush::Answer::Unsaved);
        job["phase"] = json!("paused");
        job["error"] = paused_by(&refused.unwrap_err());
        save(&db, &job).unwrap();
        assert_eq!(stage(&db).unwrap(), "files");
        let kept = value(&db, "job").unwrap();
        assert_eq!(kept["phase"], "paused");
        assert_eq!(kept["error"]["code"], "vault_busy");
        assert_eq!(kept["error"]["message"], "Some changes could not be saved. Save or discard them, then resume.");
        // Any other failure keeps its old words.
        assert_eq!(paused_by(&conflict())["code"], "storage_failure");
        // A job that could not begin: the vault is in use, and nothing is said about files.
        let waiting = paused_by(&in_use());
        assert_eq!(waiting["code"], "vault_busy");
        assert!(waiting["message"].as_str().unwrap().contains("in use") && !waiting["message"].as_str().unwrap().contains("Every file"));
        let vault = Mutex::new(());
        let stalled = vault.lock().unwrap();
        let started = Instant::now();
        assert!(first_turn(&vault, Instant::now() + Duration::from_millis(200), || false).is_err());
        assert!(started.elapsed() >= Duration::from_millis(200));
        // The session closes: the wait ends at once.
        let started = Instant::now();
        assert!(first_turn(&vault, Instant::now() + Duration::from_secs(30), || true).is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
        drop(stalled);
        assert!(first_turn(&vault, Instant::now(), || false).is_ok());
    }

    #[test]
    fn round_two_inactive_export() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let e = c.register(&tmp.path().join("vault"), None).unwrap();
        c.initialize_with_hello(&e, Some("violet grass blue ocean yellow"), false).unwrap();
        let dest = e.path.join("export");
        fs::create_dir(&dest).unwrap();
        drop(c);
        let c = Catalog::open(tmp.path()).unwrap();
        assert!(c.protected_destination(&dest.canonicalize().unwrap()).unwrap());
        assert!(!c.protected_destination(&tmp.path().canonicalize().unwrap()).unwrap());
    }
    #[test]
    fn last_round_opml() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let e = c.register(&tmp.path().join("vault"), None).unwrap();
        c.initialize_with_hello(&e, Some("violet grass blue ocean yellow"), false).unwrap();
        let file = e.path.join("feeds.opml");
        assert!(crate::services::check_destination(Some(&c), &file).is_err());
        assert!(crate::services::check_destination(Some(&c), &tmp.path().join("ok.opml")).is_ok());
    }
    #[test]
    fn round_two_recovery_reuse() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let e = c.register(&tmp.path().join("v"), None).unwrap();
        let phrase = "violet grass blue ocean yellow";
        let recovery = c.initialize_with_hello(&e, Some(phrase), false).unwrap().unwrap();
        let current = json!({"kind":"recovery","recoveryKey":recovery.as_str()});
        c.authenticate(&e, &current).unwrap();
        assert!(reused(&c, &e, &current, phrase).unwrap());
        assert!(reused(&c, &e, &json!({"kind":"hello"}), phrase).unwrap());
    }
    #[test]
    fn round_two_settings_cycle() {
        let tmp = tempfile::tempdir().unwrap();
        let db = Connection::open_in_memory().unwrap();
        let file = tmp.path().join("pdf.json");
        for value in [r#"{"paper":"A4"}"#, r#"{"paper":"Letter"}"#] {
            fs::write(&file, value).unwrap();
            clean(tmp.path(), &db, false).unwrap();
            clean(tmp.path(), &db, true).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), value);
        }
    }
    #[test]
    fn round_two_restore_stage() {
        let tmp = tempfile::tempdir().unwrap();
        let db = Connection::open_in_memory().unwrap();
        let file = tmp.path().join("pdf.json");
        fs::write(&file, "[123]").unwrap();
        clean(tmp.path(), &db, false).unwrap();
        let stage = tmp.path().join(format!("clipperfeed-pdf.json.stage-{}", uuid::Uuid::new_v4()));
        fs::write(&stage, "[12").unwrap();
        clean(tmp.path(), &db, true).unwrap();
        clean(tmp.path(), &db, false).unwrap();
        assert!(!stage.exists());
    }
    #[test]
    fn round_two_legacy_restore() {
        let tmp = tempfile::tempdir().unwrap();
        let db = Connection::open_in_memory().unwrap();
        let file = tmp.path().join("pdf.json");
        fs::write(&file, "[123]").unwrap();
        clean(tmp.path(), &db, false).unwrap();
        fs::write(&file, "[12").unwrap();
        clean(tmp.path(), &db, true).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"[123]");
        assert_eq!(db.query_row("SELECT data FROM settings_conflicts", [], |r| r.get::<_, Vec<u8>>(0)).unwrap(), b"[12");
    }
    #[test]
    fn review_restore_settings() {
        let tmp=tempfile::tempdir().unwrap();
        let db=Connection::open_in_memory().unwrap();
        let path=tmp.path().join("favorites.json");
        fs::write(&path,b"[123]").unwrap();
        clean(tmp.path(),&db,false).unwrap();
        clean(tmp.path(),&db,true).unwrap();
        fs::write(&path,b"[12").unwrap();
        clean(tmp.path(),&db,true).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"[123]");
        fs::write(&path,b"[]").unwrap();
        assert!(clean(tmp.path(),&db,true).is_err());
    }
    /// A settings file that broke before the encryption does not keep the vault from opening after it.
    #[test]
    fn a_broken_settings_file_does_not_stop_the_unlock() {
        let tmp = tempfile::tempdir().unwrap();
        let db = Connection::open_in_memory().unwrap();
        for (name, broken) in [("favorites.json", &b"{\"feeds\":["[..]), ("read-later.json", &[0xff, 0xfe][..]), ("pdf.json", &b""[..])] {
            fs::write(tmp.path().join(name), broken).unwrap();
            clean(tmp.path(), &db, false).unwrap();
            assert!(!tmp.path().join(name).exists());
            assert_eq!(db.query_row("SELECT data FROM settings_conflicts WHERE name=?", [name], |r| r.get::<_, Vec<u8>>(0)).unwrap(), broken);
            clean(tmp.path(), &db, true).unwrap();
            assert!(!tmp.path().join(name).exists());
        }
    }
    #[test]
    fn migration_pages_are_scoped() {
        let items = vec![json!("A"), json!("B")];
        let mut r = json!({"vaultId":"one","limit":1});
        let first = page(&r, "uncertain", items.clone()).unwrap();
        r["cursor"] = first["nextCursor"].clone();
        assert_eq!(
            page(&r, "uncertain", items.clone()).unwrap()["items"],
            json!(["B"])
        );
        assert!(page(&r, "untouched", items.clone()).is_err());
        assert!(page(&r, "uncertain", vec![json!("C")]).is_err());
        r["vaultId"] = json!("two");
        assert!(page(&r, "uncertain", items).is_err());
    }
    #[test]
    fn migration_lifecycle() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let root = base.join("vault");
        let c = Catalog::open(base).unwrap();
        let e = c.register(&root, None).unwrap();
        c.select(&e.vault_id).unwrap();
        drop(c);
        let c = Catalog::open(base).unwrap();
        let dir = c.dir().unwrap();
        let file = dir.join("vault.db");
        let service = c.service(&e).unwrap();
        let state = crate::build_state(file.clone(), Some(dir.join("config.json"))).unwrap();
        let note = service
            .write_clip(&clipperfeed_core::WriteClipInput {
                body: "SyntheticNoteعربي".into(),
                title: "example".into(),
                ..Default::default()
            })
            .unwrap();
        drop(state);
        let original = fs::read(e.path.join(&note.relative_path)).unwrap();
        fs::write(dir.join("favorites.json"), br#"{"feeds":[]}"#).unwrap();
        fs::create_dir_all(dir.join("deleted-clips")).unwrap();
        fs::write(dir.join("deleted-clips/example.md"), b"deleted").unwrap();
        let mut db = db_for(&c, &e).unwrap();
        let phrase = "violet grass blue ocean yellow";
        let recovery = setup(&db, &e, phrase, None, false).unwrap();
        assert!(!c.protected(&e));
        assert_eq!(stage(&db).unwrap(), "setup");
        let (info, _, wrap) = credentials(&db).unwrap();
        assert!(info.unlock_recovery("no", &wrap).is_err());
        let key = Arc::new(info.unlock_recovery(&recovery, &wrap).unwrap());
        db.execute("UPDATE migration SET stage='install'", [])
            .unwrap();
        recover(&c, &e).unwrap();
        recover(&c, &e).unwrap();
        c.checked(&e).unwrap();
        storage::bind(&e.path, &file, Some(key.clone()));
        assert!(!unlock(&c, &e, &key).unwrap());
        // "Never on this computer" is on for this key. A new key and the end of the encryption take it away.
        #[cfg(windows)]
        {
            crate::device::enable(&c, &e, &key).unwrap();
            assert!(crate::device::enabled(&c, &e.vault_id));
        }
        assert!(!dir.join("favorites.json").exists());
        assert!(!dir.join("deleted-clips/example.md").exists());
        let p = migrate::scan(&e.path, false, &[]).unwrap();
        migrate::prepare(&mut db, &p.items).unwrap();
        // Simulate folder locks before starting and at a forced turn boundary.
        c.bump_folders().unwrap();
        let epoch = c.session_epoch();
        check_turn(&c, &e, epoch).unwrap();
        let library = crate::library::LibraryState::open(&file).unwrap();
        assert_eq!(library.rows(&service).unwrap().len(), 1);
        // Force a turn boundary before the file, without depending on disk speed.
        let yielded = AtomicBool::new(false);
        convert(&e, "encrypt", &key, None, None, &mut db,
            |_, _, _| yielded.load(Ordering::Acquire),
            || {
                assert!(!yielded.swap(true, Ordering::AcqRel));
                assert_eq!(fs::read(e.path.join(&note.relative_path)).unwrap(), original);
                c.bump_folders()?;
                check_turn(&c, &e, epoch)?;
                Ok(true)
            }).unwrap();
        assert!(yielded.load(Ordering::Acquire));
        assert_eq!(count(&db, "converted").unwrap(), 1);
        check_turn(&c, &e, epoch).unwrap();
        c.privacy.locked.store(true, Ordering::Release);
        assert!(check_turn(&c, &e, epoch).is_err());
        c.privacy.locked.store(false, Ordering::Release);
        c.bump().unwrap();
        assert!(check_turn(&c, &e, epoch).is_err());
        let other = c.register(&base.join("other"), None).unwrap();
        *c.active.lock().unwrap() = Some(other.vault_id);
        assert!(check_turn(&c, &e, c.session_epoch()).is_err());
        *c.active.lock().unwrap() = Some(e.vault_id.clone());
        library.vault_changed();
        assert_eq!(library.rows(&service).unwrap().len(), 1);
        drop(library);
        let replacement = "orchard bicycle pencil copper hillside";
        let new_secret = setup(&db, &e, replacement, Some(&key), false).unwrap();
        let (info, pass, wrap) = credentials(&db).unwrap();
        assert!(info.unlock_passphrase(phrase, &pass).is_err());
        assert!(info.unlock_passphrase(replacement, &pass).is_ok());
        let next = Arc::new(info.unlock_recovery(&new_secret, &wrap).unwrap());
        db.execute("UPDATE migration SET stage='install'", [])
            .unwrap();
        recover(&c, &e).unwrap();
        assert!(!crate::device::enabled(&c, &e.vault_id), "the copy of the old key is gone after a re-encryption");
        #[cfg(windows)]
        crate::device::enable(&c, &e, &next).unwrap();
        storage::bind(&e.path, &file, Some(next.clone()));
        unlock(&c, &e, &next).unwrap();
        let cipher = e.path.join(format!("{}.age", note.relative_path));
        assert_eq!(
            storage::decode(&cipher, &fs::read(&cipher).unwrap()).unwrap(),
            original
        );
        for new in [Some(next.as_ref()), None] {
            if new.is_none() {
                db.execute("UPDATE migration SET stage='reverse',carry=NULL", [])
                    .unwrap();
                assert!(!unlock(&c, &e, &next).unwrap());
                assert!(c.protected(&e));
                assert_eq!(stage(&db).unwrap(), "files");
                assert!(cipher.is_file());
            }
            let p = migrate::scan(&e.path, true, &[]).unwrap();
            migrate::prepare(&mut db, &p.items).unwrap();
            Run {
                root: &e.path,
                old: Some(if new.is_some() { &key } else { &next }),
                new,
                export: None,
            }
            .execute(&mut db, |_, _| true)
            .unwrap();
            assert_eq!(count(&db, "converted").unwrap(), 1);
        }
        // The original plaintext hash is in history. A different job cannot authorize it.
        let library = crate::library::LibraryState::open(&file).unwrap();
        let code = |error: ClipError| json!(error)["code"].clone();
        assert_eq!(code(library.rows(&service).err().unwrap()), "conflict");
        save(&db, &json!({"kind":"decrypt"})).unwrap();
        let digest: Vec<u8> = db.query_row("SELECT digest FROM work", [], |r| r.get(0)).unwrap();
        db.execute("UPDATE work SET digest=zeroblob(32)", []).unwrap();
        assert_eq!(code(library.rows(&service).err().unwrap()), "conflict");
        db.execute("UPDATE work SET digest=?", [digest]).unwrap();
        assert_eq!(library.rows(&service).unwrap().len(), 1);
        drop(library);
        db.execute("UPDATE migration SET stage='reverse',carry=NULL", [])
            .unwrap();
        assert!(unlock(&c, &e, &next).unwrap());
        assert!(!c.protected(&e));
        assert!(!crate::device::enabled(&c, &e.vault_id), "no copy of the key is left when the encryption is removed");
        assert_eq!(original, fs::read(e.path.join(note.relative_path)).unwrap());
        assert_eq!(
            fs::read(dir.join("deleted-clips/example.md")).unwrap(),
            b"deleted"
        );
        assert!(dir.join("favorites.json").exists());
        let plain = Connection::open(&file).unwrap();
        assert_eq!(plain.query_row("SELECT count(*) FROM sqlite_master WHERE name IN ('private_json','restoring_json')",
            [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }
}

#[cfg(all(test, windows))]
#[path = "migration_real_vault.rs"]
mod real_vault;

#[cfg(windows)]
pub fn clear_webview(c: &Catalog, local: &Path) -> Result<()> {
    if !c.dir()?.join("migration.db").exists() {
        return Ok(());
    }
    let Some(e) = c
        .list()?
        .into_iter()
        .find(|e| c.active().as_ref() == Some(&e.vault_id))
    else {
        return Ok(());
    };
    let db = db_for(c, &e)?;
    if stage(&db)? == "database" && value(&db, "job")?["kind"] == "encrypt" {
        let path = local.join("EBWebView");
        if path.try_exists().map_err(failed)? {
            crate::browser::wait_until_free(local, std::time::Duration::from_secs(10)).map_err(failed)?;
            // WebView subprocesses may still hold cache files after the browser
            // lock disappears. Require deletion before continuing encryption.
            const RETRIES: usize = 120;
            for attempt in 0..=RETRIES {
                match fs::remove_dir_all(&path) {
                    Ok(()) => break,
                    Err(err) if attempt < RETRIES && matches!(err.raw_os_error(), Some(5 | 32 | 33 | 145)) => {
                        std::thread::sleep(std::time::Duration::from_millis(500));
                    }
                    Err(err) => return Err(failed(err)),
                }
            }
        }
    }
    Ok(())
}
