//! Prints one cleaned document to a PDF with WebView2.
//!
//! This is a separate, invisible WebView2, not a Tauri window: it has no Tauri
//! IPC, no injected scripts and its own throwaway profile. Every request it
//! makes is answered here, from memory or from the picture folder of the job;
//! anything else gets an empty 403. Scripts, messages, downloads, new windows
//! and navigation are switched off as well, so one mistake is not enough.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// How long one document may take to print.
pub const PRINT_TIMEOUT: Duration = Duration::from_secs(300);

/// A cleaned document ready to print.
pub struct PrintJob<'a> {
    /// The complete HTML page.
    pub html: String,
    /// Holds the job's pictures as `0`, `1`, `2`, and so on.
    pub pictures: &'a Path,
    /// Where the unfinished PDF goes. Must not exist yet.
    pub output: &'a Path,
    /// A folder this print may fill with a browser profile and then delete.
    pub profile: &'a Path,
    pub cancel: &'a AtomicBool,
    pub timeout: Duration,
}

#[derive(Debug, thiserror::Error)]
pub enum PrintError {
    #[error("printing was cancelled")]
    Cancelled,
    #[error("printing took too long")]
    TimedOut,
    #[error("the print engine is not available: {0}")]
    Unavailable(String),
    #[error("the document could not be printed: {0}")]
    Failed(String),
}

#[cfg(not(windows))]
pub fn print(_job: PrintJob<'_>) -> Result<(), PrintError> {
    Err(PrintError::Unavailable("printing needs Windows".into()))
}

/// Delete a job's folder. Helper processes of the browser may hold a file for a
/// few seconds after printing, so this keeps trying. False when it gave up.
pub fn remove_folder(folder: &Path, patience: Duration) -> bool {
    let start = std::time::Instant::now();
    loop {
        if std::fs::remove_dir_all(folder).is_ok() || !folder.exists() {
            return true;
        }
        if start.elapsed() > patience {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(windows)]
pub use webview::print;

#[cfg(windows)]
mod webview;
