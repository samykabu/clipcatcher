//! The app updates itself.
//!
//! It asks one fixed address on GitHub which version is published (shortly after the start and
//! about once a day while it runs, or when the person presses "Check now"), tells the window when
//! a newer one is there, and downloads the setup file only after the person said "Update now".
//! The file is installed only when it carries the signature of the release key, made for exactly
//! the version that was announced. Installing closes the app the same way Quit does, so nothing
//! unsaved is lost, and the setup file starts the app again.
//!
//! The official `tauri-plugin-updater` does the parts that must not be home-made: choosing the
//! entry for this PC, comparing versions, checking the signature and the signed version, and
//! starting the setup file. Around it this file adds what the plugin leaves open:
//!
//! * `latest.json` is read here, with a size limit, and handed to the plugin
//!   (`Updater::restore_update`). The plugin's own `check` reads an answer of any size.
//! * Every request, the plugin's download included, follows [`rules`]: https only, no proxy, no
//!   referrer, time limits, and redirects only inside GitHub ([`Source::hop`]).
//! * The setup file may only come from the releases of the one repository
//!   ([`Source::download`]) and may not be larger than [`PACKAGE_LIMIT`].
//!
//! The plugin's commands for the window are not allowed in `capabilities/`: the window can only
//! ask through the commands at the end of this file.
//!
//! Nothing about the person, the PC or a vault is sent: the requests carry no cookie, no
//! identifier and not even the version in use. GitHub sees the IP address, as any site does.
use crate::{catalog::Catalog, flush, services::ClipError};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio_util::sync::CancellationToken;
use url::Url;

type Result<T> = std::result::Result<T, ClipError>;

/// The one address the app asks. `tauri.conf.json` holds it for the plugin; a test keeps both the
/// same. The release published by hand in that public repository is what people get.
pub(crate) const ENDPOINT: &str = "https://github.com/samykabu/clipcatcher/releases/latest/download/latest.json";
/// Setup files are only taken from the releases of that repository.
const RELEASES: &str = "/samykabu/clipcatcher/releases/download/";
/// What `plugins.updater.pubkey` in `tauri.conf.json` holds until the release key exists. A build
/// with it never asks GitHub and says that it cannot update itself.
pub(crate) const NO_KEY: &str = "UPDATE-PUBLIC-KEY-NOT-SET";
/// What the requests call themselves. No version and nothing of the PC.
const AGENT: &str = "ClipCatcher updater";

/// `latest.json` is a few lines. More than this is not read.
const MANIFEST_LIMIT: u64 = 256 * 1024;
/// The setup file is kept in memory until it is checked. More than this is not downloaded.
#[cfg(not(test))]
const PACKAGE_LIMIT: u64 = 300 * 1024 * 1024;
#[cfg(test)]
const PACKAGE_LIMIT: u64 = 64 * 1024;
/// Release notes shown from `latest.json`: plain text, cut here.
const NOTES_LIMIT: usize = 6000;
/// Redirects followed at most. GitHub needs two for a release file.
const HOPS: usize = 5;
#[cfg(not(test))]
const CONNECT: Duration = Duration::from_secs(15);
// Longer than Windows takes to say that nobody listens on a port of this PC (about two seconds).
#[cfg(test)]
const CONNECT: Duration = Duration::from_secs(6);
/// A server that sends nothing for this long is given up.
#[cfg(not(test))]
const STALL: Duration = Duration::from_secs(30);
#[cfg(test)]
// Allow the loopback server to be scheduled under load. The stall test withholds data for at least four seconds.
const STALL: Duration = Duration::from_secs(2);
/// The whole question "what is published" may take this long.
#[cfg(not(test))]
const ASK: Duration = Duration::from_secs(40);
#[cfg(test)]
const ASK: Duration = Duration::from_secs(8);
/// The first check after the start, when the window is up and nothing else competes.
const FIRST: Duration = Duration::from_secs(45);
/// While the app runs.
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// The row in `app.db` that names the version an update was started for.
const STARTED: &str = "update_started";

/// Where updates come from and whose signature they must carry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Source {
    endpoint: Url,
    pubkey: String,
    /// A test server on this PC stands in for GitHub. Never in a release build: see [`Source::of`].
    local: bool,
}

