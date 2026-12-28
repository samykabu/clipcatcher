use super::*;
use clipperfeed_core::{storage, ClipPropertyEdits, WriteClipInput};
use serde_json::json;
use std::fs;
use vault_crypto::Vault;
const MARK: &str = "SyntheticCanary98765432";
const AR: &str = "عينةسريةللاختبار٩٨٧٦";

#[test]
#[ignore = "only run by e2e/probe after closing its new empty vault"]
fn seed_probe() {
    let profile = clipperfeed_core::paths::profile().unwrap().unwrap();
    let base = std::path::PathBuf::from(std::env::var_os("CF_PROBE_DATA").unwrap()).canonicalize().unwrap();
    let root = profile.dir.parent().unwrap().canonicalize().unwrap();
    assert!(profile.name.starts_with("profile-CFProbe-"));
    assert!(base.starts_with(profile.dir.canonicalize().unwrap()));
    assert!(root.parent().unwrap() == std::path::PathBuf::from(std::env::var_os("CF_PROBE_TEMP").unwrap()).canonicalize().unwrap());
    let c = catalog::Catalog::open(&base).unwrap();
    let e = c.list().unwrap().pop().unwrap();
    assert_eq!(e.path.canonicalize().unwrap(), root.join("notes"));
    let key = Arc::new(c.authenticate(&e, &json!({"kind":"passphrase","passphrase":"copper violet spring parcel ocean"})).unwrap());
    let db = base.join("vaults").join(&e.vault_id).join("vault.db");
    storage::bind(&e.path, &db, Some(key.clone()));
    let state = build_state(db.clone(), Some(db.with_file_name("config.json"))).unwrap();
    let sub = state.subscriptions.lock().unwrap().add(&clipperfeed_core::AddSubscriptionInput {
        feed_url: "http://127.0.0.1:1/probe".into(), title: Some("Scale".into()), topic: None, poll_interval_minutes: None,
    }).unwrap();
    let conn = storage::open(&db).unwrap();
    conn.execute("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<20000)
        INSERT INTO feed_entries(id,subscription_id,entry_id,permalink,title,published_at,read,fetched_at,content,authors)
        SELECT 'id'||i,?1,'e'||i,'https://example.test/'||i,'Report '||i,i,0,i,'Article sample '||i,'[]' FROM n", [&sub.id]).unwrap();
    let clips = root.join("notes/clips");
    fs::create_dir_all(&clips).unwrap();
    std::thread::scope(|scope| {
        for lane in 0..8 {
            let (key, clips) = (&key, &clips);
            scope.spawn(move || {
                for i in (lane..5000).step_by(8) {
                    let doc = format!("---\nid: test-{i}\ntitle: Note {i}\n---\n{} sample {i} عربي", "ordinary words ".repeat(60));
                    let mut file = fs::File::create_new(clips.join(format!("{i}.md.age"))).unwrap();
                    std::io::Write::write_all(&mut file, &key.seal(doc.as_bytes()).unwrap()).unwrap();
                }
            });
        }
    });
    assert_eq!(state.library.rows(&c.checked(&e).unwrap().0).unwrap().len(), 5000);
}
/// True when a file under `dir` holds `needle` as it is.
fn readable(dir: &std::path::Path, needle: &[u8]) -> bool {
    fs::read_dir(dir).unwrap().flatten().any(|entry| {
        let path = entry.path();
        if path.is_dir() {
            readable(&path, needle)
        } else {
            fs::read(&path).is_ok_and(|bytes| bytes.windows(needle.len()).any(|part| part == needle))
        }
    })
}

#[test]
fn an_unsaved_edit_survives_a_sudden_end_and_is_readable_nowhere() {
    const DRAFT: &str = "UnsavedEditCanary27182";
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let c = catalog::Catalog::open(base).unwrap();
    let e = c.register(&base.join("notes"), None).unwrap();
    let recovery = c.initialize_with_hello(&e, Some("orange green blue violet magenta"), false).unwrap().unwrap();
    let (v, pin) = c.checked(&e).unwrap();
    let keys = v.private_directory("keys").unwrap();
    let unlock = || Arc::new(pin.unlock_recovery(&recovery, &keys.read("recovery.age", 8192).unwrap()).unwrap());
    let db = base.join("vaults").join(&e.vault_id).join("vault.db");
    storage::bind(&e.path, &db, Some(unlock()));
    let state = build_state(db.clone(), Some(db.with_file_name("config.json"))).unwrap();
    state.vault.lock().unwrap().choose_vault(&e.path, None).unwrap();
    let saved = v.write_clip(&WriteClipInput { title: "note".into(), body: "In the file.".into(), ..Default::default() }).unwrap();
    let text = format!("---\ntitle: {DRAFT} {AR}\n---\nTyped {DRAFT}.");
    library::documents::clip(&state, "draft_keep", &json!({"id":saved.id,"draft":"d1","text":text,"markdown":format!("Typed {DRAFT}.")})).unwrap();
    // The app is gone without any orderly step: nothing was flushed, nothing was closed by hand.
    drop(state);
    storage::bind(&e.path, &db, None);
    assert!(storage::open(&db).is_err());
    // Neither the vault folder nor the app's own folder holds the words of the edit.
    assert!(!readable(base, DRAFT.as_bytes()));
    assert!(!readable(base, AR.as_bytes()));
    let wide: Vec<u8> = DRAFT.encode_utf16().flat_map(u16::to_le_bytes).collect();
    assert!(!readable(base, &wide));
    // After the next unlock it is offered as it was.
    storage::bind(&e.path, &db, Some(unlock()));
    let state = build_state(db.clone(), Some(db.with_file_name("config.json"))).unwrap();
    state.vault.lock().unwrap().choose_vault(&e.path, None).unwrap();
    let got = library::documents::clip(&state, "clip_get", &json!({"id":saved.id})).unwrap();
    assert_eq!((got["draft"]["id"].as_str(), got["draft"]["text"].as_str()), (Some("d1"), Some(text.as_str())));
    assert_eq!(got["markdown"].as_str().unwrap().trim(), "In the file.");
    drop(state);
    storage::bind(&e.path, &db, None);
}

#[test]
fn encrypted_lifecycle() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let root = base.join("notes");
    let c = catalog::Catalog::open(base).unwrap();
    let e = c.register(&root, None).unwrap();
    let phrase = "orange green blue violet magenta";
    let recovery = c.initialize_with_hello(&e, Some(phrase), false).unwrap().unwrap();
    let (v, pin) = c.checked(&e).unwrap();
    let keys = v.private_directory("keys").unwrap();
    let unlock = || {
        Arc::new(
            pin.unlock_recovery(&recovery, &keys.read("recovery.age", 8192).unwrap())
                .unwrap(),
        )
    };
    let db = base.join("vaults").join(&e.vault_id).join("vault.db");
    storage::bind(&e.path, &db, Some(unlock()));
    let state = build_state(db.clone(), Some(db.with_file_name("config.json"))).unwrap();
    let grants =
        clipperfeed_core::agent_access::AgentAccessStore::open_scoped(&c.app_db(), &db).unwrap();
    assert!(grants.keys().unwrap().is_empty());
    drop(grants);
    let (_host, _bus) = plugin_commands::init_plugin_host(base, db.clone()).unwrap();
    drop((_host, _bus));
    let saved = v
        .write_clip(&WriteClipInput {
            title: "note".into(),
            body: MARK.into(),
            tags: vec![AR.into()],
            url: format!("https://example.org/{MARK}"),
            ..Default::default()
        })
        .unwrap();
    assert!(saved.relative_path.ends_with(".md.age"));
    let edited = v
        .edit_clip(
            &saved.id,
            &saved.relative_path,
            &saved.revision,
            AR,
            &ClipPropertyEdits::default(),
        )
        .unwrap();
    assert!(v
        .edit_clip(
            &saved.id,
            &saved.relative_path,
            &saved.revision,
            "stale",
            &Default::default()
        )
        .is_err());
    assert_eq!(state.library.rows(&v).unwrap().len(), 1);
    assert_eq!(state.library.indexed_search(AR).unwrap().unwrap().len(), 1);
    let pic = v
        .save_attachment("pics", "sample.png", format!("{}{}", MARK, AR).as_bytes())
        .unwrap();
    assert!(storage::decode(&pic, &fs::read(&pic).unwrap())
        .unwrap()
        .starts_with(MARK.as_bytes()));
    drop(state);
    storage::bind(&e.path, &db, None);
    assert!(storage::open(&db).is_err());
    assert!(rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("SELECT * FROM clip_index")
        .is_err());
    let payload = json!({"requestId":"op-test","title":"waiting","url":"https://example.org","mode":"page","markdown":MARK,"capturedAt":"2026-12-25T12:00:00Z"});
    for _ in 0..2 {
        crate::inbox::queue(&c, &e, "clip.save", &payload).unwrap();
    }
    assert_eq!(c.waiting(&e), 1);
    storage::bind(&e.path, &db, Some(unlock()));
    let manifest = e.path.join(".clipperfeed/vault.json");
    let original = fs::read(&manifest).unwrap();
    fs::write(&manifest, Vault::generate(pin.id()).unwrap().info().json()).unwrap();
    assert!(crate::inbox::queue(&c, &e, "clip.save", &payload).is_err());
    fs::write(&manifest, original).unwrap();
    let inbox = v.private_directory("inbox").unwrap();
    let name = inbox.names().unwrap().pop().unwrap();
    assert!(matches!(
        unlock().open(&inbox.read(&name, 3000000).unwrap()).unwrap(),
        vault_crypto::Opened::Unknown(_)
    ));
    let reopened = build_state(db.clone(), Some(db.with_file_name("config.json"))).unwrap();
    use tauri::test::{mock_builder, mock_context, noop_assets};
    // A second copy sealed to our public key has no matching local receipt.
    let foreign = format!("{}.age", uuid::Uuid::new_v4());
    inbox
        .create(&foreign, &inbox.read(&name, 3000000).unwrap())
        .unwrap();
    *c.privacy.key.lock().unwrap() = Some(unlock());
    c.select(&e.vault_id).unwrap();
    // select persists the choice. Mirror switch's in-memory selection too.
    *c.active.lock().unwrap() = Some(e.vault_id.clone());
    assert!(!c.locked());
    let app = mock_builder()
        .manage(c)
        .manage(AppStateHandle(Arc::new(Mutex::new(Some(reopened.clone())))))
        .build(mock_context(noop_assets()))
        .unwrap();
    let items = inbox::command(app.handle(), &e, "resume", &json!({})).unwrap();
    assert_eq!(items.as_array().unwrap().len(), 2);
    assert_eq!(inbox.names().unwrap(), vec![foreign]);
    let orphan = items
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["state"] == "unknown_origin")
        .unwrap();
    let req = json!({"requestId":orphan["requestId"]});
    let detail = inbox::command(app.handle(), &e, "waiting_clip_get", &req).unwrap();
    assert_eq!(detail["markdown"], MARK);
    inbox::command(app.handle(), &e, "waiting_clip_discard", &req).unwrap();
    assert!(inbox.names().unwrap().is_empty());
    assert_eq!(app.state::<catalog::Catalog>().waiting(&e), 0);
    drop(app);
    use clipperfeed_core::clip_save::{undo_clip_for_bridge, ClipUndo};
    assert_eq!(
        undo_clip_for_bridge(
            &v,
            &reopened.bridge_operations.lock().unwrap(),
            "op-test",
            |path| fs::remove_file(path)
        )
        .unwrap(),
        ClipUndo::Removed
    );
    drop(reopened);
    let moved = v.move_clip(&edited.id, "Archive").unwrap();
    let removed = v
        .remove_clip(&moved.id, Some(&edited.revision), |clip| {
            fs::write(base.join("deleted.age"), &clip.bytes)
        })
        .unwrap();
    v.restore_clip(&removed).unwrap();
    storage::bind(&e.path, &db, None);
    let c = catalog::Catalog::open(base).unwrap();
    assert!(c.locked());
    assert!(c.check(&json!({"vaultId":e.vault_id})).is_err());
    storage::bind(&e.path, &db, Some(unlock()));
    assert!(c.checked(&e).is_ok());
    let state = build_state(db.clone(), Some(db.with_file_name("config.json"))).unwrap();
    assert_eq!(state.library.rows(&v).unwrap().len(), 1);
    assert!(std::process::Command::new("python")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../crates/core/tests/leak_scan.py"
        ))
        .arg(MARK)
        .arg(base)
        .arg("--also")
        .arg(AR)
        .status()
        .unwrap()
        .success());
}
#[test]
#[ignore = "5000 encrypted files"]
fn encrypted_5000() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config.json");
    let db = tmp.path().join("vault.db");
    let mut v = VaultService::new(Some(&config)).unwrap();
    v.choose_vault(&tmp.path().join("notes"), Some(&config))
        .unwrap();
    let root = v.vault_path().unwrap();
    let key = Arc::new(Vault::generate(uuid::Uuid::new_v4()).unwrap());
    let meta = root.join(".clipperfeed");
    fs::create_dir_all(&meta).unwrap();
    fs::write(meta.join("vault.json"), key.info().json()).unwrap();
    storage::bind(root, &db, Some(key.clone()));
    std::thread::scope(|scope| {
        for lane in 0..8 {
            let k = &key;
            scope.spawn(move || {
                let data = "ordinary words ".repeat(1365);
                for i in (lane..5000).step_by(8) {
                    let doc = format!("---\nid: test-{i}\ntitle: Note {i}\n---\n{data}{AR}");
                    fs::write(
                        root.join(format!("clips/{i}.md.age")),
                        k.seal(doc.as_bytes()).unwrap(),
                    )
                    .unwrap();
                }
            });
        }
    });
    let lib = library::LibraryState::open(&db).unwrap();
    let start = std::time::Instant::now();
    assert_eq!(lib.rows(&v).unwrap().len(), 5000);
    eprintln!("cold index {:?}", start.elapsed());
    drop(lib);
    let start = std::time::Instant::now();
    let lib = library::LibraryState::open(&db).unwrap();
    assert_eq!(lib.rows(&v).unwrap().len(), 5000);
    eprintln!("warm list {:?}", start.elapsed());
    let start = std::time::Instant::now();
    assert_eq!(lib.indexed_search(AR).unwrap().unwrap().len(), 5000);
    eprintln!("search {:?}", start.elapsed());
    let start = std::time::Instant::now();
    v.write_clip(&WriteClipInput {
        title: "fresh".into(),
        body: AR.into(),
        ..Default::default()
    })
    .unwrap();
    eprintln!("save {:?}", start.elapsed());
    let bridge = BridgeOperationStore::open(&db).unwrap();
    let payload = json!({"requestId":"bench-save","title":"browser","url":"https://example.org","mode":"page","markdown":MARK,"capturedAt":"2026-12-25T12:00:00Z"});
    let start = std::time::Instant::now();
    let outcome = clipperfeed_core::clip_save::write_clip_for_bridge(
        &v,
        &bridge,
        serde_json::from_value(payload).unwrap(),
    )
    .unwrap();
    assert!(outcome.ok);
    eprintln!("browser save {:?}", start.elapsed());
}

