//! The end of the WebView2 browser behind the window.
//!
//! WebView2 stays about eleven seconds after its last window closed, and holds
//! its folder all that time. An app started meanwhile cannot make a window:
//! "the requested resource is in use" (0x800700AA).

use std::path::Path;
use std::time::{Duration, Instant};

/// For a browser the app could not end itself, such as after a crash. It then
/// leaves by itself after 11 to 12 seconds, but on a busy computer it was seen to
/// take more than 15 seconds, and once minutes. Nobody waits minutes for a window
/// without a word, so this is four times the usual time; then the app says why.
pub(crate) const LONGEST_WAIT: Duration = Duration::from_secs(45);

/// How long an error that is not "in use" may last before it is reported. A
/// file that is being removed answers "access denied" for a moment, so one such
/// answer says nothing yet. A file the app is not allowed to open says it every
/// time, and no wait changes that.
const NOT_IN_USE_WAIT: Duration = Duration::from_secs(3);

/// Whether the file could not be opened because another program has it open:
/// the one answer that means the browser is still there.
fn in_use(error: &std::io::Error) -> bool {
    // ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION.
    #[cfg(windows)]
    return matches!(error.raw_os_error(), Some(32 | 33));
    #[cfg(not(windows))]
    return matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::ResourceBusy);
}

/// Wait at the start until the browser of the last run let go of its folder.
/// `TimedOut` when it still holds it after `limit`. Any other error is what
/// kept the lock file from being opened for [`NOT_IN_USE_WAIT`]: the browser
/// is not the cause then, and the start says so (`startup::lock_file_reason`).
pub(crate) fn wait_until_free(local_data: &Path, limit: Duration) -> std::io::Result<()> {
    wait_for_lock(local_data, limit, NOT_IN_USE_WAIT)
}

fn wait_for_lock(local_data: &Path, limit: Duration, patience: Duration) -> std::io::Result<()> {
    // The browser holds this file open while it runs and removes it at the end.
    let lock = local_data.join("EBWebView").join("lockfile");
    let started = Instant::now();
    // Since when every answer was an error other than "in use".
    let mut refused = None;
    while started.elapsed() < limit {
        match std::fs::OpenOptions::new().write(true).open(&lock) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) if in_use(&error) => refused = None,
            Err(error) => {
                if refused.get_or_insert_with(Instant::now).elapsed() >= patience {
                    return Err(error);
                }
            }
            Ok(_) => return Ok(()),
        }
        std::thread::sleep(Duration::from_millis(100));
        #[cfg(windows)]
        answer_other_starts();
    }
    Err(std::io::ErrorKind::TimedOut.into())
}

/// Somebody who sees no window yet starts the app again. That start hands over to
/// this one and would hang while this thread sleeps. Only messages that another
/// program waits on are answered; everything in the queue stays for the event loop.
#[cfg(windows)]
fn answer_other_starts() {
    use windows::Win32::UI::WindowsAndMessaging::{PeekMessageW, MSG, PM_NOREMOVE, PM_QS_SENDMESSAGE};
    // SAFETY: `MSG` is only written to, and nothing is taken out of the queue.
    unsafe {
        let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
    }
}

#[cfg(windows)]
pub(crate) use process::{end, watch};

#[cfg(windows)]
mod process {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::sync::Mutex;
    use std::time::Duration;

    use tauri::Manager;
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{
        OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    };

    /// Time for the closed page to store what it kept.
    const GRACE: Duration = Duration::from_secs(1);

    /// The window's browser. Held open from the start, so its number can never
    /// come to mean another process.
    struct Browser(Mutex<Option<OwnedHandle>>);

