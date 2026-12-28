use super::*;
use std::fmt::Write as _;
fn key_sql(key: Option<&Vault>) -> Zeroizing<String> {
    let mut s = Zeroizing::new(String::with_capacity(80));
    if let Some(k) = key {
        s.push_str("x'");
        for b in k.database_key().iter() {
            write!(s, "{b:02x}").unwrap()
        }
        s.push('\'');
    }
    s
}
fn open(path: &Path, key: Option<&Vault>) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    if key.is_some() {
        let sql = Zeroizing::new(format!("PRAGMA key=\"{}\"", key_sql(key).as_str()));
        conn.execute_batch(&sql)?;
    }
    conn.query_row("PRAGMA cipher_version", [], |r| r.get::<_, String>(0))?;
    conn.execute_batch("PRAGMA temp_store=MEMORY; PRAGMA synchronous=FULL;")?;
    if conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? != "ok" {
        return Err("database integrity".into());
    }
    Ok(conn)
}
// Called before opening any services. A verified replacement is the commit point.
pub fn convert_database(path: &Path, old: Option<&Vault>, new: Option<&Vault>) -> Result<()> {
    let stage = path.with_file_name("vault.db.converting");
    if !path.try_exists()? {
        return Err("database missing".into());
    }
    if open(path, new).is_ok() {
        return Ok(());
    }
    let conn = open(path, old)?;
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    if busy != 0 {
        return Err("database busy".into());
    }
    let mode: String = conn.query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0))?;
    if mode != "delete" {
        return Err("database busy".into());
    }
    for suffix in ["", "-journal", "-wal", "-shm"] {
        let p = path.with_file_name(format!("vault.db.converting{suffix}"));
        if p.try_exists()? {
            fs::remove_file(p)?
        }
    }
    fs::File::create_new(&stage)?;
    let key = key_sql(new);
    conn.execute(
        "ATTACH DATABASE ?1 AS converted KEY ?2",
        [stage.to_str().ok_or("invalid path")?, key.as_str()],
    )?;
    conn.execute_batch("BEGIN IMMEDIATE; SELECT sqlcipher_export('converted');")?;
    let version: i64 = conn.query_row("PRAGMA main.user_version", [], |r| r.get(0))?;
    conn.execute_batch(&format!(
        "PRAGMA converted.user_version={version};COMMIT; DETACH DATABASE converted;"
    ))?;
    point("copied")?;
    let copy = open(&stage, new)?;
    let tables=conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_stat%' ORDER BY name")?.query_map([],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for name in tables {
        let sql = format!("SELECT * FROM \"{}\"", name.replace('"', "\"\""));
        let mut a = conn.prepare(&sql)?;
        let mut b = copy.prepare(&sql)?;
        let columns = a.column_count();
        if columns != b.column_count() {
            return Err("schema changed".into());
        }
        let mut left = a.query([])?;
        let mut right = b.query([])?;
        while let Some(row) = left.next()? {
            let other = right.next()?.ok_or("missing row")?;
            for i in 0..columns {
                if row.get_ref(i)? != other.get_ref(i)? {
                    return Err("database mismatch".into());
                }
            }
        }
        if right.next()?.is_some() {
            return Err("extra row".into());
        }
    }
    copy.close().map_err(|(_, e)| e)?;
    conn.close().map_err(|(_, e)| e)?;
    fs::OpenOptions::new()
        .write(true)
        .open(&stage)?
        .sync_all()?;
    point("compared")?;
    fs::rename(&stage, path)?;
    point("replaced")?;
    open(path, new)?;
    Ok(())
}
#[test]
fn database_roundtrip() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("vault.db");
    let conn = Connection::open(&path)?;
    conn.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE notes(id INTEGER PRIMARY KEY,body TEXT,data BLOB);INSERT INTO notes VALUES(7,'مرحبا',x'00ff'); PRAGMA user_version=13;")?;
    drop(conn);
    let a = Vault::generate(Uuid::new_v4())?;
    let b = Vault::generate(a.info().id())?;
    for (old, new) in [(None, Some(&a)), (Some(&a), Some(&b)), (Some(&b), None)] {
        convert_database(&path, old, new)?;
        convert_database(&path, old, new)?;
        assert!(open(&path, old).is_err());
        assert_eq!(
            open(&path, new)?.query_row("SELECT body FROM notes", [], |r| r.get::<_, String>(0))?,
            "مرحبا"
        );
    }
    Ok(())
}