#[cfg(windows)]
#[test]
#[ignore = "isolated native runtime and 50 SQLCipher sessions"]
fn fifty_live_sessions() {
    use crate::{
        catalog::Catalog,
        session::{Current, Slot},
    };
    use std::time::Instant;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetProcessHandleCount(process: isize, count: *mut u32) -> i32;
        fn K32GetProcessMemoryInfo(process: isize, counters: *mut usize, size: u32) -> i32;
    }
    fn usage() -> (u32, usize) {
        let mut handles = 0;
        let mut counters = [0usize; 10];
        let len = std::mem::size_of_val(&counters) as u32;
        unsafe {
            assert_ne!(GetProcessHandleCount(-1, &mut handles), 0);
            assert_ne!(K32GetProcessMemoryInfo(-1, counters.as_mut_ptr(), len), 0);
        }
        (handles, counters[9] / 1024)
    }
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let catalog = Catalog::open(base).unwrap();
    let plain = catalog.register(&base.join("plain"), None).unwrap();
    let sealed = catalog.register(&base.join("sealed"), None).unwrap();
    let recovery = catalog
        .initialize_with_hello(&sealed, Some("orange green blue violet magenta"), false)
        .unwrap()
        .unwrap();
    let fallback = build_state(base.join("locked.db"), Some(base.join("empty.json"))).unwrap();
    let mut context = tauri::generate_context!();
    let profile = clipperfeed_core::paths::profile().unwrap().unwrap();
    separate(context.config_mut(), Some(&profile));
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default()
        .any_thread()
        .plugin(tauri_plugin_autostart::init(Default::default(), None))
        .manage(catalog)
        .manage(BridgeFallback(fallback))
        .manage(AppStateHandle(Default::default()))
        .manage(agents::AgentAccess::default())
        .manage(Slot::<plugin_commands::PluginHostState>::default())
        .manage(Slot::<pdf::PdfJobs>::default())
        .manage(Mutex::<Option<SchedulerHandle>>::default())
        .build(context)
        .unwrap();
    let h = app.handle();
    let c = h.state::<Catalog>();
    let bridge = h.state::<BridgeFallback>();
    let _ = bridge.0.ui.0.set(h.clone());
    let states = h.state::<AppStateHandle>();
    let mut baseline = (0, 0);
    let mut timings = Vec::new();
    let mut replies = json!({});
    for i in 0..52 {
        let start = Instant::now();
        replies["vault_open"] = catalog::manage(
            h,
            &c,
            "vault_open",
            json!({"vaultId":sealed.vault_id,"whenBusy":"stop"}),
        )
        .unwrap();
        assert!(c.locked());
        assert!(states.clone_state().is_err());
        if i == 0 {
            for e in [&sealed, &plain] {
                fs::create_dir_all(e.path.join("clips/Examples")).unwrap();
            }
            hub_pipe::session_test(&bridge.0, &sealed.vault_id, &plain.vault_id);
        }
        let locked = c.epoch();
        let t = Instant::now();
        privacy::run(h,"vault_unlock",json!({"vaultId":sealed.vault_id,"with":{"kind":"recovery","recoveryKey":recovery.as_str()}})).unwrap();
        let state = states.clone_state().unwrap();
        let vault = state.vault.lock().unwrap();
        let rows = state.library.rows(&vault).unwrap();
        let unlocked = t.elapsed();
        assert!(c.epoch() > locked && !c.locked());
        if i == 0 {
            let item = vault
                .write_clip(&WriteClipInput {
                    title: "Test".into(),
                    body: MARK.into(),
                    url: "https://example.org".into(),
                    ..Default::default()
                })
                .unwrap();
            state.library.vault_changed();
            drop(vault);
            let foreign = sealed.path.join("clips/foreign.md.age");
            let pin = c.checked(&sealed).unwrap().1;
            fs::write(&foreign, pin.seal_inbox(b"unknown").unwrap()).unwrap();
            let status =
                privacy::run(h, "encryption_status", json!({"vaultId":sealed.vault_id})).unwrap();
            fs::remove_file(foreign).unwrap();
            assert_eq!(status["problems"][0]["code"], "unknown_origin");
            assert!(services::check_destination(Some(&c), &sealed.path.join("export.pdf")).is_err());
            exercise_jobs(h, &c, &state, &item.id, &mut replies);
            if let Some(path) = std::env::var_os("CF_HUB_ANSWERS") {
                fs::write(
                    std::path::PathBuf::from(path).with_extension("live.json"),
                    serde_json::to_vec(&replies).unwrap(),
                )
                .unwrap();
            }
        } else {
            assert!(!rows.is_empty());
            drop(vault);
        }
        let weak = Arc::downgrade(&state.vault);
        drop(state);
        privacy::lock(h, "stop").unwrap();
        assert!(c.locked() && states.clone_state().is_err());
        assert!(Current::<pdf::PdfJobs>::get(h).is_none());
        let t = Instant::now();
        catalog::switch_to(h, &c, &plain.vault_id, true).unwrap();
        let next = states.clone_state().unwrap();
        assert!(next
            .library
            .rows(&next.vault.lock().unwrap())
            .unwrap()
            .is_empty());
        assert!(!c.locked());
        assert!(c.check(&json!({"vaultId":sealed.vault_id})).is_err());
        assert!(weak.upgrade().is_none(), "retained vault after round {i}");
        let switched = t.elapsed();
        if i == 1 {
            baseline = usage();
        }
        if i >= 2 {
            timings.push((unlocked.as_millis(), switched.as_millis()));
        }
        eprintln!(
            "round {i} {:?} unlock {unlocked:?} switch {switched:?} total {:?}",
            usage(),
            start.elapsed()
        );
    }
    let after = usage();
    eprintln!("handles and private KiB {baseline:?} -> {after:?}, samples {timings:?}");
    assert!(close_session(h, &c, Instant::now() + std::time::Duration::from_secs(30)));
    assert!(after.0 <= baseline.0 + 8 && after.1 <= baseline.1 + 16384);
}
/// A whole app without a window, with a protected vault that is open and holds one clip.
#[cfg(windows)]
fn stall_app(base: &std::path::Path) -> (tauri::App, catalog::Entry, catalog::Entry, String) {
    use crate::{catalog::Catalog, session::Slot};
    let catalog = Catalog::open(base).unwrap();
    let plain = catalog.register(&base.join("plain"), None).unwrap();
    let sealed = catalog.register(&base.join("sealed"), None).unwrap();
    let recovery = catalog.initialize_with_hello(&sealed, Some("orange green blue violet magenta"), false).unwrap().unwrap();
    let fallback = build_state(base.join("locked.db"), Some(base.join("empty.json"))).unwrap();
    let mut context = tauri::generate_context!();
    let profile = clipperfeed_core::paths::profile().unwrap().unwrap();
    separate(context.config_mut(), Some(&profile));
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default()
        .any_thread()
        .plugin(tauri_plugin_autostart::init(Default::default(), None))
        .manage(catalog)
        .manage(BridgeFallback(fallback))
        .manage(AppStateHandle(Default::default()))
        .manage(agents::AgentAccess::default())
        .manage(Slot::<plugin_commands::PluginHostState>::default())
        .manage(Slot::<pdf::PdfJobs>::default())
        .manage(Mutex::<Option<SchedulerHandle>>::default())
        .build(context)
        .unwrap();
    let h = app.handle();
    let c = h.state::<Catalog>();
    let _ = h.state::<BridgeFallback>().0.ui.0.set(h.clone());
    for e in [&sealed, &plain] {
        fs::create_dir_all(e.path.join("clips/Examples")).unwrap();
    }
    catalog::manage(h, &c, "vault_open", json!({"vaultId":sealed.vault_id,"whenBusy":"stop"})).unwrap();
    stall_unlock(h, &sealed, &recovery);
    let state = h.state::<AppStateHandle>().clone_state().unwrap();
    state.vault.lock().unwrap().write_clip(&WriteClipInput { title: "Test".into(), body: MARK.into(), url: "https://example.org".into(), ..Default::default() }).unwrap();
    state.library.vault_changed();
    (app, sealed, plain, recovery.to_string())
}
#[cfg(windows)]
fn stall_unlock(h: &tauri::AppHandle, sealed: &catalog::Entry, recovery: &str) {
    privacy::run(h, "vault_unlock", json!({"vaultId":sealed.vault_id,"with":{"kind":"recovery","recoveryKey":recovery}})).unwrap();
    let c = h.state::<catalog::Catalog>();
    assert!(!c.locked());
    assert_eq!(catalog::session(&c).unwrap()["state"], "open");
}
/// What `work` gave, when it ended within `seconds`. The work runs on a thread of its own: a hub
/// that waits without an end must fail the test, not hang it.
#[cfg(windows)]
fn stall_within<T: Send + 'static>(seconds: u64, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(work());
    });
    wait.recv_timeout(std::time::Duration::from_secs(seconds)).ok()
}
#[cfg(windows)]
fn stall_until(seconds: u64, mut reached: impl FnMut() -> bool) -> bool {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    loop {
        if reached() {
            return true;
        }
        if std::time::Instant::now() >= end {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// "Never on this computer", through a whole app: off by default, on with the passphrase only, the
/// hub opens the vault by itself at the start and when the vault is chosen, "Lock now" still locks,
/// a copy that cannot be read leaves the vault locked for the passphrase, and off removes it.
#[cfg(windows)]
#[test]
#[ignore = "isolated native runtime; run alone"]
fn never_on_this_computer_opens_the_vault_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    let (app, sealed, plain, recovery) = stall_app(dir.path());
    let h = app.handle().clone();
    let c = h.state::<catalog::Catalog>();
    let phrase = json!({"kind":"passphrase","passphrase":"orange green blue violet magenta"});
    let v = |cmd: &str, mut r: serde_json::Value| {
        r["vaultId"] = json!(sealed.vault_id);
        privacy::run(&h, cmd, r)
    };
    let code = |r: Result<serde_json::Value, ClipError>| json!(r.unwrap_err())["code"].as_str().unwrap().to_owned();
    let state = || catalog::session(&c).unwrap()["state"].as_str().unwrap().to_owned();
    let open_vault = |id: &str| catalog::manage(&h, &c, "vault_open", json!({"vaultId":id,"whenBusy":"stop"})).unwrap();

    // A vault without a saved choice: no idle lock, no lock with Windows, and this is off.
    let fresh = v("lock_settings_get", json!({})).unwrap();
    assert_eq!((&fresh["lockAfterMinutes"], &fresh["lockWithWindows"], &fresh["deviceUnlock"]), (&json!(null), &json!(false), &json!(false)));
    assert_eq!(catalog::session(&c).unwrap()["vault"]["deviceUnlock"], false);
    // Off: the vault does not open by itself, and "device" is refused like Hello that is not there.
    privacy::lock(&h, "stop").unwrap();
    assert!(!privacy::open_by_itself(&h, &c) && c.locked());
    assert_eq!(code(v("vault_unlock", json!({"with":{"kind":"device"}}))), "unsupported");
    assert_eq!(state(), "locked");
    v("vault_unlock", json!({"with":phrase})).unwrap();

    // On: only with the passphrase.
    for current in [json!(null), json!({"kind":"hello"}), json!({"kind":"device"}), json!({"kind":"recovery","recoveryKey":recovery}),
        json!({"kind":"passphrase","passphrase":"not the passphrase of this vault"})] {
        assert_eq!(code(v("device_unlock_set", json!({"enabled":true,"current":current}))), "wrong_secret", "{current}");
    }
    assert_eq!(v("lock_settings_get", json!({})).unwrap()["deviceUnlock"], false);
    let on = v("device_unlock_set", json!({"enabled":true,"current":phrase})).unwrap();
    assert_eq!((&on["deviceUnlock"], &on["lockAfterMinutes"], &on["lockWithWindows"]), (&json!(true), &json!(null), &json!(false)));
    assert_eq!(catalog::session(&c).unwrap()["vault"]["deviceUnlock"], true);
    // It is no proof for a change of secrets.
    assert_eq!(code(v("recovery_key_new", json!({"current":{"kind":"device"}}))), "unsupported");

    // "Lock now" still locks, and the copy opens it again.
    privacy::lock(&h, "stop").unwrap();
    assert_eq!(state(), "locked");
    assert_eq!(v("vault_unlock", json!({"with":{"kind":"device"}})).unwrap()["state"], "open");
    assert!(!c.locked() && h.state::<AppStateHandle>().clone_state().is_ok());
    // The start of the app: a locked session that the hub opens itself.
    privacy::lock(&h, "stop").unwrap();
    assert!(privacy::open_by_itself(&h, &c));
    assert_eq!(state(), "open");
    assert!(!privacy::open_by_itself(&h, &c), "nothing to do for an open vault");
    assert_eq!(state(), "open");
    // Choosing the vault again opens it too: the answer is "open", with no lock screen between.
    assert_eq!(open_vault(&plain.vault_id)["state"], "open");
    assert_eq!(open_vault(&sealed.vault_id)["state"], "open");
    assert!(!c.locked() && c.privacy.key.lock().unwrap().is_some());

    // A copy that cannot be read: the vault stays locked, the copy goes, the passphrase opens it.
    privacy::lock(&h, "stop").unwrap();
    c.db.lock().unwrap().execute("UPDATE device SET blob=x'0102030405' WHERE id=?", [&sealed.vault_id]).unwrap();
    assert!(!privacy::open_by_itself(&h, &c));
    assert_eq!(state(), "locked");
    assert!(!crate::device::enabled(&c, &sealed.vault_id));
    assert_eq!(code(v("vault_unlock", json!({"with":{"kind":"device"}}))), "unsupported");
    assert_eq!(v("vault_unlock", json!({"with":phrase})).unwrap()["state"], "open");
    assert_eq!(v("lock_settings_get", json!({})).unwrap()["deviceUnlock"], false);

    // Off removes it, with no secret asked.
    v("device_unlock_set", json!({"enabled":true,"current":phrase})).unwrap();
    assert_eq!(v("device_unlock_set", json!({"enabled":false})).unwrap()["deviceUnlock"], false);
    assert_eq!(open_vault(&plain.vault_id)["state"], "open");
    assert_eq!(open_vault(&sealed.vault_id)["state"], "locked");
    // A passphrase change takes it away as well.
    v("vault_unlock", json!({"with":phrase})).unwrap();
    v("device_unlock_set", json!({"enabled":true,"current":phrase})).unwrap();
    v("passphrase_change", json!({"current":phrase,"next":"hillside copper pencil bicycle orchard"})).unwrap();
    assert_eq!(v("lock_settings_get", json!({})).unwrap()["deviceUnlock"], false);
    privacy::lock(&h, "stop").unwrap();
    assert!(!privacy::open_by_itself(&h, &c));
    assert_eq!(state(), "locked");
}

/// Review 7, blocker 2, the job's side: somebody holds the vault and does not let go. Resume used
/// to wait for it without an end. Now the job pauses and says that the vault is in use, Resume can
/// be pressed again, and it goes through once the vault is free.
#[cfg(windows)]
#[test]
#[ignore = "isolated native runtime; run alone"]
fn stalled_vault_resume_pauses() {
    let dir = tempfile::tempdir().unwrap();
    let (app, sealed, _plain, _recovery) = stall_app(dir.path());
    let h = app.handle().clone();
    let c = h.state::<catalog::Catalog>();
    // Not inside the app's own folder: a copy is refused there.
    let outside = tempfile::tempdir().unwrap();
    let out = outside.path().join("export");
    fs::create_dir_all(&out).unwrap();
    // A real job, run to its end, then put back as one that was paused before its last file.
    let request = json!({"vaultId":sealed.vault_id,"generation":c.epoch(),"folder":out});
    let mut started = Err(catalog::changed());
    for _ in 0..10 {
        started = migration::test_run(&h, "export_plain_start", request.clone());
        if started.is_ok() { break }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    let id = started.unwrap()["id"].clone();
    assert!(stall_until(60, || { let (running, job) = migration::test_job(&c, &sealed); !running && job["phase"] == "done" }), "{:?}", migration::test_job(&c, &sealed));
    assert!(out.read_dir().unwrap().next().is_some());
    let mut job = migration::test_job(&c, &sealed).1;
    job["phase"] = json!("paused");
    migration::db_for(&c, &sealed).unwrap().execute("UPDATE migration SET stage='files',result=NULL,job=?", [job.to_string()]).unwrap();

    let state = h.state::<AppStateHandle>().clone_state().unwrap();
    let held = state.vault.lock().unwrap();
    for round in 0..2 {
        let (app, id) = (h.clone(), id.clone());
        let answer = stall_within(8, move || migration::test_run(&app, "job_resume", json!({"jobId":id})));
        assert!(answer.expect("Resume answers while the vault is held").is_ok(), "round {round}");
        // Longer than every limit of the job: a wait without an end fails here.
        assert!(stall_until(30, || { let (running, job) = migration::test_job(&c, &sealed); !running && job["phase"] == "paused" }),
            "round {round}: the job still waits for the vault: {:?}", migration::test_job(&c, &sealed));
        let job = migration::test_job(&c, &sealed).1;
        assert_eq!(job["error"]["code"], "vault_busy", "{job}");
        assert!(job["error"]["message"].as_str().unwrap().contains("in use"), "{job}");
    }
    drop(held);
    let (app, id) = (h.clone(), id.clone());
    stall_within(8, move || migration::test_run(&app, "job_resume", json!({"jobId":id}))).expect("Resume answers").unwrap();
    assert!(stall_until(30, || { let (running, job) = migration::test_job(&c, &sealed); !running && job["phase"] == "done" }), "{:?}", migration::test_job(&c, &sealed));
    assert!(migration::test_job(&c, &sealed).1["error"].is_null());
}

/// Review 7, blocker 2, the lock's side: somebody holds the vault and does not let go, and Windows
/// locks the screen. The lock used to take the turn of the session and wait for the vault without an
/// end: the window stayed dead and nothing else could close the vault. Now the turn comes back
/// between tries, a lock or switch by hand is refused, the window is told to hide the vault (never
/// "locked" while the keys are still here), and the lock happens by itself once the vault is free.
#[cfg(windows)]
#[test]
#[ignore = "isolated native runtime; run alone"]
fn stalled_vault_lock_stays_owed() {
    use std::sync::atomic::Ordering;
    use tauri::Listener;
    let dir = tempfile::tempdir().unwrap();
    let (app, sealed, plain, recovery) = stall_app(dir.path());
    let h = app.handle().clone();
    let c = h.state::<catalog::Catalog>();
    let states = h.state::<AppStateHandle>();
    let told = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
    let seen = told.clone();
    h.listen_any("session-changed", move |event| {
        seen.lock().unwrap().push(serde_json::from_str(event.payload()).unwrap());
    });
    let said = |state: &str| told.lock().unwrap().iter().any(|session| session["state"] == state);
    let epoch = c.epoch();
    let state = states.clone_state().unwrap();
    let weak = Arc::downgrade(&state.vault);
    let held = state.vault.lock().unwrap();

    // By hand first: each is refused in a few seconds and leaves the vault open and usable.
    let app2 = h.clone();
    let refused = stall_within(12, move || privacy::lock(&app2, "stop")).expect("a lock by hand has an end");
    assert_eq!(json!(refused.unwrap_err())["code"], "vault_busy");
    let (app2, to) = (h.clone(), plain.vault_id.clone());
    let refused = stall_within(12, move || catalog::switch_to(&app2, &app2.state::<catalog::Catalog>(), &to, true)).expect("a switch has an end");
    assert_eq!(json!(refused.unwrap_err())["code"], "vault_busy");
    assert!(c.privacy.serial.try_lock().is_ok() && !c.switching.load(Ordering::Acquire));
    assert_eq!(c.active().as_deref(), Some(sealed.vault_id.as_str()));
    assert_eq!(c.epoch(), epoch);
    assert_eq!(catalog::session(&c).unwrap()["state"], "open");
    assert!(c.check(&json!({"vaultId":sealed.vault_id})).is_ok());
    assert!(states.clone_state().is_ok());

    // Windows locks the screen. Nothing else happens after this: no second event. This person chose
    // "lock with Windows" (a vault without a saved choice does not); the watch reads the choice
    // every five seconds.
    privacy::settings(&c, &sealed, "lock_settings_set", &json!({"change":{"lockWithWindows":true}})).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(6));
    privacy::test_windows_lock();
    assert!(stall_until(20, || catalog::session(&c).unwrap()["state"] == "unavailable"), "the window is not told to hide the vault: {}", catalog::session(&c).unwrap());
    let now = catalog::session(&c).unwrap();
    assert_eq!(now["problem"]["code"], "vault_busy", "{now}");
    assert!(said("unavailable") && !said("locked"), "{:?}", told.lock().unwrap());
    // Not locked yet, and not called so: the keys are still here.
    assert!(!c.privacy.locked.load(Ordering::Acquire) && c.privacy.key.lock().unwrap().is_some());
    // Nothing of the vault is given out meanwhile.
    assert!(c.locked() && c.check(&json!({"vaultId":sealed.vault_id})).is_err());
    // The turn of the session and `switching` come back between the tries.
    assert!(stall_until(12, || c.privacy.serial.try_lock().is_ok() && !c.switching.load(Ordering::Acquire)), "the turn never comes back");
    let app2 = h.clone();
    let refused = stall_within(12, move || privacy::lock(&app2, "stop")).expect("a lock by hand has an end");
    assert_eq!(json!(refused.unwrap_err())["code"], "vault_busy");
    std::thread::sleep(std::time::Duration::from_secs(5));
    assert!(!c.privacy.locked.load(Ordering::Acquire) && !said("locked"));

    drop(held);
    drop(state);
    assert!(stall_until(10, || c.privacy.locked.load(Ordering::Acquire)), "the lock did not happen after the vault came free");
    assert!(stall_until(5, || said("locked")));
    assert!(c.privacy.key.lock().unwrap().is_none() && states.clone_state().is_err());
    assert_eq!(catalog::session(&c).unwrap()["state"], "locked");
    assert!(c.epoch() > epoch);
    assert!(stall_until(5, || weak.upgrade().is_none()), "the closed session is still kept");
    assert!(c.privacy.serial.try_lock().is_ok() && !c.switching.load(Ordering::Acquire));
    // And it opens again.
    stall_unlock(&h, &sealed, &recovery);
}
/// The vault is taken again after the session's work was ended: the keys must stay (somebody
/// still writes with them), nobody is told "locked", the switch that ran into it is refused, and
/// the lock happens by itself once the vault is free. Then the switch goes through.
#[cfg(windows)]
#[test]
#[ignore = "isolated native runtime; run alone"]
fn stalled_vault_half_closed_session_locks_later() {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let (app, sealed, plain, _recovery) = stall_app(dir.path());
    let h = app.handle().clone();
    let c = h.state::<catalog::Catalog>();
    let states = h.state::<AppStateHandle>();
    let state = states.clone_state().unwrap();
    let weak = Arc::downgrade(&state.vault);
    let held = state.vault.lock().unwrap();
    let started = Instant::now();
    assert!(!close_session(&h, &c, Instant::now() + Duration::from_secs(1)));
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    assert!(states.clone_state().is_err() && c.privacy.parting.lock().unwrap().is_some());
    assert!(!c.privacy.locked.load(Ordering::Acquire) && c.privacy.key.lock().unwrap().is_some());
    // A switch finds the half-closed session: refused, and the lock is owed from now on.
    let (app2, to) = (h.clone(), plain.vault_id.clone());
    let refused = stall_within(15, move || catalog::switch_to(&app2, &app2.state::<catalog::Catalog>(), &to, true)).expect("a switch has an end");
    assert_eq!(json!(refused.unwrap_err())["code"], "vault_busy");
    assert_eq!(c.active().as_deref(), Some(sealed.vault_id.as_str()));
    let now = catalog::session(&c).unwrap();
    assert_eq!((&now["state"], &now["problem"]["code"]), (&json!("unavailable"), &json!("vault_busy")), "{now}");
    assert!(!c.privacy.locked.load(Ordering::Acquire) && c.privacy.key.lock().unwrap().is_some());
    assert!(stall_until(12, || c.privacy.serial.try_lock().is_ok() && !c.switching.load(Ordering::Acquire)), "the turn never comes back");
    drop(held);
    drop(state);
    assert!(stall_until(10, || c.privacy.locked.load(Ordering::Acquire)), "the lock did not happen after the vault came free");
    assert!(c.privacy.key.lock().unwrap().is_none() && c.privacy.parting.lock().unwrap().is_none());
    assert!(stall_until(5, || catalog::session(&c).unwrap()["state"] == "locked"));
    assert!(stall_until(5, || weak.upgrade().is_none()), "the closed session is still kept");
    catalog::switch_to(&h, &c, &plain.vault_id, true).unwrap();
    assert_eq!(catalog::session(&c).unwrap()["state"], "open");
    assert_eq!(c.active().as_deref(), Some(plain.vault_id.as_str()));
}
/// The scheduler's worker has panicked, and somebody lost the turn of the session in a panic.
/// Neither keeps the vault open: a lock completes, the keys go, and the vault opens again.
#[cfg(windows)]
#[test]
#[ignore = "isolated native runtime; run alone"]
fn stalled_vault_lock_survives_a_panic() {
    use std::sync::atomic::Ordering;
    let dir = tempfile::tempdir().unwrap();
    let (app, sealed, _plain, recovery) = stall_app(dir.path());
    let h = app.handle().clone();
    let c = h.state::<catalog::Catalog>();
    let failed = tauri::async_runtime::block_on(async {
        let task = tokio::spawn(async { panic!("the worker failed (wanted by the test)") });
        while !task.is_finished() { tokio::task::yield_now().await; }
        SchedulerHandle::from_task(task)
    });
    *h.state::<Mutex<Option<SchedulerHandle>>>().lock().unwrap() = Some(failed);
    let catalog: &catalog::Catalog = &c;
    std::thread::scope(|scope| {
        let lost = scope.spawn(|| {
            let _serial = catalog.privacy.serial.lock().unwrap();
            panic!("the turn is lost (wanted by the test)");
        });
        assert!(lost.join().is_err());
    });
    assert!(c.privacy.serial.is_poisoned());
    let app2 = h.clone();
    let locked = stall_within(30, move || privacy::lock(&app2, "stop")).expect("a lock has an end");
    assert_eq!(locked.unwrap()["state"], "locked");
    assert!(c.privacy.locked.load(Ordering::Acquire) && c.privacy.key.lock().unwrap().is_none());
    assert!(h.state::<AppStateHandle>().clone_state().is_err());
    assert!(!c.switching.load(Ordering::Acquire) && c.privacy.serial.try_lock().is_ok());
    assert!(h.state::<Mutex<Option<SchedulerHandle>>>().lock().unwrap().is_none());
    stall_unlock(&h, &sealed, &recovery);
}
#[cfg(windows)]
fn exercise_jobs(
    h: &tauri::AppHandle,
    c: &catalog::Catalog,
    state: &AppState,
    id: &str,
    replies: &mut serde_json::Value,
) {
    use library::documents::hub::output;
    let jobs = session::Current::<pdf::PdfJobs>::get(h).unwrap();
    let host = session::Current::<plugin_commands::PluginHostState>::get(h).unwrap();
    let rt = &host.runtime;
    plugin_places::sample(h, &h.state::<AppStateHandle>(), rt, id, &c.base, replies);
    let plugin = "dev.clipperfeed.clip-to-pdf";
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/clip-to-pdf/dist");
    if rt.manifest(plugin).is_err() {
        rt.store()
            .sync_bundled(&path, pdf::BUNDLED_HASH.trim())
            .unwrap();
    }
    let manifest = rt.manifest(plugin).unwrap();
    let vault = c.active().unwrap();
    rt.approve(&vault, plugin, &manifest.version, &manifest.approval())
        .unwrap();
    rt.enable(plugin).unwrap();
    let order=serde_json::from_value(json!({"document":{"pluginId":plugin,"command":"save-pdf","title":"Demo","clipIds":[id],"look":pdf::PdfLook::default()},"folder":jobs.save_folder().unwrap(),"fileName":"test","existing":"ask"})).unwrap();
    let r = json!({"vaultId":vault});
    replies["app_info"] = output::application(h, "app_info", &r).unwrap();
    assert!(output::application(h, "browser_connections", &r).is_err());
    let job = jobs.start(state, order).unwrap();
    let job = json!(job);
    replies["jobs_list"] = output::job_command(h, "jobs_list", &r).unwrap();
    replies["job_cancel"] =
        output::job_command(h, "job_cancel", &json!({"jobId":job["job"]["id"]})).unwrap();
    jobs.stop();
    let order=serde_json::from_value::<pdf::PdfOrder>(json!({"document":{"pluginId":plugin,"command":"save-pdf","title":"Next","clipIds":[id],"look":pdf::PdfLook::default()},"folder":jobs.save_folder().unwrap(),"fileName":"next","existing":"ask"})).unwrap();

    jobs.start(state, order).unwrap();
    state
        .subscriptions
        .lock()
        .unwrap()
        .add(&clipperfeed_core::AddSubscriptionInput {
            feed_url: "http://127.0.0.1:1/feed".into(),
            ..Default::default()
        })
        .unwrap();
    replies["feeds_check"] = output::job_command(h, "feeds_check", &r).unwrap();
    let writer = state.vault.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let service = writer.lock().unwrap();
        tx.send(()).unwrap();
        service
            .write_clip(&WriteClipInput {
                title: "Saving".into(),
                body: MARK.into(),
                url: "https://example.org/second".into(),
                ..Default::default()
            })
            .unwrap();
    });
    rx.recv().unwrap();
}