impl Source {
    /// The source this build updates from, or none while the release key is not set.
    ///
    /// A debug build made with both `CLIPPERFEED_UPDATE_TEST_ENDPOINT` (an address on 127.0.0.1)
    /// and `CLIPPERFEED_UPDATE_TEST_PUBKEY` uses those instead, for the end-to-end test in Windows
    /// Sandbox. A release build does not contain this branch, so nothing can point a shipped app
    /// at another address or key.
    pub(crate) fn of(config: &tauri::Config) -> Option<Self> {
        #[cfg(debug_assertions)]
        if let (Some(endpoint), Some(pubkey)) = (option_env!("CLIPPERFEED_UPDATE_TEST_ENDPOINT"), option_env!("CLIPPERFEED_UPDATE_TEST_PUBKEY")) {
            return Self::local(endpoint, pubkey);
        }
        let updater = config.plugins.0.get("updater")?;
        let pubkey = updater["pubkey"].as_str()?;
        let endpoint = Url::parse(updater["endpoints"][0].as_str()?).ok()?;
        let source = Self { endpoint, pubkey: pubkey.into(), local: false };
        // The configuration cannot name another address than the one this file knows.
        (pubkey != NO_KEY && !pubkey.trim().is_empty() && source.endpoint.as_str() == ENDPOINT && source.hop(&source.endpoint)).then_some(source)
    }
    /// A test server. Only `http://127.0.0.1:<port>/...` is taken.
    #[cfg(debug_assertions)]
    pub(crate) fn local(endpoint: &str, pubkey: &str) -> Option<Self> {
        let endpoint = Url::parse(endpoint).ok()?;
        (endpoint.scheme() == "http" && endpoint.host_str() == Some("127.0.0.1") && !pubkey.is_empty())
            .then(|| Self { endpoint, pubkey: pubkey.into(), local: true })
    }
    fn same_site(&self, url: &Url) -> bool {
        url.scheme() == self.endpoint.scheme()
            && url.host_str() == self.endpoint.host_str()
            && url.port_or_known_default() == self.endpoint.port_or_known_default()
    }
    /// A request, or a redirect of one, may go here: https on GitHub's own hosts and nowhere else.
    /// GitHub answers a release address with a redirect to `*.githubusercontent.com`.
    pub(crate) fn hop(&self, url: &Url) -> bool {
        if self.local {
            return self.same_site(url);
        }
        url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && url.username().is_empty()
            && url.password().is_none()
            && url.host_str().is_some_and(|host| host == "github.com" || host.ends_with(".githubusercontent.com"))
    }
    /// `latest.json` may name this as the setup file: a release file of the one repository.
    pub(crate) fn download(&self, url: &Url) -> bool {
        if self.local {
            return self.same_site(url);
        }
        self.hop(url) && url.host_str() == Some("github.com") && url.path().starts_with(RELEASES) && url.query().is_none()
    }
}

/// The plugin, with the key of the source when a test server stands in.
pub(crate) fn plugin<R: tauri::Runtime>(source: Option<&Source>) -> tauri::plugin::TauriPlugin<R, tauri_plugin_updater::Config> {
    let mut builder = tauri_plugin_updater::Builder::new();
    if let Some(source) = source {
        builder = builder.pubkey(source.pubkey.clone());
    }
    builder.build()
}

/// The rules of every request to the source, the plugin's download included.
fn rules(source: &Source, builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    let site = source.clone();
    builder
        .user_agent(AGENT)
        .https_only(!source.local)
        // As everywhere in the app: a proxy named in the environment is not used.
        .no_proxy()
        .referer(false)
        .connect_timeout(CONNECT)
        .read_timeout(STALL)
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() > HOPS {
                attempt.error("too many redirects")
            } else if !site.hop(attempt.url()) {
                attempt.error("redirect to another site")
            } else {
                attempt.follow()
            }
        }))
}

/// Why a check or a download did not work. Fixed words only: no address, no path, no server text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trouble {
    Offline,
    Slow,
    Server,
    NoRelease,
    Broken,
    TooLarge,
    Signature,
    Cancelled,
    NotSetUp,
    Separate,
    Unfinished,
}

