//! The encryption of a vault that is a person's only copy, on a made-up one: an Obsidian vault in a
//! folder that a sync client watches, hundreds of notes of other programs, and a few dozen clips
//! that version 0.1.0 wrote. The steps that a restart separates run in processes of their own, so
//! they can be killed.
use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    process::{Child, Command, Stdio},
    time::SystemTime,
};

const PHRASE: &str = "violet grass blue ocean yellow";
const TEXT: &str = "MadeUpClipText7391";
const FEED: &str = "MadeUpFeedName5824";
const SAVED: &str = "MadeUpSavedList6610";
const GONE: &str = "MadeUpDeletedClip4477";
const WORDS: [&str; 4] = [TEXT, FEED, SAVED, GONE];
const WORKER: &str = "migration::real_vault::worker";
const OFFLINE: u32 = 0x1000;

/// The bytes, the times and the attributes of files, by their path in the vault.
type Seen = BTreeMap<String, (Vec<u8>, SystemTime, SystemTime, u32)>;

fn walk(root: &Path, each: &mut dyn FnMut(&Path, String)) {
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                each(&path, name);
            }
        }
    }
}
fn names(root: &Path) -> BTreeSet<String> {
    let mut all = BTreeSet::new();
    walk(root, &mut |_, name| {
        if !name.starts_with(".clipperfeed/") {
            all.insert(name);
        }
    });
    all
}
fn seen(root: &Path, ours: &BTreeSet<String>) -> Seen {
    let mut all = Seen::new();
    walk(root, &mut |path, name| {
        if name.starts_with(".clipperfeed/") || ours.contains(&name) {
            return;
        }
        let meta = fs::metadata(path).unwrap();
        all.insert(name, (fs::read(path).unwrap(), meta.modified().unwrap(), meta.created().unwrap(), meta.file_attributes()));
    });
    all
}
fn unchanged(root: &Path, before: &Seen, when: &str) {
    for (name, (bytes, modified, created, attributes)) in before {
        let path = root.join(name);
        let meta = fs::metadata(&path).unwrap_or_else(|error| panic!("{when}: {name}: {error}"));
        assert!(fs::read(&path).unwrap() == *bytes, "{when}: the bytes of {name}");
        assert_eq!((meta.modified().unwrap(), meta.created().unwrap(), meta.file_attributes()), (*modified, *created, *attributes), "{when}: {name}");
    }
}
/// Which files below `dir` hold one of the made-up words in plain bytes.
fn holds(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    walk(dir, &mut |path, name| {
        let bytes = fs::read(path).unwrap();
        for word in WORDS {
            if bytes.windows(word.len()).any(|part| part == word.as_bytes()) {
                found.push(format!("{name}: {word}"));
            }
        }
    });
    found
}
fn attributes(path: &Path, value: u32) {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn SetFileAttributesW(path: *const u16, attributes: u32) -> i32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the terminated path lives through the call.
    assert!(unsafe { SetFileAttributesW(wide.as_ptr(), value) } != 0);
}
fn read_only(path: &Path, on: bool) {
    let mut permissions = path.metadata().unwrap().permissions();
    permissions.set_readonly(on);
    fs::set_permissions(path, permissions).unwrap();
}
fn put(root: &Path, name: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    // Older than this test, so a time that changes shows.
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_560_000_000 + name.len() as u64 * 86_400);
    fs::File::options().write(true).open(&path).unwrap().set_modified(old).unwrap();
}