    /// Remember the browser of the main window.
    pub(crate) fn watch(app: &tauri::App) {
        app.manage(Browser(Mutex::new(None)));
        let Some(window) = app.get_webview_window("main") else { return };
        let app = app.handle().clone();
        let _ = window.with_webview(move |view| {
            let mut id = 0;
            // SAFETY: the controller is alive in this callback, and OwnedHandle
            // takes the only copy of the new process handle.
            let process = unsafe {
                view.controller().CoreWebView2()
                    .and_then(|view| view.BrowserProcessId(&mut id))
                    .and_then(|()| OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, id))
                    .map(|handle| OwnedHandle::from_raw_handle(handle.0))
            };
            if let (Ok(process), Ok(mut kept)) = (process, app.state::<Browser>().0.lock()) {
                *kept = Some(process);
            }
        });
    }

    /// End the browser after its window closed, so the app can start again at once.
    pub(crate) fn end(app: &tauri::AppHandle) {
        let Some(browser) = app.try_state::<Browser>() else { return };
        let process = browser.0.lock().ok().and_then(|mut kept| kept.take());
        if let Some(process) = process {
            stop(&process, GRACE);
        }
    }

    pub(super) fn stop(process: &OwnedHandle, grace: Duration) {
        let handle = HANDLE(process.as_raw_handle());
        // SAFETY: the handle stays open for the whole call.
        unsafe {
            if WaitForSingleObject(handle, grace.as_millis() as u32) != WAIT_OBJECT_0 {
                let _ = TerminateProcess(handle, 0);
                WaitForSingleObject(handle, 2000);
            }
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_browser_that_stays_is_ended_after_the_grace() {
        use std::os::windows::io::OwnedHandle;
        // Runs for a minute unless something ends it.
        let mut child = std::process::Command::new(r"C:\Windows\System32\ping.exe")
            .args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let handle: OwnedHandle = std::os::windows::io::AsHandle::as_handle(&child).try_clone_to_owned().unwrap();
        let started = Instant::now();
        process::stop(&handle, Duration::from_millis(200));
        assert!((Duration::from_millis(200)..Duration::from_secs(20)).contains(&started.elapsed()));
        assert!(child.try_wait().unwrap().is_some());
    }

    #[test]
    fn a_start_waits_until_the_last_browser_let_go_of_its_folder() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("EBWebView").join("lockfile");
        let started = Instant::now();
        wait_until_free(dir.path(), Duration::from_secs(30)).unwrap();
        std::fs::create_dir(lock.parent().unwrap()).unwrap();
        std::fs::write(&lock, "").unwrap();
        wait_until_free(dir.path(), Duration::from_secs(30)).unwrap();
        assert!(started.elapsed() < Duration::from_secs(10), "a free folder is not waited for");

        let held = std::fs::OpenOptions::new().write(true).share_mode(1).open(&lock).unwrap();
        let started = Instant::now();
        assert_eq!(wait_until_free(dir.path(), Duration::from_millis(300)).unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() >= Duration::from_millis(300), "the limit ends the wait");
        let browser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        let started = Instant::now();
        wait_until_free(dir.path(), Duration::from_secs(30)).unwrap();
        assert!((Duration::from_millis(200)..Duration::from_secs(20)).contains(&started.elapsed()));
        browser.join().unwrap();
    }

    /// A lock file that cannot be opened for another reason than a browser
    /// that holds it is not waited for like one, and is reported as itself.
    #[test]
    fn a_lock_file_that_may_not_be_opened_is_not_a_browser_that_stays() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("EBWebView").join("lockfile");
        // A folder in the file's place: Windows answers "access denied" (5) for
        // as long as it is there, as it does for a file this account may not open.
        std::fs::create_dir_all(&lock).unwrap();
        let started = Instant::now();
        let error = wait_for_lock(dir.path(), Duration::from_secs(30), Duration::from_millis(300)).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(5), "{error}");
        assert!(!in_use(&error) && error.kind() != std::io::ErrorKind::TimedOut);
        assert!((Duration::from_millis(300)..Duration::from_secs(10)).contains(&started.elapsed()), "{:?}", started.elapsed());
        // The real wait is short too: far from the 45 s for a browser.
        assert!(NOT_IN_USE_WAIT * 5 <= LONGEST_WAIT);

        // The message names the file and the number, and does not say to wait.
        let reason = crate::startup::lock_file_reason(&error);
        assert_eq!(reason.to_string(), "browser lock file (0x00000005)");
        let timed_out: std::io::Error = std::io::ErrorKind::TimedOut.into();
        assert_eq!(crate::startup::lock_file_reason(&timed_out), crate::startup::BROWSER);

        // A browser that holds the file is still waited for, also right after
        // another answer, and still ends in "timed out".
        std::fs::remove_dir(&lock).unwrap();
        std::fs::write(&lock, "").unwrap();
        let held = std::fs::OpenOptions::new().write(true).share_mode(1).open(&lock).unwrap();
        let sharing = std::fs::OpenOptions::new().write(true).open(&lock).unwrap_err();
        assert!(in_use(&sharing), "{sharing}");
        let error = wait_for_lock(dir.path(), Duration::from_millis(600), Duration::from_millis(100)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        drop(held);
    }
}
/// Clear leftover local dump files before starting the next WebView. Refuse
/// junctions and symlinks anywhere below the application's profile.
#[cfg(windows)]
pub(crate) fn clear_reports(local_data: &Path) {
    use std::os::windows::fs::MetadataExt;
    let mut path = local_data.to_owned();
    for child in ["EBWebView", "Crashpad", "reports"] {
        path.push(child);
        let Ok(meta) = path.symlink_metadata() else { return };
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 { return; }
    }
    let Ok(entries) = std::fs::read_dir(&path) else { return };
    for entry in entries.flatten() {
        let dump = entry.path();
        if dump.extension().is_some_and(|e| e.eq_ignore_ascii_case("dmp"))
            && entry.file_type().is_ok_and(|kind| kind.is_file()) {
            let _ = std::fs::remove_file(dump);
        }
    }
}

#[cfg(all(windows, test))]
#[test]
fn clears_only_webview_dumps() {
    let dir = tempfile::tempdir().unwrap();
    let reports = dir.path().join("EBWebView/Crashpad/reports");
    std::fs::create_dir_all(&reports).unwrap();
    std::fs::write(reports.join("dump.dmp"), b"test").unwrap();
    std::fs::write(reports.join("notes.txt"), b"keep").unwrap();
    clear_reports(dir.path());
    assert!(!reports.join("dump.dmp").exists());
    assert!(reports.join("notes.txt").exists());
}

// Supply the returned environment to WebviewWindowBuilder::with_environment.
#[cfg(windows)]
use webview2_com::{
    CoreWebView2EnvironmentOptions, CreateCoreWebView2EnvironmentCompletedHandler,
    Microsoft::Web::WebView2::Win32::*,
};
#[cfg(windows)]
use windows::core::{HSTRING, PCWSTR};

#[cfg(windows)]
pub(crate) fn environment(folder: &HSTRING) -> Result<ICoreWebView2Environment, Box<dyn std::error::Error>> {
    unsafe { windows::Win32::System::Com::CoInitializeEx(None,windows::Win32::System::Com::COINIT_APARTMENTTHREADED).ok()?; }
    let options = CoreWebView2EnvironmentOptions::default();
    let (tx, rx) = std::sync::mpsc::channel();
    unsafe {
        options.set_is_custom_crash_reporting_enabled(true);
        assert!(options.is_custom_crash_reporting_enabled());
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            folder,
            &ICoreWebView2EnvironmentOptions::from(options),
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |status, env| {
                let _ = tx.send(status.map(|_| env));
                Ok(())
            })),
        )?;
    }
    Ok(webview2_com::wait_with_pump(rx)??.ok_or("Missing environment")?)
}
