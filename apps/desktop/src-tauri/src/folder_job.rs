//! Folder conversions share the vault migration control lock, never its journal or restart.
use super::*;
use clipperfeed_core::{
    folder_keys::{self, FolderState},
    vault::FolderSecret,
};
use uuid::Uuid;

#[path = "folder_arrivals.rs"]
pub(crate) mod arrivals;

struct Setup {
    vault: String,
    generation: i64,
    path: String,
    key: Arc<Vault>,
    password: Zeroizing<String>,
    pass: Vec<u8>,
    recovery: Vec<u8>,
    hello: bool,
}
static SETUP: Mutex<Option<Setup>> = Mutex::new(None);
static STOP: Mutex<Option<(&'static str, String)>> = Mutex::new(None);

pub(super) fn forget() {
    SETUP.lock().unwrap().take();
}

pub(crate) fn schema(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS folder_jobs(
        vault TEXT NOT NULL, path TEXT NOT NULL, id TEXT NOT NULL, stage TEXT NOT NULL,
        job TEXT NOT NULL, result TEXT, PRIMARY KEY(vault,path));
        CREATE UNIQUE INDEX IF NOT EXISTS one_conversion ON folder_jobs(vault) WHERE stage!='done';").map_err(failed)
}

struct Task {
    path: String,
    id: Uuid,
    stage: String,
    job: Value,
}
impl Task {
    fn dir(&self, c: &Catalog, e: &Entry) -> Result<PathBuf> {
        Ok(directory(&c.base, &e.vault_id)?
            .join("folders")
            .join(self.id.to_string()))
    }
    fn save(&self, c: &Catalog, stage: &str, result: Option<Value>) -> Result<()> {
        let db = c.db.lock().map_err(failed)?;
        let tx = db.unchecked_transaction().map_err(failed)?;
        tx.execute(
            "INSERT INTO folder_jobs(vault,path,id,stage,job,result) VALUES(?,?,?,?,?,?)
             ON CONFLICT(vault,path) DO UPDATE SET id=excluded.id,stage=excluded.stage,job=excluded.job,result=excluded.result",
            params![self.job["vaultId"].as_str(),self.path,self.id.to_string(),stage,self.job.to_string(),result.map(|r| r.to_string())]
        ).map_err(failed)?;
        let vault = field(&self.job, "vaultId")?;
        if stage == "done" && !self.protect() {
            crate::inbox::clear_folder_receipts(&tx, vault, &self.id.to_string())?;
            tx.execute(
                "DELETE FROM folders WHERE vault=? AND id=?",
                params![vault, self.id.to_string()],
            )
            .map_err(failed)?;
        } else if stage != "install" {
            tx.execute(
                "INSERT OR REPLACE INTO folders(vault,id,path,state,job) VALUES(?,?,?,?,?)",
                params![
                    vault,
                    self.id.to_string(),
                    self.path,
                    if stage == "done" {
                        "protected"
                    } else {
                        "converting"
                    },
                    (stage != "done").then(|| self.job.to_string())
                ],
            )
            .map_err(failed)?;
        }
        tx.commit().map_err(failed)
    }
    fn protect(&self) -> bool {
        self.job["kind"] == "folder_protect"
    }
}

fn lookup(c: &Catalog, vault: &str, path: Option<&str>) -> Result<Option<Task>> {
    let row = c.db.lock().map_err(failed)?.query_row(
        "SELECT path,id,stage,job FROM folder_jobs WHERE vault=?1 AND ((?2 IS NULL AND stage!='done') OR path=?2)",
        params![vault,path],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))
    ).optional().map_err(failed)?;
    row.map(|(path, id, stage, job)| {
        Ok(Task {
            path,
            id: id.parse().map_err(failed)?,
            stage,
            job: serde_json::from_str(&job).map_err(failed)?,
        })
    })
    .transpose()
}
pub(crate) fn guard_move(c: &Catalog, vault: &str, path: &str) -> Result<()> {
    if let Some(task) = lookup(c, vault, None)? {
        if crate::library::within(&task.path, path) || crate::library::within(path, &task.path) {
            return Err(busy());
        }
    }
    Ok(())
}

pub(super) fn allow_vault(c: &Catalog, e: &Entry) -> Result<()> {
    if lookup(c, &e.vault_id, None)?.is_some() {
        return Err(busy());
    }
    if crate::obsidian_import::filling(&e.vault_id).is_some() {
        return Err(ClipError::new("vault_busy", "Files are being imported into this vault. Wait until the import is finished."));
    }
    Ok(())
}
pub(crate) fn allow_folder(c: &Catalog, e: &Entry) -> Result<()> {
    allow_vault(c, e)?;
    let file = c.base.join("vaults").join(&e.vault_id).join("migration.db");
    if file.try_exists().map_err(failed)?
        && stage(
            &Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(failed)?,
        )? != "idle"
    {
        return Err(busy());
    }
    Ok(())
}