/// "Keep pictures in the vault" in an encrypted vault: for a clip saved while it
/// is open and for one that waited while it was locked, the copies are sealed.
#[test]
fn kept_pictures_of_an_encrypted_vault_are_sealed() {
    use library::keep_pictures::{self, fixture};
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let root = base.join("notes");
    let c = catalog::Catalog::open(base).unwrap();
    let e = c.register(&root, None).unwrap();
    let recovery = c.initialize_with_hello(&e, Some("orange green blue violet magenta"), false).unwrap().unwrap();
    let (v, pin) = c.checked(&e).unwrap();
    let keys = v.private_directory("keys").unwrap();
    let unlock = || Arc::new(pin.unlock_recovery(&recovery, &keys.read("recovery.age", 8192).unwrap()).unwrap());
    let db = base.join("vaults").join(&e.vault_id).join("vault.db");
    storage::bind(&e.path, &db, Some(unlock()));
    let state = build_state(db.clone(), Some(db.with_file_name("config.json"))).unwrap();
    assert_eq!(library::documents::settings(&state).unwrap()["keepPictures"], true);
    storage::open(&db).unwrap()
        .execute("INSERT INTO library_documents VALUES('settings','settings',?1)", [json!({"id":"settings","keepPictures":true}).to_string()])
        .unwrap();
    let (web, _) = fixture::serve();
    // The vault as the session knows it: sealing goes by this path.
    let work = e.path.join("clips").join("Work");
    let kept = |state: &AppState, id: &str| {
        let vault = state.vault.lock().unwrap();
        let text = services::read_clip(&vault, id).unwrap().markdown;
        let target = text.split_once("](")?.1.split_once(')')?.0.to_owned();
        if target.starts_with("http") {
            return None;
        }
        let file = work.join(format!("{target}.age"));
        assert_eq!(storage::decode(&file, &fs::read(&file).unwrap()).unwrap(), fixture::PNG);
        assert!(!work.join(&target).exists());
        // The picture service of the editor reads the same sealed file.
        assert_eq!(library::vault_picture(&vault, &format!("clips/Work/{target}")).unwrap().bytes, fixture::PNG);
        Some(())
    };
    let saved = state.vault.lock().unwrap().write_clip(&WriteClipInput {
        title: "open".into(), body: format!("![one]({web}/good.png)"), subdir: Some("Work".into()), ..Default::default()
    }).unwrap();
    assert!(saved.relative_path.ends_with(".md.age"));
    tauri::async_runtime::block_on(keep_pictures::keep(state.clone(), saved.id.clone())).unwrap();
    kept(&state, &saved.id).unwrap();
    assert_eq!(fs::read_dir(&work).unwrap().count(), 2);
    // Locked while a picture was on its way: the key is gone, so nothing more is written.
    let second = state.vault.lock().unwrap().write_clip(&WriteClipInput {
        title: "late".into(), body: format!("![three]({web}/good.png?late)"), subdir: Some("Work".into()), ..Default::default()
    }).unwrap();
    let fetched = tauri::async_runtime::block_on(keep_pictures::fetch(&state, &second.id)).unwrap();
    storage::bind(&e.path, &db, None);
    assert!(keep_pictures::store(&state, fetched).is_none());
    assert_eq!(fs::read_dir(&work).unwrap().count(), 3);
    drop(state);
    let payload = json!({"requestId":"op-keep","title":"waiting","author":"Mara Lindqvist","published":"2026-03-14","lang":"sv","dir":"ltr","site":"Tidewater","url":"https://example.org","mode":"page","targetFolder":"Work","markdown":format!("![two]({web}/good.png)"),"capturedAt":"2026-12-25T12:00:00Z"});
    crate::inbox::queue(&c, &e, "clip.save", &payload).unwrap();
    storage::bind(&e.path, &db, Some(unlock()));
    let reopened = build_state(db.clone(), Some(db.with_file_name("config.json"))).unwrap();
    use tauri::test::{mock_builder, mock_context, noop_assets};
    *c.privacy.key.lock().unwrap() = Some(unlock());
    c.select(&e.vault_id).unwrap();
    *c.active.lock().unwrap() = Some(e.vault_id.clone());
    let app = mock_builder()
        .manage(c)
        .manage(AppStateHandle(Arc::new(Mutex::new(Some(reopened.clone())))))
        .build(mock_context(noop_assets()))
        .unwrap();
    let items = inbox::command(app.handle(), &e, "resume", &json!({})).unwrap();
    assert_eq!(items[0]["state"], "filed", "{items}");
    let id = items[0]["clipId"].as_str().unwrap().to_owned();
    (0..100).find_map(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        kept(&reopened, &id)
    }).expect("the pictures of a clip filed at unlock are brought in");
    assert_eq!(fs::read_dir(&work).unwrap().count(), 5);
    let fm = services::read_clip(&reopened.vault.lock().unwrap(), &id).unwrap().frontmatter;
    assert_eq!(fm.author.as_deref(), Some("Mara Lindqvist"));
    assert_eq!(fm.published.as_deref(), Some("2026-03-14"));
    assert_eq!(fm.lang.as_deref(), Some("sv"));
    assert_eq!(fm.dir.as_deref(), Some("ltr"));
    assert_eq!(fm.site.as_deref(), Some("Tidewater"));
    let undo = hub_pipe::dispatch_local(&reopened, "clip.undo",
        json!({"requestId":"undo-keep","opId":items[0]["requestId"]})).unwrap();
    assert_eq!(undo["payload"]["state"], "removed");
    assert!(services::read_clip(&reopened.vault.lock().unwrap(), &id).is_err());
    drop(app);
    drop(reopened);
    assert!(!fixture::holds(base, fixture::CANARY), "picture bytes lie unsealed on disk");
    storage::bind(&e.path, &db, None);
}

