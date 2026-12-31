use super::*;
use std::{
    process::{Command, Stdio},
    time::{Duration, Instant},
};
pub(super) fn fault(step: &str) -> io::Result<()> {
    if std::env::var("CF_TEST_STOP").as_deref() == Ok(step) {
        if std::env::var_os("CF_TEST_FULL").is_some() {
            return Err(io::Error::from_raw_os_error(112));
        }
        fs::write("hit", step)?;
        loop {
            std::thread::park()
        }
    }
    Ok(())
}
fn keys() -> Vault {
    Vault::generate(Uuid::new_v4()).unwrap()
}
fn child_key(k: &Vault) -> serde_json::Value {
    let (secret, wrap) = k.wrap_recovery().unwrap();
    serde_json::json!([k.info().json(), secret.as_str(), wrap])
}
#[test]
fn worker() {
    if std::env::var_os("CF_TEST_STOP").is_none() {
        return;
    }
    let v: serde_json::Value = serde_json::from_reader(io::stdin()).unwrap();
    let key = |i: usize| {
        let bytes = |n: usize| serde_json::from_value::<Vec<u8>>(v[i][n].clone()).unwrap();
        vault_crypto::VaultInfo::parse(&bytes(0))
            .unwrap()
            .unlock_recovery(v[i][1].as_str().unwrap(), &bytes(2))
            .unwrap()
    };
    let a = key(0);
    let b = key(1);
    if v[2].as_str().unwrap().starts_with("database") {
        convert_database(
            &std::env::current_dir().unwrap().join("vault.db"),
            (v[2] != "database").then_some(&a),
            (v[2] != "database_decrypt").then_some(&b),
        )
        .unwrap();
        return;
    }
    if std::env::var("CF_TEST_STOP").as_deref() == Ok("planned") {
        let root = std::env::current_dir().unwrap();
        let scope = Scope { only: v[3].as_str(), skip: &[] };
        prepare(
            &mut journal(&if v[3].is_string() { root.join("work.db") } else { root.with_file_name("work.db") }).unwrap(),
            &scan_in(&root, v[2] != "encrypt", &[], scope).unwrap().items,
        )
        .unwrap();
    }
    if let Some(only) = v[3].as_str() {
        let root = std::env::current_dir().unwrap();
        Run { root: &root, export: None, old: (v[2] != "encrypt").then_some(&a), new: (v[2] != "decrypt").then_some(&b) }
            .execute_in(&mut journal(&root.join("work.db")).unwrap(), Scope { only: Some(only), skip: &[] }, |_, _| true).unwrap();
        return;
    }
    run(
        Path::new(".").canonicalize().unwrap().as_path(),
        Path::new("../work.db"),
        &a,
        &b,
        v[2].as_str().unwrap(),
    )
    .unwrap();
}
fn run(root: &Path, work: &Path, a: &Vault, b: &Vault, mode: &str) -> Result<()> {
    let export = root.join("out");
    Run {
        root,
        export: (mode == "export").then_some(export.as_path()),
        old: (mode != "encrypt").then_some(a),
        new: matches!(mode, "encrypt" | "rekey").then_some(b),
    }
    .execute(&mut journal(work)?, |_, _| true)
}
fn note(i: usize) -> String {
    format!(
        "---\r\nid: {}\r\ntitle: العربية\r\n---\r\n{i} 🦀\r\n",
        Uuid::new_v4()
    )
}
#[test]
fn process_kills() {
    let a = keys();
    let b = keys();
    for mode in ["encrypt", "decrypt", "rekey", "export"] {
        for step in [
            "planned",
            "encoded",
            "writing",
            "staged",
            "published",
            "published_disk",
            "verified",
            "unlinked",
            "removed",
            "renamed",
            "recorded",
            "full",
        ] {
            if step == "renamed" && mode != "rekey" || step == "unlinked" && mode == "export" {
                continue;
            }
            let d = tempfile::tempdir().unwrap();
            // Match production. Scanning the open SQLite journal can drop POSIX locks.
            let root = d.path().canonicalize().unwrap().join("vault");
            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join("clips")).unwrap();
            fs::create_dir(root.join("out")).unwrap();
            let text = note(12);
            let name = root.join("clips/س.md");
            let age = root.join("clips/س.md.age");
            if mode == "encrypt" {
                fs::write(&name, &text).unwrap()
            } else {
                fs::write(&age, a.seal(text.as_bytes()).unwrap()).unwrap()
            }
            let work = root.with_file_name("work.db");
            let mut db = journal(&work).unwrap();
            prepare(&mut db, &scan(&root, mode != "encrypt", &[]).unwrap().items).unwrap();
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args(["--exact", "vault::migrate::tests::worker"])
                .current_dir(&root)
                .stdin(Stdio::piped())
                .env("CF_TEST_STOP", step);
            if step == "full" {
                cmd.env("CF_TEST_FULL", "1").env("CF_TEST_STOP", "staged");
            }
            let mut child = cmd.spawn().unwrap();
            serde_json::to_writer(
                child.stdin.take().unwrap(),
                &serde_json::json!([child_key(&a), child_key(&b), mode]),
            )
            .unwrap();
            if step == "full" {
                assert!(child.wait().unwrap().success());
                assert!(if mode == "encrypt" {
                    name.exists()
                } else {
                    age.exists()
                });
                db.execute("UPDATE work SET outcome=NULL WHERE outcome='failed'", [])
                    .unwrap();
            } else {
                let start = Instant::now();
                while !root.join("hit").exists() {
                    assert!(child.try_wait().unwrap().is_none(), "{mode} {step}");
                    if start.elapsed() > Duration::from_secs(90) {
                        child.kill().unwrap();
                        panic!("timeout")
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                if step != "planned" {
                    assert!(run(&root, &work, &a, &b, mode).is_err());
                }
                child.kill().unwrap();
                child.wait().unwrap();
            }
            if mode != "export" {
                let resume = Run {
                    root: &root,
                    old: (mode != "encrypt").then_some(&a),
                    new: (mode != "decrypt").then_some(&b),
                    export: None,
                };
                resume.reconcile(&mut db, scan(&root, mode != "encrypt", &[]).unwrap()).unwrap();
                assert_eq!(db.query_row("SELECT count(*) FROM work", [], |r| r.get::<_, i64>(0)).unwrap(), 1, "{mode} {step}");
            }
            run(&root, &work, &a, &b, mode).unwrap();
            assert_eq!(
                db.query_row("select outcome from work", [], |r| r.get::<_, String>(0))
                    .unwrap(),
                "converted",
                "{mode} {step}"
            );
            let file = match mode {
                "export" => root.join("out/clips/س.md"),
                "decrypt" => name,
                _ => age,
            };
            let data = decode(
                matches!(mode, "encrypt" | "rekey").then_some(&b),
                Zeroizing::new(fs::read(file).unwrap()),
            )
            .unwrap();
            assert_eq!(*data, text.as_bytes());
        }
    }
}
#[test]
#[ignore]
fn five_thousand() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let folder = root
        .join("clips")
        .join("ع".repeat(150))
        .join("b".repeat(105));
    fs::create_dir_all(&folder).unwrap();
    let notes = (0..5000)
        .map(|i| format!("{}{}", note(i), "بيانات ".repeat(1600)))
        .collect::<Vec<_>>();
    for (i, s) in notes.iter().enumerate() {
        fs::write(folder.join(format!("{i}.md")), s).unwrap()
    }
    let key = keys();
    for mode in ["encrypt", "decrypt"] {
        let start = Instant::now();
        let mut db = journal(&root.join("work.db")).unwrap();
        prepare(&mut db, &scan(&root, mode == "decrypt", &[]).unwrap().items).unwrap();
        run(&root, &root.join("work.db"), &key, &key, mode).unwrap();
        let elapsed = start.elapsed().as_secs_f64();
        eprintln!("{mode} {elapsed:.2}s {:.2} clips/s", 5000. / elapsed);
        assert_eq!(
            db.query_row(
                "select count(*) from work where outcome='converted'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            5000
        );
    }
    for (i, s) in notes.iter().enumerate() {
        assert_eq!(
            fs::read(folder.join(format!("{i}.md"))).unwrap(),
            s.as_bytes()
        )
    }
}

#[test]
fn mixed_files_and_retry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let folder = root.join("clips");
    fs::create_dir(&folder)?;
    let file = folder.join("a.md");
    fs::write(&file, format!("{}![x](shared.png)", note(3)))?;
    fs::write(folder.join("shared.png"), [0, 1, 255])?;
    fs::write(folder.join("other.md"), "![x](shared.png)")?;
    fs::write(folder.join("maybe.md"), "---\nid: legacy\n---\n")?;
    let mut db = journal(&root.join("work.db"))?;
    let p = scan(&root, false, &[])?;
    assert_eq!(p.pictures, 1);
    assert!(p.items.iter().any(|i| i.group == "uncertain"));
    assert!(p.items.iter().any(|i| i.keep));
    prepare(&mut db, &p.items)?;
    let key = keys();
    let r = Run {
        root: &root,
        old: None,
        new: Some(&key),
        export: None,
    };
    r.execute(&mut db, |_, _| false)?;
    assert!(file.exists());
    #[cfg(windows)]
    let handle = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&file)?
    };
    #[cfg(windows)]
    {
        r.execute(&mut db, |_, _| true)?;
        drop(handle);
        assert!(file.exists());
        assert_eq!(
            db.execute("UPDATE work SET outcome=NULL WHERE outcome='failed'", [])?,
            1
        );
        let mut permissions = file.metadata()?.permissions();
        let orig = permissions.clone();
        permissions.set_readonly(true);
        fs::set_permissions(&file, permissions)?;
        r.execute(&mut db, |_, _| true)?;
        assert!(file.exists());
        fs::set_permissions(&file, orig)?;
        assert_eq!(
            db.execute("UPDATE work SET outcome=NULL WHERE outcome='failed'", [])?,
            1
        );
    }
    let moved = root.with_file_name(format!("gone-{}", Uuid::new_v4()));
    assert!(Run { root: &moved, ..r }
        .execute(&mut db, |_, _| true)
        .is_err());
    r.execute(&mut db, |_, _| true)?;
    assert!(!file.exists());
    assert!(folder.join("shared.png").exists() && folder.join("shared.png.age").exists());
    assert!(folder.join("maybe.md").exists() && folder.join("other.md").exists());
    prepare(&mut db, &scan(&root, true, &[])?.items)?;
    Run {
        root: &root,
        export: None,
        old: Some(&key),
        new: None,
    }
    .execute(&mut db, |_, _| true)?;
    assert!(file.exists() && !folder.join("shared.png.age").exists());
    assert_eq!(fs::read(folder.join("shared.png"))?, [0, 1, 255]);
    Ok(())
}