fn locked() -> ClipError {
    ClipError::new("folder_locked", "Unlock this folder first.")
}
fn wrong() -> ClipError {
    ClipError::new("wrong_secret", "Check the password or recovery key.")
}
fn rel(path: &str) -> String {
    format!("clips/{path}")
}
fn validate(path: &str) -> Result<()> {
    if path.contains([':', '\\'])
        || path.split('/').any(|p| {
            p.is_empty() || p.ends_with(['.', ' ']) || p.eq_ignore_ascii_case(".clipperfeed")
        })
    {
        return Err(conflict());
    }
    Ok(())
}
fn scan(e: &Entry, path: &str, encrypted: bool, include: &[String]) -> Result<migrate::Plan> {
    validate(path)?;
    migrate::scan_in(
        &e.path,
        encrypted,
        include,
        migrate::Scope {
            only: Some(&rel(path)),
            skip: &[],
        },
    )
    .map_err(failed)
}

fn protection_plan(
    e: &Entry,
    path: &str,
    encrypted: bool,
    include: &[String],
) -> Result<migrate::Plan> {
    let mut plain = scan(e, path, false, include)?;
    if !encrypted {
        return Ok(plain);
    }
    let mut sealed = scan(e, path, true, &[])?;
    let existing: std::collections::HashSet<_> =
        sealed.items.iter().map(|i| i.path.clone()).collect();
    for mut item in plain.items.drain(..) {
        if existing.contains(&item.path) {
            continue;
        }
        if item.reason.is_none() {
            // A kept shared picture already has a sealed copy. Only that copy changes keys.
            if existing.contains(&format!("{}.age", item.path)) && item.keep {
                item.reason = Some("shared_picture");
                item.keep = false;
            } else {
                item.group = "plain_source";
            }
        }
        sealed.items.push(item);
    }
    sealed.issues.extend(plain.issues);
    sealed.outside_pictures = plain.outside_pictures;
    Ok(sealed)
}

fn check(c: &Catalog, e: &Entry, path: &str, include: &[String]) -> Result<(migrate::Plan, Value)> {
    let mut blockers = Vec::new();
    let mut plan = migrate::Plan::default();
    if path.is_empty() {
        blockers.push(json!({"path":"","reason":"root"}));
    } else {
        validate(path)?;
        let mut prefix = String::new();
        for part in path.split('/') {
            if !prefix.is_empty() {
                prefix.push('/')
            }
            prefix.push_str(part);
            if folder_keys::folder_state(&e.path, &prefix) != FolderState::Normal {
                blockers.push(json!({"path":prefix,"reason":"nested"}));
                break;
            }
        }
    }
    if let Err(error) = allow_folder(c, e) {
        if json!(error)["code"] != "vault_busy" {
            return Err(error);
        }
        blockers.push(json!({"path":lookup(c,&e.vault_id,None)?.map(|t|t.path).or_else(||crate::obsidian_import::filling(&e.vault_id)).unwrap_or_default(),"reason":"job_running"}));
    }
    if blockers.is_empty() {
        plan = protection_plan(e, path, c.protected(e), include)?;
        for p in &plan.own_key {
            blockers.push(json!({"path":p.split_once('/').map(|(_,s)|s).unwrap_or(p),"reason":"contains_protected"}))
        }
        for (p, _) in plan.blocked() {
            blockers.push(json!({"path":p,"reason":"in_use"}))
        }
        for item in &plan.items {
            if matches!(item.reason, Some("online_only" | "too_large")) {
                blockers.push(json!({"path":item.path,"reason":if item.reason==Some("online_only"){"online_only"}else{"in_use"}}))
            }
        }
        let bytes = plan
            .items
            .iter()
            .filter(|i| i.reason.is_none())
            .map(|i| i.size_bytes + 4096)
            .sum::<u64>();
        if migrate::space(&e.path).map_err(failed)? < bytes {
            blockers.push(json!({"path":path,"reason":"in_use"}))
        }
    }
    let clips = plan
        .items
        .iter()
        .filter(|i| {
            i.reason.is_none()
                && i.path
                    .to_lowercase()
                    .trim_end_matches(".age")
                    .ends_with(".md")
        })
        .count();
    let pictures = plan.items.iter().filter(|i| i.reason.is_none()).count() - clips;
    let notes = plan
        .items
        .iter()
        .filter(|i| i.reason.is_some() && i.path.to_lowercase().ends_with(".md"))
        .count();
    let shared = plan.items.iter().filter(|i| i.keep).count() + plan.outside_pictures.len();
    Ok((
        plan,
        json!({"clips":clips,"pictures":pictures,"otherNotes":notes,"sharedPictures":shared,"blockers":blockers,"helloAvailable":crate::hello::check()}),
    ))
}