struct Made {
    /// The clips, by path, as version 0.1.0 left them.
    clips: BTreeMap<String, Vec<u8>>,
    /// Pictures that only a clip shows: they are encrypted and their plain file goes.
    pictures: BTreeMap<String, Vec<u8>>,
    /// Pictures that a note of another program shows too: they also keep their plain file.
    shared: [&'static str; 2],
}

fn clip(i: usize, extra: &str) -> (String, String) {
    let id = match i {
        3 => format!("rss-{}", uuid::Uuid::new_v4()),
        4 => format!("bridge-{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple()),
        _ => uuid::Uuid::new_v4().to_string(),
    };
    let (name, category) = match i % 3 {
        0 => (format!("clips/مقال {i}.md"), "قراءة"),
        1 => (format!("clips/Tech/Article {i}.md"), "Tech"),
        _ => (format!("clips/أخبار/خبر {i}.md"), "أخبار"),
    };
    let text = format!("---\nid: {id}\ntitle: \"مقال {i}: a made-up page\"\nurl: https://example.org/a/{i}\ndate: 2026-11-{:02}T09:30:00+03:00\ntags:\n- reading\n- عربي\ncategory: {category}\nfeed_source: https://example.org/feed.xml\nauthor: Made Up\n---\n# عنوان {i}\n\n{TEXT}-{i} نص عربي للتجربة with English words.\n{extra}\n", i % 28 + 1);
    (name, if i == 5 { text.replace('\n', "\r\n") } else { text })
}

fn build(root: &Path) -> Made {
    let managed = format!("clips/{}.png", uuid::Uuid::new_v4());
    let mut made = Made { clips: BTreeMap::new(), pictures: BTreeMap::new(), shared: ["attachments/shared.png", "attachments/named.png"] };
    for i in 0..36 {
        let extra = if i == 0 {
            format!("![a](../attachments/shared.png) ![b](../attachments/named.png) ![c](../attachments/clip-only.png) ![d]({})", managed.rsplit('/').next().unwrap())
        } else {
            String::new()
        };
        let (name, text) = clip(i, &extra);
        put(root, &name, &text);
        made.clips.insert(name, text.into_bytes());
    }
    for (i, name) in [managed.as_str(), "attachments/clip-only.png", "attachments/shared.png", "attachments/named.png", "attachments/foreign.png", "attachments/Paper.pdf", "attachments/scan.jpg"].into_iter().enumerate() {
        let bytes: Vec<u8> = (0..4000u32).map(|n| (n * 31 + i as u32 * 7) as u8).collect();
        put(root, name, &bytes);
        if i < 2 {
            made.pictures.insert(name.into(), bytes);
        }
    }
    read_only(&root.join("attachments/scan.jpg"), true);
    for i in 0..360 {
        let folder = ["Projects", "يوميات", "Daily/2026", "Areas/Health", "Inbox"][i % 5];
        let name = if i % 2 == 0 { format!("{folder}/ملاحظة {i}.md") } else { format!("{folder}/Note {i}.md") };
        let text = match i % 6 {
            // Properties as a clip has them, in a note that is not one.
            1 => format!("---\nid: {}\ntitle: Reading list {i}\nurl: https://example.org/n/{i}\ndate: 2025-03-01T08:00:00+03:00\ntags:\n- reading\ncategory: Tech\n---\nMy own words {i}.\n", uuid::Uuid::new_v4()),
            2 => format!("# ملاحظة {i}\n\nنص عربي طويل قليلا للتجربة رقم {i}.\n\n- [ ] مهمة\n"),
            3 => format!("---\r\naliases: [n{i}]\r\n---\r\nWindows line ends {i}.\r\n"),
            _ => format!("# Note {i}\n\nPlain words, a [[link {i}]] and a #tag.\n"),
        };
        put(root, &name, text);
    }
    put(root, "Projects/Embeds.md", "![x](../attachments/shared.png)\n![y](../attachments/foreign.png)\n");
    put(root, "Daily/2026/اليوم.md", "![[named.png|200]]\n");
    put(root, "Projects/Template.md", "---\ntitle: \nurl: \n---\n");
    read_only(&root.join("Projects/Template.md"), true);
    // In the folder of the clips, and not clips.
    put(root, "clips/My own note.md", "Written by hand in the clips folder.\n");
    put(root, "clips/legacy.md", "---\nid: legacy-1\ntitle: From another clipper\n---\nTheirs.\n");
    put(root, "clips/web page.md", "---\ntitle: Saved by another program\nurl: https://example.org/other\n---\nTheirs too.\n");
    put(root, ".obsidian/app.json", "{\"attachmentFolderPath\":\"attachments\"}");
    put(root, ".obsidian/workspace.json", "{\"main\":{}}");
    put(root, ".obsidian/plugins/dataview/main.js", "module.exports = {}");
    put(root, ".obsidian/snippets/look.css", "body {}");
    read_only(&root.join(".obsidian/snippets/look.css"), true);
    put(root, ".git/HEAD", "ref: refs/heads/main\n");
    put(root, ".git/objects/ab/pack-1.pack", [0u8, 159, 146, 150]);
    read_only(&root.join(".git/objects/ab/pack-1.pack"), true);
    made
}

/// A process of its own that keeps `file` open: to itself, or `readable` by others but not to be
/// changed or removed, as most editors do. With `watched` it also opens every file below that
/// folder for a moment again and again, as a sync client.
fn hold(base: &Path, file: &Path, readable: bool, watched: Option<&Path>) -> Child {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", "migration::real_vault::holder"]).env("CF_HOLD_FILE", file).env("CF_HOLD_SHARE", if readable { "1" } else { "0" }).current_dir(base).stdin(Stdio::piped());
    if let Some(dir) = watched {
        command.env("CF_WATCH_DIR", dir);
    }
    let child = command.spawn().unwrap();
    let held = base.join("held");
    let start = Instant::now();
    while !held.exists() {
        assert!(start.elapsed() < Duration::from_secs(60), "the other process never took the file");
        std::thread::sleep(Duration::from_millis(10));
    }
    fs::remove_file(held).unwrap();
    child
}
fn let_go(mut child: Child) {
    child.kill().unwrap();
    child.wait().unwrap();
}
#[test]
fn holder() {
    let Some(file) = std::env::var_os("CF_HOLD_FILE") else { return };
    let share = std::env::var("CF_HOLD_SHARE").unwrap().parse().unwrap();
    let _held = fs::File::options().read(true).share_mode(share).open(file).unwrap();
    if let Some(dir) = std::env::var_os("CF_WATCH_DIR") {
        std::thread::spawn(move || loop {
            let mut files = Vec::new();
            let mut dirs = vec![PathBuf::from(&dir)];
            while let Some(dir) = dirs.pop() {
                for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
                    if entry.path().is_dir() { dirs.push(entry.path()) } else { files.push(entry.path()) }
                }
            }
            for path in files {
                if let Ok(_open) = fs::File::options().read(true).share_mode(7).open(path) {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        });
    }
    fs::write("held", "").unwrap();
    // Until the test lets go, or is gone itself.
    let _ = std::io::stdin().read(&mut [0]);
    std::process::exit(0);
}

/// The job's files once the vault is unlocked, as `execute` does them, without a window.
fn files(e: &Entry, db: &mut Connection, key: &Vault, kind: &str, slow: Option<&Path>) -> Result<()> {
    convert(e, kind, key, None, None, db, |_, _, _| {
        // For a job that is killed on its way: it says when it is at its first file, and takes its time.
        if let Some(began) = slow {
            if !began.exists() {
                fs::write(began, "").unwrap();
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        true
    }, || Ok(true))
}
/// A paused job is resumed until it has gone through every file.
fn finish(e: &Entry, db: &mut Connection, key: &Vault, kind: &str) -> usize {
    for resumed in 0..20 {
        if files(e, db, key, kind, None).is_ok() {
            return resumed;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the {kind} job never got through");
}

/// The app after a start: it reads its state, is unlocked with the recovery key on its input and
/// goes on with what was begun. `CF_CRASH_MODE` that begins with `files-` also does the job's files.
#[test]
fn worker() {
    let Ok(mode) = std::env::var("CF_CRASH_MODE") else { return };
    let mut secret = String::new();
    std::io::stdin().read_to_string(&mut secret).unwrap();
    let base = std::env::current_dir().unwrap();
    let c = Catalog::open(&base).unwrap();
    let e = c.entry(&c.active().unwrap()).unwrap();
    let key = Arc::new(c.authenticate(&e, &json!({"kind":"recovery","recoveryKey":secret})).unwrap());
    storage::bind(&e.path, &c.dir().unwrap().join("vault.db"), Some(key.clone()));
    unlock(&c, &e, &key).unwrap();
    if let Some(kind) = mode.strip_prefix("files-") {
        let mut db = db_for(&c, &e).unwrap();
        let _ = files(&e, &mut db, &key, kind, Some(Path::new("started")));
        fs::write("ended", "").unwrap();
    }
}
/// The job's files in a process that is killed `wait` after it began. True when it was still at work.
fn killed_after(base: &Path, kind: &str, secret: &str, wait: Duration) -> bool {
    use std::io::Write;
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", WORKER]).env("CF_CRASH_MODE", format!("files-{kind}")).env_remove("CF_CRASH_STEP")
        .current_dir(base).stdin(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(secret.as_bytes()).unwrap();
    let start = Instant::now();
    while !base.join("started").exists() && child.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < Duration::from_secs(120), "the {kind} job never began");
        std::thread::sleep(Duration::from_millis(2));
    }
    std::thread::sleep(wait);
    let _ = child.kill();
    child.wait().unwrap();
    let _ = fs::remove_file(base.join("started"));
    fs::remove_file(base.join("ended")).is_err()
}

/// Every clip can be read with its first bytes: plain, encrypted, or both while a job is under way.
fn clips_readable(root: &Path, made: &Made, except: Option<&str>, when: &str) -> (usize, usize) {
    let (mut plain, mut sealed) = (0, 0);
    for (name, original) in made.clips.iter().chain(&made.pictures) {
        if except == Some(name.as_str()) {
            continue;
        }
        let file = root.join(name);
        let age = root.join(format!("{name}.age"));
        let readable = fs::read(&file).ok();
        let opened = fs::read(&age).ok().map(|bytes| storage::decode(&age, &bytes).unwrap_or_else(|error| panic!("{when}: {name}.age: {error}")));
        assert!(readable.is_some() || opened.is_some(), "{when}: {name} is gone");
        assert!(readable.as_ref().is_none_or(|bytes| bytes == original), "{when}: plain {name}");
        assert!(opened.as_ref().is_none_or(|bytes| bytes == original), "{when}: encrypted {name}");
        plain += readable.is_some() as usize;
        sealed += opened.is_some() as usize;
    }
    (plain, sealed)
}
/// The clips as the app lists them: every one is there, with its id and its title.
fn listed(c: &Catalog, e: &Entry, made: &Made, when: &str) {
    let items = c.service(e).unwrap().scan().unwrap().items;
    for (name, original) in &made.clips {
        let (properties, _, _) = clipperfeed_core::Frontmatter::parse_preserving_body(std::str::from_utf8(original).unwrap()).unwrap();
        let item = items.iter().find(|item| Some(&item.id) == properties.id.as_ref()).unwrap_or_else(|| panic!("{when}: {name} is not listed"));
        assert_eq!(item.title, properties.title, "{when}: {name}");
        assert!(item.relative_path == *name || item.relative_path == format!("{name}.age"), "{when}: {}", item.relative_path);
    }
}

#[test]
fn a_shared_obsidian_vault_from_the_first_version_is_encrypted_and_decrypted() {
    let temp = tempfile::tempdir().unwrap();
    // The name alone makes the app say that the folder is synced. Nothing here is in a real one.
    let root = temp.path().join("OneDrive").join("Notes");
    let base = temp.path().join("profile");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&base).unwrap();
    let mut made = build(&root);

    // Version 0.1.0: one vault, its files beside the app's own.
    let config = base.join("config.json");
    clipperfeed_core::VaultService::new(Some(&config)).unwrap().choose_vault(&root, Some(&config)).unwrap();
    let state = crate::build_state(base.join("clipperfeed.db"), Some(config.clone())).unwrap();
    state.subscriptions.lock().unwrap().add(&clipperfeed_core::AddSubscriptionInput {
        feed_url: "https://example.org/feed.xml".into(), title: Some(FEED.into()), topic: None, poll_interval_minutes: None,
    }).unwrap();
    state.classifier.lock().unwrap().create_category("قراءة").unwrap();
    drop(state);
    let settings = [
        ("favorites.json", format!("{{\"feeds\":[\"{SAVED}\"]}}")),
        ("read-later.json", format!("[\"{SAVED}\"]")),
        ("pdf.json", "{\"paper\":\"A4\",\"margins\":\"narrow\"}".to_owned()),
    ];
    for (name, text) in &settings {
        fs::write(base.join(name), text).unwrap();
    }
    fs::create_dir_all(base.join("deleted-clips")).unwrap();
    fs::write(base.join("deleted-clips/old.md"), GONE).unwrap();

    // This version starts: the vault is taken into the list and its files move to its own folder.
    let c = Catalog::open(&base).unwrap();
    let e = c.entry(&c.active().unwrap()).unwrap();
    assert_eq!(e.path, root.canonicalize().unwrap());
    let root = e.path.clone();
    let dir = c.dir().unwrap();
    let file = dir.join("vault.db");
    assert!(file.is_file() && dir.join("pdf.json").is_file() && !base.join("clipperfeed.db").exists());
    // Clips that this version writes into the same vault.
    for n in 0..4 {
        let written = c.service(&e).unwrap().write_clip(&clipperfeed_core::WriteClipInput {
            title: format!("Written here {n} هنا"), url: format!("https://example.org/w/{n}"), body: format!("{TEXT}-w{n}"),
            tags: vec!["new".into()], ..Default::default()
        }).unwrap();
        made.clips.insert(written.relative_path.clone(), fs::read(&written.path).unwrap());
    }
    assert_eq!(made.clips.len(), 40);
    let ours: BTreeSet<String> = made.clips.keys().chain(made.pictures.keys()).cloned().collect();
    let theirs = seen(&root, &ours);
    assert!(theirs.len() > 370 && made.shared.iter().all(|name| theirs.contains_key(*name)));
    let first = names(&root);
    assert!(holds(&base).iter().any(|hit| hit.ends_with(FEED)), "the plain database holds the feed");

    // The plan, as the window shows it.
    let (p, info) = plan(&c, &e, &[]).unwrap();
    assert_eq!(info["issues"], json!(["synced_folder"]), "files that cannot be written and are not converted do not stand in the way");
    assert_eq!((info["willEncrypt"].as_u64(), info["pictures"].as_u64(), info["uncertain"].as_u64()), (Some(44), Some(4), Some(2)));
    for item in &p.items {
        assert_eq!(item.reason.is_none(), ours.contains(&item.path) || made.shared.contains(&item.path.as_str()), "{}", item.path);
        assert_eq!(item.keep, made.shared.contains(&item.path.as_str()), "{}", item.path);
    }
    // A clip that cannot be written stops the plan.
    let one = root.join("clips/Tech/Article 1.md");
    read_only(&one, true);
    assert!(plan(&c, &e, &[]).unwrap().1["issues"].as_array().unwrap().contains(&json!("read_only")));
    read_only(&one, false);
    // A note of another program that is kept shut by that program, or is no UTF-8 text, stops
    // nothing. Nobody can tell which pictures the first shows, so every picture keeps its file.
    let theirs_held = root.join("Inbox/ملاحظة 4.md");
    let other = hold(&base, &theirs_held, false, None);
    let (p, info) = plan(&c, &e, &[]).unwrap();
    let_go(other);
    assert_eq!((info["issues"].as_array().unwrap().len(), info["blocked"].as_array().unwrap().len()), (2, 0), "{info}");
    assert!(info["issues"].as_array().unwrap().contains(&json!("unread_notes")));
    assert!(p.items.iter().filter(|i| i.group == "will_encrypt" && !i.path.ends_with(".md")).all(|i| i.keep));
    assert_eq!(p.items.iter().find(|i| i.path == "Inbox/ملاحظة 4.md").unwrap().reason, Some("in_use"));
    // One in the clips folder could be a clip: the plan stops and names it.
    let maybe = "clips/Tech/Article 4.md";
    let other = hold(&base, &root.join(maybe), false, None);
    let (_, info) = plan(&c, &e, &[]).unwrap();
    let_go(other);
    assert_eq!(info["blocked"], json!([{"path":maybe,"reason":"in_use"}]));
    // Files that are only online: a clip stays as it is and is said so, and no picture loses its plain file.
    let away = [root.join("clips/أخبار/خبر 2.md"), root.join("Inbox/ملاحظة 4.md")];
    for path in &away {
        attributes(path, path.metadata().unwrap().file_attributes() | OFFLINE);
    }
    let (p, info) = plan(&c, &e, &[]).unwrap();
    assert!(info["issues"].as_array().unwrap().contains(&json!("online_only_files")));
    assert!(p.items.iter().any(|i| i.path == "clips/أخبار/خبر 2.md" && i.reason == Some("online_only")));
    assert!(p.items.iter().filter(|i| i.reason.is_none() && !i.path.ends_with(".md")).all(|i| i.keep));
    for path in &away {
        attributes(path, path.metadata().unwrap().file_attributes() & !OFFLINE);
    }
    // A note of another program that is no UTF-8 text stops nothing either, and is said so.
    fs::write(root.join("Inbox/utf16.md"), [0xff, 0xfe, 0x41, 0x00]).unwrap();
    let (p, info) = plan(&c, &e, &[]).unwrap();
    assert_eq!(info["issues"], json!(["synced_folder"]));
    assert_eq!(p.items.iter().find(|i| i.path == "Inbox/utf16.md").unwrap().reason, Some("not_text"));
    fs::remove_file(root.join("Inbox/utf16.md")).unwrap();
    unchanged(&root, &theirs, "after the plans");
    assert_eq!(clips_readable(&root, &made, None, "after the plans"), (42, 0));

    // A passphrase is set and the app ends before the recovery key is typed back: the vault is plain.
    let mut db = db_for(&c, &e).unwrap();
    let recovery = setup(&db, &e, PHRASE, None, false).unwrap();
    drop(c);
    let c = Catalog::open(&base).unwrap();
    assert!(!c.protected(&e) && !c.locked());
    assert_eq!(clips_readable(&root, &made, None, "before the key is confirmed"), (42, 0));
    // The key is typed back (`confirm`) and the encryption is started (`encrypt_start`): the plan
    // is written down, and the app restarts.
    db.execute("UPDATE migration SET stage='confirmed'", []).unwrap();
    let (p, info) = plan(&c, &e, &[]).unwrap();
    assert_eq!(info["issues"], json!(["synced_folder"]));
    let mut job = json!({"vaultId":e.vault_id,"kind":"encrypt","phase":"running","id":uuid::Uuid::new_v4(),"done":0,"total":44,"canPause":true,"error":null,"current":null,"startedAt":0});
    migrate::prepare(&mut db, &p.items).unwrap();
    db.execute("UPDATE migration SET stage='install',job=?,result=NULL", [job.to_string()]).unwrap();
    drop(c);

    // The restart, killed at every step of putting the keys in place and sealing the database.
    for step in ["pass", "recovery", "manifest", "pinned", "sealed_db", "retired_json", "cleaned"] {
        crate::encrypted_tests::kill_at(&base, WORKER, step, "encrypt", recovery.as_bytes());
        unchanged(&root, &theirs, step);
        assert_eq!(names(&root), first, "{step}");
        for (name, original) in made.clips.iter().chain(&made.pictures) {
            assert!(fs::read(root.join(name)).unwrap() == *original, "{step}: {name}");
        }
    }
    let c = Catalog::open(&base).unwrap();
    assert!(c.protected(&e) && c.locked());
    assert!(c.authenticate(&e, &json!({"kind":"passphrase","passphrase":"violet grass blue ocean orange"})).is_err());
    let key = Arc::new(c.authenticate(&e, &json!({"kind":"passphrase","passphrase":PHRASE})).unwrap());
    storage::bind(&e.path, &file, Some(key.clone()));
    assert!(!unlock(&c, &e, &key).unwrap());
    assert_eq!(stage(&db).unwrap(), "files");
    for (name, _) in &settings {
        assert!(!dir.join(name).exists(), "{name}");
    }
    assert!(!dir.join("deleted-clips/old.md").exists());

    // The files. While another process keeps a clip to itself the job does not begin: it pauses.
    let kept = "clips/Tech/Article 1.md";
    let other = hold(&base, &root.join(kept), false, None);
    let said = json!(files(&e, &mut db, &key, "encrypt", None).unwrap_err());
    assert_eq!(said["message"], format!("{kept} is in use by another program. Close that program, then resume."));
    assert_eq!(paused_by(&files(&e, &mut db, &key, "encrypt", None).unwrap_err())["detail"]["files"][0]["path"], kept);
    let_go(other);
    assert_eq!(clips_readable(&root, &made, None, "a clip another program keeps to itself"), (42, 0));
    // Another process has one clip open, as an editor does, and opens the others for a moment
    // again and again, and the job is killed six times on its way.
    let other = hold(&base, &root.join(kept), true, Some(&root.join("clips")));
    let (mut at_work, mut half_way) = (0, 0);
    for wait in [30, 60, 90, 120, 150, 200] {
        at_work += killed_after(&base, "encrypt", &recovery, Duration::from_millis(wait)) as usize;
        let when = format!("killed {wait} ms into the files");
        unchanged(&root, &theirs, &when);
        let (plain, done) = clips_readable(&root, &made, Some(kept), &when);
        println!("{when}: {plain} readable, {done} encrypted");
        half_way += (plain > 0 && done > 0) as usize;
    }
    assert!(at_work >= 3 && half_way >= 2, "the job was killed at work {at_work} times, {half_way} times with a part of the files done");
    let resumed = finish(&e, &mut db, &key, "encrypt");
    println!("encryption: killed at work {at_work} times, resumed {resumed} times after a file was in use for a moment");
    let (failed_files, reason): (i64, Option<String>) = db.query_row("SELECT count(*),max(reason) FROM work WHERE outcome='failed'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((failed_files, reason.as_deref()), (1, Some("in_use")), "only the clip another program keeps is left, and the reason is said");
    let_go(other);
    assert!(fs::read(root.join(kept)).unwrap() == made.clips[kept] && !root.join(format!("{kept}.age")).exists());
    // "Try again" in the results, once the other program has closed the file.
    assert_eq!(db.execute("UPDATE work SET outcome=NULL,reason=NULL WHERE outcome='failed'", []).unwrap(), 1);
    finish(&e, &mut db, &key, "encrypt");
    let result = report(&db, &job).unwrap();
    assert_eq!((result["converted"].as_i64(), result["failed"].as_i64()), (Some(44), Some(0)), "{result}");
    assert_eq!(db.query_row("SELECT count(*) FROM work WHERE keep=1 AND outcome='converted'", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    job["phase"] = json!("done");
    db.execute("UPDATE migration SET stage='idle',result=?,job=?,prior=NULL,carry=NULL", params![result.to_string(), job.to_string()]).unwrap();

    // Encrypted: no clip and no picture of a clip is readable, and nothing else changed.
    let sealed = |when: &str| {
        assert_eq!(clips_readable(&root, &made, None, when), (0, 42), "{when}");
        for name in made.shared {
            let age = root.join(format!("{name}.age"));
            assert!(storage::decode(&age, &fs::read(&age).unwrap()).unwrap() == theirs[name].0, "{when}: {name}");
        }
        unchanged(&root, &theirs, when);
    };
    sealed("after the encryption");
    let mut expected: BTreeSet<String> = first.iter().map(|name| if ours.contains(name) { format!("{name}.age") } else { name.clone() }).collect();
    expected.extend(made.shared.iter().map(|name| format!("{name}.age")));
    assert_eq!(names(&root), expected, "no other file came or went, and no file of the job is left");
    assert_eq!(holds(&root), Vec::<String>::new(), "plain text left in the vault");
    assert_eq!(holds(&base), Vec::<String>::new(), "plain text left in the app's folder");
    listed(&c, &e, &made, "after the encryption");
    drop(c);

    // A restart, and the passphrase.
    let c = Catalog::open(&base).unwrap();
    assert!(c.locked());
    let key = Arc::new(c.authenticate(&e, &json!({"kind":"passphrase","passphrase":PHRASE})).unwrap());
    storage::bind(&e.path, &file, Some(key.clone()));
    assert!(!unlock(&c, &e, &key).unwrap());
    sealed("after a restart, with the passphrase");
    listed(&c, &e, &made, "after a restart, with the passphrase");
    assert_eq!(storage::open(&file).unwrap().query_row("SELECT count(*) FROM subscriptions WHERE title=?", [FEED], |r| r.get::<_, i64>(0)).unwrap(), 1);
    // Locked, and the recovery key.
    c.forget();
    assert!(fs::read(root.join(format!("{kept}.age"))).is_ok_and(|bytes| storage::decode(&root.join(format!("{kept}.age")), &bytes).is_err()), "a locked vault opens nothing");
    let key = Arc::new(c.authenticate(&e, &json!({"kind":"recovery","recoveryKey":recovery.as_str()})).unwrap());
    storage::bind(&e.path, &file, Some(key.clone()));
    assert!(!unlock(&c, &e, &key).unwrap());
    sealed("with the recovery key");
    listed(&c, &e, &made, "with the recovery key");

    // "Stop encrypting this vault" (`decrypt_start`), killed on its way as well.
    let p = migrate::scan(&e.path, true, &[]).unwrap();
    assert!(p.issues.is_empty(), "{:?}", p.issues);
    job = json!({"vaultId":e.vault_id,"kind":"decrypt","phase":"running","id":uuid::Uuid::new_v4(),"done":0,"total":44,"canPause":true,"error":null,"current":null,"startedAt":0});
    migrate::prepare(&mut db, &p.items).unwrap();
    db.execute("UPDATE migration SET stage='files',job=?,folder=NULL,result=NULL", [job.to_string()]).unwrap();
    for wait in [40, 100, 160] {
        killed_after(&base, "decrypt", &recovery, Duration::from_millis(wait));
        let when = format!("killed {wait} ms into the decryption");
        unchanged(&root, &theirs, &when);
        let (plain, left) = clips_readable(&root, &made, None, &when);
        println!("{when}: {plain} readable, {left} encrypted");
    }
    finish(&e, &mut db, &key, "decrypt");
    assert_eq!(count(&db, "failed").unwrap(), 0);
    assert_eq!(clips_readable(&root, &made, None, "after the files of the decryption"), (42, 0));
    db.execute("UPDATE migration SET stage='reverse',carry=NULL", []).unwrap();
    drop(c);
    for step in ["plain_db", "restoring", "restored", "plain_manifest", "passphrase.age", "recovery.age", "snapshots", "pinned"] {
        // Another program keeps a file of its own shut while the vault is unlocked for the last
        // step, and while the app starts in the stage after it. Neither waits for that file.
        let other = matches!(step, "plain_db" | "plain_manifest").then(|| hold(&base, &root.join("Projects/Template.md"), false, None));
        crate::encrypted_tests::kill_at(&base, WORKER, step, "decrypt", recovery.as_bytes());
        other.map(let_go);
        unchanged(&root, &theirs, step);
        assert_eq!(clips_readable(&root, &made, None, step), (42, 0));
    }
    let c = Catalog::open(&base).unwrap();
    assert_eq!(stage(&db).unwrap(), "idle");
    assert!(!c.protected(&e) && !c.locked());
    unchanged(&root, &theirs, "after the decryption");
    assert_eq!(names(&root), first, "the vault holds the files it held at first");
    for (name, text) in &settings {
        assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), *text, "{name}");
    }
    assert_eq!(fs::read_to_string(dir.join("deleted-clips/old.md")).unwrap(), GONE);
    assert_eq!(Connection::open(&file).unwrap().query_row("SELECT count(*) FROM subscriptions WHERE title=?", [FEED], |r| r.get::<_, i64>(0)).unwrap(), 1);
    listed(&c, &e, &made, "after the decryption");
    for name in ["attachments/scan.jpg", "Projects/Template.md", ".obsidian/snippets/look.css", ".git/objects/ab/pack-1.pack"] {
        read_only(&root.join(name), false);
    }
}