impl Trouble {
    fn code(self) -> &'static str {
        match self {
            Self::Offline | Self::Server | Self::NoRelease => "offline",
            Self::Slow => "timeout",
            Self::Cancelled => "cancelled",
            Self::NotSetUp | Self::Separate => "unsupported",
            Self::Broken | Self::TooLarge | Self::Signature | Self::Unfinished => "update_rejected",
        }
    }
    fn message(self) -> &'static str {
        match self {
            Self::Offline => "GitHub could not be reached. Check your internet connection, then try again.",
            Self::Slow => "GitHub took too long to answer. Try again later.",
            Self::Server => "GitHub answered with an error. Try again later.",
            Self::NoRelease => "No published version was found on GitHub. Try again later.",
            Self::Broken => "The update information from GitHub could not be used. Nothing was changed.",
            Self::TooLarge => "The update is larger than this app accepts, so it was not downloaded.",
            Self::Signature => "The downloaded file did not pass the signature check, so it was not installed.",
            Self::Cancelled => "The download was cancelled.",
            Self::NotSetUp => "This build cannot update itself. Get new versions from the release page.",
            Self::Separate => "A separate copy does not update the app. Update from the app you start normally.",
            Self::Unfinished => "The last update did not finish. The version you have still works. You can try again.",
        }
    }
    fn error(self) -> ClipError {
        ClipError::new(self.code(), self.message())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    /// Nothing is known yet, or the last check did not get an answer.
    #[default]
    Idle,
    Checking,
    /// The published version is not newer.
    Current,
    Available,
    Downloading,
    /// Downloaded and checked. "Restart to update".
    Ready,
    /// The app is closing to install.
    Installing,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Checking => "checking",
            Self::Current => "current",
            Self::Available => "available",
            Self::Downloading => "downloading",
            Self::Ready => "ready",
            Self::Installing => "installing",
        }
    }
}

/// A newer version that GitHub announced.
#[derive(Clone)]
struct Found {
    update: Update,
    version: String,
    notes: String,
}

#[derive(Default)]
struct Inner {
    phase: Phase,
    found: Option<Found>,
    problem: Option<Trouble>,
    /// Unix seconds of the last check that got an answer.
    checked_at: Option<i64>,
    /// The version the person said "Later" to, in this run.
    later: Option<String>,
    received: u64,
    total: Option<u64>,
    /// Names the download that runs: a cancelled one finds another number and changes nothing.
    round: u64,
    cancel: Option<CancellationToken>,
    package: Option<Arc<Vec<u8>>>,
    /// Set when the app closes to install: the last step of the exit starts the setup file.
    leaving: Option<(Update, Arc<Vec<u8>>)>,
}

/// What the app knows about updates. One per app.
pub(crate) struct Updates {
    source: Option<Source>,
    /// A copy started with `CLIPPERFEED_PROFILE_DIR`: it never checks by itself and never installs.
    separate: bool,
    inner: Mutex<Inner>,
}

impl Updates {
    pub(crate) fn new(source: Option<Source>, separate: bool) -> Self {
        Self { source, separate, inner: Default::default() }
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|lost| lost.into_inner())
    }
    /// What the window is told. Never the address or the signature.
    fn view(&self) -> Value {
        let inner = self.lock();
        let found = inner.found.as_ref();
        json!({
            "phase": inner.phase.name(),
            "current": crate::whats_new::CURRENT,
            "version": found.map(|f| f.version.as_str()),
            "notes": found.map(|f| f.notes.as_str()),
            "received": inner.received,
            "total": inner.total,
            "problem": inner.problem.map(|t| json!({"code": t.code(), "message": t.message()})),
            "checkedAt": inner.checked_at,
            "later": found.is_some_and(|f| inner.later.as_deref() == Some(f.version.as_str())),
            "mode": if self.source.is_none() { "unavailable" } else if self.separate { "separate" } else { "on" },
        })
    }
}

fn tell<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Value {
    let view = app.state::<Updates>().view();
    let _ = app.emit("update-changed", &view);
    view
}

/// Release notes as plain text: no control characters, and not endless.
fn tidy(notes: Option<&str>) -> String {
    let text: String = notes
        .unwrap_or("")
        .chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .take(NOTES_LIMIT)
        .collect();
    text.trim().into()
}