#[test]
fn database_kills() -> Result<()> {
    for mode in ["database", "database_decrypt", "database_rekey"] {
        for step in ["copied", "compared", "replaced"] {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("vault.db");
            Connection::open(&path)?
                .execute_batch("CREATE TABLE t(x BLOB);INSERT INTO t VALUES(x'abc123');")?;
            let a = keys();
            let b = keys();
            let old = (mode != "database").then_some(&a);
            let new = (mode != "database_decrypt").then_some(&b);
            if old.is_some() {
                convert_database(&path, None, old)?;
            }
            let mut child = Command::new(std::env::current_exe()?)
                .args(["--exact", "vault::migrate::tests::worker"])
                .current_dir(dir.path())
                .stdin(Stdio::piped())
                .env("CF_TEST_STOP", step)
                .spawn()?;
            serde_json::to_writer(
                child.stdin.take().unwrap(),
                &serde_json::json!([child_key(&a), child_key(&b), mode]),
            )?;
            let start = Instant::now();
            while !dir.path().join("hit").exists() {
                assert!(child.try_wait()?.is_none(), "{step}");
                if start.elapsed() > Duration::from_secs(90) {
                    child.kill()?;
                    panic!("timeout")
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            child.kill()?;
            child.wait()?;
            convert_database(&path, old, new)?;
            convert_database(&path, new, None)?;
            assert_eq!(
                Connection::open(&path)?
                    .query_row("SELECT x FROM t", [], |r| r.get::<_, Vec<u8>>(0))?,
                [0xab, 0xc1, 0x23]
            );
        }
    }
    Ok(())
}

#[test]
fn external_edits_and_disconnect() -> Result<()> {
    let d = tempfile::tempdir()?;
    let vault = d.path().join("vault");
    fs::create_dir_all(vault.join("clips"))?;
    let root = vault.canonicalize()?;
    let src = root.join("clips/n.md");
    let dest = root.join("clips/n.md.age");
    let key = keys();
    let run = Run {
        root: &root,
        export: None,
        old: None,
        new: Some(&key),
    };
    let mut db = journal(&d.path().join("work.db"))?;
    let before = note(1);
    let after = before.replace("1 🦀", "2 🦀");
    fs::write(&src, &before)?;
    prepare(&mut db, &scan(&root, false, &[])?.items)?;
    let gone = d.path().join("offline");
    fs::rename(&root, &gone)?;
    assert!(run.execute(&mut db, |_, _| true).is_err());
    fs::rename(&gone, &root)?;
    fs::write(&src, &after)?;
    fs::write(&dest, b"conflict")?;
    run.execute(&mut db, |_, _| true)?;
    assert_eq!(fs::read(&dest)?, b"conflict");
    assert_eq!(fs::read(&src)?, after.as_bytes());
    fs::remove_file(&dest)?;
    db.execute("UPDATE work SET outcome=NULL", [])?;
    run.execute(&mut db, |_, _| true)?;
    assert_eq!(
        *decode(Some(&key), Zeroizing::new(fs::read(&dest)?))?,
        after.as_bytes()
    );
    fs::remove_file(&dest)?;
    fs::write(&src, &before)?;
    prepare(&mut db, &scan(&root, false, &[])?.items)?;
    fs::remove_file(&src)?;
    run.execute(&mut db, |_, _| true)?;
    assert!(!src.exists() && !dest.exists());
    Ok(())
}

#[test]
fn review_moved_ciphertexts() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let a = keys();
    let b = keys();
    fs::create_dir(root.join("Other")).unwrap();
    for name in ["Other/a.md.AGE", "copy.bin", "noext"] {
        fs::write(root.join(name), a.seal(b"data").unwrap()).unwrap();
    }
    let p = scan(root, true, &[]).unwrap();
    assert_eq!(p.items.iter().filter(|i| i.reason.is_none()).count(), 3);
    prepare(&mut journal(&root.join("work.db")).unwrap(), &p.items).unwrap();
    run(root, &root.join("work.db"), &a, &b, "rekey").unwrap();
    for i in &p.items {
        assert!(b.open(&fs::read(root.join(&i.path)).unwrap()).is_ok());
    }
    prepare(&mut journal(&root.join("work.db")).unwrap(), &p.items).unwrap();
    run(root, &root.join("work.db"), &b, &a, "decrypt").unwrap();
    for path in ["Other/a.md", "copy.bin.plain", "noext.plain"] {
        assert_eq!(fs::read(root.join(path)).unwrap(), b"data");
    }
    fs::create_dir(root.join(".clipperfeed")).unwrap();
    fs::write(root.join(".clipperfeed/backup"), a.seal(b"data").unwrap()).unwrap();
    assert!(scan(root, true, &[])
        .unwrap()
        .issues
        .contains("scan_problems"));
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let _held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(root.join("Other/a.md"))
            .unwrap();
        // Held by another program and without the suffix: it is not needed, and it is named.
        let p = scan(root, true, &[]).unwrap();
        assert_eq!(p.items.iter().find(|i| i.path == "Other/a.md").unwrap().reason, Some("in_use"));
        assert_eq!(p.blocked(), [(".clipperfeed/backup", "misplaced")]);
    }
}
#[test]
fn review_icon() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("clips")).unwrap();
    fs::write(root.join("clips/a.md"), note(0) + "![](a.ico)").unwrap();
    fs::write(root.join("clips/a.ico"), b"icon").unwrap();
    assert_eq!(scan(root, false, &[]).unwrap().pictures, 1);
}

