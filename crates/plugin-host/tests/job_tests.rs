//! Jobs: what a plugin can reach during one, and when that ends.

mod common;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clipperfeed_plugin_host::{
    Broker, BrokerError, DocumentSection, HostError, JobGrant, JobHost, PluginBus, PluginRuntime,
    PluginStore, RuntimeError,
};
use common::TestEnv;

/// A guest whose command obeys the first byte of its payload:
/// r = read the clip named by the rest, w = write the rest to the body,
/// i = write and ignore the answer, x = write to an unknown section,
/// p = report progress 3 of 9, b = write from outside its memory,
/// l = loop for ever, f = return 40.
const GUEST: &str = r#"(module
  (import "host" "host_read_item" (func $read (param i32 i32 i32 i32 i32 i32) (result i32)))
  (import "host" "host_document_write" (func $write (param i32 i32 i32 i32) (result i32)))
  (import "host" "host_report_progress" (func $progress (param i32 i32) (result i32)))
  (memory (export "memory") 4)
  (global $next (mut i32) (i32.const 1024))
  (data (i32.const 0) "body")
  (data (i32.const 16) "cellar")
  (func (export "alloc") (param $len i32) (result i32)
    (local $at i32)
    (local.set $at (global.get $next))
    (global.set $next (i32.add (global.get $next) (local.get $len)))
    (if (i32.gt_u (global.get $next) (i32.mul (memory.size) (i32.const 65536))) (then
      (drop (memory.grow (i32.add (i32.const 1) (i32.div_u (local.get $len) (i32.const 65536)))))))
    (local.get $at))
  (func (export "dealloc") (param i32 i32))
  (func (export "init") (param i32 i32) (result i32) (i32.const 0))
  (func (export "on_make") (param $ptr i32) (param $len i32) (result i32)
    (local $op i32) (local $rest i32) (local $size i32)
    (local.set $op (i32.load8_u (local.get $ptr)))
    (local.set $rest (i32.add (local.get $ptr) (i32.const 1)))
    (local.set $size (i32.sub (local.get $len) (i32.const 1)))
    (if (i32.eq (local.get $op) (i32.const 114)) (then
      (return (call $read (local.get $rest) (local.get $size) (i32.const 0) (i32.const 4) (i32.const 64) (i32.const 68)))))
    (if (i32.eq (local.get $op) (i32.const 119)) (then
      (return (call $write (i32.const 0) (i32.const 4) (local.get $rest) (local.get $size)))))
    (if (i32.eq (local.get $op) (i32.const 105)) (then
      (drop (call $write (i32.const 0) (i32.const 4) (local.get $rest) (local.get $size)))
      (return (i32.const 0))))
    (if (i32.eq (local.get $op) (i32.const 120)) (then
      (return (call $write (i32.const 16) (i32.const 6) (local.get $rest) (local.get $size)))))
    (if (i32.eq (local.get $op) (i32.const 98)) (then
      (return (call $write (i32.const 0) (i32.const 4) (i32.const 0) (i32.const 2147483647)))))
    (if (i32.eq (local.get $op) (i32.const 112)) (then
      (return (call $progress (i32.const 3) (i32.const 9)))))
    (if (i32.eq (local.get $op) (i32.const 108)) (then (loop $again (br $again))))
    (i32.const 40)))"#;

const CAPS: [&str; 3] = ["jobs.clips.read", "jobs.document.write", "ui.folder.action"];

fn plugin(root: &Path, id: &str, caps: &[&str]) -> PathBuf {
    let folder = root.join(format!("src-{id}"));
    std::fs::create_dir_all(&folder).unwrap();
    let actions = if caps.contains(&"ui.folder.action") {
        serde_json::json!([{ "command": "make", "label": "Make", "output": "pdf" }])
    } else {
        serde_json::json!([])
    };
    let manifest = serde_json::json!({
        "pluginId": id, "publisher": "Test", "version": "1.0.0",
        "apiRange": ">=1.1.0 <2.0.0", "entryPoint": "plugin.wasm", "capabilities": caps,
        "commands": [{ "name": "make" }, { "name": "other" }], "folderActions": actions,
    });
    std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
    std::fs::write(folder.join("plugin.wasm"), wat::parse_str(GUEST).unwrap()).unwrap();
    folder
}