/// A clip of an encrypted vault shows its web pictures and can take them in ("Get pictures"), and the disk
/// never sees them unencrypted: not the bytes, not the address, not a name made from it. After a lock
/// nothing is remembered, and an answer that was still on its way is neither given nor kept.
#[test]
fn web_pictures_of_a_clip_in_an_encrypted_vault_never_reach_the_disk() {
    use library::keep_pictures::{self, fixture};
    use std::io::{Read, Write};
    use std::sync::atomic::Ordering::SeqCst;
    const ADDRESS: &str = "AddressCanary27182";
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let c = catalog::Catalog::open(base).unwrap();
    let e = c.register(&base.join("notes"), None).unwrap();
    let recovery = c.initialize_with_hello(&e, Some("orange green blue violet magenta"), false).unwrap().unwrap();
    let (v, pin) = c.checked(&e).unwrap();
    let keys = v.private_directory("keys").unwrap();
    let key = Arc::new(pin.unlock_recovery(&recovery, &keys.read("recovery.age", 8192).unwrap()).unwrap());
    let db = base.join("vaults").join(&e.vault_id).join("vault.db");
    storage::bind(&e.path, &db, Some(key));
    let state = build_state(db.clone(), Some(db.with_file_name("config.json"))).unwrap();
    // The person chose not to keep pictures: the clip shows them from the web.
    assert_eq!(library::documents::settings(&state).unwrap()["keepPictures"], true);
    storage::open(&db).unwrap()
        .execute("INSERT INTO library_documents VALUES('settings','settings',?1)", [json!({"id":"settings","keepPictures":false}).to_string()])
        .unwrap();
    let (web, hits) = fixture::serve();
    let address = format!("{web}/good-{ADDRESS}.png");
    let saved = state.vault.lock().unwrap().write_clip(&WriteClipInput {
        title: "web".into(), body: format!("![one]({address})"), subdir: Some("Work".into()), ..Default::default()
    }).unwrap();
    let unseen = || {
        assert!(!readable(base, fixture::CANARY), "the picture is readable on disk");
        assert!(!readable(base, ADDRESS.as_bytes()), "the address is readable on disk");
        assert_eq!(fs::read_dir(db.with_file_name("pictures")).unwrap().count(), 0);
    };
    let doc = library::documents::clip(&state, "clip_get", &json!({"id":saved.id})).unwrap();
    assert_eq!(doc["attachments"][0]["remote"], true);
    assert!(doc["attachments"][0]["url"].as_str().unwrap().starts_with("http://picture.localhost/clip%3Ahttp"));
    assert!(library::unwritten(&state));
    let show = |address: &str| tauri::async_runtime::block_on(library::clip_picture(&state, address, library::unwritten(&state)));
    assert_eq!(show(&address).unwrap().bytes, fixture::PNG);
    assert_eq!(show(&address).unwrap().bytes, fixture::PNG);
    assert_eq!(hits.load(SeqCst), 1);
    unseen();
    // "Get pictures" brings it in although the vault does not keep pictures: sealed, like the clip.
    let got = tauri::async_runtime::block_on(keep_pictures::get(state.clone(), json!({"id":saved.id,"expectedRevision":doc["revision"]}))).unwrap();
    assert_eq!((&got["kept"], &got["failed"]), (&json!(1), &json!(0)), "{got}");
    let text = services::read_clip(&state.vault.lock().unwrap(), &saved.id).unwrap().markdown;
    let target = text.split_once("](").unwrap().1.split_once(')').unwrap().0.to_owned();
    let file = e.path.join("clips").join("Work").join(format!("{target}.age"));
    assert_eq!(storage::decode(&file, &fs::read(&file).unwrap()).unwrap(), fixture::PNG);
    unseen();
    // A picture is on its way when the vault locks.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let slow = format!("http://{}/good-{ADDRESS}-late.png", listener.local_addr().unwrap());
    let (asked, was_asked) = std::sync::mpsc::channel();
    let (answer, may_answer) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 2048]);
        asked.send(()).unwrap();
        may_answer.recv().unwrap();
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", fixture::PNG.len());
        let _ = stream.write_all(fixture::PNG);
    });
    let (late, wanted) = (state.clone(), slow.clone());
    let task = tauri::async_runtime::spawn(async move { library::clip_picture(&late, &wanted, true).await });
    was_asked.recv().unwrap();
    // What closing a session does to the pictures (`close_session`), then the key goes.
    state.feed.stop.cancel();
    state.library.forget_pictures();
    storage::bind(&e.path, &db, None);
    answer.send(()).unwrap();
    assert!(tauri::async_runtime::block_on(task).unwrap().is_none());
    assert!(show(&address).is_none() && show(&slow).is_none());
    assert_eq!(hits.load(SeqCst), 1);
    unseen();
}