#[test]
fn round_two_abandoned_restores() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let name = "deleted.md";
    let db = Connection::open_in_memory()?;
    fs::write(root.join(name), b"private")?;
    deleted(root, &db, None, false)?;
    let stage = root.join(format!("clipperfeed-{name}.stage-{}", Uuid::new_v4()));
    fs::write(&stage, b"priv")?;
    deleted(root, &db, None, true)?;
    assert_eq!(fs::read(root.join(name))?, b"private");
    assert!(!stage.exists());
    Ok(())
}

#[test]
fn round_two_stage_discovery() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let a = keys();
    let b = keys();
    let mut db = journal(&root.join("work.db"))?;
    fs::create_dir(root.join("other"))?;
    fs::write(root.join("other/file"), a.seal(b"data")?)?;
    prepare(&mut db, &scan(root, true, &[])?.items)?;
    let token: String = db.query_row("SELECT token FROM work", [], |r| r.get(0))?;
    let stage = format!("other/.{token}.next");
    let data = b.seal(b"data")?;
    fs::write(root.join(&stage), &data)?;
    db.execute("UPDATE work SET phase='verified',digest=?", [Sha256::digest(data).as_slice()])?;
    let run = Run { root, old: Some(&a), new: Some(&b), export: None };
    run.reconcile(&mut db, scan(root, true, &[])?)?;
    assert_eq!(db.query_row("SELECT count(*) FROM work", [], |r| r.get::<_, i64>(0))?, 1);
    run.execute(&mut db, |_,_| true)?;
    db.execute("INSERT INTO work(path,token,keep,outcome) VALUES(?,?,0,'failed')", params![stage, Uuid::new_v4().to_string()])?;
    run.reconcile(&mut db, scan(root, true, &[])?)?;
    assert_eq!(db.query_row("SELECT count(*) FROM work", [], |r| r.get::<_, i64>(0))?, 1);
    Ok(())
}

#[test]
fn round_two_leftover_picture() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::create_dir_all(root.join("clips/Archive"))?;
    let name = format!("{}.png", Uuid::new_v4());
    for folder in ["clips", "clips/Archive"] {
        fs::write(root.join(folder).join(&name), b"picture")?;
    }
    fs::write(root.join("clips/Archive/n.md"), note(1)+&format!("![]({name})"))?;
    fs::write(root.join("clips/unrelated.png"), b"other")?;
    let p = scan(root, false, &[])?;
    assert_eq!(p.pictures, 2);
    assert!(!p.items.iter().any(|i| i.keep));
    fs::write(root.join("plain.md"), format!("![](clips/{name})"))?;
    let p = scan(root, false, &[])?;
    assert!(p.items.iter().any(|i| i.path == format!("clips/{name}") && i.keep));
    Ok(())
}

