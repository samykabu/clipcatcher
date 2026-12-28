//! The real plugin, the real sandbox and (on Windows) the real print engine,
//! on vaults in temporary folders. Set `CF_PDF_OUT` to a folder to keep the PDFs.

use super::*;
use clipperfeed_core::WriteClipInput;
use clipperfeed_plugin_host::{Broker, BrokerError, PluginBus, PluginStore};
use std::sync::mpsc;

const PLUGIN: &str = "dev.clipperfeed.clip-to-pdf";

/// The code the window sees.
fn code_of<T: std::fmt::Debug>(reply: Reply<T>) -> String {
    serde_json::to_value(reply.unwrap_err()).unwrap()["code"].as_str().unwrap().to_owned()
}

struct Bench {
    state: AppState,
    runtime: Arc<PluginRuntime>,
    jobs: PdfJobs,
    events: mpsc::Receiver<PdfJob>,
    /// Last, so the database is closed when the folder goes.
    dir: tempfile::TempDir,
}

fn dist() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/clip-to-pdf/dist")
}

fn bench() -> Bench {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("Notes");
    std::fs::create_dir(&vault).unwrap();
    let db = dir.path().join("clipperfeed.db");
    let state = crate::build_state(db.clone(), Some(dir.path().join("config.json"))).unwrap();
    state.vault.lock().unwrap().choose_vault(&vault, None).unwrap();
    let store = PluginStore::open(&db, &dir.path().join("plugins")).unwrap();
    store.sync_bundled(&dist(), BUNDLED_HASH.trim()).unwrap();
    let broker = Arc::new(Broker::new(|_| Err(BrokerError::NetworkError("none in tests".into()))));
    let runtime = Arc::new(PluginRuntime::new(store, Arc::new(PluginBus::new()), broker, db));
    let (send, events) = mpsc::channel();
    let notify: Notify = Box::new(move |job| drop(send.send(job.clone())));
    let jobs = PdfJobs::new(dir.path(), Arc::clone(&runtime), Arc::clone(&state.vault), notify, |path| Ok(clipperfeed_core::storage::sealed_at(path)));
    Bench { dir, state, runtime, jobs, events }
}

impl Bench {
    fn allow(self) -> Self {
        let wanted = self.runtime.manifest(PLUGIN).unwrap().capabilities;
        self.runtime.enable_with_approval(PLUGIN, &wanted).unwrap();
        self
    }

    fn clip(&self, title: &str, folder: &str, body: &str) -> String {
        let id = self.state.vault.lock().unwrap().write_clip(&WriteClipInput {
            title: title.into(),
            url: format!("https://web.example/{}", uuid::Uuid::new_v4()),
            body: body.into(),
            subdir: (!folder.is_empty()).then(|| folder.into()),
            ..Default::default()
        }).unwrap().id;
        self.state.library.vault_changed();
        id
    }

    fn file_of(&self, id: &str) -> PathBuf {
        let rows = self.state.library.rows(&self.state.vault.lock().unwrap()).unwrap();
        rows.iter().find(|row| row.id == id).unwrap().item.path.clone()
    }

    fn document(&self, title: &str, ids: &[String]) -> PdfDocument {
        PdfDocument {
            plugin_id: PLUGIN.into(),
            command: "save-pdf".into(),
            title: title.into(),
            from: "Design / Type".into(),
            clip_ids: ids.to_vec(),
            look: PdfLook::default(),
        }
    }

    fn order(&self, document: PdfDocument, name: &str, existing: Existing) -> PdfOrder {
        let folder = self.jobs.save_folder().unwrap().display().to_string();
        PdfOrder { document, folder, file_name: name.into(), existing, replace_token: None }
    }

    /// The token of the question "a file with this name exists".
    fn asked(&self, document: PdfDocument, name: &str) -> String {
        match self.jobs.start(&self.state, self.order(document, name, Existing::Ask)).unwrap() {
            PdfStarted::FileExists { replace_token, .. } => replace_token,
            other => panic!("{other:?}"),
        }
    }

    /// Replace, as the window sends it: after the question, with its token.
    fn replacing(&self, document: PdfDocument, name: &str) -> PdfOrder {
        let replace_token = Some(self.asked(document.clone(), name));
        PdfOrder { replace_token, ..self.order(document, name, Existing::Replace) }
    }