#[derive(Default)]
struct Host {
    read: Mutex<Vec<String>>,
    written: Mutex<Vec<(DocumentSection, String)>>,
    progress: Mutex<Vec<(u32, u32)>>,
    cancelled: AtomicBool,
}

impl JobHost for Host {
    fn read_clip(&self, clip_id: &str, with_body: bool) -> Result<String, HostError> {
        assert!(with_body);
        self.read.lock().unwrap().push(clip_id.into());
        if clip_id == "gone" {
            return Err(HostError::NotFound);
        }
        Ok("{}".into())
    }
    fn write_document(&self, section: DocumentSection, html: &str) -> Result<(), HostError> {
        self.written.lock().unwrap().push((section, html.into()));
        Ok(())
    }
    fn report_progress(&self, done: u32, total: u32) {
        self.progress.lock().unwrap().push((done, total));
    }
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

const ONE: &str = "dev.test.one";
const TWO: &str = "dev.test.two";

fn setup() -> (PluginRuntime, TestEnv) {
    let env = TestEnv::new();
    let store = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let broker = Arc::new(Broker::new(|_| Err(BrokerError::Timeout(0))));
    let runtime = PluginRuntime::new(store, Arc::new(PluginBus::new()), broker, env.db_path.clone());
    for id in [ONE, TWO] {
        runtime.store().install_from_folder(&plugin(&env.root, id, &CAPS)).unwrap();
        runtime.enable_with_approval(id, &CAPS.map(String::from)).unwrap();
    }
    (runtime, env)
}

fn grant(job: &str, plugin: &str) -> JobGrant {
    JobGrant {
        job_id: job.into(),
        plugin_id: plugin.into(),
        command: "make".into(),
        clip_ids: HashSet::from(["a".into(), "gone".into()]),
        valid_for: Duration::from_secs(60),
    }
}

fn job_error(result: Result<(), RuntimeError>) -> HostError {
    match result {
        Err(RuntimeError::Job(error)) => error,
        other => panic!("expected a job error, got {other:?}"),
    }
}

#[test]
fn a_job_reads_its_own_clips_and_no_others() {
    let (runtime, _env) = setup();
    let host = Arc::new(Host::default());
    runtime.open_job(grant("j", ONE), host.clone()).unwrap();

    runtime.run_job_step("j", ONE, b"ra").unwrap();
    // 1 = permission denied. The hub is never even asked.
    assert!(matches!(runtime.run_job_step("j", ONE, b"rb"), Err(RuntimeError::StepFailed(1))));
    // 2 = not found: granted, but gone from the vault since.
    assert!(matches!(runtime.run_job_step("j", ONE, b"rgone"), Err(RuntimeError::StepFailed(2))));
    assert_eq!(*host.read.lock().unwrap(), ["a", "gone"]);
}

#[test]
fn a_job_belongs_to_one_plugin() {
    let (runtime, _env) = setup();
    let host = Arc::new(Host::default());
    runtime.open_job(grant("j", ONE), host.clone()).unwrap();
    assert_eq!(job_error(runtime.run_job_step("j", TWO, b"ra")), HostError::PermissionDenied);
    assert_eq!(job_error(runtime.run_job_step("nope", ONE, b"ra")), HostError::PermissionDenied);
    // The same id can't be opened over an open job.
    assert_eq!(job_error(runtime.open_job(grant("j", TWO), host.clone())), HostError::PermissionDenied);
    assert!(host.read.lock().unwrap().is_empty());
}

#[test]
fn nothing_is_readable_or_writable_without_a_job() {
    let (runtime, _env) = setup();
    let host = Arc::new(Host::default());
    runtime.open_job(grant("j", ONE), host.clone()).unwrap();
    // The ordinary command path, even while a job is open.
    assert_eq!(runtime.dispatch_command(ONE, "make", b"ra").unwrap(), 1);
    assert_eq!(runtime.dispatch_command(ONE, "make", b"whello").unwrap(), 1);
    assert_eq!(runtime.dispatch_command(ONE, "make", b"p").unwrap(), 1);
    assert!(host.read.lock().unwrap().is_empty());
    assert!(host.written.lock().unwrap().is_empty());
}

#[test]
fn an_expired_or_closed_job_grants_nothing() {
    let (runtime, _env) = setup();
    let host = Arc::new(Host::default());
    let expired = JobGrant { valid_for: Duration::ZERO, ..grant("old", ONE) };
    runtime.open_job(expired, host.clone()).unwrap();
    assert_eq!(job_error(runtime.run_job_step("old", ONE, b"ra")), HostError::PermissionDenied);

    runtime.open_job(grant("j", ONE), host.clone()).unwrap();
    runtime.close_job("j");
    runtime.close_job("j");
    assert_eq!(job_error(runtime.run_job_step("j", ONE, b"ra")), HostError::PermissionDenied);
    assert!(host.read.lock().unwrap().is_empty());
}

#[test]
fn turning_the_plugin_off_ends_its_job_for_good() {
    let (runtime, _env) = setup();
    let host = Arc::new(Host::default());
    runtime.open_job(grant("j", ONE), host.clone()).unwrap();
    runtime.disable(ONE).unwrap();
    assert_eq!(job_error(runtime.run_job_step("j", ONE, b"ra")), HostError::PermissionDenied);
    assert_eq!(job_error(runtime.open_job(grant("k", ONE), host.clone())), HostError::PermissionDenied);
    runtime.enable(ONE).unwrap();
    assert_eq!(job_error(runtime.run_job_step("j", ONE, b"ra")), HostError::PermissionDenied);
}

#[test]
fn a_plugin_without_the_permissions_or_the_action_gets_no_job() {
    let (runtime, env) = setup();
    let caps = ["jobs.clips.read", "ui.folder.action"];
    runtime.store().install_from_folder(&plugin(&env.root, "dev.test.few", &caps)).unwrap();
    runtime.enable_with_approval("dev.test.few", &caps.map(String::from)).unwrap();
    let host = Arc::new(Host::default());
    assert_eq!(job_error(runtime.open_job(grant("j", "dev.test.few"), host.clone())), HostError::PermissionDenied);
    // A command that is not a folder action.
    let other = JobGrant { command: "other".into(), ..grant("j", ONE) };
    assert_eq!(job_error(runtime.open_job(other, host)), HostError::PermissionDenied);
}

#[test]
fn pieces_and_progress_reach_the_hub() {
    let (runtime, _env) = setup();
    let host = Arc::new(Host::default());
    runtime.open_job(grant("j", ONE), host.clone()).unwrap();
    runtime.run_job_step("j", ONE, "w<p>مرحبا</p>".as_bytes()).unwrap();
    runtime.run_job_step("j", ONE, b"p").unwrap();
    assert_eq!(*host.written.lock().unwrap(), [(DocumentSection::Body, "<p>مرحبا</p>".to_string())]);
    assert_eq!(*host.progress.lock().unwrap(), [(3, 9)]);
    assert!(matches!(runtime.run_job_step("j", ONE, b"f"), Err(RuntimeError::StepFailed(40))));
    // A plugin that never ends is stopped, and the job can go on.
    assert!(matches!(runtime.run_job_step("j", ONE, b"l"), Err(RuntimeError::Sandbox(_))));
    runtime.run_job_step("j", ONE, b"wmore").unwrap();
}

#[test]
fn a_refused_piece_fails_the_call_even_if_the_plugin_ignores_it() {
    let (runtime, _env) = setup();
    let host = Arc::new(Host::default());
    runtime.open_job(grant("j", ONE), host.clone()).unwrap();
    assert_eq!(job_error(runtime.run_job_step("j", ONE, b"xhello")), HostError::InvalidTarget);
    assert!(matches!(job_error(runtime.run_job_step("j", ONE, b"b")), HostError::PluginError(_)));

    // 13 MB fits the guest's memory; the job's 96 MB run out on the eighth.
    let mut big = vec![b'a'; 13 * 1024 * 1024];
    big[0] = b'i';
    for _ in 0..7 {
        runtime.run_job_step("j", ONE, &big).unwrap();
    }
    assert_eq!(job_error(runtime.run_job_step("j", ONE, &big)), HostError::QuotaExceeded);
    assert_eq!(host.written.lock().unwrap().len(), 7);
}

#[test]
fn a_cancelled_job_stops() {
    let (runtime, _env) = setup();
    let host = Arc::new(Host::default());
    runtime.open_job(grant("j", ONE), host.clone()).unwrap();
    host.cancelled.store(true, Ordering::SeqCst);
    assert_eq!(job_error(runtime.run_job_step("j", ONE, b"whello")), HostError::Cancelled);
    assert!(host.written.lock().unwrap().is_empty());
}

/// The time for Undo starts when the plugin has stopped, however long that
/// takes. Meanwhile the removal is already in the registry, with no end that
/// anything but the next start of the app (`i64::MAX`) would act on.
#[test]
fn a_slow_stop_takes_nothing_off_the_time_for_undo() {
    struct Slow {
        host: Host,
        db: PathBuf,
        plugins: PathBuf,
        stopped: Arc<Mutex<Option<i64>>>,
    }
    impl JobHost for Slow {
        fn read_clip(&self, id: &str, body: bool) -> Result<String, HostError> { self.host.read_clip(id, body) }
        fn write_document(&self, s: DocumentSection, html: &str) -> Result<(), HostError> { self.host.write_document(s, html) }
        fn report_progress(&self, done: u32, total: u32) { self.host.report_progress(done, total) }
        fn is_cancelled(&self) -> bool { false }
    }
    let now = || std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as i64;
    impl Drop for Slow {
        fn drop(&mut self) {
            std::thread::sleep(Duration::from_millis(1500));
            let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as i64;
            let registry = PluginStore::open(&self.db, &self.plugins).unwrap();
            let waits = registry.get_instance(ONE).unwrap().is_none() && registry.due_removals(now / 1000 + 3600).unwrap().is_empty();
            *self.stopped.lock().unwrap() = waits.then_some(now);
        }
    }
    let (runtime, env) = setup();
    let stopped = Arc::default();
    let host = Slow { host: Host::default(), db: env.db_path.clone(), plugins: env.plugins_dir(), stopped: Arc::clone(&stopped) };
    runtime.open_job(grant("j", ONE), Arc::new(host)).unwrap();

    let (ends, _timer) = runtime.remove_with_undo(ONE, "token", 10).unwrap();
    let stopped = stopped.lock().unwrap().expect("the removal was not waiting during the stop");
    assert!(ends * 1000 >= stopped + 10_000, "{} ms of the 10 s were gone", stopped + 10_000 - ends * 1000);
    assert!(ends * 1000 <= now() + 11_000);
    // The end that was answered is the one in force.
    assert!(runtime.finish_removals(ends - 1).unwrap().is_empty());
    assert_eq!(runtime.undo_removal("token").unwrap().as_deref(), Some(ONE));
    assert!(runtime.is_loaded(ONE));
    let (ends, _timer) = runtime.remove_with_undo(ONE, "again", 10).unwrap();
    assert_eq!(runtime.finish_removals(ends).unwrap(), [ONE]);
    assert_eq!(runtime.undo_removal("again").unwrap(), None);
}

/// A removal that this running app made is ended by its own timer, not by a
/// vault that opens, also when the clock went past its end. One without a
/// timer here, left by an earlier run, is finished.
#[test]
fn review_a_vault_that_opens_finishes_only_removals_without_a_timer() {
    let (runtime, env) = setup();
    let registry = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let (_, timer) = runtime.remove_with_undo(ONE, "timed", 10).unwrap();
    // The clock was set forward: the end that was written down is long past.
    registry.conn().execute("UPDATE plugin_removing SET expires_at=1", []).unwrap();
    runtime.remove_later(TWO, "left", i64::MAX - 1).unwrap();

    assert_eq!(runtime.finish_left_over_removals().unwrap(), [TWO]);
    assert_eq!(runtime.undo_removal("left").unwrap(), None);
    assert_eq!(runtime.undo_removal("timed").unwrap().as_deref(), Some(ONE), "the Undo was cut short");
    // Undone: the token is nobody's any more, and a removal that reuses it without a timer is left over.
    drop(timer);
    runtime.remove_later(ONE, "timed", i64::MAX - 1).unwrap();
    assert_eq!(runtime.finish_left_over_removals().unwrap(), [ONE]);

    // The timer ends its removal; when it could not uninstall, the next vault that opens does.
    let (runtime, env) = setup();
    let registry = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let (_, _timer) = runtime.remove_with_undo(ONE, "again", 10).unwrap();
    assert!(runtime.finish_left_over_removals().unwrap().is_empty());
    assert_eq!(registry.end_removal(ONE, "again").unwrap(), [ONE]);
    assert_eq!(runtime.finish_left_over_removals().unwrap(), [ONE]);
    assert!(runtime.store().get_instance(TWO).unwrap().is_some());
}

/// A removal waits for its timer only while that timer lives. A timer that
/// ended without ending its removal (the registry refused it, or it
/// panicked), and a removal for which no timer was ever started, are finished
/// by the next vault that opens. Until then Undo is not ended by the clock.
#[test]
fn review_a_removal_whose_timer_is_gone_is_finished_by_the_next_vault() {
    let refuse = "CREATE TRIGGER no_update BEFORE UPDATE ON plugin_removing BEGIN SELECT RAISE(ABORT,'refused'); END;
                  CREATE TRIGGER no_delete BEFORE DELETE ON plugin_removing BEGIN SELECT RAISE(ABORT,'refused'); END;";
    let allow = "DROP TRIGGER no_update; DROP TRIGGER no_delete;";

    // The timer's update is refused once. The timer ends; the registry works again.
    let (runtime, env) = setup();
    let registry = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let (_, timer) = runtime.remove_with_undo(ONE, "refused", 10).unwrap();
    registry.conn().execute("UPDATE plugin_removing SET expires_at=1", []).unwrap();
    assert!(runtime.finish_left_over_removals().unwrap().is_empty(), "ended by the clock while its timer lives");
    registry.conn().execute_batch(refuse).unwrap();
    assert!(registry.end_removal(ONE, "refused").is_err());
    drop(timer);
    registry.conn().execute_batch(allow).unwrap();
    assert_eq!(runtime.finish_left_over_removals().unwrap(), [ONE], "the removal waits for a timer that is gone");
    assert_eq!(runtime.undo_removal("refused").unwrap(), None);

    // The timer panics before it ends its removal.
    let (_, timer) = runtime.remove_with_undo(TWO, "panicked", 10).unwrap();
    let died = std::thread::spawn(move || {
        let _timer = timer;
        panic!("the timer dies");
    });
    assert!(died.join().is_err());
    assert_eq!(runtime.finish_left_over_removals().unwrap(), [TWO], "the removal waits for a timer that panicked");

    // No timer is ever started: writing down the end fails, and so does taking the removal back.
    let (runtime, env) = setup();
    let registry = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    registry.conn().execute_batch(refuse).unwrap();
    assert!(runtime.remove_with_undo(ONE, "never-timed", 10).is_err());
    assert!(runtime.store().get_instance(ONE).unwrap().is_none(), "the removal was taken back after all");
    registry.conn().execute_batch(allow).unwrap();
    assert_eq!(runtime.finish_left_over_removals().unwrap(), [ONE], "the removal waits for a timer that never was");

    // A removal that could not even be written down leaves nothing behind either.
    assert!(runtime.remove_with_undo("dev.test.none", "no-plugin", 10).is_err());
    runtime.remove_later(TWO, "no-plugin", i64::MAX - 1).unwrap();
    assert_eq!(runtime.finish_left_over_removals().unwrap(), [TWO]);
}

/// The timer of one removal ends that removal only. With the clock set back
/// between two removals the later one has the earlier end, and going by the
/// first timer's end would take its Undo away.
#[test]
fn review_ending_one_removal_leaves_the_undo_of_another() {
    let (runtime, env) = setup();
    runtime.remove_later(ONE, "one", 1000).unwrap();
    runtime.remove_later(TWO, "two", 900).unwrap();
    let registry = PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();

    // Not its token: an Undo and a new removal came between.
    assert!(registry.end_removal(ONE, "two").unwrap().is_empty());
    assert!(registry.end_removal(ONE, "").unwrap().is_empty());
    assert_eq!(registry.end_removal(ONE, "one").unwrap(), [ONE]);
    assert_eq!(runtime.undo_removal("one").unwrap(), None, "ended, so Undo is over");
    assert_eq!(runtime.undo_removal("two").unwrap().as_deref(), Some(TWO), "the other Undo was cut short");
    assert!(runtime.is_loaded(TWO));
    // Still on the list until it is uninstalled, whoever asks.
    assert_eq!(registry.end_removal(TWO, "two").unwrap(), [ONE]);
    assert_eq!(runtime.finish_removals(0).unwrap(), [ONE]);
    assert!(runtime.store().get_instance(TWO).unwrap().is_some());
}
