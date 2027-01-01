//! The journal is local to the profile. Never trust paths from a synced vault.
use super::{
    files, open_edit_file, open_validated_dir, EditAccess, ValidatedDirectory, WriterLock,
};
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    sync::Mutex,
};
use uuid::Uuid;
use vault_crypto::{Opened, Vault};
use zeroize::Zeroizing;

mod database;
pub use database::convert_database;
mod plan;
pub use plan::*;
mod arrive;
pub use arrive::*;
pub mod bring;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub struct Run<'a> {
    pub root: &'a Path,
    pub export: Option<&'a Path>,
    pub old: Option<&'a Vault>,
    pub new: Option<&'a Vault>,
}
fn read(file: &mut fs::File) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut data = Zeroizing::new(Vec::new());
    file.take(vault_crypto::MAX_FILE as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() > vault_crypto::MAX_FILE {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(data)
}
fn decode(key: Option<&Vault>, data: Zeroizing<Vec<u8>>) -> Result<Zeroizing<Vec<u8>>> {
    match key {
        None => Ok(data),
        Some(k) => match k.open(&data)? {
            Opened::Verified(bytes) => Ok(bytes),
            _ => Err("unknown origin".into()),
        },
    }
}
fn parents(root: &Path, name: &str, create: bool) -> Result<Vec<ValidatedDirectory>> {
    let mut path = root.to_owned();
    let mut guards = vec![open_validated_dir(root)?];
    if name.split('/').next().unwrap().eq_ignore_ascii_case(".clipperfeed") || name.contains([':', '\\']) {
        return Err("invalid path".into());
    }
    let mut parts = name.split('/').peekable();
    while let Some(part) = parts.next() {
        if part.is_empty() || part == "." || part == ".." || part.ends_with([' ', '.']) {
            return Err("invalid component".into());
        }
        if parts.peek().is_none() {
            break;
        }
        path.push(part);
        if create && !path.try_exists()? {
            match fs::create_dir(&path) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.into()),
                _ => {}
            }
        }
        guards.push(open_validated_dir(&path)?);
    }
    Ok(guards)
}
pub fn journal(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
 CREATE TABLE IF NOT EXISTS plain_sources(path TEXT PRIMARY KEY);
 CREATE TABLE IF NOT EXISTS work(path TEXT PRIMARY KEY,token TEXT,keep INTEGER,phase TEXT DEFAULT 'planned',digest BLOB,outcome TEXT,reason TEXT);")?;
    Ok(db)
}
pub fn prepare(db: &mut Connection, items: &[Item]) -> Result<()> {
    let tx = db.transaction()?;
    tx.execute("DELETE FROM work", [])?;
    tx.execute("DELETE FROM plain_sources", [])?;
    for i in items {
        if i.group == "plain_source" {
            tx.execute("INSERT INTO plain_sources VALUES(?)",[&i.path])?;
        }
        tx.execute(
            "INSERT INTO work(path,token,keep,outcome,reason) VALUES(?,?,?,?,?)",
            params![
                i.path,
                Uuid::new_v4().to_string(),
                i.keep,
                i.reason.map(|_| if i.group == "will_encrypt" {
                    "failed"
                } else {
                    "skipped"
                }),
                i.reason
            ],
        )?;
    }
    tx.commit()?;
    point("planned")?;
    Ok(())
}
fn point(_name: &str) -> io::Result<()> {
    #[cfg(test)]
    tests::fault(_name)?;
    Ok(())
}
impl Run<'_> {
    pub fn reconcile(&self, db: &mut Connection, scan: Plan) -> Result<()> {
        // Reads, then writes: the write lock is taken first.
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        // Only the journal can identify an intermediate. A renamed user file
        // with a similar suffix still needs conversion and final verification.
        let mut owned = std::collections::HashSet::new();
        if self.old.is_some() && self.new.is_some() {
            // A folder inside an encrypted vault may also have opted-in plain notes.
            // Their destinations belong to the plain row across crashes, even before
            // we have recorded publication.
            let mut plain = tx.prepare("SELECT path FROM plain_sources")?;
            for path in plain.query_map([], |r| r.get::<_,String>(0))? {
                owned.insert(format!("{}.age", path?));
            }
            let mut stmt = tx.prepare("SELECT path,token,outcome FROM work WHERE phase!='planned'")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let path: String = row.get(0)?;
                let token: String = row.get(1)?;
                for suffix in ["stage", "next"] {
                    let temp = Path::new(&path).with_file_name(format!(".{token}.{suffix}"))
                        .to_string_lossy().replace('\\', "/");
                    if row.get::<_, Option<String>>(2)?.as_deref() != Some("converted")
                        || !self.root.join(&temp).try_exists()? {
                        owned.insert(temp);
                    }
                }
            }
            drop(rows);
            for path in &owned {
                tx.execute("DELETE FROM work WHERE path=? AND phase='planned'", [path])?;
            }
        }
        if self.old.is_none() {
            // A sync restore can return even a now-unreferenced attachment.
            for item in &scan.items {
                tx.execute("UPDATE work SET outcome=NULL WHERE path=? AND outcome='converted' AND keep=0",
                    [&item.path])?;
            }
        }
        for item in scan.items.iter().filter(|i| i.reason.is_none() && !owned.contains(&i.path)) {
            if item.group == "plain_source" {
                tx.execute("INSERT OR IGNORE INTO plain_sources VALUES(?)",[&item.path])?;
                tx.execute("UPDATE work SET outcome=NULL WHERE path=? AND outcome='converted' AND keep=0",[&item.path])?;
            }
            tx.execute(
                "INSERT OR IGNORE INTO work(path,token,keep) VALUES(?,?,?)",
                params![item.path, uuid::Uuid::new_v4().to_string(), item.keep],
            )?;
            if self.new.is_none() {
                tx.execute("UPDATE work SET phase='planned',outcome=NULL,digest=NULL WHERE outcome='converted' AND path=?",[&item.path])?;
            }
            // Left out before, and ours after all: by choice, or it could not be looked at then.
            tx.execute("UPDATE work SET outcome=NULL,reason=NULL WHERE outcome='skipped' AND path=?", [&item.path])?;
            if item.keep {
                tx.execute("UPDATE work SET keep=1 WHERE path=?", [&item.path])?;
            }
        }
        if self.old.is_some() {
            // What could not be looked at stays as it is, and the result says so.
            for item in scan.items.iter().filter(|i| i.reason.is_some()) {
                tx.execute(
                    "INSERT OR IGNORE INTO work(path,token,keep,outcome,reason) VALUES(?,?,0,'skipped',?)",
                    params![item.path, Uuid::new_v4().to_string(), item.reason],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }
    pub fn execute(
        &self,
        db: &mut Connection,
        progress: impl Fn(usize, usize) -> bool + Sync,
    ) -> Result<()> {
        self.execute_in(db, Scope::default(), progress)
    }
    /// Re-check scope at publication time too. A paused journal can predate a marker.
    pub fn execute_in(
        &self,
        db: &mut Connection,
        scope: Scope<'_>,
        progress: impl Fn(usize, usize) -> bool + Sync,
    ) -> Result<()> {
        let root = open_validated_dir(self.root)?;
        let _writer = WriterLock::acquire(root.identity())?;
        let plain = db.prepare("SELECT path FROM plain_sources")?
            .query_map([], |r| r.get::<_,String>(0))?
            .collect::<rusqlite::Result<std::collections::HashSet<_>>>()?;
        let rows=db.prepare("SELECT path,token,keep,phase,digest FROM work WHERE outcome IS NULL ORDER BY rowid")?.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,bool>(2)?,r.get::<_,String>(3)?,r.get::<_,Option<Vec<u8>>>(4)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let total = rows.len();
        let queue = Mutex::new((rows.into_iter(), 0usize, false));
        let db = Mutex::new(db);
        std::thread::scope(|s| {
            let mut threads = vec![];
            for _ in 0..total.min(6) {
                threads.push(s.spawn(|| -> Result<()> {
                    loop {
                        let Some((path, token, keep, phase, digest)) = ({
                            let mut q = queue.lock().unwrap();
                            if q.2 || !progress(q.1, total) {
                                q.2 = true;
                                None
                            } else {
                                q.0.next()
                            }
                        }) else {
                            break;
                        };
                        let record = |phase: &str, digest: Option<&[u8]>| -> Result<()> {
                            db.lock().unwrap().execute(
                                "UPDATE work SET phase=?, digest=coalesce(?,digest) WHERE path=?",
                                params![phase, digest, path],
                            )?;
                            point(phase)?;
                            Ok(())
                        };
                        let _held = parents(self.root, &path, false);
                        if let Ok(dirs) = &_held {
                            let mut excluded = false;
                            for dir in dirs.iter().skip(1) {
                                let rel = dir.path().strip_prefix(self.root)?.to_string_lossy().replace('\\', "/");
                                if scope.only.is_some_and(|only| only.trim_end_matches('/').to_lowercase()==rel.to_lowercase()) {
                                    continue;
                                }
                                if scope.skip.iter().any(|p| p.eq_ignore_ascii_case(&rel))
                                    || crate::storage::folder_root(dir.path()).as_deref()==Some(dir.path())
                                    || !matches!(crate::folder_keys::mark(dir.path()), crate::folder_keys::Mark::None) {
                                    excluded = true;
                                    break;
                                }
                            }
                            if excluded {
                                if scope.only.is_some() { return Err("nested folder".into()); }
                                db.lock().unwrap().execute("DELETE FROM work WHERE path=?", [&path])?;
                                continue;
                            }
                        }
                        if let Some(only) = scope.only {
                            let lower = path.to_lowercase();
                            let prefix = format!("{}/", only.trim_end_matches('/').to_lowercase());
                            if !lower.strip_prefix(&prefix).is_some_and(|tail| !tail.starts_with(".clipperfeed/")) {
                                return Err("outside folder".into());
                            }
                        }
                        let source = if scope.only.is_some() && plain.contains(&path) { None } else { self.old };
                        let result = _held.and_then(|_guards| Run { old: source, ..*self }.one(
                            &path,
                            Uuid::parse_str(&token)?,
                            keep,
                            &phase,
                            digest.as_deref(),
                            record,
                        ));
                        let reason = result.err().map(|e| match e.downcast_ref::<io::Error>() {
                            Some(e) if matches!(e.raw_os_error(), Some(32 | 33 | 5)) => "in_use",
                            Some(e) if e.raw_os_error() == Some(206) => "too_long",
                            Some(_) => "unreadable",
                            None => "changed_during",
                        });
                        db.lock().unwrap().execute(
                            "UPDATE work SET outcome=?,reason=? WHERE path=?",
                            params![
                                if reason.is_some() {
                                    "failed"
                                } else {
                                    "converted"
                                },
                                reason,
                                path
                            ],
                        )?;
                        point("recorded")?;
                        queue.lock().unwrap().1 += 1;
                    }
                    Ok(())
                }));
            }
            for t in threads {
                t.join().unwrap()?
            }
            Ok(())
        })
    }
    fn one(
        &self,
        name: &str,
        token: Uuid,
        keep: bool,
        phase: &str,
        digest: Option<&[u8]>,
        record: impl Fn(&str, Option<&[u8]>) -> Result<()>,
    ) -> Result<()> {
        let _out = self
            .export
            .map(|out| parents(out, name, true))
            .transpose()?;
        let src = self.root.join(name);
        let rekey = self.new.is_some() && self.old.is_some();
        let target = if rekey {
            src.with_file_name(format!(".{token}.next"))
        } else if self.new.is_some() {
            self.root.join(format!("{name}.age"))
        } else {
            let output = if name.to_ascii_lowercase().ends_with(".age") {
                name[..name.len()-4].to_owned()
            } else {
                format!("{name}.plain")
            };
            let leaf = output.rsplit('/').next().unwrap();
            if leaf.is_empty() || leaf.ends_with([' ', '.']) || leaf.eq_ignore_ascii_case(".clipperfeed") {
                return Err("invalid output".into());
            }
            self.export.unwrap_or(self.root).join(output)
        };
        let stage = target.with_file_name(format!(".{token}.stage"));
        let mut expected = digest.map(Vec::from);
        let readonly = keep || self.export.is_some();
        let mut source = if src.try_exists()? {
            Some(if readonly {
                open_edit_file(&src, EditAccess::Verify)?
            } else {
                // A reader can briefly hold the source between conversion turns.
                super::retry_transient_io(|| files::open_to_remove(&src))?
            })
        } else {
            None
        };
        let raw = source.as_mut().map(read).transpose()?;
        if rekey
            && matches!(phase, "verified" | "removed")
            && !target.try_exists()?
            && raw
                .as_ref()
                .is_some_and(|b| Some(&Sha256::digest(b)[..]) == digest)
        {
            decode(self.new, raw.unwrap())?;
            return Ok(());
        }
        if rekey
            && phase == "planned"
            && raw.as_ref().is_some_and(|bytes| {
                matches!(self.new.unwrap().open(bytes), Ok(Opened::Verified(_)))
            })
        {
            return Ok(());
        }
        let plain = raw.map(|b| decode(self.old, b)).transpose()?;
        if !target.try_exists()? {
            let bytes = plain.as_ref().ok_or("source missing")?;
            let output = match self.new {
                Some(key) => Zeroizing::new(key.seal(bytes)?),
                None => bytes.clone(),
            };
            let hash = Sha256::digest(&output);
            if stage.try_exists()? {
                let mut f = files::open_to_remove(&stage)?;
                let data = read(&mut f)?;
                if phase != "writing"
                    && !(phase == "encoded" && data.is_empty())
                    && digest != Some(&Sha256::digest(&data)[..])
                {
                    return Err("unexpected stage".into());
                }
                files::remove_open(f, &stage)?;
            }
            record("encoded", Some(&hash))?;
            expected = Some(hash.to_vec());
            let mut file = fs::File::create_new(&stage)?;
            record("writing", None)?;
            file.write_all(&output)?;
            file.sync_all()?;
            drop(file);
            record("staged", None)?;
            files::rename_no_clobber(&stage, &target)?;
            point("published")?;
            record("published_disk", None)?;
        }
        let mut guard = open_edit_file(&target, EditAccess::Verify)?;
        let disk = read(&mut guard)?;
        // A shared picture deliberately kept plain can already be at its destination.
        let shared = self.new.is_none()
            && self.export.is_none()
            && phase == "planned"
            && plain.as_ref() == Some(&disk);
        if shared {
            record("published_disk", Some(&Sha256::digest(&disk)))?;
        }
        if !shared && expected.as_deref() != Some(&Sha256::digest(&disk)[..]) {
            return Err("collision".into());
        }
        let check = decode(self.new, disk)?;
        if let Some(bytes) = plain {
            // Full comparison includes the original frontmatter id and line endings.
            if check != bytes {
                // Forward conversion must never discard the encrypted version of a restored note.
                if self.old.is_none() {
                    return Err("restored plaintext differs".into());
                }
                // If another note took this path, preserve both copies for reconciliation.
                if name.to_lowercase().ends_with(".md") {
                    let id = |bytes: &[u8]| {
                        std::str::from_utf8(bytes)
                            .ok()
                            .and_then(|t| crate::Frontmatter::parse_preserving_body(t).ok())
                            .and_then(|(fm, _, _)| fm.id)
                    };
                    if id(&check).is_none() || id(&check) != id(&bytes) {
                        return Err("different note".into());
                    }
                }
                // A crash released the source guard. Retire only our exact stale output.
                drop(guard);
                let mut ours = files::open_to_remove(&target)?;
                if Some(&Sha256::digest(read(&mut ours)?)[..]) != expected.as_deref() {
                    return Err("changed".into());
                }
                files::remove_open(ours, &target)?;
                return Err("changed".into());
            }
            record("verified", None)?;
            if !readonly {
                let mut file = source.take().unwrap();
                use std::io::Seek;
                file.rewind()?;
                if decode(self.old, read(&mut file)?)? != bytes {
                    return Err("changed".into());
                }
                files::remove_open(file, &src)?;
                point("unlinked")?;
            }
        } else if !matches!(phase, "verified" | "removed") {
            return Err("missing".into());
        }
        record("removed", None)?;
        drop(guard);
        if rekey {
            files::rename_no_clobber(&target, &src)?;
            point("renamed")?
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests;

// The journal or database still holds the complete value. Retire only a
// confirmed prefix of it, through the same handle that passed the comparison.
pub fn retire_stages(dir: &Path, name: &str, data: &[u8]) -> Result<()> {
    let _guard = open_validated_dir(dir)?;
    let prefix = format!("clipperfeed-{name}.");
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let leaf = entry.file_name();
        let Some(suffix) = leaf.to_str().and_then(|s| s.strip_prefix(&prefix)) else { continue };
        if !suffix.strip_prefix("stage-").or_else(|| suffix.strip_prefix("tmp-"))
            .is_some_and(super::is_uuid_shape) {
            continue;
        }
        retire_prefix(&entry.path(), data)?;
    }
    Ok(())
}

pub(super) fn retire_prefix(path: &Path, data: &[u8]) -> Result<()> {
    if super::is_reparse_point(path)? {
        return Err("unexpected stage".into());
    }
    let mut file = files::open_to_remove(path)?;
    if !data.starts_with(&read(&mut file)?) {
        return Err("different stage".into());
    }
    files::remove_open(file, path)?;
    Ok(())
}

/// Preserve deleted copies inside the protected database before retiring loose files.
pub fn deleted(dir: &Path, db: &Connection, old: Option<&Vault>, reverse: bool) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS migrated_trash(name TEXT PRIMARY KEY, data BLOB NOT NULL)",
    )?;
    if !dir.try_exists()? {
        fs::create_dir(dir)?
    }
    let _guard = open_validated_dir(dir)?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().into_string().map_err(|_| "filename")?;
        if let Some((target, token)) = name.strip_prefix("clipperfeed-").and_then(|n| n.rsplit_once(".stage-")) {
            if super::is_uuid_shape(token) {
                let data: Vec<u8> = db.query_row("SELECT data FROM migrated_trash WHERE name=?",
                    [target], |r| r.get(0))?;
                retire_prefix(&path, &data)?;
                continue;
            }
        }
        if !entry.file_type()?.is_file()
            || !matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("md" | "age" | "markdown")
            )
        {
            continue;
        }
        let mut file = files::open_to_remove(&path)?;
        let data = read(&mut file)?;
        let (name, bytes) = if let Some(name) = name.strip_suffix(".age") {
            (name, decode(Some(old.ok_or("missing key")?), data)?)
        } else {
            (name.as_str(), data)
        };
        db.execute(
            "INSERT OR IGNORE INTO migrated_trash VALUES(?,?)",
            params![name, bytes.as_slice()],
        )?;
        let stored: Vec<u8> = db.query_row(
            "SELECT data FROM migrated_trash WHERE name=?",
            [name],
            |r| r.get(0),
        )?;
        if stored != *bytes {
            return Err("different trash copy".into());
        }
        files::remove_open(file, &path)?;
    }
    if reverse {
        let mut stmt = db.prepare("SELECT name,data FROM migrated_trash")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            if name.contains(['/', ':', '\\'])
                || name.starts_with('.')
                || name.ends_with([' ', '.'])
            {
                return Err("unexpected trash file".into());
            }
            let data: Vec<u8> = row.get(1)?;
            let path = dir.join(name);
            crate::config::create_file_staged(&path, &data)?;
            if fs::read(path)? != data {
                return Err("trash verification".into());
            }
        }
        drop(rows);
        drop(stmt);
        db.execute("DELETE FROM migrated_trash", [])?;
    }
    Ok(())
}