    fn start(&self, order: PdfOrder) -> PdfJob {
        match self.jobs.start(&self.state, order).unwrap() {
            PdfStarted::Started { job } => job,
            other => panic!("{other:?}"),
        }
    }

    fn wait(&self) -> PdfJob {
        loop {
            let job = self.events.recv_timeout(Duration::from_secs(300)).expect("the job ended");
            if !job.running() {
                return job;
            }
        }
    }

    fn make(&self, order: PdfOrder) -> PdfJob {
        self.start(order);
        self.wait()
    }

    fn exports(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(self.dir.path().join("Notes/Exports")).unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    /// Nothing keeps using the work folder once the worker ended.
    fn assert_clean(&self) {
        if let Some(worker) = lock(&self.jobs.0.worker).take() {
            worker.join().unwrap();
        }
        for entry in std::fs::read_dir(self.dir.path().join("pdf-work")).into_iter().flatten().flatten() {
            assert!(remove_folder(&entry.path(), Duration::from_secs(60)), "{entry:?} is still in use");
        }
    }
}

fn keep(job: &PdfJob) {
    if let Some(folder) = std::env::var_os("CF_PDF_OUT") {
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::copy(Path::new(&job.folder).join(&job.file_name), Path::new(&folder).join(&job.file_name)).unwrap();
    }
}

const ARABIC: &str = "لنأخذ مثالاً بسيطاً: لديك مئات الملاحظات في تطبيق تحبّه، ثم يقرّر أصحابه إغلاقه الشهر القادم. ماذا يبقى لك؟

## جرّب باب الخروج أولاً

قبل أن تنقل عملك إلى أيّ أداة، صدّر منها ملفّاً واحداً وافتحه في محرّر نصوص عاديّ. هل تستطيع قراءته؟ ممتاز، فالملفّ ملكك فعلاً.

- نصّ عاديّ يفتحه أيّ جهاز
- لا يطلب إذناً من أحد كي يعمل

```js
const نص = \"hello\";
```

## لماذا Markdown؟

لأنّه نصّ عاديّ يفتحه أيّ جهاز، اليوم وبعد عشرين سنة.";

/// English with a picture, Arabic, and code with a table.
fn three_clips(bench: &Bench) -> Vec<String> {
    let english = bench.clip("Type that stays out of the way", "Design/Type",
        "Good body text goes unnoticed. The [measure](https://web.example/measure) matters **more** than the typeface.\n\n\
         ![The app icon](img/my%20icon.png)\n\n> Read a page aloud. Where you run out of breath, the line is too long.\n\n\
         1. Pick a measure\n2. Then a size\n\n![A remote picture](https://web.example/remote.png)");
    let folder = bench.file_of(&english).parent().unwrap().join("img");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("icons/icon.png"), folder.join("my icon.png")).unwrap();
    let arabic = bench.clip("ملفّاتك لك، فلا تتركها رهينة تطبيق", "Design/Type", ARABIC);
    let code = bench.clip("Reading a file in Rust", "Design",
        "Use `read_to_string` for small files.\n\n```rust\nfn main() -> std::io::Result<()> {\n    let text = std::fs::read_to_string(\"notes.md\")?;\n    println!(\"{}\", text.len());\n    Ok(())\n}\n```\n\n\
         | Function | Returns | Good for |\n|---|---|--:|\n| `read` | bytes | 1 |\n| `read_to_string` | text | 20 |\n\n<script>alert(1)</script>\n\n<img src=x onerror=alert(1)>");
    vec![english, arabic, code]
}