#[test]
fn last_round_restored_plain() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::create_dir(root.join("clips"))?;
    let src = root.join("clips/a.md");
    let target = root.join("clips/a.md.age");
    let text = note(1);
    let key = keys();
    let run = Run { root, old: None, new: Some(&key), export: None };
    let mut db = journal(&root.join("work.db"))?;
    fs::write(&src, &text)?;
    prepare(&mut db, &scan(root, false, &[])?.items)?;
    run.execute(&mut db, |_,_| true)?;
    let cipher = fs::read(&target)?;
    for changed in [false, true] {
        let restored = if changed { text.clone()+"updated" } else { text.clone() };
        fs::write(&src, &restored)?;
        run.reconcile(&mut db, scan(root, false, &[])?)?;
        run.execute(&mut db, |_,_| true)?;
        assert_eq!(src.exists(), changed);
        assert_eq!(fs::read(&target)?, cipher);
        if changed {
            assert_eq!(fs::read_to_string(&src)?, restored);
            assert_eq!(db.query_row("SELECT outcome FROM work", [], |r| r.get::<_,String>(0))?, "failed");
        }
    }
    Ok(())
}

#[test]
fn last_round_reference_picture() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::create_dir(root.join("clips"))?;
    let name = format!("{}.png", Uuid::new_v4());
    fs::write(root.join("clips").join(&name), b"pic")?;
    fs::write(root.join("other.md"), format!("![picture][ref]\n\n[ref]: <clips/{name}> \"title\""))?;
    assert!(scan(root, false, &[])?.items.iter().any(|i| i.keep));
    Ok(())
}

/// A vault that other programs share holds files that cannot be written (a `.git` folder, a
/// template). They are not converted, so they do not stand in the way.
#[test]
fn only_a_file_that_is_converted_has_to_be_writable() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::create_dir_all(root.join("clips"))?;
    fs::create_dir_all(root.join(".git/objects"))?;
    let clip = root.join("clips/a.md");
    fs::write(&clip, note(0))?;
    let lock = |path: &Path, on: bool| -> Result<()> {
        let mut permissions = path.metadata()?.permissions();
        permissions.set_readonly(on);
        Ok(fs::set_permissions(path, permissions)?)
    };
    for name in [".git/objects/pack", "Template.md", "clips/theirs.md"] {
        fs::write(root.join(name), "theirs")?;
        lock(&root.join(name), true)?;
    }
    assert!(!scan(root, false, &[])?.issues.contains("read_only"));
    lock(&clip, true)?;
    assert!(scan(root, false, &[])?.issues.contains("read_only"));
    for name in [".git/objects/pack", "Template.md", "clips/theirs.md", "clips/a.md"] {
        lock(&root.join(name), false)?;
    }
    Ok(())
}

/// Obsidian finds `![[name.png]]` and `![](name.png)` wherever the file is. A picture of a clip
/// that a note of another program shows this way keeps its readable copy.
#[test]
fn a_picture_another_note_names_without_a_folder_stays_readable() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::create_dir_all(root.join("clips"))?;
    fs::create_dir_all(root.join("Daily/2026"))?;
    let (wiki, plain, alone) = (format!("{}.png", Uuid::new_v4()), format!("{}.png", Uuid::new_v4()), format!("{}.png", Uuid::new_v4()));
    for name in [&wiki, &plain, &alone] {
        fs::write(root.join("clips").join(name), b"pic")?;
    }
    fs::write(root.join("clips/a.md"), format!("{}![]({wiki}) ![]({plain}) ![]({alone})", note(0)))?;
    fs::write(root.join("Daily/2026/يوم.md"), format!("![[{wiki}|300]]\n\n![shown]({plain})\n"))?;
    let kept = |name: &String| scan(root, false, &[]).unwrap().items.iter().find(|i| i.path.ends_with(name.as_str())).unwrap().keep;
    assert!(kept(&wiki) && kept(&plain) && !kept(&alone));
    Ok(())
}

#[cfg(windows)]
fn held(path: &Path) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap()
}

/// What another program made and this conversion does not replace never stops it: not UTF-8, too
/// large, held by another program, behind a link. Only a file in the clips folder that nobody can
/// look at does, by name.
#[cfg(windows)]
#[test]
fn a_file_of_another_program_does_not_stop_the_encryption() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("vault");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(root.join("clips"))?;
    fs::create_dir_all(root.join("Notes"))?;
    fs::create_dir_all(&outside)?;
    fs::write(outside.join("far.md"), note(9))?;
    let (shown, alone) = (format!("{}.png", Uuid::new_v4()), format!("{}.png", Uuid::new_v4()));
    for name in [&shown, &alone] {
        fs::write(root.join("clips").join(name), b"pic")?;
    }
    fs::write(root.join("clips/a.md"), format!("{}![]({shown}) ![]({alone})", note(0)))?;
    // A clip whose text was cut in the middle of a letter is still a clip.
    let mut damaged = note(1).into_bytes();
    damaged.extend([0xD8, 0xA7, 0xD8]);
    fs::write(root.join("clips/damaged.md"), &damaged)?;
    fs::write(root.join("clips/theirs.md"), "# A note someone put here\n")?;
    let wide: Vec<u8> = [0xFF, 0xFE].into_iter()
        .chain(format!("![[{shown}]]\n").encode_utf16().flat_map(u16::to_le_bytes)).collect();
    fs::write(root.join("Notes/wide.md"), &wide)?;
    fs::write(root.join("Notes/latin.md"), [b'c', b'a', b'f', 0xE9])?;
    fs::File::create(root.join("Notes/huge.md"))?.set_len(vault_crypto::MAX_FILE as u64 + 1)?;
    fs::write(root.join("Notes/busy.md"), "busy")?;
    for link in ["Notes/elsewhere", "clips/elsewhere"] {
        assert!(Command::new("cmd").args(["/C", "mklink", "/J"]).arg(root.join(link.replace('/', "\\"))).arg(&outside).output()?.status.success());
    }
    let reason = |p: &Plan, path: &str| p.items.iter().find(|i| i.path == path).map(|i| (i.group, i.reason, i.keep));
    let p = scan(&root, false, &[])?;
    assert!(p.blocked().is_empty() && !p.issues.contains("scan_problems"), "{:?}", p.blocked());
    // Too large to read: it may show any picture, so the pictures of clips stay readable too.
    assert!(p.issues.contains("unread_notes"));
    assert_eq!(reason(&p, "Notes/huge.md"), Some(("untouched", Some("too_large"), false)));
    fs::remove_file(root.join("Notes/huge.md"))?;
    let p = scan(&root, false, &[])?;
    assert!(p.issues.is_empty(), "{:?}", p.issues);
    assert_eq!(reason(&p, "clips/a.md"), Some(("will_encrypt", None, false)));
    assert_eq!(reason(&p, "clips/damaged.md"), Some(("will_encrypt", None, false)));
    assert_eq!(reason(&p, "clips/theirs.md"), Some(("untouched", Some("no_clip_id"), false)));
    assert_eq!(reason(&p, "Notes/wide.md"), Some(("untouched", Some("not_text"), false)));
    assert_eq!(reason(&p, "Notes/latin.md"), Some(("untouched", Some("not_text"), false)));
    assert_eq!(reason(&p, "Notes/elsewhere"), Some(("untouched", Some("link"), false)));
    assert_eq!(reason(&p, "clips/elsewhere"), Some(("untouched", Some("link"), false)));
    assert!(!p.items.iter().any(|i| i.path.ends_with("far.md")));
    // The note in UTF-16 shows one picture: that one keeps its readable copy, the other does not.
    assert_eq!(reason(&p, &format!("clips/{shown}")), Some(("will_encrypt", None, true)));
    assert_eq!(reason(&p, &format!("clips/{alone}")), Some(("will_encrypt", None, false)));
    {
        let _busy = held(&root.join("Notes/busy.md"));
        let p = scan(&root, false, &[])?;
        assert!(p.blocked().is_empty() && p.issues.contains("unread_notes"));
        assert_eq!(reason(&p, "Notes/busy.md"), Some(("untouched", Some("in_use"), false)));
        assert_eq!(reason(&p, &format!("clips/{alone}")), Some(("will_encrypt", None, true)));
        let _clip = held(&root.join("clips/theirs.md"));
        let p = scan(&root, false, &[])?;
        assert_eq!(p.blocked(), [("clips/theirs.md", "in_use")]);
        assert!(p.issues.contains("scan_problems"));
    }
    let before: Vec<_> = ["clips/theirs.md", "Notes/wide.md", "Notes/latin.md", "Notes/busy.md"].iter()
        .map(|name| (name, fs::read(root.join(name)).unwrap(), root.join(name).metadata().unwrap().modified().unwrap())).collect();
    let mut db = journal(&tmp.path().join("work.db"))?;
    let p = scan(&root, false, &[])?;
    prepare(&mut db, &p.items)?;
    let key = keys();
    Run { root: &root, export: None, old: None, new: Some(&key) }.execute(&mut db, |_, _| true)?;
    assert_eq!(db.query_row("SELECT count(*) FROM work WHERE outcome='failed'", [], |r| r.get::<_, i64>(0))?, 0);
    assert!(!root.join("clips/damaged.md").exists());
    assert_eq!(decode(Some(&key), Zeroizing::new(fs::read(root.join("clips/damaged.md.age"))?))?.as_slice(), damaged);
    for (name, bytes, time) in before {
        assert_eq!((fs::read(root.join(name))?, root.join(name).metadata()?.modified()?), (bytes, time), "{name}");
    }
    assert_eq!(fs::read_to_string(outside.join("far.md"))?.len(), note(9).len());
    assert_eq!(fs::read_dir(&outside)?.count(), 1);
    Ok(())
}

