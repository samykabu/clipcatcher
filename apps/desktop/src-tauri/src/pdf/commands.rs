//! What the Save as PDF commands of the window run.

use super::{PdfDocument, PdfJob, PdfJobs, PdfOrder, PdfPrepared, PdfPreview, PdfSource, PdfStarted, Reply};
use crate::services::ClipError;
use crate::{AppState, AppStateHandle};

/// Run `work` away from the window's thread.
async fn run<T: Send + 'static>(
    handle: &AppStateHandle, jobs: &PdfJobs, work: impl FnOnce(&AppState, &PdfJobs) -> Reply<T> + Send + 'static,
) -> Reply<T> {
    let (state, jobs) = (handle.clone_state().map_err(ClipError::other)?, jobs.clone());
    tauri::async_runtime::spawn_blocking(move || {
        state.require_current()?;
        work(&state, &jobs)
    }).await.map_err(ClipError::other)?
}

type Handle<'a> = &'a AppStateHandle;
type Jobs = crate::session::Current<PdfJobs>;

pub async fn pdf_prepare(handle: Handle<'_>, jobs: Jobs, source: PdfSource) -> Reply<PdfPrepared> {
    run(&handle, &jobs, move |state, jobs| jobs.prepare(state, &source)).await
}

pub async fn pdf_preview(handle: Handle<'_>, jobs: Jobs, document: PdfDocument, clip_id: String) -> Reply<PdfPreview> {
    run(&handle, &jobs, move |state, jobs| jobs.preview(state, &document, &clip_id)).await
}

pub async fn pdf_start(handle: Handle<'_>, jobs: Jobs, order: PdfOrder) -> Reply<PdfStarted> {
    run(&handle, &jobs, move |state, jobs| jobs.start(state, order)).await
}

pub async fn pdf_retry(handle: Handle<'_>, jobs: Jobs, job_id: String) -> Reply<PdfJob> {
    run(&handle, &jobs, move |state, jobs| jobs.retry(state, &job_id)).await
}

pub fn pdf_open(jobs: Jobs, job_id: String) -> Reply<()> {
    open::that_detached(jobs.saved_file(&job_id)?)
        .map_err(|_| ClipError::new("open_failed", "Windows has no program for PDF files."))
}

pub fn pdf_reveal(jobs: Jobs, job_id: String) -> Reply<()> {
    reveal(&jobs.saved_file(&job_id)?).map_err(|_| ClipError::new("open_failed", "The folder could not be opened."))
}

#[cfg(windows)]
fn reveal(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    // A Windows path can't contain a quote, so this can't end the argument early.
    std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn().map(|_| ())
}

#[cfg(not(windows))]
fn reveal(path: &std::path::Path) -> std::io::Result<()> {
    open::that_detached(path.parent().unwrap_or(path))
}