/// A vault that is being converted is partly encrypted. Its own database may not be bound yet, so the
/// picture store alone would write to disk: the clip's pictures are asked for the other way.
#[test]
fn web_pictures_of_a_clip_stay_off_the_disk_while_a_vault_is_converted() {
    use library::keep_pictures::fixture;
    const ADDRESS: &str = "AddressCanary31415";
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let c = catalog::Catalog::open(base).unwrap();
    let e = c.register(&base.join("notes"), None).unwrap();
    c.select(&e.vault_id).unwrap();
    *c.active.lock().unwrap() = Some(e.vault_id.clone());
    assert!(!c.guards_pictures());
    let job = migration::db_for(&c, &e).unwrap();
    job.execute_batch("CREATE TABLE IF NOT EXISTS work(path TEXT, outcome TEXT, keep INTEGER)").unwrap();
    job.execute("UPDATE migration SET stage='install', job=?1", [json!({"kind":"encrypt","total":4}).to_string()]).unwrap();
    assert_eq!(migration::partial(&c, &e), Some(0));
    assert!(c.guards_pictures());
    let db = base.join("vaults").join(&e.vault_id).join("vault.db");
    let state = build_state(db.clone(), Some(db.with_file_name("config.json"))).unwrap();
    assert!(!storage::vault_encrypted(&db));
    let (web, _) = fixture::serve();
    let show = |address: &str, unwritten| tauri::async_runtime::block_on(library::clip_picture(&state, address, unwritten)).unwrap();
    let stored = || fs::read_dir(db.with_file_name("pictures")).unwrap().count();
    assert_eq!(show(&format!("{web}/good-{ADDRESS}.png"), true).bytes, fixture::PNG);
    assert!(!readable(base, fixture::CANARY) && !readable(base, ADDRESS.as_bytes()));
    assert_eq!(stored(), 0);
    // The same store, asked the way a vault without encryption is: this is what the test would see.
    show(&format!("{web}/good-plain.png"), false);
    assert!(readable(base, fixture::CANARY));
    assert_eq!(stored(), 1);
}