fn net(error: reqwest::Error) -> Trouble {
    if error.is_connect() {
        // No connection at all, refused or never answered: there is no way to GitHub.
        Trouble::Offline
    } else if error.is_timeout() {
        Trouble::Slow
    } else if error.is_redirect() {
        // Too many hops, or a hop to another site: the answer is not GitHub's.
        Trouble::Broken
    } else {
        Trouble::Offline
    }
}

/// The plugin's words, as ours. A file that is not what was signed never counts as "offline".
fn plugin_trouble(error: tauri_plugin_updater::Error) -> Trouble {
    use tauri_plugin_updater::Error;
    match error {
        Error::Reqwest(error) => net(error),
        Error::Network(_) => Trouble::Server,
        Error::Minisign(_)
        | Error::Base64(_)
        | Error::SignatureUtf8(_)
        | Error::SignedVersionMismatch { .. }
        | Error::MissingSignedVersion => Trouble::Signature,
        _ => Trouble::Broken,
    }
}

/// Reads `latest.json`, and not more of it than [`MANIFEST_LIMIT`].
async fn manifest(source: &Source) -> std::result::Result<Value, Trouble> {
    // reqwest is built without a crypto provider of its own, as in the plugin.
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // The provider the plugin installs for its own requests.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    let client = rules(source, reqwest::ClientBuilder::new()).timeout(ASK).build().map_err(|_| Trouble::Offline)?;
    let mut response = client
        .get(source.endpoint.clone())
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(net)?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(Trouble::NoRelease);
    }
    if status != reqwest::StatusCode::OK {
        return Err(Trouble::Server);
    }
    if response.content_length().is_some_and(|length| length > MANIFEST_LIMIT) {
        return Err(Trouble::TooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(net)? {
        if (body.len() + chunk.len()) as u64 > MANIFEST_LIMIT {
            return Err(Trouble::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| Trouble::Broken)
}

/// Asks the source and lets the plugin decide: a newer version for this PC, or none.
async fn look<R: tauri::Runtime>(app: &tauri::AppHandle<R>, source: &Source) -> std::result::Result<Option<Found>, Trouble> {
    let announced = manifest(source).await?;
    let site = source.clone();
    let updater = app
        .updater_builder()
        .endpoints(vec![source.endpoint.clone()])
        .map_err(|_| Trouble::NotSetUp)?
        .configure_client(move |builder| rules(&site, builder))
        .build()
        .map_err(|_| Trouble::NotSetUp)?;
    // `restore_update` takes the entry for this PC, refuses a version that is not newer, and
    // makes the signature name the announced version: an older release under a new number fails.
    let Some(update) = updater.restore_update(announced).map_err(|_| Trouble::Broken)? else {
        return Ok(None);
    };
    if !source.download(&update.download_url) {
        return Err(Trouble::Broken);
    }
    Ok(Some(Found { version: update.version.clone(), notes: tidy(update.body.as_deref()), update }))
}

/// One check. `by_hand`: the person pressed "Check now" and gets an answer whatever happens. A
/// check the app makes by itself says nothing when GitHub cannot be reached.
pub(crate) async fn check<R: tauri::Runtime>(app: &tauri::AppHandle<R>, by_hand: bool) -> Value {
    let updates = app.state::<Updates>();
    let Some(source) = updates.source.clone() else {
        if by_hand {
            updates.lock().problem = Some(Trouble::NotSetUp);
        }
        return tell(app);
    };
    {
        let mut inner = updates.lock();
        // A download, or a setup file that is ready, is not thrown away by a check.
        if !matches!(inner.phase, Phase::Idle | Phase::Current | Phase::Available) {
            drop(inner);
            return updates.view();
        }
        inner.phase = Phase::Checking;
        if by_hand {
            inner.problem = None;
        }
    }
    tell(app);
    let answer = look(app, &source).await;
    {
        let mut inner = updates.lock();
        if inner.phase != Phase::Checking {
            drop(inner);
            return updates.view();
        }
        match answer {
            Ok(found) => {
                inner.checked_at = Some(chrono::Utc::now().timestamp());
                inner.problem = None;
                inner.phase = if found.is_some() { Phase::Available } else { Phase::Current };
                if found.as_ref().map(|f| &f.version) != inner.later.as_ref() {
                    inner.later = None;
                }
                inner.found = found;
            }
            Err(trouble) => {
                // What was known before stays known.
                inner.phase = if inner.found.is_some() { Phase::Available } else { Phase::Idle };
                if by_hand {
                    inner.problem = Some(trouble);
                }
            }
        }
    }
    tell(app)
}

/// "Update now": the download starts and this answers at once. Progress follows as events.
pub(crate) fn download<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Result<Value> {
    let updates = app.state::<Updates>();
    if updates.separate {
        return Err(Trouble::Separate.error());
    }
    let (found, round, cancel) = {
        let mut inner = updates.lock();
        let found = match (inner.phase, inner.found.clone()) {
            (Phase::Available, Some(found)) => found,
            _ => {
                drop(inner);
                return Ok(updates.view());
            }
        };
        inner.phase = Phase::Downloading;
        inner.problem = None;
        inner.received = 0;
        inner.total = None;
        inner.round += 1;
        let cancel = CancellationToken::new();
        inner.cancel = Some(cancel.clone());
        (found, inner.round, cancel)
    };
    let handle = app.clone();
    tauri::async_runtime::spawn(async move { fetch(&handle, found, round, cancel).await });
    Ok(tell(app))
}

async fn fetch<R: tauri::Runtime>(app: &tauri::AppHandle<R>, found: Found, round: u64, cancel: CancellationToken) {
    let updates = app.state::<Updates>();
    let too_large = AtomicBool::new(false);
    let mut told = Instant::now();
    let progress = |chunk: usize, total: Option<u64>| {
        let mut inner = updates.lock();
        if inner.round != round {
            return;
        }
        inner.received += chunk as u64;
        inner.total = total;
        if inner.received > PACKAGE_LIMIT || total.is_some_and(|total| total > PACKAGE_LIMIT) {
            too_large.store(true, Ordering::Release);
            cancel.cancel();
        }
        drop(inner);
        if told.elapsed() >= Duration::from_millis(120) {
            told = Instant::now();
            tell(app);
        }
    };
    // Dropping the plugin's download ends it: that is how Cancel and the size limit stop it.
    let outcome = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Trouble::Cancelled),
        // The plugin checks the signature and the signed version before it answers.
        package = found.update.download(progress, || {}) => package.map_err(plugin_trouble),
    };
    // A file that came in one piece is over before the stop is seen: the limit holds for it too.
    let outcome = match outcome {
        Ok(package) if too_large.load(Ordering::Acquire) || package.len() as u64 > PACKAGE_LIMIT => Err(Trouble::TooLarge),
        other => other,
    };
    let mut inner = updates.lock();
    if inner.round != round || inner.phase != Phase::Downloading {
        return;
    }
    inner.cancel = None;
    match outcome {
        Ok(package) => {
            inner.received = package.len() as u64;
            inner.total = Some(inner.received);
            inner.package = Some(Arc::new(package));
            inner.phase = Phase::Ready;
        }
        Err(trouble) => {
            inner.phase = Phase::Available;
            inner.received = 0;
            inner.total = None;
            inner.problem = match trouble {
                Trouble::Cancelled if too_large.load(Ordering::Acquire) => Some(Trouble::TooLarge),
                // The person cancelled: nothing to tell them.
                Trouble::Cancelled => None,
                other => Some(other),
            };
        }
    }
    drop(inner);
    tell(app);
}

/// "Cancel" while downloading. The version stays on offer.
pub(crate) fn cancel<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Value {
    let updates = app.state::<Updates>();
    {
        let mut inner = updates.lock();
        if inner.phase == Phase::Downloading {
            if let Some(cancel) = inner.cancel.take() {
                cancel.cancel();
            }
            inner.round += 1;
            inner.phase = Phase::Available;
            inner.received = 0;
            inner.total = None;
        }
    }
    tell(app)
}

/// "Later": the mark goes for this run. Settings, About still offers the version.
pub(crate) fn later<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Value {
    let updates = app.state::<Updates>();
    {
        let mut inner = updates.lock();
        inner.later = inner.found.as_ref().map(|found| found.version.clone());
    }
    tell(app)
}

/// Work that must not be cut off by closing the app, as the codes the window knows.
fn blockers(app: &tauri::AppHandle) -> Vec<&'static str> {
    let mut found = Vec::new();
    // Encrypting, decrypting, a new key or a plain export is changing a vault's files.
    if crate::migration::running() {
        found.push("migration");
    }
    if app.try_state::<crate::obsidian_import::Import>().is_some_and(|import| import.running()) {
        found.push("import");
    }
    // SEAM for protected folders (part/cm-folders): when protecting or unprotecting a folder has a
    // job in the app, ask it here and push "folder", or an update could cut it off.
    if crate::session::Current::<crate::pdf::PdfJobs>::get(app).is_some_and(|pdf| pdf.status().is_some_and(|job| job.running())) {
        found.push("pdf");
    }
    let saving = app.try_state::<Catalog>().is_some_and(|c| {
        // A clip from the browser is being filed, or the vault is being written.
        c.privacy.inbox.try_lock().is_err()
            || (!c.locked()
                && app
                    .try_state::<crate::AppStateHandle>()
                    .is_some_and(|state| state.clone_state().is_ok_and(|state| state.vault.try_lock().is_err())))
    });
    if saving {
        found.push("saving");
    }
    found
}