fn install(c: &Catalog, e: &Entry, t: &Task, s: &Setup, typed: &str) -> Result<()> {
    let v = c.service(e)?;
    let spare = t.dir(c, e)?.join("spare");
    fs::create_dir_all(&spare).map_err(failed)?;
    let key = &s.key;
    let info = key.info();
    let blob = if s.hello {
        Some(hello_blob(key)?)
    } else {
        None
    };
    for (name, data) in [
        ("passphrase.age", s.pass.as_slice()),
        ("recovery.age", &s.recovery),
        ("folder.json", &info.json()),
    ] {
        clipperfeed_core::config::atomic_write(&spare.join(name), data).map_err(failed)?;
    }
    let pin = t.id.to_string();
    t.save(c, "install", None)?;
    {
        let db = c.db.lock().map_err(failed)?;
        let tx = db.unchecked_transaction().map_err(failed)?;
        tx.execute("INSERT INTO pins VALUES(?,?)", params![pin, info.json()])
            .map_err(failed)?;
        if let Some(blob) = blob {
            tx.execute("INSERT INTO hello VALUES(?,?)", params![pin, blob])
                .map_err(failed)?;
        }
        tx.commit().map_err(failed)?;
    }
    v.seal_folder(&t.path, key.clone(), &s.pass, &s.recovery)
        .map_err(failed)?;
    // seal_folder has already compared disk bytes. Open both from disk before the first conversion.
    v.unlock_folder(&t.path, Some(info), FolderSecret::Password(&s.password))
        .map_err(failed)?;
    v.unlock_folder(&t.path, Some(info), FolderSecret::RecoveryKey(typed))
        .map_err(failed)?;
    t.save(c, "files", None)
}
fn authenticate(c: &Catalog, e: &Entry, path: &str, how: &Value) -> Result<Uuid> {
    let v = c.service(e)?;
    let info = v.keyed_folder_info(path).map_err(failed)?;
    if storage::folder_key(&e.path.join(rel(path))).is_none_or(|k| k.info() != &info) {
        return Err(locked());
    }
    let pin = info.id().to_string();
    if c.pin(&pin)?.as_ref() != Some(&info)
        || crate::sealed_folders::remembered(c, &e.vault_id, path)?.as_deref() != Some(pin.as_str())
    {
        return Err(conflict());
    }
    crate::sealed_folders::authenticate(c, &v, path, &info, how)?;
    Ok(info.id())
}
fn cleanup(c: &Catalog, e: &Entry, t: &Task) -> Result<()> {
    let pin = t.id.to_string();
    let spare = t.dir(c, e)?.join("spare");
    for name in ["passphrase.age", "recovery.age", "folder.json"] {
        if let Err(err) = fs::remove_file(spare.join(name)) {
            if err.kind() != std::io::ErrorKind::NotFound {
                return Err(failed(err));
            }
        }
    }
    // Copies in another vault use the same public identity. Do not revoke
    // their unlock method or remove a vault's own pin on an id collision.
    let shared:bool=c.db.lock().map_err(failed)?.query_row(
        "SELECT EXISTS(SELECT 1 FROM folders WHERE id=?1 AND vault!=?2 UNION ALL SELECT 1 FROM vaults WHERE id=?1)",
        params![pin,e.vault_id],|r|r.get(0)).map_err(failed)?;
    if !shared {
        hello_drop(c, &pin)?;
        c.db.lock()
            .map_err(failed)?
            .execute("DELETE FROM pins WHERE id=?", [&pin])
            .map_err(failed)?;
    }
    Ok(())
}

pub(super) fn recover(c: &Catalog, e: &Entry) -> Result<()> {
    if running() {
        return Ok(());
    }
    let Some(mut t) = lookup(c, &e.vault_id, None)? else {
        return Ok(());
    };
    validate(&t.path)?;
    let v = c.service(e)?;
    if v.portable_id().map_err(failed)? != e.vault_id {
        return Err(changed());
    }
    if t.stage == "install" {
        v.clear_folder_key_stages(&t.path).map_err(failed)?;
        if !e
            .path
            .join(rel(&t.path))
            .join(".clipperfeed")
            .try_exists()
            .map_err(failed)?
        {
            cleanup(c, e, &t)?;
            c.db.lock()
                .map_err(failed)?
                .execute(
                    "DELETE FROM folder_jobs WHERE vault=? AND stage='install'",
                    [&e.vault_id],
                )
                .map_err(failed)?;
            return Ok(());
        }
    }
    if t.stage == "retiring" {
        // An inbox arrival or a crash can stop retirement before any key was
        // removed. In that case re-scan after unlock before trying again.
        let keys = e.path.join(rel(&t.path)).join(".clipperfeed/keys");
        if !keys.join("passphrase.age").try_exists().map_err(failed)?
            || !keys.join("recovery.age").try_exists().map_err(failed)?
        {
            return retire(c, e, &mut t);
        }
        t.job["phase"] = json!("paused");
        return t.save(c, "files", None);
    }
    if t.job["phase"] == "running" {
        t.job["phase"] = json!("paused");
        t.save(c, "files", None)?;
    }
    Ok(())
}

fn retire(c: &Catalog, e: &Entry, t: &mut Task) -> Result<()> {
    let v = c.service(e)?;
    if e.path
        .join(rel(&t.path))
        .join(".clipperfeed/folder.json")
        .try_exists()
        .map_err(failed)?
    {
        let info = v.keyed_folder_info(&t.path).map_err(failed)?;
        if info.id() != t.id || c.pin(&t.id.to_string())?.as_ref() != Some(&info) {
            return Err(conflict());
        }
    }
    v.retire_folder_keys(&t.path).map_err(failed)?;
    cleanup(c, e, t)?;
    let db = migrate::journal(&t.dir(c, e)?.join("job.db")).map_err(failed)?;
    finish(c, t, &db)
}