#[test]
fn review_history(){
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let root = base.join("notes");
    let c = catalog::Catalog::open(base).unwrap();
    let e = c.register(&root, None).unwrap();
    let phrase = "orange green blue violet magenta";
    let recovery = c.initialize_with_hello(&e, Some(phrase), false).unwrap().unwrap();
    let (v, pin) = c.checked(&e).unwrap();
    let keys = v.private_directory("keys").unwrap();
    let unlock = || {
        Arc::new(
            pin.unlock_recovery(&recovery, &keys.read("recovery.age", 8192).unwrap())
                .unwrap(),
        )
    };
    let db = base.join("vaults").join(&e.vault_id).join("vault.db");
    storage::bind(&e.path, &db, Some(unlock()));
    let state = build_state(db.clone(), Some(db.with_file_name("config.json"))).unwrap();
    let saved = v
        .write_clip(&WriteClipInput {
            title: "note".into(),
            body: MARK.into(),
            tags: vec![AR.into()],
            url: format!("https://example.org/{MARK}"),
            ..Default::default()
        })
        .unwrap();
    assert!(saved.relative_path.ends_with(".md.age"));
    let edited=saved;
    state.library.rows(&v).unwrap();
    let before = fs::read(root.join(&edited.relative_path)).unwrap();
    v.edit_clip(&edited.id, &edited.relative_path, &edited.revision, "changed", &Default::default()).unwrap();
    let moved = v.move_clip(&edited.id,"Archive").unwrap();
    state.library.vault_changed();
    state.library.rows(&v).unwrap();
    let moved_path = root.join(&moved.relative_path);
    fs::write(&moved_path,&before).unwrap();
    state.library.vault_changed();
    assert!(state.library.rows(&v).is_err(), "restored revision");
}
#[test]
fn review_pending(){ inbox_crash(true); }
#[test]
fn review_unreadable(){ inbox_crash(false); }
fn inbox_crash(pending:bool) {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let root = base.join("notes");
    let c = catalog::Catalog::open(base).unwrap();
    let e = c.register(&root, None).unwrap();
    let phrase = "orange green blue violet magenta";
    let recovery = c.initialize_with_hello(&e, Some(phrase), false).unwrap().unwrap();
    let (v, pin) = c.checked(&e).unwrap();
    let keys = v.private_directory("keys").unwrap();
    let unlock = || {
        Arc::new(
            pin.unlock_recovery(&recovery, &keys.read("recovery.age", 8192).unwrap())
                .unwrap(),
        )
    };
    let db = base.join("vaults").join(&e.vault_id).join("vault.db");
    storage::bind(&e.path,&db,None);
    let payload=json!({"requestId":"op-test","title":"waiting","url":"https://example.org","mode":"page","markdown":MARK,"capturedAt":"2026-12-25T12:00:00Z"});
    inbox::queue(&c,&e,"clip.save",&payload).unwrap();
    let inbox=v.private_directory("inbox").unwrap();
    storage::bind(&e.path,&db,Some(unlock()));
    let reopened=build_state(db.clone(),Some(db.with_file_name("config.json"))).unwrap();
    use tauri::test::{mock_builder,mock_context,noop_assets};
    *c.privacy.key.lock().unwrap() = Some(unlock());
    c.select(&e.vault_id).unwrap();
    // select persists the choice. Mirror switch's in-memory selection too.
    *c.active.lock().unwrap() = Some(e.vault_id.clone());
    assert!(!c.locked());
    let app = mock_builder()
        .manage(c)
        .manage(AppStateHandle(Arc::new(Mutex::new(Some(reopened.clone())))))
        .build(mock_context(noop_assets()))
        .unwrap();
    let catalog=app.state::<catalog::Catalog>();
    if pending {
        catalog.db.lock().unwrap().execute("UPDATE inbox SET state='pending'", []).unwrap();
        inbox::queue(&catalog,&e,"clip.save",&payload).unwrap();
    } else {
        let bad=format!("{}.age",uuid::Uuid::new_v4());
        inbox.create(&bad,&vec![0;4*1024*1024]).unwrap();
    }
    let items=inbox::command(app.handle(),&e,"resume",&json!({})).unwrap();
    assert!(items.as_array().unwrap().iter().any(|v|v["state"]=="filed"));
    if !pending {
        let failed=items.as_array().unwrap().iter().find(|v|v["state"]=="failed").unwrap();
        let request = json!({"requestId":failed["requestId"]});
        let detail = inbox::command(app.handle(),&e,"waiting_clip_get",&request).unwrap();
        assert!(detail["markdown"].as_str().unwrap().contains(".clipperfeed/inbox"));
        inbox::command(app.handle(),&e,"waiting_clip_discard",&json!({"requestId":failed["requestId"]})).unwrap();
    }
    assert!(inbox.names().unwrap().is_empty());
    catalog.db.lock().unwrap().execute("UPDATE inbox SET state='waiting'", []).unwrap();
    inbox::command(app.handle(),&e,"resume",&json!({})).unwrap();
    assert_eq!(catalog.waiting(&e),0);
}


pub(crate) fn kill_at(base: &std::path::Path, test: &str, step: &str, mode: &str, input: &[u8]) {
    use std::{io::Write, process::{Command, Stdio}, time::{Duration, Instant}};
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test])
        .env("CF_CRASH_STEP", step)
        .env("CF_CRASH_MODE", mode)
        .current_dir(base)
        .stdin(Stdio::piped())
        .spawn().unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let start = Instant::now();
    let hit = base.join("hit");
    while !hit.exists() {
        assert!(child.try_wait().unwrap().is_none(), "{mode} {step}");
        if start.elapsed() > Duration::from_secs(90) {
            child.kill().unwrap();
            panic!("timeout at {mode} {step}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    fs::remove_file(hit).unwrap();
}

pub(crate) fn stop_at(step: &str) {
    if std::env::var("CF_CRASH_STEP").as_deref() == Ok(step) {
        fs::write("hit", step).unwrap();
        loop { std::thread::park() }
    }
}