/// Says what is in the way, in words.
fn busy(blockers: &[&'static str]) -> ClipError {
    let what: Vec<&str> = blockers
        .iter()
        .map(|blocker| match *blocker {
            "migration" => "A vault's files are being converted.",
            "import" => "A vault is being imported from Obsidian.",
            "folder" => "A folder is being protected or unprotected.",
            "pdf" => "A PDF is being prepared.",
            "saving" => "Something is still being saved.",
            _ => "Other work is still running.",
        })
        .collect();
    ClipError::new("vault_busy", format!("{} Update when that is done.", what.join(" ")))
        .detail(json!({"kind":"busy","blockers":blockers}))
}

/// "Restart to update", up to the point of no return: everything that can refuse does it here,
/// and the app is as it was. After `Ok` the caller closes the app with [`leave`].
/// `last_write` asks the window to write what it holds, as before Quit ([`written`]); `Err` means
/// that something is unwritten and nobody said "Close anyway".
/// Never on the main thread: the window's answer arrives through it.
fn prepare<R: tauri::Runtime, W>(
    app: &tauri::AppHandle<R>,
    blockers: Vec<&'static str>,
    last_write: impl FnOnce() -> std::result::Result<W, ()>,
) -> Result<W> {
    let updates = app.state::<Updates>();
    if updates.separate {
        return Err(Trouble::Separate.error());
    }
    let (found, package) = {
        let inner = updates.lock();
        match (inner.phase, inner.found.clone(), inner.package.clone()) {
            (Phase::Ready, Some(found), Some(package)) => (found, package),
            _ => return Err(ClipError::new("conflict", "No update is ready to install. Check for updates again.")),
        }
    };
    if !blockers.is_empty() {
        return Err(busy(&blockers));
    }
    let catalog = app.state::<Catalog>();
    // A lock, an unlock or a switch is under way: it owns the session until it is done.
    if catalog.privacy.turn().is_none() || catalog.switching.load(Ordering::Acquire) {
        return Err(ClipError::new("vault_busy", "A vault is being locked or opened. Update when that is done.")
            .detail(json!({"kind":"busy","blockers":[]})));
    }
    // The same last question as Quit: the window writes drafts, canvas changes and the layout.
    let Ok(closing) = last_write() else {
        return Err(ClipError::new("vault_busy", "Some changes could not be saved. Save or discard them, then try again.")
            .detail(json!({"kind":"busy","blockers":["unsaved"]})));
    };
    // The next start says so if the setup file did not finish its work.
    let _ = catalog.keep(STARTED, Some(&found.version));
    crate::login::show_next(&catalog);
    let mut inner = updates.lock();
    inner.phase = Phase::Installing;
    inner.leaving = Some((found.update, package));
    Ok(closing)
}

/// The window's last write before the app closes. `anyway`: the person said "Close anyway" to
/// work the window could not write. The window takes no input while the answer lives.
fn written(app: &tauri::AppHandle, anyway: bool) -> std::result::Result<flush::Closing, ()> {
    let closing = flush::closing(app, "restart", anyway);
    if closing.held(anyway) {
        // Dropped here: the window is told that nothing closed and takes input again.
        return Err(());
    }
    Ok(closing)
}

/// Closes the app as Quit does. Its last step, [`finish`], starts the setup file.
fn leave(app: &tauri::AppHandle, closing: flush::Closing) {
    tell(app);
    closing.keep();
    let windows = app.webview_windows();
    if windows.is_empty() {
        app.exit(0);
    }
    for window in windows.into_values() {
        let _ = window.destroy();
    }
}

/// The last step of the app's exit, after the feeds, the PDF work and the browser behind the
/// window have ended: the setup file starts and this process ends. Does nothing on an ordinary
/// exit. The plugin checks the signature once more before it writes the file.
pub(crate) fn finish(app: &tauri::AppHandle) {
    let Some(updates) = app.try_state::<Updates>() else { return };
    let Some((update, package)) = updates.lock().leaving.take() else { return };
    // On success the plugin ends the process itself, right after the setup file has started.
    if update.install(package.as_slice()).is_err() {
        eprintln!("The update could not be started");
        if let Some(catalog) = app.try_state::<Catalog>() {
            let _ = catalog.keep(STARTED, None);
        }
        // Nothing was changed: the version that is installed starts again.
        tauri::process::restart(&app.env());
    }
}

/// At the start: says once if the last update did not finish, then checks by itself, shortly
/// after the start and about once a day. Never in a separate copy and never without a key.
pub(crate) fn begin<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    let updates = app.state::<Updates>();
    if let Some(catalog) = app.try_state::<Catalog>() {
        if let Ok(Some(version)) = catalog.kept(STARTED) {
            let _ = catalog.keep(STARTED, None);
            if version != crate::whats_new::CURRENT {
                updates.lock().problem = Some(Trouble::Unfinished);
            }
        }
    }
    if updates.separate || updates.source.is_none() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST).await;
        loop {
            if automatic(&app) {
                check(&app, false).await;
            }
            tokio::time::sleep(EVERY).await;
        }
    });
}