fn finish(c: &Catalog, t: &mut Task, db: &Connection) -> Result<()> {
    let shared = count_work(db, "keep=1 AND outcome='converted'")?;
    let result = json!({"kind":if t.protect(){"encrypt"}else{"decrypt"},"converted":count(db,"converted")?,
        "skipped":count(db,"skipped")?+shared,"failed":count(db,"failed")?,"attention":shared+count_work(db,"outcome='skipped' AND reason!='not_ours'")?,
        "leftovers":["onedrive_history","onedrive_bin","recycle_bin","backups","shadow_copies","search_index"],
        "folder":null,"recoveryKey":null,"finishedAt":chrono::Utc::now().timestamp()});
    t.job["phase"] = json!("done");
    t.job["canPause"] = json!(false);
    t.save(c, "done", Some(result))
}

fn files(c: &Catalog, e: &Entry, path: &str, r: &Value) -> Result<Value> {
    let t = lookup(c, &e.vault_id, Some(path))?.ok_or_else(conflict)?;
    if (t.protect() || t.stage != "done")
        && storage::folder_key(&e.path.join(rel(path))).is_none_or(|k| k.info().id() != t.id)
    {
        return Err(locked());
    }
    let db = migrate::journal(&t.dir(c, e)?.join("job.db")).map_err(failed)?;
    let group = field(r, "group")?;
    let rows=db.prepare("SELECT path,reason FROM work WHERE outcome=?1 UNION ALL SELECT path,'shared_picture' FROM work WHERE ?1='skipped' AND keep=1 AND outcome='converted' ORDER BY path").map_err(failed)?
        .query_map([group],|row|Ok(json!({"path":row.get::<_,String>(0)?,"reason":row.get::<_,Option<String>>(1)?,"outcome":group}))).map_err(failed)?
        .collect::<rusqlite::Result<Vec<_>>>().map_err(failed)?;
    page(r, group, rows)
}

fn run(app: &tauri::AppHandle, cmd: &str, r: &Value) -> Result<Value> {
    let c = app.state::<Catalog>();
    c.check(r)?;
    let e = c.entry(field(r, "vaultId")?)?;
    let path = r["path"].as_str().ok_or_else(conflict)?;
    if cmd == "folder_protect_check" {
        return Ok(check(&c, &e, path, &[])?.1);
    }
    validate(path)?;
    if cmd == "folder_job_files" {
        return files(&c, &e, path, r);
    }
    let _control = turn_only(&CONTROL, Instant::now() + WAIT)?;
    let _serial = turn_only(&c.privacy.serial, Instant::now() + WAIT)?;
    c.check(r)?;
    if cmd == "folder_protect_cancel" {
        let mut slot = SETUP.lock().map_err(failed)?;
        if slot
            .as_ref()
            .is_some_and(|s| s.vault == e.vault_id && s.path == path)
        {
            slot.take();
        }
        return Ok(Value::Null);
    }
    allow_folder(&c, &e)?;
    let protect = cmd != "folder_unprotect_start";
    let include: Vec<String> = r
        .get("include")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(failed)?
        .unwrap_or_default();
    if cmd == "folder_protect_setup" {
        if !check(&c, &e, path, &[])?.1["blockers"]
            .as_array()
            .unwrap()
            .is_empty()
        {
            return Err(conflict());
        }
        let password = Zeroizing::new(field(r, "password")?.to_owned());
        folder_keys::check_password(&password).map_err(|_| {
            ClipError::new(
                "weak_passphrase",
                "Use five different random words and at least 20 characters.",
            )
        })?;
        let hello = r["hello"] == true;
        if hello && !crate::hello::check() {
            return Err(unsupported());
        }
        let key = Arc::new(Vault::generate(Uuid::new_v4()).map_err(failed)?);
        let pass = key.wrap_passphrase(&password).map_err(failed)?;
        let (secret, recovery) = key.wrap_recovery().map_err(failed)?;
        c.check(r)?;
        *SETUP.lock().map_err(failed)? = Some(Setup {
            vault: e.vault_id,
            generation: c.epoch(),
            path: path.into(),
            key,
            password,
            pass,
            recovery,
            hello,
        });
        return Ok(json!({"recoveryKey":secret.as_str()}));
    }
    let state = app
        .state::<crate::AppStateHandle>()
        .clone_state()
        .map_err(failed)?;
    let _closing = last_write(app)?;
    let (_inbox, _vault) = at_rest(&c, &state.vault, Instant::now() + WAIT)?;
    c.check(r)?;
    if c.service(&e)?.portable_id().map_err(failed)? != e.vault_id {
        return Err(changed());
    }
    let mut slot = SETUP.lock().map_err(failed)?;
    let (id, mut p) = if protect {
        let s = slot
            .as_ref()
            .filter(|s| s.path == path && s.vault == e.vault_id && s.generation == c.epoch())
            .ok_or_else(conflict)?;
        let opened = s
            .key
            .info()
            .unlock_recovery(field(r, "recoveryKey")?.trim(), &s.recovery)
            .map_err(|_| wrong())?;
        proof(&s.key, &opened)?;
        let (plan, info) = check(&c, &e, path, &include)?;
        if !info["blockers"].as_array().unwrap().is_empty() {
            return Err(conflict());
        }
        (s.key.info().id(), plan)
    } else {
        let id = authenticate(&c, &e, path, &r["current"])?;
        check_deleted(&c, &e, id)?;
        (id, clear(scan(&e, path, true, &[])?, true, "try again")?)
    };
    let total = p.items.iter().filter(|i| i.reason.is_none()).count();
    let job = json!({"id":Uuid::new_v4(),"vaultId":e.vault_id,"kind":if protect{"folder_protect"}else{"folder_unprotect"},
        "phase":"running","done":0,"total":total,"canPause":true,"current":null,"error":null,"startedAt":chrono::Utc::now().timestamp()});
    let task = Task {
        path: path.into(),
        id,
        stage: "files".into(),
        job,
    };
    let dir = task.dir(&c, &e)?;
    fs::create_dir_all(&dir).map_err(failed)?;
    let mut db = migrate::journal(&dir.join("job.db")).map_err(failed)?;
    for path in p.outside_pictures.drain(..) {
        p.items.push(migrate::Item {
            path,
            reason: Some("shared_picture"),
            group: "untouched",
            size_bytes: 0,
            keep: false,
            blocks: false,
            read_only: false,
        });
    }
    migrate::prepare(&mut db, &p.items).map_err(failed)?;
    if protect {
        install(
            &c,
            &e,
            &task,
            slot.as_ref().unwrap(),
            field(r, "recoveryKey")?.trim(),
        )?;
        slot.take();
    } else {
        task.save(&c, "files", None)?
    }
    storage::folder_previous(
        &e.path.join(rel(path)),
        c.privacy.key.lock().map_err(failed)?.clone(),
    );
    state.library.vault_changed();
    launch_task(app, e, task)
}

