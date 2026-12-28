//! What is said when the app cannot start: a reason for the log, and a message for the user.

use std::error::Error;
use std::fmt;

/// Why the app could not start. Made of fixed words and an error number only, so it never holds a
/// path, a clip or a credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Reason {
    step: &'static str,
    code: Option<u32>,
}

/// The browser behind the last window did not end in time.
pub(crate) const BROWSER: Reason = Reason { step: "browser of the last run still open", code: None };
/// `ERROR_BUSY` as WebView2 reports it: its folder is still in use.
const IN_USE: u32 = 0x8007_00AA;
/// The step of a lock file that could not be opened though no browser held it.
const LOCK_FILE: &str = "browser lock file";

/// Why a start failed over `browser::wait_until_free`: the browser was simply
/// still there (`TimedOut`), or the lock file could not be opened for another
/// reason, which is then told as itself.
pub(crate) fn lock_file_reason(error: &std::io::Error) -> Reason {
    if error.kind() == std::io::ErrorKind::TimedOut {
        return BROWSER;
    }
    Reason::new(LOCK_FILE, error)
}

impl Reason {
    pub(crate) fn new(step: &'static str, error: &(dyn Error + 'static)) -> Self {
        let (mut next, mut code) = (Some(error), None);
        while let (Some(error), None) = (next, code) {
            code = number(error);
            next = error.source();
        }
        Self { step, code }
    }
    fn text(&self) -> String {
        if self.step == LOCK_FILE {
            // The data folder keeps the old product name, ClipperFeed, on purpose.
            return format!("ClipCatcher could not start: Windows did not let it open a file in its own data folder.\n\n\
                Waiting does not change this. Check that your account may change the ClipperFeed folder \
                in your local app data, or ask whoever manages this computer.\n\nThe problem was here: {self}");
        }
        if *self == BROWSER || self.code == Some(IN_USE) {
            return "ClipCatcher is still closing from the last time, so it could not start.\n\n\
                Wait a minute, then start it again. If this message comes back, restart your computer.".into();
        }
        format!("ClipCatcher could not start.\n\n\
            Start it again. If this message comes back, restart your computer.\n\nThe problem was here: {self}")
    }
}
impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.step)?;
        self.code.map_or(Ok(()), |code| write!(f, " (0x{code:08X})"))
    }
}

fn number(error: &(dyn Error + 'static)) -> Option<u32> {
    #[cfg(windows)]
    if let Some(error) = error.downcast_ref::<windows::core::Error>() {
        return Some(error.code().0 as u32);
    }
    error.downcast_ref::<std::io::Error>()?.raw_os_error().map(|code| code as u32)
}

/// Writes the reason to the log and tells the user. A separate copy of the app (tests, the probe)
/// only writes down that it would have, so no window ever waits for a click there.
pub(crate) fn failed(reason: Reason, separate: bool) {
    eprintln!("Start failed: {reason}");
    if separate || cfg!(test) {
        eprintln!("Start message not shown in a separate copy");
        return;
    }
    #[cfg(windows)]
    message::show(&reason.text());
    #[cfg(not(windows))]
    eprintln!("{}", reason.text());
}

/// Another start while the message is open brings it to the front.
pub(crate) fn raise() {
    #[cfg(windows)]
    message::raise();
}

#[cfg(windows)]
mod message {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, MessageBoxW, SetForegroundWindow, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND,
    };

    const TITLE: PCWSTR = w!("ClipCatcher could not start");

    pub(super) fn show(text: &str) {
        // SAFETY: both texts end in a zero and live until the message is closed.
        unsafe { MessageBoxW(None, &HSTRING::from(text), TITLE, MB_OK | MB_ICONWARNING | MB_SETFOREGROUND) };
    }
    pub(super) fn raise() {
        // SAFETY: only looks for a dialog with this title and asks for the front.
        unsafe {
            if let Ok(window) = FindWindowW(w!("#32770"), TITLE) {
                let _ = SetForegroundWindow(window);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_has_the_step_and_the_number_but_not_the_words_of_the_error() {
        let secret = r"C:\Users\someone\My clips";
        let told: Box<dyn Error> = format!("mkdir {secret}: denied").into();
        assert_eq!(Reason::new("app folder", told.as_ref()).to_string(), "app folder");

        let error = std::io::Error::from_raw_os_error(5);
        let reason = Reason::new("app folder", &error);
        assert_eq!(reason.to_string(), "app folder (0x00000005)");
        assert!(reason.text().contains("app folder (0x00000005)"));
        failed(reason, false); // Opens nothing in a test.
    }

    #[test]
    fn a_lock_file_error_is_told_as_itself_and_not_as_a_browser_that_stays() {
        let denied = std::io::Error::from_raw_os_error(5);
        let told = lock_file_reason(&denied);
        assert_eq!(told.to_string(), "browser lock file (0x00000005)");
        assert!(told.text().contains("browser lock file (0x00000005)"));
        assert!(!told.text().contains("still closing") && !told.text().contains("Wait a minute"));
        assert!(told.text().contains("Waiting does not change this"));
        // A browser that really stayed, and every other step, keep their own words.
        let timed_out: std::io::Error = std::io::ErrorKind::TimedOut.into();
        assert_eq!(lock_file_reason(&timed_out), BROWSER);
        assert!(lock_file_reason(&timed_out).text().contains("Wait a minute"));
        // The start hands the error of the wait to this, and to nothing else.
        let start = include_str!("lib.rs");
        assert!(start.contains("browser_stays.set(startup::lock_file_reason(error))"));
        assert!(!start.contains("browser_stays.set(startup::BROWSER)"));
    }

    #[cfg(windows)]
    #[test]
    fn a_browser_folder_in_use_reads_like_a_browser_that_stays() {
        let error = windows::core::Error::from_hresult(windows::core::HRESULT(IN_USE as i32));
        let reason = Reason::new("window", &error);
        assert_eq!(reason.to_string(), "window (0x800700AA)");
        assert_eq!(reason.text(), BROWSER.text());
        assert!(BROWSER.text().contains("Wait a minute"));
    }
}