/// Stopping the encryption looks at every file for one of ours. One that another program keeps
/// to itself is not needed unless its name says that it is ours, and then the job waits for it.
#[cfg(windows)]
#[test]
fn a_held_file_does_not_stop_the_decryption() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("vault");
    fs::create_dir_all(root.join("clips"))?;
    fs::create_dir_all(root.join("Papers"))?;
    let key = keys();
    for name in ["clips/a.md.age", "clips/b.md.age"] {
        fs::write(root.join(name), key.seal(name.as_bytes())?)?;
    }
    fs::write(root.join("Papers/paper.pdf"), b"%PDF")?;
    let mut db = journal(&tmp.path().join("work.db"))?;
    let run = Run { root: &root, export: None, old: Some(&key), new: None };
    let outcome = |db: &Connection, path: &str| db.query_row("SELECT outcome,reason FROM work WHERE path=?", [path],
        |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?))).unwrap();
    {
        let _paper = held(&root.join("Papers/paper.pdf"));
        let _clip = held(&root.join("clips/b.md.age"));
        let p = scan(&root, true, &[])?;
        assert!(p.issues.is_empty() && p.blocked().is_empty(), "{:?}", p.issues);
        assert_eq!(p.items.iter().filter(|i| i.reason.is_none()).count(), 2);
        prepare(&mut db, &p.items)?;
        let reader = held(&root.join("clips/a.md.age"));
        let released = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            drop(reader);
        });
        run.execute(&mut db, |_, _| true)?;
        released.join().unwrap();
        assert_eq!(outcome(&db, "clips/a.md.age"), (Some("converted".into()), None));
        assert_eq!(outcome(&db, "clips/b.md.age"), (Some("failed".into()), Some("in_use".into())));
        assert_eq!(outcome(&db, "Papers/paper.pdf"), (Some("skipped".into()), Some("in_use".into())));
        // What is left is seen again after a restart: the clip is still to do, the paper is not.
        let left = scan(&root, true, &[])?;
        assert!(left.issues.is_empty());
        assert_eq!(left.items.iter().filter(|i| i.reason.is_none()).map(|i| i.path.as_str()).collect::<Vec<_>>(), ["clips/b.md.age"]);
    }
    db.execute("UPDATE work SET outcome=NULL,reason=NULL WHERE outcome='failed'", [])?;
    run.reconcile(&mut db, scan(&root, true, &[])?)?;
    run.execute(&mut db, |_, _| true)?;
    assert_eq!(fs::read(root.join("clips/b.md"))?, b"clips/b.md.age");
    assert!(scan(&root, true, &[])?.items.iter().all(|i| i.reason.is_some()));
    assert_eq!(fs::read(root.join("Papers/paper.pdf"))?, b"%PDF");
    Ok(())
}