/// "Check for updates automatically". When the setting cannot be read, the app does not ask.
fn automatic<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> bool {
    app.try_state::<Catalog>().is_some_and(|catalog| {
        crate::catalog::app_settings(&catalog, "app_settings_get", &json!({}), false, Ok).is_ok_and(|settings| settings["updateCheck"] == true)
    })
}

fn failed(error: impl std::fmt::Display) -> ClipError {
    eprintln!("update: {error}");
    ClipError::new("internal", "Something went wrong. Try again.")
}

#[tauri::command]
pub(crate) async fn update_state(app: tauri::AppHandle) -> Result<Value> {
    Ok(app.state::<Updates>().view())
}
/// "Check now". Always answers with the state; what went wrong is in its `problem`.
#[tauri::command]
pub(crate) async fn update_check(app: tauri::AppHandle) -> Result<Value> {
    Ok(check(&app, true).await)
}
#[tauri::command]
pub(crate) async fn update_download(app: tauri::AppHandle) -> Result<Value> {
    download(&app)
}
#[tauri::command]
pub(crate) async fn update_cancel(app: tauri::AppHandle) -> Result<Value> {
    Ok(cancel(&app))
}
#[tauri::command]
pub(crate) async fn update_later(app: tauri::AppHandle) -> Result<Value> {
    Ok(later(&app))
}
/// "Restart to update". Answers only when it was refused: otherwise the app closes.
#[tauri::command]
pub(crate) async fn update_install(app: tauri::AppHandle, request: Value) -> Result<Value> {
    tauri::async_runtime::spawn_blocking(move || {
        let anyway = request["unsaved"] == "close";
        let closing = prepare(&app, blockers(&app), || written(&app, anyway))?;
        leave(&app, closing);
        Ok(Value::Null)
    })
    .await
    .map_err(failed)?
}

#[cfg(test)]
#[path = "update_tests.rs"]
mod tests;