fn ready_to_remove(c: &Catalog, e: &Entry, path: &str, id: Uuid) -> Result<()> {
    let inbox = e.path.join(rel(path)).join(".clipperfeed/inbox");
    if inbox.try_exists().map_err(failed)? && inbox.read_dir().map_err(failed)?.next().is_some() {
        return Err(busy());
    }
    check_deleted(c, e, id)
}

fn check_deleted(c: &Catalog, e: &Entry, id: Uuid) -> Result<()> {
    let dir = directory(&c.base, &e.vault_id)?
        .join("folders")
        .join(id.to_string())
        .join("deleted-clips");
    crate::library::LibraryState::tidy_deleted(&dir);
    if dir.try_exists().map_err(failed)? && dir.read_dir().map_err(failed)?.next().is_some() {
        return Err(ClipError::new(
            "conflict",
            "Restore or clear this folder's deleted clips before removing protection.",
        ));
    }
    Ok(())
}

fn work(app: &tauri::AppHandle, c: &Catalog, e: &Entry, t: &mut Task, epoch: i64) -> Result<()> {
    let state = app
        .state::<crate::AppStateHandle>()
        .clone_state()
        .map_err(failed)?;
    // Unprotect is already inside inbox::retire_folder.
    let vault = turn(&state.vault, Instant::now() + WAIT)?;

    c.check_session(&e.vault_id, epoch)?;
    if vault.portable_id().map_err(failed)? != e.vault_id {
        return Err(changed());
    }
    if t.stage == "retiring" {
        let keys = e.path.join(rel(&t.path)).join(".clipperfeed/keys");
        if !keys.join("passphrase.age").try_exists().map_err(failed)?
            || !keys.join("recovery.age").try_exists().map_err(failed)?
        {
            return retire(c, e, t);
        }
        t.stage = "files".into();
        t.save(c, &t.stage, None)?;
    }
    let root = e.path.join(rel(&t.path));
    if !t.protect() {
        ready_to_remove(c, e, &t.path, t.id)?;
    }
    let folder = storage::folder_key(&root).ok_or_else(locked)?;
    if folder.info().id() != t.id
        || &vault.keyed_folder_info(&t.path).map_err(failed)? != folder.info()
    {
        return Err(conflict());
    }
    let key = if c.protected(e) {
        c.checked(e)?;
        Some(
            c.privacy
                .key
                .lock()
                .map_err(failed)?
                .clone()
                .ok_or_else(privacy::locked)?,
        )
    } else {
        None
    };
    storage::folder_previous(&root, key.clone());
    let (old, new) = if t.protect() {
        (key.as_deref(), Some(folder.as_ref()))
    } else {
        (Some(folder.as_ref()), key.as_deref())
    };
    let engine = Run {
        root: &e.path,
        export: None,
        old,
        new,
    };
    let mut db = migrate::journal(&t.dir(c, e)?.join("job.db")).map_err(failed)?;
    let include = db
        .prepare("SELECT path FROM work WHERE outcome IS NOT 'skipped' AND path LIKE '%.md'")
        .map_err(failed)?
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(failed)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(failed)?;
    let protecting = t.protect();
    let look = || -> Result<migrate::Plan> {
        let plan = clear(
            if protecting {
                protection_plan(e, &t.path, old.is_some(), &include)?
            } else {
                scan(e, &t.path, true, &[])?
            },
            old.is_some(),
            "resume",
        )?;
        if !plan.own_key.is_empty()
            || plan
                .items
                .iter()
                .any(|i| matches!(i.reason, Some("too_large" | "online_only")))
        {
            return Err(conflict());
        }
        Ok(plan)
    };
    engine.reconcile(&mut db, look()?).map_err(failed)?;
    db.execute(
        "UPDATE work SET outcome=NULL,reason=NULL WHERE outcome='failed'",
        [],
    )
    .map_err(failed)?;
    let total = count_work(&db, "outcome IS NOT 'skipped'")? as usize;
    t.job["total"] = json!(total);
    let job_id = t.job["id"].clone();
    let stopped = || {
        STOP.lock()
            .unwrap()
            .as_ref()
            .is_some_and(|(_, id)| job_id == *id)
            || CLOSING.load(Ordering::Acquire)
            || c.switching.load(Ordering::Acquire)
            || c.locked()
            || c.session_epoch() != epoch
            || storage::folder_key(&root).is_none()
    };
    engine
        .execute_in(
            &mut db,
            migrate::Scope {
                only: Some(&rel(&t.path)),
                skip: &[],
            },
            |done, n| {
                if stopped() {
                    return false;
                }
                if done % 10 == 0 {
                    let mut event = t.job.clone();
                    event["done"] = json!(total.saturating_sub(n - done));
                    let _ = app.emit("job-changed", json!({"job":event}));
                }
                true
            },
        )
        .map_err(failed)?;
    let stop = stopped();
    let converted = count(&db, "converted")?;
    if stop || count_work(&db, "outcome IS NULL")? > 0 || count(&db, "failed")? > 0 {
        t.job["done"] = json!(converted);
        return Err(conflict());
    }
    c.check_session(&e.vault_id, epoch)?;
    if &vault.keyed_folder_info(&t.path).map_err(failed)? != folder.info() {
        return Err(conflict());
    }
    let after = look()?;
    if old.is_some() && new.is_some() {
        // A sync restore can replace a converted file while the job is paused.
        for item in after.items.iter().filter(|i| i.reason.is_none()) {
            if item.group == "plain_source" {
                if item.keep {
                    continue;
                }
                return Err(conflict());
            }
            let file = e.path.join(&item.path);
            if item.size_bytes > vault_crypto::MAX_FILE as u64
                || !matches!(
                    new.unwrap().open(&fs::read(file).map_err(failed)?),
                    Ok(vault_crypto::Opened::Verified(_))
                )
            {
                db.execute("INSERT OR REPLACE INTO work(path,token,keep,outcome,reason) VALUES(?,?,0,'failed','changed_during')",params![item.path,Uuid::new_v4().to_string()]).map_err(failed)?;
                return Err(conflict());
            }
        }
    } else {
        engine.reconcile(&mut db, after).map_err(failed)?;
        if count_work(&db, "outcome IS NULL")? > 0 {
            return Err(conflict());
        }
    }
    if stopped() {
        return Err(busy());
    }
    t.job["done"] = json!(converted);
    if t.protect() {
        drop(vault);
        crate::sealed_folders::scrub(&state, &t.path)?;
        c.check_session(&e.vault_id, epoch)?;
        storage::folder_previous(&root, None);
        finish(c, t, &db)
    } else {
        ready_to_remove(c, e, &t.path, t.id)?;
        crate::library::documents::release_folder_drafts(&state, &folder)?;
        t.save(c, "retiring", None)?;
        t.stage = "retiring".into();
        retire(c, e, t)?;
        state.library.vault_changed();
        Ok(())
    }
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static CLOSING: AtomicBool = AtomicBool::new(false);
/// Counts the calls of [`stop`], for work that is not a job and so never clears `CLOSING`.
static STOPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(super) fn running() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

// Signal before the session waits for the inbox or vault held by the worker.
pub(crate) fn stop() {
    CLOSING.store(true, Ordering::Release);
    STOPS.fetch_add(1, Ordering::AcqRel);
}
fn launch_task(app: &tauri::AppHandle, e: Entry, mut t: Task) -> Result<Value> {
    let c = app.state::<Catalog>();
    let epoch = c.session_epoch();
    if ACTIVE.swap(true, Ordering::AcqRel) {
        return Err(busy());
    }
    CLOSING.store(false, Ordering::Release);
    STOP.lock().unwrap().take();
    t.job["phase"] = json!("running");
    t.job["error"] = Value::Null;
    if let Err(err) = t.save(&c, &t.stage, None) {
        ACTIVE.store(false, Ordering::Release);
        return Err(err);
    }
    let started = t.job.clone();
    let _ = app.emit("job-changed", json!({"job":started}));
    let app = app.clone();
    std::thread::spawn(move || {
        let c = app.state::<Catalog>();
        let result = if t.protect() {
            work(&app, &c, &e, &mut t, epoch)
        } else {
            crate::inbox::retire_folder(&app, &e, &t.path.clone(), || {
                work(&app, &c, &e, &mut t, epoch)
            })
        };
        if let Err(err) = result {
            let stop = STOP.lock().unwrap().take();
            t.job["phase"] = json!(stop.as_ref().map(|s| s.0).unwrap_or("paused"));
            if stop.is_none() {
                t.job["error"] = paused_by(&err)
            }
            let _ = t.save(&c, &t.stage, None);
        }
        ACTIVE.store(false, Ordering::Release);
        if c.check_session(&e.vault_id, epoch).is_ok() {
            let _ = app.emit("job-changed", json!({"job":t.job}));
            crate::library::documents::hub::changed(
                &app,
                &["folders", "clips", "tags", "categories", "home"],
            );
        }
    });
    Ok(started)
}

pub(crate) fn current(c: &Catalog) -> Result<Option<Value>> {
    if c.locked() {
        return Ok(None);
    }
    let Some(id) = c.active() else {
        return Ok(None);
    };
    Ok(lookup(c, &id, None)?.map(|t| t.job))
}

/// Notes that came into an unlocked folder and are not sealed yet, or could not be.
pub(crate) fn arrived(c: &Catalog, e: &Entry, path: &str, id: &str) -> Result<u64> {
    Ok(arrivals::readable(c, e, path, id.parse().map_err(failed)?)? as u64)
}

/// The session combines this with its own lock, Hello and waiting-save state.
pub(crate) fn status(c: &Catalog, e: &Entry, path: &str) -> Result<(Value, Value)> {
    let Some(task) = lookup(c, &e.vault_id, Some(path))? else {
        return Ok((Value::Null, Value::Null));
    };
    if crate::sealed_folders::remembered(c, &e.vault_id, path)?.as_deref()
        != Some(task.id.to_string().as_str())
    {
        return Ok((Value::Null, Value::Null));
    }
    if task.stage != "done" {
        return Ok((task.job, Value::Null));
    }
    let result: String =
        c.db.lock()
            .map_err(failed)?
            .query_row(
                "SELECT coalesce(result,'null') FROM folder_jobs WHERE vault=? AND path=?",
                params![e.vault_id, path],
                |r| r.get(0),
            )
            .map_err(failed)?;
    Ok((Value::Null, serde_json::from_str(&result).map_err(failed)?))
}

pub(crate) fn control(app: &tauri::AppHandle, cmd: &str, r: &Value) -> Result<Option<Value>> {
    let c = app.state::<Catalog>();
    let Some(vault) = c.active() else {
        return Ok(None);
    };
    let Some(mut t) = lookup(&c, &vault, None)? else {
        return Ok(None);
    };
    if t.job["id"] != r["jobId"] {
        return Ok(None);
    }
    c.check(&t.job)?;
    let e = c.entry(&vault)?;
    if cmd == "job_resume" {
        if t.stage != "retiring" && storage::folder_key(&e.path.join(rel(&t.path))).is_none() {
            return Err(locked());
        }
        return launch_task(app, e, t).map(Some);
    }
    let phase = if cmd == "job_cancel" {
        "cancelled"
    } else {
        "paused"
    };
    *STOP.lock().map_err(failed)? = Some((phase, field(r, "jobId")?.into()));
    t.job["phase"] = json!(phase);
    if !running() {
        let Some(mut latest) = lookup(&c, &vault, None)?.filter(|j| j.job["id"] == t.job["id"])
        else {
            return Err(conflict());
        };
        latest.job["phase"] = json!(phase);
        latest.save(&c, &latest.stage, None)?;
    }
    Ok(Some(t.job))
}

/// Called by the session after unlock, once it has given the vault turn back.
pub(crate) fn unlocked(app: &tauri::AppHandle, path: &str) -> Result<()> {
    let c = app.state::<Catalog>();
    let id = c.active().ok_or_else(changed)?;
    if let Some(t) = lookup(&c, &id, None)?.filter(|t| t.path == path) {
        let e = c.entry(&id)?;
        storage::folder_previous(
            &e.path.join(rel(path)),
            c.privacy.key.lock().map_err(failed)?.clone(),
        );
        if t.job["phase"] != "cancelled" && !running() {
            launch_task(app, e, t)?;
        }
    }
    Ok(())
}

macro_rules! commands{($($name:ident),*)=>{$(
#[tauri::command]
pub(crate) async fn $name(app:tauri::AppHandle,request:Value)->Result<Value>{
 tauri::async_runtime::spawn_blocking(move||run(&app,stringify!($name),&request)).await.map_err(failed)?
}
)*}}
commands!(
    folder_protect_check,
    folder_protect_setup,
    folder_protect_start,
    folder_protect_cancel,
    folder_unprotect_start,
    folder_job_files
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_protection_preserves_the_other_programs_notes_and_resumes() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let e = c.register(&tmp.path().join("vault"), None).unwrap();
        let root = e.path.join("clips/Private");
        fs::create_dir_all(&root).unwrap();
        let old = Vault::generate(Uuid::new_v4()).unwrap();
        let new = Vault::generate(Uuid::new_v4()).unwrap();
        fs::write(root.join("clip.md.age"), old.seal(b"clip").unwrap()).unwrap();
        fs::write(root.join("selected.md"), b"selected").unwrap();
        fs::write(root.join("other.md"), b"other").unwrap();
        let plan =
            || protection_plan(&e, "Private", true, &["clips/Private/selected.md".into()]).unwrap();
        let mut db = migrate::journal(&tmp.path().join("work.db")).unwrap();
        migrate::prepare(&mut db, &plan().items).unwrap();
        let engine = Run {
            root: &e.path,
            old: Some(&old),
            new: Some(&new),
            export: None,
        };
        for _ in 0..2 {
            engine.reconcile(&mut db, plan()).unwrap();
            engine
                .execute_in(
                    &mut db,
                    migrate::Scope {
                        only: Some("clips/Private"),
                        skip: &[],
                    },
                    |_, _| true,
                )
                .unwrap();
        }
        assert_eq!(count(&db, "converted").unwrap(), 2);
        assert_eq!(count(&db, "skipped").unwrap(), 1);
        assert!(!root.join("selected.md").exists());
        assert!(fs::read(root.join("other.md")).unwrap() == b"other");
        for (path, data) in [("clip.md.age", "clip"), ("selected.md.age", "selected")] {
            let disk = fs::read(root.join(path)).unwrap();
            assert!(
                matches!(new.open(&disk),Ok(vault_crypto::Opened::Verified(v)) if *v==data.as_bytes())
            );
            assert!(old.open(&disk).is_err());
        }
    }
    #[test]
    fn a_deleted_copy_keeps_its_folder_key_alive() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let e = c.register(&tmp.path().join("vault"), None).unwrap();
        let id = Uuid::new_v4();
        let dir = directory(tmp.path(), &e.vault_id)
            .unwrap()
            .join("deleted-clips");
        let clip = clipperfeed_core::RemovedClip {
            relative_path: "clips/Private/test.md.age".into(),
            bytes: vec![1, 2, 3],
            folder: Some(id),
        };
        crate::library::keep_deleted(&dir, &clip, "12345678", 0).unwrap();
        assert!(!dir.exists());
        assert!(check_deleted(&c, &e, id).is_err());
        check_deleted(&c, &e, Uuid::new_v4()).unwrap();
    }

    #[test]
    fn crossing_jobs_in_both_orders() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let e = c.register(&tmp.path().join("vault"), None).unwrap();
        let db = db_for(&c, &e).unwrap();
        for vault in ["encrypt", "decrypt", "rekey", "export_plain"] {
            for folder in ["folder_protect", "folder_unprotect"] {
                for phase in ["running", "paused", "cancelled", "failed"] {
                    let job = json!({"kind":vault,"phase":phase});
                    for step in [
                        "setup",
                        "confirmed",
                        "install",
                        "database",
                        "files",
                        "retry",
                        "reverse",
                        "plain",
                    ] {
                        db.execute(
                            "UPDATE migration SET stage=?,job=?",
                            params![step, job.to_string()],
                        )
                        .unwrap();
                        assert!(
                            allow_folder(&c, &e).is_err(),
                            "{vault} {folder} {phase} {step}"
                        );
                    }
                    db.execute("UPDATE migration SET stage='idle'", []).unwrap();
                    allow_folder(&c, &e).unwrap();
                    let t = Task {
                        path: "Private".into(),
                        id: Uuid::new_v4(),
                        stage: "files".into(),
                        job: json!({"vaultId":e.vault_id,"kind":folder,"phase":phase}),
                    };
                    for stage in ["install", "files", "retiring"] {
                        t.save(&c, stage, None).unwrap();
                        assert!(
                            allow_vault(&c, &e).is_err(),
                            "{vault} {folder} {phase} {stage}"
                        );
                    }
                    t.save(&c, "done", None).unwrap();
                    allow_vault(&c, &e).unwrap();
                }
            }
        }
    }

    #[test]
    fn recover_only_our_setup_debris() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let e = c.register(&tmp.path().join("vault"), None).unwrap();
        let root = e.path.join("clips/Private");
        let ours = root.join(format!(".clipperfeed.new-{}", Uuid::new_v4()));
        let theirs = root.join(format!(".clipperfeed.new-{}", Uuid::new_v4()));
        fs::create_dir_all(ours.join("keys")).unwrap();
        fs::create_dir_all(theirs.join("keys")).unwrap();
        fs::write(ours.join("keys/passphrase.age"), [1]).unwrap();
        fs::write(theirs.join("keys/foreign"), [2]).unwrap();
        let t = Task {
            path: "Private".into(),
            id: Uuid::new_v4(),
            stage: "install".into(),
            job: json!({"vaultId":e.vault_id,"kind":"folder_protect","phase":"running"}),
        };
        t.save(&c, "install", None).unwrap();
        recover(&c, &e).unwrap();
        assert!(!ours.exists());
        assert_eq!(fs::read(theirs.join("keys/foreign")).unwrap(), [2]);
        allow_vault(&c, &e).unwrap();
    }
}