#[cfg(windows)]
mod win {
    use std::{fs, io, os::windows::{fs::OpenOptionsExt, io::AsRawHandle}, path::Path};
    #[link(name = "kernel32")]
    extern "system" {
        fn SetFileAttributesW(path: *const u16, attributes: u32) -> i32;
        fn DeviceIoControl(handle: *mut u8, code: u32, input: *const u8, size: u32, output: *mut u8,
            room: u32, returned: *mut u32, overlapped: *mut u8) -> i32;
    }
    pub fn attributes(path: &Path, value: u32) -> io::Result<()> {
        let wide = crate::winfs::to_wide(path);
        // SAFETY: the terminated path lives for the call.
        if unsafe { SetFileAttributesW(wide.as_ptr(), value) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    /// Gives a file or folder a reparse tag that names no other place, as a cloud file has.
    pub fn tag(path: &Path) -> io::Result<()> {
        let file = fs::OpenOptions::new().write(true).custom_flags(0x0200_0000 | 0x0020_0000).open(path)?;
        // REPARSE_GUID_DATA_BUFFER: tag, data length, reserved, GUID, data.
        let mut buffer = Vec::new();
        buffer.extend(0x0000_8123u32.to_le_bytes());
        buffer.extend(4u16.to_le_bytes());
        buffer.extend(0u16.to_le_bytes());
        buffer.extend(*b"clipperfeed-test");
        buffer.extend(*b"data");
        let mut returned = 0;
        // SAFETY: the handle and the buffer live for the call. FSCTL_SET_REPARSE_POINT.
        if unsafe { DeviceIoControl(file.as_raw_handle() as *mut u8, 0x0009_00A4, buffer.as_ptr(), buffer.len() as u32,
            std::ptr::null_mut(), 0, &mut returned, std::ptr::null_mut()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// A link is a symlink or a junction, told by its tag. A file that is only online, and a file or
/// folder with another reparse tag (OneDrive marks its files so, also on this disk), is none.
#[cfg(windows)]
#[test]
fn only_a_symlink_or_a_junction_is_a_link() -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    for name in ["real", "cloud", "away"] {
        fs::create_dir(root.join(name))?;
        fs::write(root.join(name).join("a.md"), "text")?;
    }
    let link = root.join("link");
    assert!(Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(root.join("real")).output()?.status.success());
    assert!(super::super::is_reparse_point(&link)?);
    assert!(open_validated_dir(&link).is_err());
    let readable = |path: &Path| -> Result<bool> {
        Ok(!super::super::is_reparse_point(path)? && read(&mut open_edit_file(path, EditAccess::Read)?)?.as_slice() == b"text")
    };
    let (file, folder) = (root.join("cloud/a.md"), root.join("empty"));
    fs::create_dir(&folder)?;
    win::tag(&file)?;
    win::tag(&folder)?;
    assert!(file.symlink_metadata()?.file_attributes() & 0x400 != 0 && folder.symlink_metadata()?.file_attributes() & 0x400 != 0);
    assert!(readable(&file)?);
    assert!(!super::super::is_reparse_point(&folder)?);
    open_validated_dir(&folder)?;
    crate::config::root_identity::directory_identity(&folder)?;
    // The mark of a file that is only online was once taken for a link.
    win::attributes(&root.join("away/a.md"), 0x1000)?;
    win::attributes(&root.join("away"), 0x1010)?;
    assert!(readable(&root.join("away/a.md"))?);
    open_validated_dir(&root.join("away"))?;
    assert!(crate::winfs::name_surrogate(0xA000_0003) && crate::winfs::name_surrogate(0xA000_000C));
    for cloud in 0..16u32 {
        assert!(!crate::winfs::name_surrogate(0x9000_001A | cloud << 12));
    }
    Ok(())
}

// --- A folder with a key of its own ---------------------------------------------------------

const PRIVATE: &str = "clips/Private";

#[test]
fn a_vault_journal_cannot_cross_a_marker_added_while_paused() -> Result<()> {
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let folder = root.join(PRIVATE);
    fs::create_dir_all(&folder)?;
    let clip = note(1);
    fs::write(folder.join("a.md"), &clip)?;
    let mut db = journal(&root.join("work.db"))?;
    prepare(&mut db, &scan(&root, false, &[])?.items)?;
    key_files(&folder, &keys());
    let before = tree(&folder);
    Run {root:&root,old:None,new:Some(&keys()),export:None}.execute(&mut db,|_,_|true)?;
    assert!(tree(&folder)==before);
    assert_eq!(db.query_row("SELECT count(*) FROM work",[],|r|r.get::<_,i64>(0))?,0);
    Ok(())
}

#[test]
fn retiring_keys_waits_for_the_inbox_and_foreign_files() -> Result<()> {
    let d=tempfile::tempdir()?;
    let root=d.path().join("vault");
    let config=d.path().join("config.json");
    fs::create_dir(&root)?;
    let mut v=crate::VaultService::new(Some(&config))?;
    v.choose_vault(&root,Some(&config))?;
    let folder=root.join(PRIVATE);
    key_files(&folder,&keys());
    let own=folder.join(".clipperfeed");
    let before=tree(&folder);
    assert!(v.retire_folder_keys("Private").is_err());
    assert!(tree(&folder)==before);
    fs::remove_file(own.join("inbox/waiting.age"))?;
    fs::write(own.join("keys/unrelated"),[1])?;
    assert!(v.retire_folder_keys("Private").is_err());
    assert!(own.join("keys/passphrase.age").exists());
    fs::remove_file(own.join("keys/unrelated"))?;
    v.retire_folder_keys("Private")?;
    v.retire_folder_keys("Private")?;
    assert!(!own.exists());
    Ok(())
}
/// The key files of a folder, as `seal_folder` leaves them. The wraps only have to look like some.
fn key_files(dir: &Path, key: &Vault) {
    fs::create_dir_all(dir.join(".clipperfeed/keys")).unwrap();
    fs::create_dir_all(dir.join(".clipperfeed/inbox")).unwrap();
    fs::write(dir.join(".clipperfeed/folder.json"), key.info().json()).unwrap();
    for name in ["passphrase.age", "recovery.age"] {
        fs::write(dir.join(".clipperfeed/keys").join(name), b"age-encryption.org/v1\n-> scrypt x\n--- mac\nwrap").unwrap();
    }
    fs::write(dir.join(".clipperfeed/inbox/waiting.age"), key.info().seal_inbox(b"a save that waits").unwrap()).unwrap();
}
/// Every file below `dir`, by its path from `dir`, with its bytes.
fn tree(dir: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    let mut dirs = vec![dir.to_owned()];
    while let Some(next) = dirs.pop() {
        for entry in fs::read_dir(&next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                found.insert(path.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/"), fs::read(&path).unwrap());
            }
        }
    }
    found
}
fn verified(key: &Vault, data: &[u8]) -> Option<Vec<u8>> {
    match key.open(data) {
        Ok(Opened::Verified(bytes)) => Some(bytes.to_vec()),
        _ => None,
    }
}

/// The four runs of a folder's job (it gets a key or loses it, in a plain and in an encrypted
/// vault), each killed at every point of the journal and then resumed. Afterwards every clip of
/// the folder is readable, exists in exactly one form and under exactly one key, and nothing
/// outside the folder, nor its key files, was touched.
#[test]
fn folder_job_process_kills() {
    let vault_key = keys();
    let folder_key = keys();
    // (name, the engine's mode, the vault is encrypted, the folder gets its key)
    for (case, mode, sealed, protect) in [
        ("protect in a plain vault", "encrypt", false, true),
        ("protect in an encrypted vault", "rekey", true, true),
        ("unprotect in a plain vault", "decrypt", false, false),
        ("unprotect in an encrypted vault", "rekey", true, false),
    ] {
        // `a` is what the files are sealed with before, `b` after.
        let (a, b) = if protect { (&vault_key, &folder_key) } else { (&folder_key, &vault_key) };
        let before = if protect { sealed.then_some(&vault_key) } else { Some(&folder_key) };
        let after = if protect { Some(&folder_key) } else { sealed.then_some(&vault_key) };
        for step in ["planned", "encoded", "writing", "staged", "published", "published_disk", "verified", "unlinked", "removed", "renamed", "recorded", "full"] {
            if step == "renamed" && mode != "rekey" {
                continue;
            }
            let d = tempfile::tempdir().unwrap();
            let root = d.path().canonicalize().unwrap();
            let folder = root.join(PRIVATE);
            fs::create_dir_all(folder.join("Sub")).unwrap();
            fs::create_dir_all(root.join("clips/Tech")).unwrap();
            key_files(&folder, &folder_key);
            let stored = |key: Option<&Vault>, path: &str, text: &str| {
                let (path, data) = match key {
                    Some(key) => (format!("{path}.age"), key.seal(text.as_bytes()).unwrap()),
                    None => (path.to_owned(), text.as_bytes().to_vec()),
                };
                fs::write(root.join(path), data).unwrap();
            };
            let clips = [("clips/Private/س.md", note(1)), ("clips/Private/Sub/b.md", note(2))];
            for (path, text) in &clips {
                stored(before, path, text);
            }
            let outside_text = note(3);
            stored(sealed.then_some(&vault_key), "clips/Tech/out.md", &outside_text);
            let untouched = |root: &Path| {
                let mut all = tree(root);
                all.retain(|path, _| !path.starts_with("clips/Private/") || path.starts_with("clips/Private/.clipperfeed/"));
                all.retain(|path, _| !path.starts_with("work.db") && path != "hit");
                all
            };
            let kept = untouched(&root);
            let scope = Scope { only: Some(PRIVATE), skip: &[] };
            let look = || scan_in(&root, mode != "encrypt", &[], scope).unwrap();
            let mut db = journal(&root.join("work.db")).unwrap();
            let p = look();
            assert_eq!(p.items.iter().filter(|i| i.reason.is_none()).count(), 2, "{case}: {:?}", p.items);
            prepare(&mut db, &p.items).unwrap();
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args(["--exact", "vault::migrate::tests::worker"]).current_dir(&root).stdin(Stdio::piped()).env("CF_TEST_STOP", step);
            if step == "full" {
                cmd.env("CF_TEST_FULL", "1").env("CF_TEST_STOP", "staged");
            }
            let mut child = cmd.spawn().unwrap();
            serde_json::to_writer(child.stdin.take().unwrap(), &serde_json::json!([child_key(a), child_key(b), mode, PRIVATE])).unwrap();
            if step == "full" {
                assert!(child.wait().unwrap().success());
                db.execute("UPDATE work SET outcome=NULL WHERE outcome='failed'", []).unwrap();
            } else {
                let start = Instant::now();
                while !root.join("hit").exists() {
                    assert!(child.try_wait().unwrap().is_none(), "{case} {step}");
                    if start.elapsed() > Duration::from_secs(90) {
                        child.kill().unwrap();
                        panic!("timeout")
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                child.kill().unwrap();
                child.wait().unwrap();
            }
            // Resume as the app does: what is on the disk is compared with the journal, then the work goes on.
            let resume = Run { root: &root, export: None, old: (mode != "encrypt").then_some(a), new: (mode != "decrypt").then_some(b) };
            resume.reconcile(&mut db, look()).unwrap();
            assert_eq!(db.query_row("SELECT count(*) FROM work", [], |r| r.get::<_, i64>(0)).unwrap(), 2, "{case} {step}");
            resume.execute_in(&mut db, scope, |_, _| true).unwrap();
            assert_eq!(db.query_row("SELECT count(*) FROM work WHERE outcome='converted'", [], |r| r.get::<_, i64>(0)).unwrap(), 2, "{case} {step}");
            // Exactly one form of each clip, and no file of the job left behind.
            let mut inside = tree(&folder);
            inside.retain(|path, _| !path.starts_with(".clipperfeed/"));
            let ending = if after.is_some() { ".age" } else { "" };
            let expected: Vec<String> = clips.iter().map(|(path, _)| format!("{}{ending}", path.strip_prefix("clips/Private/").unwrap())).collect();
            let mut names: Vec<String> = inside.keys().cloned().collect();
            names.sort();
            let mut wanted = expected.clone();
            wanted.sort();
            assert_eq!(names, wanted, "{case} {step}");
            for ((_, text), name) in clips.iter().zip(&expected) {
                let data = &inside[name];
                match after {
                    Some(key) => {
                        assert_eq!(verified(key, data).as_deref(), Some(text.as_bytes()), "{case} {step} {name}");
                        let other = if protect { &vault_key } else { &folder_key };
                        assert!(verified(other, data).is_none(), "{case} {step} {name}: readable with the other key");
                    }
                    None => assert_eq!(data, text.as_bytes(), "{case} {step} {name}"),
                }
            }
            // The rest of the vault and the folder's key files are as they were.
            assert_eq!(untouched(&root), kept, "{case} {step}");
            // Nothing is left to do.
            assert!(look().items.iter().all(|i| i.reason.is_some() || after.is_some() && mode == "rekey"), "{case} {step}");
        }
    }
}

/// A vault's own work leaves a folder with its own key alone: its clips, its pictures, its inbox
/// and its key files, whatever the folder's state. The plan names the folder.
#[test]
fn vault_jobs_skip_a_folder_with_its_own_key() -> Result<()> {
    let vault_key = keys();
    let next_key = keys();
    let folder_key = keys();
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let folder = root.join(PRIVATE);
    fs::create_dir_all(folder.join("Sub"))?;
    fs::create_dir_all(root.join("clips/Damaged/.clipperfeed/keys"))?;
    fs::create_dir_all(root.join("clips/Listed"))?;
    key_files(&folder, &folder_key);
    fs::write(folder.join("a.md.age"), folder_key.seal(note(1).as_bytes())?)?;
    fs::write(folder.join("Sub/b.md.age"), folder_key.seal(note(2).as_bytes())?)?;
    fs::write(folder.join("pic.png.age"), folder_key.seal(&[1, 2, 3])?)?;
    // A note another program keeps in the folder, and a clip not yet converted by a paused job.
    fs::write(folder.join("theirs.md"), "plain words")?;
    fs::write(folder.join("late.md"), note(4))?;
    // Key files without a marker: the folder is damaged, and still not the vault's.
    fs::write(root.join("clips/Damaged/c.md.age"), folder_key.seal(note(5).as_bytes())?)?;
    fs::write(root.join("clips/Listed/d.md"), note(6))?;
    let outside = note(7);
    fs::write(root.join("clips/out.md"), &outside)?;
    let skip = ["clips/Listed".to_owned()];
    let scope = Scope { only: None, skip: &skip };
    let apart = |root: &Path| {
        let mut all = tree(root);
        all.retain(|path, _| ["clips/Private/", "clips/Damaged/", "clips/Listed/"].iter().any(|folder| path.starts_with(folder)));
        all
    };
    let kept = apart(&root);
    assert_eq!(kept.len(), 11);
    for (mode, old, new) in [("encrypt", None, Some(&vault_key)), ("rekey", Some(&vault_key), Some(&next_key)), ("export", Some(&next_key), None), ("decrypt", Some(&next_key), None)] {
        let p = scan_in(&root, mode != "encrypt", &[], scope)?;
        assert_eq!(p.own_key, ["clips/Damaged", "clips/Listed", "clips/Private"], "{mode}");
        assert!(p.items.iter().all(|i| !kept.keys().any(|path| path.eq_ignore_ascii_case(&i.path))), "{mode}: {:?}", p.items);
        assert_eq!(p.items.iter().filter(|i| i.reason.is_none()).count(), 1, "{mode}: {:?}", p.items);
        assert!(p.blocked().is_empty() && !p.issues.contains("scan_problems"), "{mode}");
        let out = tempfile::tempdir()?;
        let mut db = journal(&d.path().join(format!("{mode}.db")))?;
        prepare(&mut db, &p.items)?;
        Run { root: &root, export: (mode == "export").then_some(out.path()), old, new }.execute(&mut db, |_, _| true)?;
        assert_eq!(db.query_row("SELECT count(*) FROM work WHERE outcome='converted'", [], |r| r.get::<_, i64>(0))?, 1, "{mode}");
        assert_eq!(apart(&root), kept, "{mode}");
        if mode == "export" {
            // The plain copy holds the vault's clip and nothing of the folders.
            assert_eq!(tree(out.path()).into_keys().collect::<Vec<_>>(), ["clips/out.md"]);
        }
    }
    assert_eq!(fs::read(root.join("clips/out.md"))?, outside.as_bytes());
    // Without the scope the marked folders are still left out: the mark on the disk is enough.
    assert_eq!(scan(&root, true, &[])?.own_key, ["clips/Damaged", "clips/Private"]);
    Ok(())
}

/// What protecting a folder of a plain vault would do: only its own clips and pictures, the
/// pictures it shares in both directions, the notes of other programs by choice, and a folder
/// with a key inside it named.
#[test]
fn a_scan_of_one_folder() -> Result<()> {
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let folder = root.join(PRIVATE);
    fs::create_dir_all(folder.join("Inner"))?;
    fs::create_dir_all(root.join("clips/Tech"))?;
    fs::write(folder.join("a.md"), format!("{}![x](mine.png) ![y](shared.png) ![z](../Tech/theirs.png) ![[loose.png]]", note(1)))?;
    fs::write(folder.join("legacy.md"), "---\nid: legacy\n---\n")?;
    fs::write(folder.join("words.md"), "no clip")?;
    for name in ["mine.png", "shared.png", "unused.png"] {
        fs::write(folder.join(name), [1])?;
    }
    fs::write(root.join("clips/Tech/out.md"), format!("{}![y](../Private/shared.png)", note(2)))?;
    fs::write(root.join("clips/Tech/theirs.png"), [2])?;
    fs::write(root.join("clips/Tech/loose.png"), [3])?;
    fs::write(root.join("clips/Tech/far.png"), [4])?;
    key_files(&folder.join("Inner"), &keys());
    fs::write(folder.join("Inner/x.md.age"), [5])?;
    let scope = Scope { only: Some("clips/private/"), skip: &[] };
    let p = scan_in(&root, false, &[], scope)?;
    let of = |path: &str| p.items.iter().find(|i| i.path == path).unwrap_or_else(|| panic!("{path}: {:?}", p.items));
    assert!(p.items.iter().all(|i| i.path.starts_with("clips/Private/")), "{:?}", p.items);
    assert_eq!(of("clips/Private/a.md").reason, None);
    assert_eq!((of("clips/Private/legacy.md").group, of("clips/Private/legacy.md").reason), ("uncertain", Some("left_by_choice")));
    assert_eq!(of("clips/Private/words.md").reason, Some("no_clip_id"));
    assert!(of("clips/Private/mine.png").reason.is_none() && !of("clips/Private/mine.png").keep);
    assert!(of("clips/Private/shared.png").reason.is_none() && of("clips/Private/shared.png").keep);
    assert_eq!(of("clips/Private/unused.png").reason, Some("not_ours"));
    assert_eq!(p.pictures, 2);
    assert_eq!(p.outside_pictures, ["clips/Tech/loose.png", "clips/Tech/theirs.png"]);
    assert_eq!(p.own_key, ["clips/Private/Inner"]);
    let chosen = scan_in(&root, false, &["clips/Private/legacy.md".into()], scope)?;
    let notes = scan_in(&root, false, &["clips/Private/words.md".into()], scope)?;
    assert!(notes.items.iter().any(|i| i.path.ends_with("/words.md") && i.reason.is_none()));
    assert!(chosen.items.iter().any(|i| i.path == "clips/Private/legacy.md" && i.reason.is_none()));
    // Once it has its key: its own key files are not its content, encrypted files or not.
    key_files(&folder, &keys());
    assert_eq!(scan_in(&root, false, &[], scope)?.items.len(), p.items.len());
    assert!(scan_in(&root, true, &[], scope)?.items.is_empty());
    for bad in ["", "clips/../x", "clips\\Private", "c:/x"] {
        assert!(scan_in(&root, true, &[], Scope { only: Some(bad), skip: &[] }).is_err(), "{bad}");
    }
    Ok(())
}
