//! Jobs the user starts, and the short-lived grant each one carries.
//!
//! A plugin has no standing right to read clips. When the user asks for a
//! folder action, the hub opens a job for one plugin and one list of clips.
//! While that job is open, and only through calls made for it, the plugin can
//! read those clips and hand back pieces of one document. Closing the job,
//! turning the plugin off or running out of time ends the grant.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::types::HostError;

/// Read the clips of a job the user started.
pub const CAP_JOB_READ: &str = "jobs.clips.read";
/// Hand a document to ClipCatcher during a job.
pub const CAP_JOB_DOCUMENT: &str = "jobs.document.write";
/// Offer an action on folders.
pub const CAP_FOLDER_ACTION: &str = "ui.folder.action";

/// Most document text one call may hand over.
pub const MAX_STEP_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;
/// Most document text one job may hand over.
pub const MAX_JOB_DOCUMENT_BYTES: usize = 96 * 1024 * 1024;

/// The part of the document a piece belongs to. ClipCatcher puts the parts in
/// this order, so a plugin can write the contents after it has read the clips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DocumentSection {
    Style,
    Cover,
    Contents,
    Body,
}

impl DocumentSection {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "style" => Some(Self::Style),
            "cover" => Some(Self::Cover),
            "contents" => Some(Self::Contents),
            "body" => Some(Self::Body),
            _ => None,
        }
    }
}

/// What the user allowed when they started a job.
#[derive(Debug, Clone)]
pub struct JobGrant {
    pub job_id: String,
    pub plugin_id: String,
    /// The folder action's command.
    pub command: String,
    pub clip_ids: HashSet<String>,
    pub valid_for: Duration,
}

/// The hub's side of a job.
pub trait JobHost: Send + Sync {
    /// The clip as JSON. The runtime has already checked it is in the grant.
    fn read_clip(&self, clip_id: &str, with_body: bool) -> Result<String, HostError>;
    /// Take one piece of the document.
    fn write_document(&self, section: DocumentSection, html: &str) -> Result<(), HostError>;
    fn report_progress(&self, done: u32, total: u32);
    fn is_cancelled(&self) -> bool;
}

#[derive(Default)]
struct Written {
    step: usize,
    job: usize,
    refused: Option<HostError>,
}

pub(crate) struct OpenJob {
    grant: JobGrant,
    host: Arc<dyn JobHost>,
    expires: Instant,
    closed: AtomicBool,
    written: Mutex<Written>,
}

impl OpenJob {
    pub(crate) fn command(&self) -> &str {
        &self.grant.command
    }

    pub(crate) fn check(&self) -> Result<(), HostError> {
        if self.closed.load(Ordering::SeqCst) || Instant::now() >= self.expires {
            return Err(HostError::PermissionDenied);
        }
        if self.host.is_cancelled() {
            return Err(HostError::Cancelled);
        }
        Ok(())
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    /// Count the piece, then hand it over.
    fn write(&self, section: DocumentSection, html: &str) -> Result<(), HostError> {
        {
            let mut written = lock(&self.written);
            let step = written.step.saturating_add(html.len());
            let job = written.job.saturating_add(html.len());
            if step > MAX_STEP_DOCUMENT_BYTES || job > MAX_JOB_DOCUMENT_BYTES {
                return Err(HostError::QuotaExceeded);
            }
            written.step = step;
            written.job = job;
        }
        self.host.write_document(section, html)
    }
}

/// One plugin call's view of its job.
#[derive(Clone)]
pub struct JobLink {
    job: Arc<OpenJob>,
    can_read: bool,
    can_write: bool,
}

impl JobLink {
    /// A link for one call. The per-call counters start again.
    pub(crate) fn new(job: Arc<OpenJob>, granted: &[String]) -> Self {
        let has = |cap: &str| granted.iter().any(|g| g == cap);
        {
            let mut written = lock(&job.written);
            written.step = 0;
            written.refused = None;
        }
        JobLink {
            can_read: has(CAP_JOB_READ),
            can_write: has(CAP_JOB_DOCUMENT),
            job,
        }
    }

    pub fn read_clip(&self, clip_id: &str, with_body: bool) -> Result<String, HostError> {
        self.job.check()?;
        if !self.can_read || !self.job.grant.clip_ids.contains(clip_id) {
            return Err(HostError::PermissionDenied);
        }
        self.job.host.read_clip(clip_id, with_body)
    }

    /// Take a piece of the document. The first refusal is remembered, so the
    /// call fails even if the plugin ignores the status it got back and a
    /// piece can never go missing without a word.
    pub fn write_document(&self, section: &str, html: &str) -> Result<(), HostError> {
        let result = self.try_write(section, html);
        if let Err(error) = &result {
            self.refuse(error.clone());
        }
        result
    }

    pub(crate) fn refuse(&self, error: HostError) {
        lock(&self.job.written).refused.get_or_insert(error);
    }

    fn try_write(&self, section: &str, html: &str) -> Result<(), HostError> {
        self.job.check()?;
        if !self.can_write {
            return Err(HostError::PermissionDenied);
        }
        let section = DocumentSection::parse(section).ok_or(HostError::InvalidTarget)?;
        self.job.write(section, html)
    }

    pub fn report_progress(&self, done: u32, total: u32) -> Result<(), HostError> {
        self.job.check()?;
        self.job.host.report_progress(done.min(total), total);
        Ok(())
    }

    pub(crate) fn refusal(&self) -> Option<HostError> {
        lock(&self.job.written).refused.clone()
    }
}

/// The jobs that are open now.
#[derive(Default)]
pub(crate) struct Jobs(Mutex<HashMap<String, Arc<OpenJob>>>);

impl Jobs {
    /// False when a job with this id is already open.
    pub(crate) fn open(&self, grant: JobGrant, host: Arc<dyn JobHost>) -> bool {
        let mut jobs = lock(&self.0);
        if jobs.contains_key(&grant.job_id) {
            return false;
        }
        jobs.insert(
            grant.job_id.clone(),
            Arc::new(OpenJob {
                expires: Instant::now() + grant.valid_for,
                grant,
                host,
                closed: AtomicBool::new(false),
                written: Mutex::default(),
            }),
        );
        true
    }

    pub(crate) fn get(&self, job_id: &str, plugin_id: &str) -> Result<Arc<OpenJob>, HostError> {
        lock(&self.0)
            .get(job_id)
            .filter(|job| job.grant.plugin_id == plugin_id)
            .cloned()
            .ok_or(HostError::PermissionDenied)
    }

    pub(crate) fn close(&self, job_id: &str) {
        if let Some(job) = lock(&self.0).remove(job_id) {
            job.close();
        }
    }

    pub(crate) fn close_all_of(&self, plugin_id: &str) {
        lock(&self.0).retain(|_, job| {
            let keep = job.grant.plugin_id != plugin_id;
            if !keep {
                job.close();
            }
            keep
        });
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
