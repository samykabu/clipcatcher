//! The progress of a job that converts the vault (encrypt, decrypt, re-encrypt, export) on the
//! Windows taskbar button of the main window: filling while it runs, the paused colour while it is
//! paused, the error colour while something stopped it, and nothing once it is over or the vault
//! is locked. It follows the same `job-changed` event the window gets, so the work itself knows
//! nothing of it; what is stored for the job is read at the start and whenever the session changes,
//! which covers a restart with a paused or unfinished job.
use crate::catalog::Catalog;
use serde_json::Value;
use std::sync::Mutex;
use tauri::{
    window::{ProgressBarState, ProgressBarStatus},
    Listener, Manager,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Bar {
    /// No job, a finished one, or a locked vault.
    Clear,
    Running(u64),
    Paused(u64),
    /// Stopped by something in the way; it stays until the job is resumed or ends.
    Stopped(u64),
}

/// What the taskbar shows for a job as `job-changed` carries it. `None`: a job of another kind
/// (a PDF, a feed check, a plugin), which leaves the taskbar as it is.
pub(crate) fn bar(job: &Value, locked: bool) -> Option<Bar> {
    if !matches!(job["kind"].as_str(), Some("encrypt" | "decrypt" | "rekey" | "export_plain")) {
        return None;
    }
    if locked {
        return Some(Bar::Clear);
    }
    let total = job["total"].as_u64().unwrap_or(0);
    let done = job["done"].as_u64().unwrap_or(0).min(total);
    let percent = if total == 0 { 0 } else { done * 100 / total };
    Some(match job["phase"].as_str() {
        Some("running" | "checking") => Bar::Running(percent),
        Some("paused") if !job["error"].is_null() => Bar::Stopped(percent),
        Some("paused") => Bar::Paused(percent),
        _ => Bar::Clear,
    })
}

fn state(bar: Bar) -> ProgressBarState {
    let (status, progress) = match bar {
        Bar::Clear => (ProgressBarStatus::None, None),
        Bar::Running(p) => (ProgressBarStatus::Normal, Some(p)),
        // Windows draws nothing for a paused or stopped bar at 0: one step is always shown.
        Bar::Paused(p) => (ProgressBarStatus::Paused, Some(p.max(1))),
        Bar::Stopped(p) => (ProgressBarStatus::Error, Some(p.max(1))),
    };
    ProgressBarState { status: Some(status), progress }
}

static SHOWN: Mutex<Bar> = Mutex::new(Bar::Clear);

fn apply(app: &tauri::AppHandle, bar: Bar) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_progress_bar(state(bar));
    }
}
fn show(app: &tauri::AppHandle, bar: Bar) {
    *SHOWN.lock().unwrap_or_else(|e| e.into_inner()) = bar;
    apply(app, bar);
}
/// What is stored for the job of the open vault. Nothing for a locked vault.
fn refresh(app: &tauri::AppHandle) {
    let c = app.state::<Catalog>();
    show(app, crate::migration::current(&c).and_then(|job| bar(&job, c.locked())).unwrap_or(Bar::Clear));
}
/// The window came back (from the tray, or to the front): Windows made a new taskbar button, which
/// knows nothing of the progress. Said again now, and once more when the button is surely there.
pub(crate) fn again(app: &tauri::AppHandle) {
    let shown = || *SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    if shown() == Bar::Clear {
        return;
    }
    apply(app, shown());
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        apply(&app, shown());
    });
}
/// Called once, when the main window exists.
pub(crate) fn watch(app: &tauri::AppHandle) {
    let handle = app.clone();
    app.listen_any("job-changed", move |event| {
        let Ok(payload) = serde_json::from_str::<Value>(event.payload()) else { return };
        if let Some(bar) = bar(&payload["job"], handle.state::<Catalog>().locked()) {
            show(&handle, bar);
        }
    });
    let handle = app.clone();
    // Locked, unlocked, another vault: on a thread of its own, because the one that tells the
    // session may hold the catalog.
    app.listen_any("session-changed", move |_| {
        let handle = handle.clone();
        std::thread::spawn(move || refresh(&handle));
    });
    refresh(app);
}

#[test]
fn the_taskbar_follows_the_job() {
    use serde_json::json;
    let job = |kind: &str, phase: &str, done: u64, total: u64| json!({"kind":kind,"phase":phase,"done":done,"total":total,"error":null});
    for kind in ["encrypt", "decrypt", "rekey", "export_plain"] {
        assert_eq!(bar(&job(kind, "running", 0, 5000), false), Some(Bar::Running(0)));
        assert_eq!(bar(&job(kind, "running", 1250, 5000), false), Some(Bar::Running(25)));
        assert_eq!(bar(&job(kind, "checking", 0, 0), false), Some(Bar::Running(0)));
        assert_eq!(bar(&job(kind, "paused", 2500, 5000), false), Some(Bar::Paused(50)));
        assert_eq!(bar(&job(kind, "done", 5000, 5000), false), Some(Bar::Clear));
        // More done than there is (a count that moved): never over 100.
        assert_eq!(bar(&job(kind, "running", 7, 5), false), Some(Bar::Running(100)));
        // A locked vault shows nothing, also when the job says "paused" after the lock.
        assert_eq!(bar(&job(kind, "paused", 2500, 5000), true), Some(Bar::Clear));
    }
    // Stopped by something in the way: the error colour, until it is resumed.
    let mut stopped = job("encrypt", "paused", 10, 40);
    stopped["error"] = json!({"code":"vault_busy"});
    assert_eq!(bar(&stopped, false), Some(Bar::Stopped(25)));
    // Jobs of other kinds leave the taskbar alone.
    for other in [json!({"kind":"pdf","phase":"running"}), json!({"kind":"feeds"}), json!(null), json!({})] {
        assert_eq!(bar(&other, false), None);
    }
    // What Windows is told.
    let told = |b| { let s = state(b); (format!("{:?}", s.status.unwrap()), s.progress) };
    assert_eq!(told(Bar::Clear), ("None".into(), None));
    assert_eq!(told(Bar::Running(25)), ("Normal".into(), Some(25)));
    assert_eq!(told(Bar::Paused(0)), ("Paused".into(), Some(1)));
    assert_eq!(told(Bar::Stopped(40)), ("Error".into(), Some(40)));
}