#[test]
fn the_preview_is_what_the_plugin_makes_and_reaches_nothing() {
    let bench = bench().allow();
    let ids = three_clips(&bench);
    let prepared = bench.jobs.prepare(&bench.state, &PdfSource::Folder { path: "Design".into() }).unwrap();
    assert_eq!((prepared.title.as_str(), prepared.from.as_str(), prepared.file_name.as_str()), ("Design", "Design", "Design.pdf"));
    assert_eq!(prepared.clips.iter().filter(|clip| clip.nested).count(), 2);
    assert!(prepared.clips.iter().any(|clip| clip.rtl) && prepared.clips.iter().all(|clip| clip.site == "web.example"));
    assert!(prepared.save_folder.ends_with(r"Notes\Exports") && !prepared.save_folder.starts_with(r"\\?\"));

    let mut document = bench.document("Design", &ids);
    let made = bench.jobs.preview(&bench.state, &document, &ids[0]).unwrap();
    assert!(made.cover.contains("Design") && made.contents.contains("ملفّاتك") && made.clip.contains("data:image/png;base64,"));
    for text in [&made.cover, &made.contents, &made.clip] {
        assert!(!text.contains("href") && !text.contains("remote.png") && !text.contains("<script"), "{text}");
    }
    // Pages for the screen tests in e2e/plugins-pdf.spec.ts.
    if let Some(folder) = std::env::var_os("CF_PDF_OUT") {
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(Path::new(&folder).join("preview.json"), serde_json::to_string_pretty(&made).unwrap()).unwrap();
    }
    document.look = PdfLook { cover: false, contents: false, pictures: false, ..document.look };
    let plain = bench.jobs.preview(&bench.state, &document, &ids[0]).unwrap();
    assert!(plain.cover.is_empty() && plain.contents.is_empty() && !plain.clip.contains("<img"));
    let code = bench.jobs.preview(&bench.state, &document, &ids[2]).unwrap().clip;
    assert!(code.contains("<table") && !code.contains("onerror=\"") && !code.contains("<script"), "{code}");
    assert!(bench.jobs.preview(&bench.state, &document, "someone-else").is_err());
    assert!(bench.jobs.status().is_none(), "a preview is not a job");
}

#[test]
fn nothing_starts_without_the_users_permission_and_folder() {
    let bench = bench();
    let ids = vec![bench.clip("One", "", "Text")];
    let code = |order| code_of(bench.jobs.start(&bench.state, order));
    let order = || bench.order(bench.document("One", &ids), "One", Existing::Ask);
    // Installed, but never allowed.
    assert_eq!(code(order()), "plugin_unavailable");
    assert!(bench.runtime.enable(PLUGIN).is_err());
    assert_eq!(code_of(bench.jobs.preview(&bench.state, &bench.document("One", &ids), &ids[0])), "plugin_unavailable");

    let bench = bench.allow();
    let code = |order| code_of(bench.jobs.start(&bench.state, order));
    let elsewhere = tempfile::tempdir().unwrap();
    assert_eq!(code(PdfOrder { folder: elsewhere.path().display().to_string(), ..bench.order(bench.document("One", &ids), "One", Existing::Ask) }), "choose_folder");
    let twice = [ids[0].clone(), ids[0].clone()];
    assert_eq!(code(bench.order(bench.document("One", &twice), "One", Existing::Ask)), "invalid_input");
    assert_eq!(code(bench.order(bench.document("One", &["missing".to_owned()]), "One", Existing::Ask)), "clips_changed");
    assert_eq!(code(bench.order(bench.document("  ", &ids), "One", Existing::Ask)), "invalid_input");
    assert!(bench.jobs.saved_file("anything").is_err());
}

#[test]
fn settings_are_remembered() {
    let bench = bench();
    let chosen = bench.dir.path().join("Chosen");
    std::fs::create_dir(&chosen).unwrap();
    bench.jobs.remember(|folder, look| {
        *folder = chosen.clone();
        look.paper = Paper::Letter;
    });
    let again = PdfJobs::new(bench.dir.path(), Arc::clone(&bench.runtime), Arc::clone(&bench.state.vault), Box::new(|_| ()), |path| Ok(clipperfeed_core::storage::sealed_at(path)));
    assert_eq!(again.save_folder().unwrap(), chosen);
    assert_eq!(lock(&again.0.settings).look.paper, Paper::Letter);
    // A folder that went away is not used.
    std::fs::remove_dir(&chosen).unwrap();
    assert!(again.save_folder().unwrap().ends_with("Exports"));
}

/// Review 3, finding 2: killed while a PDF was being replaced, the app ends
/// the replace at its next start, in the folder it noted before it began.
#[cfg(windows)]
#[test]
fn review_the_next_start_ends_an_interrupted_replace() {
    let bench = bench();
    let folder = bench.dir.path().join("Elsewhere");
    std::fs::create_dir(&folder).unwrap();
    // As a kill between the two moves leaves it: the old PDF beside its name.
    std::fs::write(folder.join("Mine.clipperfeed-old-1-1.pdf"), "old").unwrap();
    bench.jobs.replacing(Some(&folder));
    assert!(std::fs::read_to_string(bench.dir.path().join("pdf.json")).unwrap().contains("Elsewhere"));
    let again = PdfJobs::new(bench.dir.path(), Arc::clone(&bench.runtime), Arc::clone(&bench.state.vault), Box::new(|_| ()), |path| Ok(clipperfeed_core::storage::sealed_at(path)));
    assert_eq!(std::fs::read(folder.join("Mine.pdf")).unwrap(), b"old");
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    assert!(lock(&again.0.settings).replacing.is_none());
    assert!(!std::fs::read_to_string(bench.dir.path().join("pdf.json")).unwrap().contains("replacing"));
}

#[cfg(windows)]
mod printed {
    use super::*;

    #[test]
    fn a_folder_becomes_one_pdf_and_the_vault_stays_as_it_was() {
        let bench = bench().allow();
        let ids = three_clips(&bench);
        let before: Vec<_> = ids.iter().map(|id| std::fs::read(bench.file_of(id)).unwrap()).collect();
        let job = bench.make(bench.order(bench.document("Design and type", &ids), "Design", Existing::Ask));
        assert_eq!((job.phase, job.clips, job.file_name.as_str()), (PdfPhase::Done, 3, "Design.pdf"), "{job:?}");
        assert!(job.skipped.is_empty() && job.pages >= 5 && job.bytes > 20_000, "{job:?}");
        // The remote one, and the one without a real address.
        assert!(job.missing_pictures >= 1, "{job:?}");
        keep(&job);
        assert!(bench.jobs.saved_file(&job.id).unwrap().ends_with("Exports/Design.pdf"));
        assert!(bench.jobs.saved_file("another").is_err());

        let mut letter = bench.document("Letter, bare", &ids);
        letter.look = PdfLook { paper: Paper::Letter, cover: false, contents: false, new_page: false, source_address: false, ..letter.look };
        let job = bench.make(bench.order(letter, "Letter", Existing::Ask));
        assert_eq!(job.phase, PdfPhase::Done, "{job:?}");
        keep(&job);
        let after: Vec<_> = ids.iter().map(|id| std::fs::read(bench.file_of(id)).unwrap()).collect();
        assert_eq!(before, after);
        bench.assert_clean();
        assert_eq!(bench.exports(), ["Design.pdf", "Letter.pdf"]);
    }

    #[test]
    fn one_bad_clip_is_reported_and_can_be_tried_again() {
        let bench = bench().allow();
        let ids: Vec<_> = ["One", "Two", "Three"].map(|title| bench.clip(title, "", "Text")).into();
        bench.jobs.prepare(&bench.state, &PdfSource::Folder { path: String::new() }).unwrap();
        let file = bench.file_of(&ids[1]);
        let text = std::fs::read(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        let first = bench.make(bench.order(bench.document("Partial", &ids), "Partial", Existing::Ask));
        assert_eq!((first.phase, first.clips, first.skipped.len()), (PdfPhase::Done, 2, 1), "{first:?}");
        assert_eq!((first.skipped[0].title.as_str(), first.skipped[0].reason.as_str()), ("Two", GONE));

        // Still missing: still reported.
        bench.jobs.retry(&bench.state, &first.id).unwrap();
        let second = bench.wait();
        assert_eq!((second.phase, second.clips, second.skipped.len()), (PdfPhase::Done, 2, 1), "{second:?}");
        assert!(bench.jobs.retry(&bench.state, &first.id).is_err(), "only the last job");

        std::fs::write(&file, text).unwrap();
        bench.jobs.retry(&bench.state, &second.id).unwrap();
        let third = bench.wait();
        assert_eq!((third.phase, third.clips, third.skipped.len()), (PdfPhase::Done, 3, 0), "{third:?}");
        assert_eq!(bench.exports(), ["Partial.pdf"]);

        // The user's own change to the file is kept.
        std::fs::write(bench.dir.path().join("Notes/Exports/Partial.pdf"), "annotated").unwrap();
        bench.jobs.retry(&bench.state, &third.id).unwrap();
        assert_eq!(bench.wait().file_name, "Partial (2).pdf");
        assert_eq!(std::fs::read(bench.dir.path().join("Notes/Exports/Partial.pdf")).unwrap(), b"annotated");
    }

    #[test]
    fn an_existing_file_is_replaced_only_when_the_user_says_so() {
        let bench = bench().allow();
        let ids = vec![bench.clip("One", "", "Text")];
        let exports = bench.dir.path().join("Notes/Exports");
        std::fs::create_dir(&exports).unwrap();
        std::fs::write(exports.join("Mine.pdf"), "mine").unwrap();
        let order = |existing| bench.order(bench.document("Mine", &ids), "Mine", existing);
        match bench.jobs.start(&bench.state, order(Existing::Ask)).unwrap() {
            PdfStarted::FileExists { file_name, free_name, .. } => assert_eq!((file_name.as_str(), free_name.as_str()), ("Mine.pdf", "Mine (2).pdf")),
            other => panic!("{other:?}"),
        }
        assert_eq!(bench.make(order(Existing::KeepBoth)).file_name, "Mine (2).pdf");
        assert_eq!(std::fs::read(exports.join("Mine.pdf")).unwrap(), b"mine");

        // Open in another program: said plainly, and nothing is lost.
        use std::os::windows::fs::OpenOptionsExt;
        let open = std::fs::OpenOptions::new().read(true).share_mode(1).open(exports.join("Mine.pdf")).unwrap();
        let replace = || bench.replacing(bench.document("Mine", &ids), "Mine");
        let failed = bench.make(replace());
        assert_eq!(failed.phase, PdfPhase::Failed);
        eprintln!("locked: {:?}", failed.error);
        assert!(failed.error.unwrap().contains("open"));
        drop(open);
        assert_eq!(std::fs::read(exports.join("Mine.pdf")).unwrap(), b"mine");

        let job = bench.make(replace());
        assert_eq!((job.phase, job.file_name.as_str()), (PdfPhase::Done, "Mine.pdf"));
        assert!(lock(&bench.jobs.0.settings).replacing.is_none(), "the replace is over");
        assert!(std::fs::read(exports.join("Mine.pdf")).unwrap().starts_with(b"%PDF"));
        assert_eq!(bench.exports(), ["Mine (2).pdf", "Mine.pdf"]);
    }

    #[test]
    fn review_replacement_during_render_is_kept() {
        let bench = bench().allow();
        let ids = vec![bench.clip("One", "", "Text")];
        let exports = bench.dir.path().join("Notes/Exports");
        std::fs::create_dir(&exports).unwrap();
        let file = exports.join("Mine.pdf");
        std::fs::write(&file, "mine").unwrap();
        bench.start(bench.replacing(bench.document("Mine", &ids), "Mine"));
        std::fs::write(&file, "someone else's file").unwrap();
        assert_eq!(bench.wait().file_name, "Mine (2).pdf");
        assert_eq!(std::fs::read(file).unwrap(), b"someone else's file");
    }

    /// Review 2, finding 1: Replace is for the file the question was about.
    #[test]
    fn review_replace_is_for_the_file_that_was_shown() {
        let bench = bench().allow();
        let ids = vec![bench.clip("One", "", "Text")];
        let exports = bench.dir.path().join("Notes/Exports");
        std::fs::create_dir(&exports).unwrap();
        let file = exports.join("Mine.pdf");
        std::fs::write(&file, "mine").unwrap();
        let order = |existing| bench.order(bench.document("Mine", &ids), "Mine", existing);
        let replace_token = Some(bench.asked(bench.document("Mine", &ids), "Mine"));
        // While the question is open, sync puts another file there.
        std::fs::remove_file(&file).unwrap();
        std::fs::write(&file, "someone else's file").unwrap();
        let job = bench.make(PdfOrder { replace_token, ..order(Existing::Replace) });
        assert_eq!((job.phase, job.file_name.as_str()), (PdfPhase::Done, "Mine (2).pdf"));
        assert_eq!(std::fs::read(&file).unwrap(), b"someone else's file");
        // Replace without the question's token names no file, so none is lost.
        let job = bench.make(order(Existing::Replace));
        assert_eq!((job.phase, job.file_name.as_str()), (PdfPhase::Done, "Mine (3).pdf"));
        assert_eq!(std::fs::read(&file).unwrap(), b"someone else's file");
        // The same file edited in place is another file too.
        let replace_token = Some(bench.asked(bench.document("Mine", &ids), "Mine"));
        std::fs::write(&file, "edited since the question").unwrap();
        let job = bench.make(PdfOrder { replace_token, ..order(Existing::Replace) });
        assert_eq!((job.phase, job.file_name.as_str()), (PdfPhase::Done, "Mine (4).pdf"));
        assert_eq!(std::fs::read(&file).unwrap(), b"edited since the question");
    }

    #[test]
    fn a_file_that_appears_meanwhile_is_kept() {
        let bench = bench().allow();
        let ids = vec![bench.clip("One", "", "Text")];
        bench.start(bench.order(bench.document("Race", &ids), "Race", Existing::Ask));
        std::fs::write(bench.dir.path().join("Notes/Exports/Race.pdf"), "theirs").unwrap();
        assert_eq!(bench.wait().file_name, "Race (2).pdf");
        assert_eq!(std::fs::read(bench.dir.path().join("Notes/Exports/Race.pdf")).unwrap(), b"theirs");
    }

    #[test]
    fn cancel_leaves_nothing_behind_and_frees_the_way() {
        let bench = bench().allow();
        let ids: Vec<_> = (0..40).map(|n| bench.clip(&format!("Clip {n}"), "", &"Words. ".repeat(2000))).collect();
        let order = || bench.order(bench.document("Stop", &ids), "Stop", Existing::Ask);
        let job = bench.start(order());
        assert_eq!(code_of(bench.jobs.start(&bench.state, order())), "job_running");
        // While it reads.
        while bench.events.recv().unwrap().done < 3 {}
        assert_eq!(bench.jobs.cancel("another").map(|job| job.phase), None);
        assert_eq!(bench.jobs.cancel(&job.id).unwrap().phase, PdfPhase::Cancelled);
        assert_eq!(bench.wait().phase, PdfPhase::Cancelled);
        bench.assert_clean();
        assert!(bench.exports().is_empty());

        // While it prints.
        let job = bench.start(order());
        while bench.events.recv().unwrap().phase != PdfPhase::Saving {}
        bench.jobs.cancel(&job.id);
        bench.assert_clean();
        assert!(bench.exports().is_empty(), "{:?}", bench.exports());
        assert_eq!(bench.jobs.status().unwrap().phase, PdfPhase::Cancelled);
        assert!(bench.jobs.saved_file(&job.id).is_err());
    }

    #[test]
    fn turning_the_plugin_off_ends_the_job() {
        let bench = bench().allow();
        let ids: Vec<_> = (0..40).map(|n| bench.clip(&format!("Clip {n}"), "", &"Words. ".repeat(2000))).collect();
        bench.start(bench.order(bench.document("Off", &ids), "Off", Existing::Ask));
        while bench.events.recv().unwrap().done < 3 {}
        bench.runtime.disable(PLUGIN).unwrap();
        let job = bench.wait();
        assert_eq!((job.phase, job.error.as_deref()), (PdfPhase::Failed, Some(TURNED_OFF)));
        assert!(bench.exports().is_empty());
    }

    #[test]
    fn long_and_arabic_names_work() {
        let bench = bench().allow();
        let ids = vec![bench.clip(&"A very long title ".repeat(20), "", "Text"), bench.clip("Huge", "", &"long text ".repeat(900_000))];
        let arabic = bench.make(bench.order(bench.document("ملفّاتي", &ids[..1]), "ملفّاتي: الأولى؟", Existing::Ask));
        assert_eq!(arabic.phase, PdfPhase::Done, "{arabic:?}");
        assert!(arabic.file_name.starts_with("ملفّاتي") && arabic.file_name.ends_with(".pdf"));
        let long = bench.make(bench.order(bench.document("Long", &ids[..1]), &"name ".repeat(100), Existing::Ask));
        assert_eq!(long.phase, PdfPhase::Done, "{long:?}");
        // More than the sandbox has room for.
        let huge = bench.make(bench.order(bench.document("Huge", &ids), "Huge", Existing::Ask));
        assert_eq!((huge.phase, huge.clips, huge.skipped.len()), (PdfPhase::Done, 1, 1), "{huge:?}");
        eprintln!("huge: {}", huge.skipped[0].reason);
    }

    #[test]
    fn three_hundred_clips_fit_in_one_pdf() {
        let bench = bench().allow();
        let ids: Vec<_> = (0..300).map(|n| {
            let body = if n % 3 == 0 { ARABIC.repeat(4) } else { "A paragraph of ordinary words that fills a few lines on the page.\n\n## A heading\n\n- one\n- two\n\n".repeat(12) };
            bench.clip(&format!("Clip number {n}"), "Many", &body)
        }).collect();
        let begin = Instant::now();
        bench.start(bench.order(bench.document("Three hundred", &ids), "Three hundred", Existing::Ask));
        let mut read = None;
        let job = loop {
            let job = bench.events.recv_timeout(Duration::from_secs(300)).unwrap();
            if job.phase == PdfPhase::Saving {
                read = Some(begin.elapsed());
            }
            if !job.running() {
                break job;
            }
        };
        assert_eq!((job.phase, job.clips, job.skipped.len()), (PdfPhase::Done, 300, 0), "{job:?}");
        eprintln!("300 clips: read {:?}, all {:?}, {} pages, {} KB", read.unwrap(), begin.elapsed(), job.pages, job.bytes / 1024);
        keep(&job);
    }
}

#[test]
fn review_retry_inside_vault() {
    let bench=bench().allow();
    let ids=three_clips(&bench);
    let order=bench.order(bench.document("Demo",&ids),"Demo",Existing::Ask);
    let folder=PathBuf::from(&order.folder);
    let job=bench.start(order);
    bench.jobs.cancel(&job.id);
    bench.wait();
    clipperfeed_core::storage::bind(&folder.canonicalize().unwrap(),&folder.join("vault.db"),None);
    assert!(bench.jobs.retry(&bench.state,&job.id).is_err());
}

#[test]
fn window_pdf_answers(){
    use crate::library::documents::hub::output::{pdf_job_value,plan_value,pages_value};
    use serde_json::json;
    let bench=bench().allow();
    let ids=three_clips(&bench);
    let base=tempfile::tempdir().unwrap();
    let catalog=crate::catalog::Catalog::open(base.path()).unwrap();
    *catalog.active.lock().unwrap()=Some(bench.state.vault.lock().unwrap().portable_id().unwrap());
    let document=bench.document("Demo",&ids);
    let plan=bench.jobs.prepare(&bench.state,&PdfSource::Clips{ids:ids.clone()}).unwrap();
    let pages=bench.jobs.preview(&bench.state,&document,&ids[0]).unwrap();
    let started=bench.start(bench.order(document,"Demo",Existing::Ask));
    let mut replies=json!({
        "catalog_status":crate::plugin_places::status(&bench.runtime).unwrap(),
        "pdf_plan":plan_value(json!(plan),&json!({})),
        "pdf_pages":pages_value(json!(pages)),
        "pdf_make":{"kind":"started","job":pdf_job_value(json!(started),&catalog)},
        "pdf_job":pdf_job_value(json!(bench.jobs.status()),&catalog),
        "pdf_stop":pdf_job_value(json!(bench.jobs.cancel(&started.id)),&catalog)
    });
    bench.wait();
    let next=bench.jobs.retry(&bench.state,&started.id).unwrap();
    replies["pdf_again"]=pdf_job_value(json!(next),&catalog);
    bench.jobs.cancel(&next.id);
    bench.wait();
    if let Some(path)=std::env::var_os("CF_HUB_ANSWERS"){
        std::fs::write(PathBuf::from(path).with_extension("pdf.json"),serde_json::to_vec(&replies).unwrap()).unwrap();
    }
}

#[test]
fn last_round_private_settings() {
    let b = bench();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let key = vault_crypto::Vault::generate(uuid::Uuid::new_v4()).unwrap();
    clipperfeed_core::storage::bind(dir, &dir.join("vault.db"), Some(Arc::new(key)));
    let path = dir.join("pdf.json");
    let open = || PdfJobs::new(dir, b.runtime.clone(), b.state.vault.clone(), Box::new(|_| ()), |_| Ok(false));
    let jobs = open();
    jobs.remember(|folder,_| *folder = dir.join("private"));
    assert!(!path.exists());
    assert_eq!(lock(&open().0.settings).folder, Some(dir.join("private")));
}

#[test]
fn exports_of_an_encrypted_vault_keep_a_folder_made_under_the_old_name() {
    let tmp = tempfile::tempdir().unwrap();
    let (now, earlier) = (tmp.path().join("ClipCatcher Exports"), tmp.path().join("ClipperFeed Exports"));
    assert_eq!(exports_beside(tmp.path()), now, "a new folder has the new name");
    std::fs::write(&earlier, b"a file is not the folder").unwrap();
    assert_eq!(exports_beside(tmp.path()), now);
    std::fs::remove_file(&earlier).unwrap();
    std::fs::create_dir(&earlier).unwrap();
    assert_eq!(exports_beside(tmp.path()), earlier, "the folder that is already there stays in use");
    std::fs::create_dir(&now).unwrap();
    assert_eq!(exports_beside(tmp.path()), now, "with both, the new name wins");
}
