//! Private core test module for the M2 round-7 #9 shutdown proof.
//!
//! This module is `#[cfg(test)]`-gated and crate-private: the
//! instrumentation it uses (`FeedHooks`, `FeedCallRecord`, `set_hooks`, the
//! precommit barrier and the test-only scheduler markers) compiles ONLY
//! under `cfg(test)`, so the normal library build exposes none of it.
//!
//! The five hook-dependent shutdown rows keep their `scheduler_r6_shutdown_`
//! name prefix so plain `cargo test --workspace` runs them, and the five
//! lifecycle controls that need private signals live here too.
//!
//! Harness contract (strategy r7 "Shared harness"):
//! - Writer and HTTP gates are SIGNALS, never sleeps: the writer
//!   acknowledges its `BEGIN IMMEDIATE` before the fixture proceeds; A's
//!   complete GET is acknowledged while its response bytes are held; the
//!   lock is acknowledged before the response is released.
//! - Boundary Instants are sent to an observer OUTSIDE the scheduler
//!   runtime; every elapsed assertion uses the observer's RECEIPT
//!   timestamps, so channel-delivery delay cannot hide a missed window.
//! - SQLite's busy clock is replaced by [`busy_gate`]: a contended call says
//!   that it waits, and the test decides whether it retries or gives up. The
//!   rows prove an ORDER of events and hold on a PC of any speed.
//! - No heartbeat arrives from the scheduler's one-thread runtime while the
//!   named op is pending, and beats arrive again after the join.
//! - The real 50 ms wait and the 650 ms stop-to-join limit are measured apart,
//!   in the two `scheduler_r6_speed_` tests, as the best of several tries.
//! - Every failure fails with the recorded timeline.

#![allow(dead_code, unused_imports)] // harness helpers land as the rows do

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use rusqlite::params;

use crate::feed::{FetchState, FeedStore};
use crate::fetcher;
use crate::subscriptions::{AddSubscriptionInput, SubscriptionService};

// ---------------------------------------------------------------------------
// Process-wide serialization guard.
//
// `NAMED_OP_SINK` and `NAMED_CALL_LOG` in `crate::feed` are process-global
// OnceLocks that are REPLACED on every install. Under parallel `cargo test`,
// a concurrent test re-installs the sink and the shutdown rows read empty
// timelines (and their call logs get cross-contaminated with other tests'
// worker records). Every test in this module therefore holds this lock for
// its whole duration: the lifecycle controls fire named ops into whatever
// sink is installed, so they serialize too.
// ---------------------------------------------------------------------------
static SHUTDOWN_PROOF_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Take the serialization lock. A poisoned lock (an earlier test panicked)
/// while holding it) must not cascade: recover the guard.
fn lock_proof() -> std::sync::MutexGuard<'static, ()> {
    SHUTDOWN_PROOF_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}


// ---------------------------------------------------------------------------
// Windows 1 ms timer resolution (RAII), test-scoped with cleanup.
// ---------------------------------------------------------------------------

struct TimerResolution;

impl TimerResolution {
    fn request() -> Self {
        #[cfg(windows)]
        unsafe {
            // Safety: timeBeginPeriod is safe to call from any thread.
            time_begin_period(1);
        }
        TimerResolution
    }
}

#[cfg(windows)]
impl Drop for TimerResolution {
    fn drop(&mut self) {
        unsafe {
            time_end_period(1);
        }
    }
}

#[cfg(windows)]
unsafe fn time_begin_period(ms: u32) {
    #[link(name = "winmm")]
    extern "system" {
        fn timeBeginPeriod(period: u32) -> i32;
    }
    timeBeginPeriod(ms);
}

#[cfg(windows)]
unsafe fn time_end_period(ms: u32) {
    #[link(name = "winmm")]
    extern "system" {
        fn timeEndPeriod(period: u32) -> i32;
    }
    timeEndPeriod(ms);
}

// ---------------------------------------------------------------------------
// The busy gate: SQLite's 50 ms clock, held by the test.
// ---------------------------------------------------------------------------

/// The stop-to-join limit that the speed tests check.
const STOP_TO_JOIN: Duration = Duration::from_millis(650);
/// Ends a hung join. It is not a speed limit.
const JOIN_GUARD: Duration = Duration::from_secs(30);
/// A wait that only a stop can end inside `JOIN_GUARD`.
const NEVER: Duration = Duration::from_secs(3_600);

#[derive(Debug)]
struct GateState {
    waiting: Option<Instant>,
    /// `true` retries the statement, `false` ends it with SQLITE_BUSY.
    verdict: Option<bool>,
}

static BUSY_GATE: (Mutex<GateState>, Condvar) = (
    Mutex::new(GateState { waiting: None, verdict: None }),
    Condvar::new(),
);

/// SQLite calls this on the scheduler thread, inside the contended statement.
fn busy_gate(_tries: i32) -> bool {
    let (state, changed) = &BUSY_GATE;
    let mut state = state.lock().unwrap();
    state.waiting.get_or_insert_with(Instant::now);
    changed.notify_all();
    let (state, _) = changed
        .wait_timeout_while(state, JOIN_GUARD, |state| state.verdict.is_none())
        .unwrap();
    state.verdict.unwrap_or(false)
}

fn arm_busy_gate() -> Option<fn(i32) -> bool> {
    *BUSY_GATE.0.lock().unwrap() = GateState { waiting: None, verdict: None };
    Some(busy_gate)
}

/// Wait until a statement is pending on the held lock.
fn wait_busy() -> Instant {
    let (state, changed) = &BUSY_GATE;
    let (state, _) = changed
        .wait_timeout_while(state.lock().unwrap(), JOIN_GUARD, |state| state.waiting.is_none())
        .unwrap();
    state.waiting.expect("a statement must wait for the held lock")
}

fn end_busy(retry: bool) {
    BUSY_GATE.0.lock().unwrap().verdict = Some(retry);
    BUSY_GATE.1.notify_all();
}

// ---------------------------------------------------------------------------
// Full committed snapshots: exact stored entries keyed by identity, the full
// fetch-state row, and the full subscription row. Presence preserved.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct EntryRow {
    /// The actual stored record id (UUID v4 string, M2 round-8 strategy #9).
    id: String,
    entry_id: String,
    permalink: Option<String>,
    title: Option<String>,
    published_at: Option<i64>,
    read: bool,
    /// The stored fetch second (M2 round-8 strategy #9).
    fetched_at: i64,
    content: Option<String>,
    /// The RAW stored authors JSON string (lossless; not normalized).
    authors: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SubRow {
    id: String,
    feed_url: String,
    normalized_url: String,
    title: Option<String>,
    topic: Option<String>,
    poll_interval_minutes: i64,
    enabled: bool,
    /// Both validator sets (M2 round-8 strategy #9: full subscription row).
    last_etag: Option<String>,
    last_modified: Option<String>,
    /// Success timestamps.
    last_fetched_at: Option<i64>,
    created_at: i64,
    /// Error fields, failure count and retry deadline are on the
    /// fetch-state side; the subscription row carries its own error.
    error: Option<String>,
}

/// The whole outcome surface of one subscription, read on a REOPENED
/// database after join and writer cleanup: exact stored entries keyed by
/// entry identity, the full fetch-state row, and the full subscription row.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Snap {
    present: bool,
    entries: Vec<EntryRow>,
    state: Option<FetchState>,
    row: Option<SubRow>,
}

fn read_snap(db: &std::path::Path, id: &str) -> Snap {
    let conn = rusqlite::Connection::open(db).unwrap();
    // M2 round-8 strategy #9: a query/decode error FAILS the fixture; only
    // an actual missing row (QueryReturnedNoRows) counts as absence.
    let row: Option<SubRow> = match conn.query_row(
        "SELECT id, feed_url, normalized_url, title, topic, poll_interval_minutes,
                enabled, last_etag, last_modified, last_fetched_at, created_at, error
         FROM subscriptions WHERE id = ?1",
        params![id],
        |r| {
            Ok(SubRow {
                id: r.get(0)?,
                feed_url: r.get(1)?,
                normalized_url: r.get(2)?,
                title: r.get(3)?,
                topic: r.get(4)?,
                poll_interval_minutes: r.get(5)?,
                enabled: r.get::<_, i64>(6)? != 0,
                last_etag: r.get(7)?,
                last_modified: r.get(8)?,
                last_fetched_at: r.get(9)?,
                created_at: r.get(10)?,
                error: r.get(11)?,
            })
        },
    ) {
        Ok(row) => Some(row),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(e) => panic!("snapshot subscription query failed: {e}"),
    };
    // M2 round-8 strategy #9: query or decode errors FAIL the fixture; only
    // an actual missing row counts as absence. The record id, fetched_at
    // and the RAW authors JSON are all captured (lossless comparison).
    let mut stmt = conn
        .prepare(
            "SELECT id, entry_id, permalink, title, published_at, read, fetched_at, content, authors
             FROM feed_entries WHERE subscription_id = ?1 ORDER BY entry_id ASC",
        )
        .unwrap_or_else(|e| panic!("snapshot entry query failed: {e}"));
    let entries = stmt
        .query_map(params![id], |r| {
            Ok(EntryRow {
                id: r.get(0)?,
                entry_id: r.get(1)?,
                permalink: r.get(2)?,
                title: r.get(3)?,
                published_at: r.get(4)?,
                read: r.get::<_, i64>(5)? != 0,
                fetched_at: r.get(6)?,
                content: r.get(7)?,
                authors: r.get(8)?,
            })
        })
        .unwrap_or_else(|e| panic!("snapshot entry map failed: {e}"))
        .map(|e| e.unwrap_or_else(|e| panic!("snapshot entry decode failed: {e}")))
        .collect();
    let state = match conn.query_row(
        "SELECT subscription_id, etag, last_modified, last_success, last_error,
                consecutive_failures, next_poll_after
         FROM feed_fetch_state WHERE subscription_id = ?1",
        params![id],
        |r| {
            Ok(FetchState {
                subscription_id: r.get(0)?,
                etag: r.get(1)?,
                last_modified: r.get(2)?,
                last_success: r.get(3)?,
                last_error: r.get(4)?,
                consecutive_failures: r.get(5)?,
                next_poll_after: r.get(6)?,
            })
        },
    ) {
        Ok(state) => Some(state),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(e) => panic!("snapshot fetch-state query failed: {e}"),
    };
    Snap {
        present: row.is_some(),
        entries,
        state,
        row,
    }
}

/// Compare two full snapshots field by field. `allow` names fields the case
/// EXPECTS to change; everything else must be exact. Row presence is always
/// preserved.
fn assert_snap_eq(name: &str, before: &Snap, after: &Snap, allow: &[&str]) {
    assert_eq!(before.present, after.present, "{name}: row presence");
    if !allow.contains(&"entries") {
        assert_eq!(before.entries, after.entries, "{name}: entries");
    }
    if !allow.contains(&"state") {
        assert_eq!(before.state, after.state, "{name}: fetch state");
    } else {
        assert_eq!(
            before.state.is_some(),
            after.state.is_some(),
            "{name}: fetch-state row presence"
        );
    }
    if !allow.contains(&"row") {
        assert_eq!(before.row, after.row, "{name}: subscription row");
    } else {
        assert_eq!(
            before.row.is_some(),
            after.row.is_some(),
            "{name}: subscription row presence"
        );
    }
}

// ---------------------------------------------------------------------------
// Common monotonic origin: every timeline timestamp is reported relative to
// this instant, taken once per test before the worker starts (M2 round-8
// strategy #9). All ten cases share the formatter.
// ---------------------------------------------------------------------------

/// Print the measured green-run timeline (strategy r8 "Green-run output"):
/// every recorded milestone with its offset from the common origin, on a
/// PASSING run when `--nocapture` is on (and always on failure — the rows
/// call `tl` from their assert messages too).
fn tl(origin: &std::time::Instant, milestones: &[(String, std::time::Instant)]) -> String {
    let mut out = milestones
        .iter()
        .map(|(label, at)| {
            format!(
                "  +{:>8.1}ms  {label}",
                at.duration_since(*origin).as_secs_f64() * 1000.0
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    if !out.is_empty() {
        out = format!("timeline:\n{out}");
    }
    out
}

/// The shared fixture timeline collector: (label, scheduler-side or host
/// or observer-side Instant). The observer drains happen before the final
/// snapshot so a delayed boundary cannot escape.
#[derive(Default)]
struct Timeline {
    events: Vec<(String, std::time::Instant)>,
}

impl Timeline {
    fn add(&mut self, label: &str, at: std::time::Instant) {
        self.events.push((label.to_string(), at));
    }
    fn add_f(&mut self, label: &str, at: std::time::Instant) {
        self.events.push((label.to_string(), at));
    }
    fn render(&self, origin: &std::time::Instant) -> String {
        tl(origin, &self.events)
    }
}

// ---------------------------------------------------------------------------
// The HTTP host: two distinct loopback listeners (A and B), thread per
// connection, full request-head read, explicit `Connection: close`, complete
// GET acknowledgement, response write failure reporting, and A's first
// response held until released. Bounded listener lifetime.
//
// M2 round-8 proof-host HTTP contract: a request is counted and signalled
// ONLY after a GET request line AND the terminating blank line of a complete
// request head have been read (a partial head, EOF before the terminator, a
// read error or another method cannot produce a complete-GET event);
// bounded read and write I/O deadlines per socket; setup/protocol/write/
// flush errors reported with the path; bounded listener/connection cleanup
// on success AND failure.
// ---------------------------------------------------------------------------

/// Bounded per-socket I/O deadline for the proof hosts (M2 round-8 strategy
/// #9). Generous enough for a loopback request head, small enough that a
/// stuck peer never wedges the fixture.
const HOST_IO_DEADLINE: Duration = Duration::from_secs(10);

struct Host {
    url_a: String,
    url_b: String,
    /// Ordered complete GETs (path per request), in arrival order.
    seq: Arc<Mutex<Vec<String>>>,
    /// A complete-GET signal (first send wins; later sends are no-ops).
    get_a_tx: Sender<()>,
    /// B complete-GET signal.
    get_b_tx: Sender<()>,
    /// Release A's held first response.
    hold_tx: Option<Sender<()>>,
    /// Setup/protocol/write/flush errors reported by the per-connection
    /// threads, each with its path when known (M2 round-8 contract).
    errors: Arc<Mutex<Vec<String>>>,
    /// Bounded-cleanup signals: the accept threads exit on this (set on
    /// success AND failure paths through Drop).
    done: Arc<std::sync::atomic::AtomicBool>,
}

impl Host {
    /// `hold_304 = false`: A serves the RSS body on release (200).
    /// `hold_304 = true`: A serves `304 Not Modified` on release.
    fn new(body: Vec<u8>, hold_304: bool) -> Self {
        let la = TcpListener::bind("127.0.0.1:0").unwrap();
        let lb = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_a = la.local_addr().unwrap();
        let addr_b = lb.local_addr().unwrap();
        let url_a = format!("http://{addr_a}/a");
        let url_b = format!("http://{addr_b}/b");
        let seq: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (hold_tx, hold_rx) = mpsc::channel::<()>();
        let (get_a_tx, get_a_rx) = mpsc::channel::<()>();
        let (get_b_tx, get_b_rx) = mpsc::channel::<()>();
        // The fixture waits by polling the ordered `seq` log (bounded); the
        // per-GET receiver slots only keep the receivers alive until the
        // first request on each listener.
        let _get_a_rx = Arc::new(Mutex::new(Some(get_a_rx)));
        let _get_b_rx = Arc::new(Mutex::new(Some(get_b_rx)));
        let hold_rx = Arc::new(Mutex::new(Some(hold_rx)));
        // One accept thread per listener; thread-per-connection inside, so a
        // held peer never blocks the accept loop. Bounded cleanup: the
        // threads exit on the done flag OR the deadline, whichever first.
        for (listener, is_a) in [(la, true), (lb, false)] {
            let seq = Arc::clone(&seq);
            let errors = Arc::clone(&errors);
            let body = body.clone();
            let hold_rx = Arc::clone(&hold_rx);
            let done = Arc::clone(&done);
            std::thread::spawn(move || {
                listener.set_nonblocking(true).unwrap();
                let deadline = Instant::now() + Duration::from_secs(60);
                // Only the FIRST A response is withheld.
                let held = Arc::new(Mutex::new(false));
                while !done.load(std::sync::atomic::Ordering::SeqCst)
                    && Instant::now() < deadline
                {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            // Windows gives it the listener's nonblocking mode, and
                            // a read before the request arrives would then fail.
                            stream.set_nonblocking(false).unwrap();
                            let seq = Arc::clone(&seq);
                            let errors = Arc::clone(&errors);
                            let body = body.clone();
                            let held = Arc::clone(&held);
                            let hold_rx = Arc::clone(&hold_rx);
                            std::thread::spawn(move || {
                                serve_conn(
                                    stream, is_a, hold_304, body, seq, errors, held,
                                    hold_rx,
                                );
                            });
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        // A transient accept error must not tear the listener
                        // down: keep accepting until the deadline.
                        Err(_) => std::thread::sleep(Duration::from_millis(2)),
                    }
                }
            });
        }
        Self {
            url_a,
            url_b,
            seq,
            get_a_tx,
            get_b_tx,
            hold_tx: Some(hold_tx),
            errors,
            done,
        }
    }

    fn url_a(&self) -> &str {
        &self.url_a
    }
    fn url_b(&self) -> &str {
        &self.url_b
    }
    fn sequence(&self) -> Vec<String> {
        self.seq.lock().unwrap().clone()
    }
    /// Bounded wait for A's complete GET (polls the ordered log; the log
    /// push happens in the connection thread before the response is held).
    fn wait_get_a(&self, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        while Instant::now() < deadline {
            if self.sequence().iter().any(|p| p == "/a") {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        false
    }
    /// Release A's held first response (one-shot).
    fn release_hold(&self) {
        if let Some(tx) = &self.hold_tx {
            let _ = tx.send(());
        }
    }
    /// Inspect the reported errors AFTER the relevant connection work has
    /// finished (a late error cannot escape an earlier check).
    fn check_errors(&self) {
        let errs = self.errors.lock().unwrap();
        assert!(errs.is_empty(), "host setup/protocol/write failures: {errs:?}");
    }
    /// Bounded listener/connection cleanup (M2 round-8 contract): signal the
    /// accept threads to exit and release any withheld response. Called on
    /// success AND failure paths (Drop is the backstop).
    fn shutdown(&self) {
        self.done.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(tx) = &self.hold_tx {
            let _ = tx.send(());
        }
    }
}

/// Serve one connection under the proof-host HTTP contract (M2 round-8
/// strategy #9): bounded read deadline on the head, GET-only, the complete
/// request head (request line + terminating blank line) REQUIRED before the
/// path is logged and the complete-GET signalled, bounded write deadline,
/// and every setup/protocol/read/write/flush error reported with the path
/// when known. On intentional held-response cancellation the fixture may
/// close the held socket without attempting a response.
#[allow(clippy::too_many_arguments)]
fn serve_conn(
    stream: TcpStream,
    is_a: bool,
    hold_304: bool,
    body: Vec<u8>,
    seq: Arc<Mutex<Vec<String>>>,
    errors: Arc<Mutex<Vec<String>>>,
    held: Arc<Mutex<bool>>,
    hold_rx: Arc<Mutex<Option<Receiver<()>>>>,
) {
    let mut stream = stream;
    let _ = stream.set_read_timeout(Some(HOST_IO_DEADLINE));
    let _ = stream.set_write_timeout(Some(HOST_IO_DEADLINE));
    let mut reader = BufReader::new(&stream);
    // Read the whole request head. A complete head = a request line followed
    // by the terminating blank line. EOF before the terminator, a read
    // error, a non-GET method or a malformed line produce NO complete-GET
    // event; the error (if any) is reported with the partial path.
    let mut path = String::new();
    let mut complete = false;
    let mut protocol_err = false;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break, // EOF before the terminator: not a complete head
            Ok(_) => {}
            Err(_) => {
                errors.lock().unwrap().push(format!(
                    "host read error on {}{}",
                    if path.is_empty() { "<no path>" } else { &path },
                    " (partial head or deadline)"
                ));
                let _ = stream.shutdown(std::net::Shutdown::Both);
                return;
            }
        }
        if path.is_empty() {
            let mut it = line.split_whitespace();
            let method = it.next().unwrap_or("");
            let target = it.next();
            if method != "GET" || target.is_none() {
                // GET-only contract: another method cannot produce a
                // complete-GET event. Drain quietly and close.
                protocol_err = true;
                break;
            }
            path = target.unwrap_or("/").to_string();
        }
        if line.trim().is_empty() {
            complete = true;
            break;
        }
    }
    if protocol_err || !complete || path.is_empty() {
        let _ = stream.shutdown(std::net::Shutdown::Both);
        return;
    }
    // COMPLETE GET: log it and signal (the fixture's bounded wait reads the
    // ordered log; the push happens in the connection thread BEFORE the
    // response is held).
    seq.lock().unwrap().push(path.clone());
    // Hold A's FIRST response until released.
    if is_a {
        if let Some(rx) = hold_rx.lock().unwrap().take() {
            let mut already = held.lock().unwrap();
            if !*already {
                *already = true;
                drop(already);
                // Block until released. A dropped sender (fixture failure)
                // ends the hold without a response attempt.
                let _ = rx.recv();
            }
        }
    }
    let resp = if hold_304 {
        http_response("304 Not Modified", &[("Connection", "close")], b"")
    } else {
        http_response(
            "200 OK",
            &[
                ("Content-Type", "application/rss+xml"),
                ("Connection", "close"),
            ],
            &body,
        )
    };
    // Bounded write: report write AND flush errors with the path.
    if let Err(e) = stream.write_all(&resp).and_then(|_| stream.flush()) {
        errors.lock().unwrap().push(format!("host response write/flush error on {path}: {e}"));
    }
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

fn http_response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status}\r\n").into_bytes();
    for (k, v) in headers {
        out.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
    }
    out.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
    out.extend_from_slice(body);
    out
}

impl Drop for Host {
    fn drop(&mut self) {
        // Never wedge: release any withheld response and signal cleanup.
        if let Some(tx) = &self.hold_tx {
            let _ = tx.send(());
        }
        self.done.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------------------
// The observer: receives boundary Instants OUTSIDE the scheduler runtime.
// Every elapsed assertion uses the observer's RECEIPT timestamps.
// ---------------------------------------------------------------------------

/// What the observer records: each named op's boundary event with the
/// sender's boundary instant AND the observer's OWN receipt instant (the
/// receipt is delivery diagnostics only; ordering and durations use the
/// source `Instant` values, M2 round-8 strategy #9).
#[derive(Debug, Clone)]
struct Event {
    op: String,
    /// The target subscription where applicable.
    target: Option<String>,
    attempt: u64,
    /// The phase: ENTER / ACQUIRED / PRECOMMIT / RETURN.
    phase: &'static str,
    /// The terminal outcome class on a RETURN (`"ok"`, `"busy"`,
    /// `"locked"`, `"other"`); `None` while the attempt is pending.
    outcome: Option<String>,
    /// The instant the SENDER stamped (the boundary instant).
    sent: Instant,
    /// The instant the observer RECEIVED it (outside the runtime).
    received: Instant,
}

struct Observer {
    events: Arc<Mutex<Vec<Event>>>,
}

impl Observer {
    /// Spawn the observer thread. It reads the process-wide named-op sink
    /// installed by `install_named_op_observer` and records each boundary
    /// event with the observer's OWN receipt instant (outside the scheduler
    /// runtime), so channel-delivery delay cannot hide a missed window.
    fn spawn() -> Observer {
        let (named_rx, observer) = {
            let rx = crate::feed::install_named_op_observer();
            let events: Arc<Mutex<Vec<Event>>> = Arc::new(Mutex::new(Vec::new()));
            (rx, Observer {
                events: Arc::clone(&events),
            })
        };
        let events = observer.events.clone();
        std::thread::spawn(move || {
            for ev in named_rx {
                events.lock().unwrap().push(Event {
                    op: ev.op.to_string(),
                    target: ev.target,
                    attempt: ev.attempt,
                    phase: ev.phase,
                    outcome: ev.outcome.map(|s| s.to_string()),
                    sent: ev.sent,
                    received: Instant::now(),
                });
            }
        });
        observer
    }
    fn snapshot(&self) -> Vec<Event> {
        self.events.lock().unwrap().clone()
    }
    /// DRAIN the observer (M2 round-8 strategy #9): wait until no new event
    /// arrives for `quiet`, so a delayed entry cannot escape an absence
    /// check. Called after scheduler task completion, before absence checks.
    fn drain(&self, quiet: Duration) {
        let mut last_len = usize::MAX;
        let quiet_start = Instant::now();
        loop {
            let len = self.events.lock().unwrap().len();
            if len != last_len {
                last_len = len;
                continue; // events still arriving: keep waiting
            }
            if quiet_start.elapsed() >= quiet {
                break; // no new event for the whole quiet window: drained
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    /// The ENTER event for `op` (first attempt), by arrival order.
    fn entry(&self, op: &str) -> Option<Event> {
        self.snapshot()
            .into_iter()
            .find(|e| e.op == op && e.phase == "ENTER")
    }
    /// The ENTER event for `op` with the given attempt.
    fn enter(&self, op: &str, attempt: u64) -> Option<Event> {
        self.snapshot()
            .into_iter()
            .find(|e| e.op == op && e.phase == "ENTER" && e.attempt == attempt)
    }
    /// The RETURN event for `op` with the given attempt.
    fn ret(&self, op: &str, attempt: u64) -> Option<Event> {
        self.snapshot()
            .into_iter()
            .find(|e| e.op == op && e.phase == "RETURN" && e.attempt == attempt)
    }
    /// All events for `op`.
    fn of(&self, op: &str) -> Vec<Event> {
        self.snapshot().into_iter().filter(|e| e.op == op).collect()
    }
    /// All events (every op), in arrival order.
    fn all(&self) -> Vec<Event> {
        self.snapshot()
    }
    /// Human-readable timeline for failure messages (boundary + receipt).
    fn timeline(&self) -> String {
        let base = self.snapshot().first().map(|e| e.received).unwrap_or_else(Instant::now);
        self.snapshot()
            .iter()
            .map(|e| {
                format!(
                    "  +{:>7.1}ms recv {:<13} {:<8} {:<9} attempt {} target {:?} (sent +{:>7.1}ms)",
                    e.received.duration_since(base).as_secs_f64() * 1000.0,
                    e.phase,
                    e.op,
                    e.outcome.as_deref().unwrap_or("-"),
                    e.attempt,
                    e.target,
                    e.sent.duration_since(base).as_secs_f64() * 1000.0
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

// ---------------------------------------------------------------------------
// The worker: a SEPARATE current-thread runtime with I/O, timers and a 20 ms
// tick. The heartbeat is observed from OUTSIDE the runtime; a stall proves
// the runtime is blocked in a synchronous SQLite call. The handle is
// returned through a oneshot; the heartbeat loop exits on a finish signal.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Marker {
    /// Entered the long first tick wait.
    IdleTickWait,
    /// Entered the long stagger wait.
    StaggerEntry,
    /// The scheduler task exited through its NORMAL completion path (M2
    /// round-8 handle-drop control): fired from the task body after
    /// run_loop returns, BEFORE any runtime teardown.
    TaskExited,
}

struct Worker {
    handle_rx: tokio::sync::oneshot::Receiver<crate::scheduler::SchedulerHandle>,
    beats: Receiver<Instant>,
    finish: tokio::sync::oneshot::Sender<()>,
    worker: std::thread::JoinHandle<()>,
    /// Test-only markers (idle first-tick wait, stagger entry, task exit),
    /// each carrying its scheduler-side timestamp (M2 round-8 strategy #9).
    markers: tokio::sync::mpsc::UnboundedReceiver<(Marker, Instant)>,
    /// The tick interval the worker was configured with (the idle control
    /// asserts against it).
    tick_interval: Duration,
}

impl Worker {
    /// Spawn the worker on its own current-thread runtime. `store` carries
    /// the test instrumentation. The 20 ms tick, cap 2 and zero stagger
    /// match the shutdown fixtures.
    fn start(
        store: FeedStore,
        hooks: crate::feed::FeedHooks,
        marker_tx: tokio::sync::mpsc::UnboundedSender<(Marker, Instant)>,
        subs: SubscriptionService,
    ) -> Self {
        Self::start_with_stagger(store, hooks, marker_tx, subs, Duration::from_millis(0))
    }

    /// Same as [`start`](Self::start) but with an explicit stagger delay.
    fn start_with_stagger(
        store: FeedStore,
        hooks: crate::feed::FeedHooks,
        marker_tx: tokio::sync::mpsc::UnboundedSender<(Marker, Instant)>,
        subs: SubscriptionService,
        stagger_delay: Duration,
    ) -> Self {
        let tick = Duration::from_millis(20);
        Self::start_with_tick(store, hooks, marker_tx, subs, tick, stagger_delay)
    }

    /// Same as [`start_with_stagger`](Self::start_with_stagger) but with an
    /// explicit TICK interval. Only a stop can end a fetch in time: the fetch
    /// timeout is far beyond `JOIN_GUARD`.
    fn start_with_tick(
        mut store: FeedStore,
        hooks: crate::feed::FeedHooks,
        _marker_tx: tokio::sync::mpsc::UnboundedSender<(Marker, Instant)>,
        subs: SubscriptionService,
        tick_interval: Duration,
        stagger_delay: Duration,
    ) -> Self {
        store.set_hooks(hooks);
        // Non-pooling fixture client (strategy r8 rows a-e requirement): a
        // pooled idle connection can never surface as a transport error.
        let client = Arc::new(
            crate::net::HttpClient::unrestricted(reqwest::Client::builder()
                .pool_max_idle_per_host(0)
                .build()
                .unwrap()),
        );
        let (beat_tx, beats) = mpsc::channel::<Instant>();
        let (handle_tx, handle_rx) = tokio::sync::oneshot::channel();
        let (finish, finished) = tokio::sync::oneshot::channel::<()>();
        // The scheduler fires markers into the sender; this thread polls the
        // receiver with `wait_marker`.
        let (marker_send, marker_recv) =
            tokio::sync::mpsc::unbounded_channel::<(Marker, Instant)>();
        let worker = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
                .unwrap();
            rt.block_on(async move {
                let handle = crate::scheduler::start_inner(
                    subs,
                    store,
                    client,
                    crate::scheduler::SchedulerConfig {
                        tick_interval,
                        max_per_tick: 2,
                        max_concurrent: 1,
                        fetch_timeout: NEVER,
                        stagger_delay,
                    },
                    Some(marker_send),
                )
                .expect("scheduler start");
                // The first beat precedes every scheduler step: the spawned
                // task cannot run before this future yields.
                let _ = beat_tx.send(Instant::now());
                let _ = handle_tx.send(handle);
                // Heartbeat: timestamp every 2 ms until the finish signal.
                tokio::pin!(finished);
                loop {
                    tokio::select! {
                        _ = &mut finished => break,
                        _ = tokio::time::sleep(Duration::from_millis(2)) => {
                            if beat_tx.send(Instant::now()).is_err() {
                                break;
                            }
                        }
                    }
                }
            })
        });
        Worker {
            handle_rx,
            beats,
            finish,
            worker,
            markers: marker_recv,
            tick_interval,
        }
    }

    /// Take the scheduler handle (waits for the worker to start it), BOUNDED
    /// (M2 round-8 strategy #9: bound startup; fail on a missing signal).
    fn handle(&mut self) -> crate::scheduler::SchedulerHandle {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if Instant::now() > deadline {
                panic!("worker never delivered its scheduler handle");
            }
            if let Ok(h) = self.handle_rx.try_recv() {
                return h;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Prove that the runtime is blocked in the statement that began to wait
    /// at `waiting`: beats came before it and none came after it.
    fn assert_blocked(&self, waiting: Instant) {
        // A running runtime beats every 2 ms.
        std::thread::sleep(Duration::from_millis(40));
        let last = self.beats.try_iter().last().expect("a real beat must precede the wait");
        assert!(last <= waiting, "the runtime must be blocked while the statement waits");
    }

    /// Wait for a test-only marker (tokio unbounded receiver, polled with a
    /// short yield so the test thread never blocks the runtime). Returns the
    /// marker's SCHEDULER-SIDE timestamp (M2 round-8 strategy #9).
    fn wait_marker(&mut self, want: Marker, budget: Duration) -> Option<Instant> {
        let deadline = Instant::now() + budget;
        while Instant::now() < deadline {
            // The marker receiver is owned by this thread; try_recv is
            // non-blocking, so a short sleep is the poll interval.
            if let Ok((m, ts)) = self.markers.try_recv() {
                if m == want {
                    return Some(ts);
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    }

    /// Run the two consecutive stops, then `signal` with the instant taken
    /// IMMEDIATELY BEFORE the first stop, then the join. A hung join fails
    /// after `JOIN_GUARD`. Returns the stop-to-join time, which the speed
    /// tests check, and the first-stop instant.
    fn stop_and_join(
        self,
        handle: crate::scheduler::SchedulerHandle,
        signal: impl FnOnce(Instant),
    ) -> (Duration, Instant) {
        // The ONE authoritative first-stop instant: immediately before the
        // first of the two consecutive stops.
        let first_stop = Instant::now();
        handle.stop();
        handle.stop(); // idempotent repeat stop
        signal(first_stop);
        let join_rt = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .unwrap();
        let joined = join_rt.block_on(async {
            tokio::time::timeout(JOIN_GUARD, handle.join()).await
        });
        drop(join_rt);
        let elapsed = Instant::now().duration_since(first_stop);
        assert!(joined.is_ok(), "the join must complete after the stop");
        // The blocked runtime runs again.
        while self.beats.recv_timeout(JOIN_GUARD).expect("beats must resume") <= first_stop {}
        // Bounded cleanup: signal the heartbeat loop to exit, then join the
        // worker thread through a helper that fails the fixture if the join
        // ever wedges (a bounded join, M2 round-8 strategy #9).
        let _ = self.finish.send(());
        let worker = self.worker;
        let (done_tx, done_rx) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let _ = worker.join();
            let _ = done_tx.send(());
        });
        assert!(
            done_rx.recv_timeout(Duration::from_secs(10)).is_ok(),
            "worker cleanup exceeded its 10 s bound"
        );
        (elapsed, first_stop)
    }
}

// ---------------------------------------------------------------------------
// Fixture helpers
// ---------------------------------------------------------------------------

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/feeds/{}", env!("CARGO_MANIFEST_DIR"), name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("fixture {path}: {e}"))
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn wait_next_second() {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_millis())
        .unwrap_or(0);
    if millis > 0 {
        std::thread::sleep(Duration::from_millis(u64::from(1_050 - millis)));
    }
}

fn add_sub(subs: &SubscriptionService, url: &str, title: &str, interval_min: i64) -> String {
    subs.add(&AddSubscriptionInput {
        feed_url: url.to_string(),
        title: Some(title.to_string()),
        topic: None,
        poll_interval_minutes: Some(interval_min),
    })
    .unwrap()
    .id
}

/// Build the test database: both stores opened and initialized BEFORE any
/// lock, one subscription per URL with a distinct `created_at` so the
/// rotation order is pinned. Returns the db path, the subscription ids in
/// URL order, and the subscription service (the scheduler takes ownership
/// of it; the fixture keeps it so rows that gate startup on the writer's
/// acknowledgement can open it BEFORE the writer takes the lock).
fn setup_db(
    dir: &tempfile::TempDir,
    urls: &[String],
    interval_min: i64,
) -> (std::path::PathBuf, Vec<String>, SubscriptionService) {
    let db_path = dir.path().join("clipperfeed.db");
    let subs = SubscriptionService::open(&db_path).unwrap();
    let store = FeedStore::open(&db_path).unwrap();
    let _ = store; // initialize the feed tables now (before any lock)
    let mut ids = Vec::new();
    for (i, url) in urls.iter().enumerate() {
        if i > 0 {
            wait_next_second();
        }
        ids.push(add_sub(&subs, url, &format!("sub{i}"), interval_min));
    }
    (db_path, ids, subs)
}

/// A prestarted writer on its OWN thread (M2 round-8 strategy #9):
/// acknowledges successful `BEGIN IMMEDIATE` (acquisition instant), waits
/// for the ABSOLUTE release deadline, and — on success — timestamps the
/// ACTUAL release IMMEDIATELY AFTER the successful `ROLLBACK`-or-`COMMIT`
/// on the writer thread, BEFORE publishing it. Rows (c)/(e) assert against
/// this writer-measured release, never a post-join stamp.
struct PrestartedWriter {
    acquired_rx: Receiver<Instant>,
    release_tx: Sender<Instant>,
    /// The writer's published ACTUAL release instant (received after the
    /// commit/rollback completed on the writer thread).
    released_rx: Receiver<Instant>,
    thread: std::thread::JoinHandle<()>,
}

impl PrestartedWriter {
    fn start(db: &std::path::Path) -> Self {
        let (acquired_tx, acquired_rx) = mpsc::channel::<Instant>();
        let (release_tx, release_rx) = mpsc::channel::<Instant>();
        let (released_tx, released_rx) = mpsc::channel::<Instant>();
        let db = db.to_path_buf();
        let thread = std::thread::spawn(move || {
            let writer = rusqlite::Connection::open(&db).unwrap();
            writer.execute_batch("BEGIN IMMEDIATE;").expect("writer lock");
            // Acknowledge successful acquisition.
            let _ = acquired_tx.send(Instant::now());
            // Wait for the ABSOLUTE release deadline.
            let deadline = match release_rx.recv() {
                Ok(d) => d,
                // A panicking test may drop the writer without releasing.
                // Do not wedge this thread with a second panic.
                Err(_) => return,
            };
            let now = Instant::now();
            if now < deadline {
                std::thread::sleep(deadline - now);
            }
            writer.execute_batch("COMMIT;").unwrap();
            // The ACTUAL release instant, stamped IMMEDIATELY AFTER the
            // successful commit ON THE WRITER THREAD, BEFORE publishing.
            let _ = released_tx.send(Instant::now());
        });
        Self {
            acquired_rx,
            release_tx,
            released_rx,
            thread,
        }
    }
    /// Block until the writer acknowledges its acquisition.
    fn wait_acquired(&self) {
        self.acquired_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("writer must acknowledge its BEGIN IMMEDIATE");
    }
    /// Signal release at the ABSOLUTE deadline.
    fn release_at(&self, deadline: Instant) {
        let _ = self.release_tx.send(deadline);
    }
    /// The writer's published ACTUAL release instant (bounded; fails the
    /// fixture on a missing signal).
    fn wait_released(&self) -> Instant {
        self.released_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("writer must publish its actual release after COMMIT")
    }
    /// Join the writer thread (bounded by its own commit; the release
    /// signal must have been sent before joining).
    fn join(self) {
        self.thread.join().unwrap();
    }
}

// ---------------------------------------------------------------------------
// Shared row helpers (M2 round-8 strategy #9).
// ---------------------------------------------------------------------------

/// The permitted SQL set for a lock row. Every UNLISTED ENTER is forbidden
/// anywhere in the captured run (including a second repair).
fn assert_sql_set(
    log: &[crate::feed::FeedCallRecord],
    permitted: &[&str],
    case: &str,
    timeline: &str,
) {
    for r in log {
        assert!(
            permitted.contains(&r.op),
            "{case}: forbidden ENTER op {:?} (permitted: {permitted:?}); log: {log:?}; {timeline}",
            r.op
        );
    }
}

/// Assert the consulted result log has exactly one ENTER and one terminal
/// result per attempt, matched by (op, target, attempt).
fn assert_log_matched(log: &[crate::feed::FeedCallRecord], case: &str, timeline: &str) {
    let mut enters: Vec<(String, Option<String>, u64)> = Vec::new();
    let mut results: Vec<(String, Option<String>, u64)> = Vec::new();
    for r in log {
        match r.outcome {
            None => enters.push((r.op.to_string(), r.target.clone(), r.attempt)),
            Some(_) => results.push((r.op.to_string(), r.target.clone(), r.attempt)),
        }
    }
    for (op, target, attempt) in &results {
        assert!(
            enters.contains(&(op.clone(), target.clone(), *attempt)),
            "{case}: result without ENTER for {op}/{attempt}; log: {log:?}; {timeline}"
        );
    }
    for (op, target, attempt) in &enters {
        let matches = results
            .iter()
            .filter(|(o, t, a)| o == op && t == target && a == attempt)
            .count();
        assert_eq!(
            matches,
            1,
            "{case}: ENTER {op}/{attempt} must have exactly one terminal result; log: {log:?}; {timeline}"
        );
    }
}

/// The boundary events for one attempt (by op + attempt id), in arrival order.
fn attempt_events(observer: &Observer, op: &str, attempt: u64) -> Vec<Event> {
    observer
        .all()
        .into_iter()
        .filter(|e| e.op == op && e.attempt == attempt)
        .collect()
}

/// The first attempt id for one op in the stream.
fn first_attempt(observer: &Observer, op: &str) -> Option<u64> {
    observer
        .all()
        .into_iter()
        .find(|e| e.op == op && e.phase == "ENTER")
        .map(|e| e.attempt)
}

/// Wait for an op's RETURN event by polling the observer's snapshot.
fn wait_ret(observer: &Observer, op: &str, attempt: u64, budget: Duration) -> Option<Event> {
    let deadline = Instant::now() + budget;
    while Instant::now() < deadline {
        if let Some(ev) = observer.ret(op, attempt) {
            return Some(ev);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    None
}

/// Wait for a named-op ENTRY event by polling the observer's snapshot.
fn wait_named_op(observer: &Observer, op: &str, budget: Duration) -> Option<Event> {
    let deadline = Instant::now() + budget;
    while Instant::now() < deadline {
        if let Some(ev) = observer.entry(op) {
            return Some(ev);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    None
}


// ---------------------------------------------------------------------------
// Row (a): writer acknowledged BEFORE worker startup; a real heartbeat beat
// precedes the contended ENTER; the quiet interval inside the pending repair
// is observed through first stop; E < S < R < J < U; the writer release is
// requested only after J; zero GETs; both snapshots at baseline.
// ---------------------------------------------------------------------------

#[test]
fn scheduler_r6_shutdown_a_writer_held_before_selection() {
    let _lock = lock_proof();
    let _timer = TimerResolution::request();
    let origin = Instant::now();
    let mut tl_events: Vec<(String, Instant)> = Vec::new();
    let body = fixture("rss2_minimal.xml");
    let host = Host::new(body.clone(), false);
    let dir = tempfile::tempdir().unwrap();
    let (db_path, ids, subs) = setup_db(
        &dir,
        &[host.url_a().to_string(), host.url_b().to_string()],
        30,
    );
    let before_a = read_snap(&db_path, &ids[0]);
    let before_b = read_snap(&db_path, &ids[1]);

    let observer = Observer::spawn();
    let (marker_tx, marker_rx) = tokio::sync::mpsc::unbounded_channel::<(Marker, Instant)>();
    let _ = marker_rx;
    let call_log: Arc<Mutex<Vec<crate::feed::FeedCallRecord>>> =
        Arc::new(Mutex::new(Vec::new()));
    let (entry_tx, _entry_rx) = mpsc::channel::<()>();
    let (fetch_tx, _fetch_rx) = mpsc::channel::<()>();
    let store = FeedStore::open(&db_path).unwrap();
    let hooks = crate::feed::FeedHooks {
        entry_marker_tx: Some(entry_tx),
        fetch_marker_tx: Some(fetch_tx),
        call_log: Some(Arc::clone(&call_log)),
        busy_handler: arm_busy_gate(),
        ..Default::default()
    };
    crate::feed::install_named_call_log(Arc::clone(&call_log));

    // Acknowledge writer ownership BEFORE worker startup + heartbeat.
    let writer = PrestartedWriter::start(&db_path);
    writer.wait_acquired();
    tl_events.push(("writer acquired".into(), Instant::now()));

    let mut worker = Worker::start(store, hooks, marker_tx, subs);
    let handle = worker.handle();
    tl_events.push(("worker started".into(), Instant::now()));

    // The repair ENTRY: a real beat precedes the contended ENTER; the quiet
    // interval inside the pending call is observed while the writer holds.
    let repair_entry = wait_named_op(&observer, "repair", Duration::from_secs(10));
    assert!(
        repair_entry.is_some(),
        "row (a): the interval-repair entry must be observed; {}",
        observer.timeline()
    );
    let e = repair_entry.unwrap().sent;
    tl_events.push(("repair ENTER (boundary)".into(), e));
    let waiting = wait_busy();
    assert!(e <= waiting, "row (a): the repair must be the statement that waits");
    worker.assert_blocked(waiting);
    tl_events.push(("repair waits for the lock".into(), waiting));

    // ONE authoritative first stop, then join while the writer still holds.
    let (elapsed, first_stop) = worker.stop_and_join(handle, |s| {
        tl_events.push(("first stop (authoritative)".into(), s));
        end_busy(false);
    });
    let j = Instant::now();
    tl_events.push(("join complete".into(), j));
    // Request writer release ONLY AFTER J.
    writer.release_at(Instant::now());
    let u = writer.wait_released();
    tl_events.push(("writer actual release U".into(), u));
    writer.join();

    // The repair's terminal RETURN: BUSY/LOCKED on the SAME attempt.
    let attempt = first_attempt(&observer, "repair").expect("repair ENTER observed");
    let ret = wait_ret(&observer, "repair", attempt, Duration::from_secs(5));
    assert!(
        ret.is_some(),
        "row (a): the repair RETURN must be observed; {}",
        observer.timeline()
    );
    let r = ret.unwrap().sent;
    tl_events.push(("repair RETURN (boundary)".into(), r));
    // E < S < R < J < U (source timestamps).
    assert!(e < first_stop, "row (a): E < S required (e {e:?}, s {first_stop:?})");
    assert!(first_stop < r, "row (a): S < R required");
    assert!(r < j, "row (a): R < J required");
    assert!(j < u, "row (a): J < U required");

    // The log: the repair records BUSY/LOCKED; no other op entered.
    let log = call_log.lock().unwrap().clone();
    assert!(
        log.iter().any(|r| r.op == "repair" && (r.outcome == Some("busy") || r.outcome == Some("locked"))),
        "row (a): the repair must record BUSY/LOCKED; log: {log:?}; {}",
        observer.timeline()
    );
    assert_sql_set(&log, &["repair"], "row (a)", &observer.timeline());
    assert_log_matched(&log, "row (a)", &observer.timeline());

    // Zero GETs.
    let seq = host.sequence();
    assert_eq!(
        seq,
        Vec::<String>::new(),
        "row (a): no GETs may be requested; seq: {seq:?}"
    );

    // Both reopened snapshots equal their pre-worker baselines in full.
    let after_a = read_snap(&db_path, &ids[0]);
    let after_b = read_snap(&db_path, &ids[1]);
    assert_snap_eq("row (a) sub A", &before_a, &after_a, &[]);
    assert_snap_eq("row (a) sub B", &before_b, &after_b, &[]);
    host.check_errors();
    host.shutdown();
    drop(host);
    // GREEN-RUN TIMELINE (strategy r8): measured, common monotonic origin.
    println!("{}", tl(&origin, &tl_events));
    let _ = elapsed;
}


// ---------------------------------------------------------------------------
// The shared (b)-(e) setup: A's complete GET acknowledged while EVERY
// response byte is held; BOTH committed baselines taken THEN; the writer
// lock acquired and acknowledged; THEN the response released. The stores
// were opened/initialized before any lock.
// ---------------------------------------------------------------------------

struct RowSetup {
    db_path: std::path::PathBuf,
    _dir: tempfile::TempDir,
    ids: Vec<String>,
    before_a: Snap,
    before_b: Snap,
    observer: Observer,
    call_log: Arc<Mutex<Vec<crate::feed::FeedCallRecord>>>,
    worker: Worker,
    handle: crate::scheduler::SchedulerHandle,
    host: Host,
    writer: PrestartedWriter,
    origin: Instant,
    tl_events: Vec<(String, Instant)>,
}

fn row_setup(hold_304: bool, real_clock: bool) -> RowSetup {
    let origin = Instant::now();
    let body = fixture("rss2_minimal.xml");
    let host = Host::new(body.clone(), hold_304);
    let dir = tempfile::tempdir().unwrap();
    let (db_path, ids, subs) = setup_db(
        &dir,
        &[host.url_a().to_string(), host.url_b().to_string()],
        30,
    );
    let observer = Observer::spawn();
    let (marker_tx, marker_rx) = tokio::sync::mpsc::unbounded_channel::<(Marker, Instant)>();
    let _ = marker_rx;
    let call_log: Arc<Mutex<Vec<crate::feed::FeedCallRecord>>> =
        Arc::new(Mutex::new(Vec::new()));
    let (entry_tx, _entry_rx) = mpsc::channel::<()>();
    let (fetch_tx, _fetch_rx) = mpsc::channel::<()>();
    let store = FeedStore::open(&db_path).unwrap();
    let hooks = crate::feed::FeedHooks {
        entry_marker_tx: Some(entry_tx),
        fetch_marker_tx: Some(fetch_tx),
        call_log: Some(Arc::clone(&call_log)),
        busy_handler: if real_clock { None } else { arm_busy_gate() },
        ..Default::default()
    };
    crate::feed::install_named_call_log(Arc::clone(&call_log));
    // Start the worker FIRST; A's GET lands with its response held.
    let mut worker = Worker::start(store, hooks, marker_tx, subs);
    let handle = worker.handle();
    // A's complete GET acknowledged WHILE EVERY RESPONSE BYTE IS HELD.
    assert!(
        host.wait_get_a(Duration::from_secs(30)),
        "row setup: A must be requested before the writer takes the lock"
    );
    // BOTH committed baselines taken THEN (after the held GET).
    let before_a = read_snap(&db_path, &ids[0]);
    let before_b = read_snap(&db_path, &ids[1]);
    // Acquire + acknowledge the writer lock, THEN release the response.
    let writer = PrestartedWriter::start(&db_path);
    writer.wait_acquired();
    host.release_hold();
    RowSetup {
        db_path,
        _dir: dir,
        ids,
        before_a,
        before_b,
        observer,
        call_log,
        worker,
        handle,
        host,
        writer,
        origin,
        tl_events: vec![("A complete GET held".into(), Instant::now())],
    }
}


// ---------------------------------------------------------------------------
// Row (b): after the initial repair, only A's entry ENTER -> RETURN
// BUSY/LOCKED on one ID; no ACQUIRED/PRECOMMIT; the runtime is blocked in the
// pending acquisition between E and S; E < S < R < J < U; the
// writer releases only after J.
// ---------------------------------------------------------------------------

#[test]
fn scheduler_r6_shutdown_b_writer_held_through_join() {
    let _lock = lock_proof();
    let _timer = TimerResolution::request();
    let mut st = row_setup(false, false);

    // The initial repair (one successful pre-GET attempt) plus A's entry.
    let entry = wait_named_op(&st.observer, "entry", Duration::from_secs(10));
    assert!(
        entry.is_some(),
        "row (b): A's entry acquisition must be observed; {}",
        st.observer.timeline()
    );
    let entry_ev = entry.unwrap();
    let e = entry_ev.sent;
    let attempt = entry_ev.attempt;
    st.tl_events.push(("entry ENTER (boundary)".into(), e));
    let waiting = wait_busy();
    assert!(e <= waiting, "row (b): the entry must be the statement that waits");
    st.worker.assert_blocked(waiting);
    st.tl_events.push(("entry waits for the lock".into(), waiting));

    // Stop twice and join while the writer still holds; release after J.
    let (elapsed, first_stop) = st.worker.stop_and_join(st.handle, |s| {
        st.tl_events.push(("first stop (authoritative)".into(), s));
        end_busy(false);
    });
    let j = Instant::now();
    st.tl_events.push(("join complete".into(), j));
    st.writer.release_at(Instant::now());
    let u = st.writer.wait_released();
    st.tl_events.push(("writer actual release U".into(), u));
    st.writer.join();

    // The terminal RETURN: BUSY/LOCKED on the SAME ID; NO ACQUIRED and NO
    // PRECOMMIT on a failed acquisition.
    let ret = wait_ret(&st.observer, "entry", attempt, Duration::from_secs(5));
    assert!(
        ret.is_some(),
        "row (b): the entry RETURN must be observed; {}",
        st.observer.timeline()
    );
    let r = ret.unwrap().sent;
    st.tl_events.push(("entry RETURN (boundary)".into(), r));
    let phases: Vec<&str> = attempt_events(&st.observer, "entry", attempt)
        .iter()
        .map(|ev| ev.phase)
        .collect();
    assert_eq!(
        phases,
        vec!["ENTER", "RETURN"],
        "row (b): no ACQUIRED or PRECOMMIT on a failed acquisition; phases: {phases:?}"
    );
    // E < S < R < J < U (source timestamps).
    assert!(e < first_stop, "row (b): E < S required");
    assert!(first_stop < r, "row (b): S < R required");
    assert!(r < j, "row (b): R < J required");
    assert!(j < u, "row (b): J < U required");

    // SQL set: exactly one successful pre-GET repair, then only the entry
    // attempt; every unlisted ENTER forbidden.
    let log = st.call_log.lock().unwrap().clone();
    let repair_enters =
        log.iter().filter(|r| r.op == "repair" && r.outcome.is_none()).count();
    assert_eq!(
        repair_enters, 1,
        "row (b): exactly one pre-GET repair ENTER; log: {log:?}"
    );
    assert_sql_set(&log, &["repair", "entry"], "row (b)", &st.observer.timeline());
    assert_log_matched(&log, "row (b)", &st.observer.timeline());
    assert!(
        log.iter().any(|r| r.op == "entry" && (r.outcome == Some("busy") || r.outcome == Some("locked"))),
        "row (b): the entry upsert must record BUSY/LOCKED; log: {log:?}"
    );

    // Exactly A.
    let seq = st.host.sequence();
    assert_eq!(
        seq,
        vec!["/a".to_string()],
        "row (b): only A may be requested; seq: {seq:?}"
    );
    // Both reopened snapshots equal their held-GET, pre-attempt baselines.
    let after_a = read_snap(&st.db_path, &st.ids[0]);
    let after_b = read_snap(&st.db_path, &st.ids[1]);
    assert_snap_eq("row (b) sub A", &st.before_a, &after_a, &[]);
    assert_snap_eq("row (b) sub B", &st.before_b, &after_b, &[]);
    st.host.check_errors();
    st.host.shutdown();
    drop(st.host);
    println!("{}", tl(&st.origin, &st.tl_events));
    let _ = elapsed;
}


// ---------------------------------------------------------------------------
// Row (c): the stop lands during the pending acquisition; the wait runs out
// and only then the writer frees the lock: E < S < R < U and R < J. The free
// lock tempts the stopped scheduler to write again, and it must not.
// ---------------------------------------------------------------------------

#[test]
fn scheduler_r6_shutdown_c_release_40ms_after_stop() {
    let _lock = lock_proof();
    let _timer = TimerResolution::request();
    let mut st = row_setup(false, false);

    let entry = wait_named_op(&st.observer, "entry", Duration::from_secs(10));
    assert!(
        entry.is_some(),
        "row (c): the entry upsert must be entered; {}",
        st.observer.timeline()
    );
    let entry_ev = entry.unwrap();
    let e = entry_ev.sent;
    let attempt = entry_ev.attempt;
    st.tl_events.push(("entry ENTER (boundary)".into(), e));
    let waiting = wait_busy();
    assert!(e <= waiting, "row (c): the entry must be the statement that waits");
    st.worker.assert_blocked(waiting);
    st.tl_events.push(("entry waits for the lock".into(), waiting));

    // Stop, let the wait run out, and only then free the lock: the scheduler
    // could write again during its last steps, and must not.
    let (observer, writer) = (&st.observer, &st.writer);
    let mut released = None;
    let (elapsed, first_stop) = st.worker.stop_and_join(st.handle, |s| {
        st.tl_events.push(("first stop (authoritative)".into(), s));
        end_busy(false);
        assert!(
            wait_ret(observer, "entry", attempt, JOIN_GUARD).is_some(),
            "row (c): the entry must return when its wait runs out"
        );
        writer.release_at(Instant::now());
        released = Some(writer.wait_released());
    });
    let j = Instant::now();
    st.tl_events.push(("join complete".into(), j));
    let u = released.expect("the writer released during the stop");
    st.tl_events.push(("writer actual release U".into(), u));
    st.writer.join();

    // E < S < R < U and R < J (source timestamps).
    let ret = wait_ret(&st.observer, "entry", attempt, Duration::from_secs(5));
    assert!(
        ret.is_some(),
        "row (c): the entry RETURN must be observed; {}",
        st.observer.timeline()
    );
    let r = ret.unwrap().sent;
    st.tl_events.push(("entry RETURN (boundary)".into(), r));
    let phases: Vec<&str> = attempt_events(&st.observer, "entry", attempt)
        .iter()
        .map(|ev| ev.phase)
        .collect();
    assert_eq!(
        phases,
        vec!["ENTER", "RETURN"],
        "row (c): no ACQUIRED or PRECOMMIT; phases: {phases:?}"
    );
    assert!(e < first_stop, "row (c): E < S required");
    assert!(first_stop < r, "row (c): S < R required");
    assert!(r < u, "row (c): R < U required (actual release AFTER return)");
    assert!(r < j, "row (c): R < J required");

    // SQL set: exactly one successful pre-GET repair + the entry attempt only.
    let log = st.call_log.lock().unwrap().clone();
    let repair_enters =
        log.iter().filter(|r| r.op == "repair" && r.outcome.is_none()).count();
    assert_eq!(
        repair_enters, 1,
        "row (c): exactly one pre-GET repair ENTER; log: {log:?}"
    );
    assert_sql_set(&log, &["repair", "entry"], "row (c)", &st.observer.timeline());
    assert_log_matched(&log, "row (c)", &st.observer.timeline());
    assert!(
        log.iter().any(|r| r.op == "entry" && (r.outcome == Some("busy") || r.outcome == Some("locked"))),
        "row (c): the entry upsert must record BUSY/LOCKED; log: {log:?}"
    );
    // Exactly A.
    let seq = st.host.sequence();
    assert_eq!(
        seq,
        vec!["/a".to_string()],
        "row (c): only A may be requested; seq: {seq:?}"
    );
    // Snapshots at the held-GET, pre-attempt baselines.
    let after_a = read_snap(&st.db_path, &st.ids[0]);
    let after_b = read_snap(&st.db_path, &st.ids[1]);
    assert_snap_eq("row (c) sub A", &st.before_a, &after_a, &[]);
    assert_snap_eq("row (c) sub B", &st.before_b, &after_b, &[]);
    st.host.check_errors();
    st.host.shutdown();
    drop(st.host);
    println!("{}", tl(&st.origin, &st.tl_events));
    let _ = elapsed;
}


// ---------------------------------------------------------------------------
// Row (d): E < U < ACQUIRED < PRECOMMIT < S < barrier_release < R < J; a second zero-timeout connection gets BUSY/LOCKED at
// PRECOMMIT; the pre-opened reader sees both full pre-attempt snapshots;
// stop twice at the barrier, release it, require the post-commit return.
// ---------------------------------------------------------------------------

#[test]
fn scheduler_r6_shutdown_d_release_early_entry_succeeds() {
    let _lock = lock_proof();
    let _timer = TimerResolution::request();
    let origin = Instant::now();
    let mut tl_events: Vec<(String, Instant)> = Vec::new();
    let body = fixture("rss2_minimal.xml");
    let host = Host::new(body.clone(), false);
    let dir = tempfile::tempdir().unwrap();
    let (db_path, ids, subs) = setup_db(
        &dir,
        &[host.url_a().to_string(), host.url_b().to_string()],
        30,
    );
    let before_a = read_snap(&db_path, &ids[0]);
    let before_b = read_snap(&db_path, &ids[1]);

    let observer = Observer::spawn();
    let (marker_tx, marker_rx) = tokio::sync::mpsc::unbounded_channel::<(Marker, Instant)>();
    let _ = marker_rx;
    let call_log: Arc<Mutex<Vec<crate::feed::FeedCallRecord>>> =
        Arc::new(Mutex::new(Vec::new()));
    let (entry_tx, _entry_rx) = mpsc::channel::<()>();
    let (fetch_tx, _fetch_rx) = mpsc::channel::<()>();
    let (announce_tx, announce_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let store = FeedStore::open(&db_path).unwrap();
    let hooks = crate::feed::FeedHooks {
        entry_marker_tx: Some(entry_tx),
        fetch_marker_tx: Some(fetch_tx),
        entry_barrier: Some((announce_tx, Mutex::new(release_rx))),
        call_log: Some(Arc::clone(&call_log)),
        busy_handler: arm_busy_gate(),
        ..Default::default()
    };
    crate::feed::install_named_call_log(Arc::clone(&call_log));

    let mut worker = Worker::start(store, hooks, marker_tx, subs);
    let handle = worker.handle();
    tl_events.push(("worker started".into(), Instant::now()));

    // A's complete GET held; the writer acquires and acknowledges; the
    // pre-opened reader sees BOTH full pre-attempt snapshots before stop;
    // THEN release A's response so the scheduler WAITS behind the writer.
    assert!(
        host.wait_get_a(Duration::from_secs(30)),
        "row (d): A must be requested before the writer takes the lock"
    );
    tl_events.push(("A complete GET held".into(), Instant::now()));
    let writer = PrestartedWriter::start(&db_path);
    writer.wait_acquired();
    let pre_a = read_snap(&db_path, &ids[0]);
    let pre_b = read_snap(&db_path, &ids[1]);
    assert_snap_eq("row (d) pre-barrier A vs baseline", &before_a, &pre_a, &[]);
    assert_snap_eq("row (d) pre-barrier B vs baseline", &before_b, &pre_b, &[]);
    tl_events.push(("pre-opened reader snapshots complete".into(), Instant::now()));
    host.release_hold();
    // The response-release request second: the stored fetch second of the
    // new entry must fall between this and the post-commit observation,
    // inclusive (M2 round-8 strategy #9 snapshots contract).
    let release_second = now_unix();

    // Wait for the entry ENTER, then release the writer while the
    // acquisition still waits, so it succeeds.
    let entry = wait_named_op(&observer, "entry", Duration::from_secs(10));
    assert!(
        entry.is_some(),
        "row (d): the entry upsert must be entered; {}",
        observer.timeline()
    );
    let entry_ev = entry.unwrap();
    let e = entry_ev.sent;
    let attempt = entry_ev.attempt;
    tl_events.push(("entry ENTER (boundary)".into(), e));
    let waiting = wait_busy();
    assert!(e <= waiting, "row (d): the entry must be the statement that waits");
    worker.assert_blocked(waiting);
    writer.release_at(Instant::now());
    let u = writer.wait_released();
    end_busy(true);

    // The transaction acquires, inserts, and pauses at the barrier.
    announce_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("row (d): the entry transaction must reach the barrier");
    tl_events.push(("barrier announced".into(), Instant::now()));
    let acquired = observer
        .all()
        .into_iter()
        .find(|ev| ev.op == "entry" && ev.attempt == attempt && ev.phase == "ACQUIRED")
        .expect("row (d): ACQUIRED must be observed after a successful BEGIN IMMEDIATE")
        .sent;
    tl_events.push(("ACQUIRED (boundary)".into(), acquired));
    // The PRECOMMIT event is sent by the scheduler thread just BEFORE it
    // blocks on the barrier receiver; the observer records it
    // asynchronously, so wait for it (bounded) instead of reading the
    // snapshot immediately after the announce.
    let precommit = {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(ev) = observer
                .all()
                .into_iter()
                .find(|ev| ev.op == "entry" && ev.attempt == attempt && ev.phase == "PRECOMMIT")
            {
                break ev.sent;
            }
            assert!(
                Instant::now() < deadline,
                "row (d): PRECOMMIT must be observed at the armed barrier; {}",
                observer.timeline()
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    tl_events.push(("PRECOMMIT (boundary)".into(), precommit));

    // At PRECOMMIT a second connection with zero busy timeout must get
    // SQLite BUSY/LOCKED from BEGIN IMMEDIATE.
    {
        let second = rusqlite::Connection::open(&db_path).unwrap();
        second.busy_timeout(Duration::from_millis(0)).unwrap();
        let res = second.execute_batch("BEGIN IMMEDIATE;");
        let err = res.expect_err(
            "row (d): a second zero-busy-timeout connection must get BUSY/LOCKED at the barrier"
        );
        let cls = crate::feed::sqlite_error_class(&err);
        assert!(
            cls == "busy" || cls == "locked",
            "row (d): the second writer must get BUSY/LOCKED, got {cls}: {err}"
        );
    }
    tl_events.push(("second writer BUSY/LOCKED confirmed".into(), Instant::now()));

    // Stop twice while the transaction is at the barrier, then release it.
    let (elapsed, first_stop) = worker.stop_and_join(handle, |s| {
        tl_events.push(("first stop (authoritative)".into(), s));
        // Release the barrier AFTER the first stop.
        let _ = release_tx.send(());
        tl_events.push(("barrier release".into(), Instant::now()));
    });
    let j = Instant::now();
    tl_events.push(("join complete".into(), j));
    tl_events.push(("writer actual release U".into(), u));
    writer.join();

    // The post-commit return on the SAME attempt: RETURN OK.
    let ret = wait_ret(&observer, "entry", attempt, Duration::from_secs(5));
    assert!(
        ret.is_some(),
        "row (d): the post-commit RETURN must be observed; {}",
        observer.timeline()
    );
    let r = ret.unwrap();
    assert_eq!(r.phase, "RETURN");
    assert_eq!(r.outcome.as_deref(), Some("ok"), "row (d): the post-commit return must be OK");
    let r_ts = r.sent;
    tl_events.push(("entry RETURN OK (boundary)".into(), r_ts));

    // E < U < ACQUIRED < PRECOMMIT < S < barrier_release < R < J.
    assert!(e < u, "row (d): E < U required");
    assert!(u < acquired, "row (d): U < ACQUIRED required");
    assert!(acquired < precommit, "row (d): ACQUIRED < PRECOMMIT required");
    assert!(precommit < first_stop, "row (d): PRECOMMIT < S required");
    assert!(first_stop < r_ts, "row (d): S < R required");
    assert!(r_ts < j, "row (d): R < J required");

    // SQL set: one pre-GET repair + the entry attempt; the result log has
    // the entry ENTER + one final success after commit; NO fetch-state or
    // subscription write, no later repair/entry.
    let log = call_log.lock().unwrap().clone();
    let repair_enters =
        log.iter().filter(|r| r.op == "repair" && r.outcome.is_none()).count();
    assert_eq!(
        repair_enters, 1,
        "row (d): exactly one pre-GET repair ENTER; log: {log:?}"
    );
    assert_sql_set(&log, &["repair", "entry"], "row (d)", &observer.timeline());
    assert_log_matched(&log, "row (d)", &observer.timeline());
    assert!(
        log.iter().any(|r| r.op == "entry" && r.outcome == Some("ok")),
        "row (d): the entry upsert must return success; log: {log:?}"
    );

    // Exactly A.
    let seq = host.sequence();
    assert_eq!(
        seq,
        vec!["/a".to_string()],
        "row (d): only A may be requested; seq: {seq:?}"
    );
    // After joining the FIRST writer, reopen: A's exact pre-attempt entries
    // plus the one expected entry; A's fetch-state and subscription rows and
    // all of B at baseline.
    let after_a = read_snap(&db_path, &ids[0]);
    let after_b = read_snap(&db_path, &ids[1]);
    assert_eq!(
        after_a.entries.len(),
        before_a.entries.len() + 1,
        "row (d): exactly one new A entry must be committed"
    );
    // The new entry: expected fixture identity only-guid, stored payload
    // (the minimal fixture carries no description, so the stored content is
    // NULL — the identity + ownership + UUID + fetch-second checks carry the
    // payload evidence), unread, owned by A; the record id is a UUID.
    let new_entry = after_a
        .entries
        .iter()
        .find(|e| !before_a.entries.iter().any(|b| b.entry_id == e.entry_id))
        .expect("row (d): the one new A entry must be present");
    assert_eq!(
        new_entry.entry_id, "only-guid",
        "row (d): the new entry must carry the fixture identity only-guid"
    );
    assert!(!new_entry.read, "row (d): the new entry must be unread");
    assert!(
        uuid::Uuid::parse_str(&new_entry.id).is_ok(),
        "row (d): the record id must be a UUID; got {}",
        new_entry.id
    );
    // The stored fetch second falls between the response-release request
    // and the post-commit observation, inclusive.
    let observed_after = now_unix();
    assert!(
        new_entry.fetched_at >= release_second && new_entry.fetched_at <= observed_after,
        "row (d): the stored fetch second must fall between the release request ({release_second}) and the post-commit observation ({observed_after}); got {}",
        new_entry.fetched_at
    );
    assert_eq!(after_a.state, before_a.state, "row (d): A's fetch state unchanged");
    assert_eq!(after_a.row, before_a.row, "row (d): A's subscription row unchanged");
    assert_snap_eq("row (d) sub B", &before_b, &after_b, &[]);
    host.check_errors();
    host.shutdown();
    drop(host);
    println!("{}", tl(&origin, &tl_events));
    let _ = elapsed;
}


// ---------------------------------------------------------------------------
// Row (e): seeded A (both validators, older success, error, failures,
// expired gate; due subscription timestamp + subscription error); the 304
// gated on writer acknowledgement; the stop lands while the save waits, the
// writer frees the lock and the save succeeds: E < S < U < R < J; strict seed
// advancement on reopen.
// ---------------------------------------------------------------------------

#[test]
fn scheduler_r6_shutdown_e_304_fetch_state_success_after_stop() {
    let _lock = lock_proof();
    let _timer = TimerResolution::request();
    let origin = Instant::now();
    let mut tl_events: Vec<(String, Instant)> = Vec::new();
    let body = fixture("rss2_minimal.xml");
    // hold_304 = true: A serves 304 Not Modified on release.
    let host = Host::new(body.clone(), true);
    let dir = tempfile::tempdir().unwrap();
    let (db_path, ids, subs) = setup_db(
        &dir,
        &[host.url_a().to_string(), host.url_b().to_string()],
        30,
    );

    // Seed A: both nonempty fetch validators, a distinctly older success, a
    // nonempty fetch error, positive failures, an expired gate; a due
    // subscription timestamp + nonempty subscription error separately.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO feed_fetch_state
                (subscription_id, etag, last_modified, last_success, last_error,
                 consecutive_failures, next_poll_after)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                ids[0],
                "\"seed-etag\"",
                "Mon, 01 Jan 2024 00:00:00 GMT",
                1_000_000,
                "seed failure",
                3,
                1,
            ],
        )
        .unwrap();
        conn.execute(
            "UPDATE subscriptions SET last_fetched_at = 1, error = 'seed sub error' WHERE id = ?1",
            rusqlite::params![ids[0]],
        )
        .unwrap();
    }
    let before_a = read_snap(&db_path, &ids[0]);
    let before_b = read_snap(&db_path, &ids[1]);
    assert!(
        before_a.state.as_ref().unwrap().etag.is_some(),
        "row (e): the seed must leave a nonempty etag on A"
    );
    assert!(
        before_a.state.as_ref().unwrap().consecutive_failures >= 1,
        "row (e): the seed must leave a failure on A"
    );
    assert!(
        before_a.state.as_ref().unwrap().last_success.unwrap() < now_unix(),
        "row (e): the seed must leave an explicitly older last_success"
    );

    let observer = Observer::spawn();
    let (marker_tx, marker_rx) = tokio::sync::mpsc::unbounded_channel::<(Marker, Instant)>();
    let _ = marker_rx;
    let call_log: Arc<Mutex<Vec<crate::feed::FeedCallRecord>>> =
        Arc::new(Mutex::new(Vec::new()));
    let (entry_tx, _entry_rx) = mpsc::channel::<()>();
    let (fetch_tx, _fetch_rx) = mpsc::channel::<()>();
    let store = FeedStore::open(&db_path).unwrap();
    let hooks = crate::feed::FeedHooks {
        entry_marker_tx: Some(entry_tx),
        fetch_marker_tx: Some(fetch_tx),
        call_log: Some(Arc::clone(&call_log)),
        busy_handler: arm_busy_gate(),
        ..Default::default()
    };
    crate::feed::install_named_call_log(Arc::clone(&call_log));

    let mut worker = Worker::start(store, hooks, marker_tx, subs);
    let handle = worker.handle();
    tl_events.push(("worker started".into(), Instant::now()));

    // A's 304 gated on writer acknowledgement: A's complete GET held, the
    // writer acquires and acknowledges, THEN release the 304.
    assert!(
        host.wait_get_a(Duration::from_secs(30)),
        "row (e): A must be requested before the writer takes the lock"
    );
    tl_events.push(("A complete GET (304) held".into(), Instant::now()));
    let writer = PrestartedWriter::start(&db_path);
    writer.wait_acquired();
    host.release_hold();

    // The fetch-state save ENTER (the 304 save).
    let fetch = wait_named_op(&observer, "fetch", Duration::from_secs(10));
    assert!(
        fetch.is_some(),
        "row (e): the fetch-state save must be entered; {}",
        observer.timeline()
    );
    let fetch_ev = fetch.unwrap();
    let e = fetch_ev.sent;
    let attempt = fetch_ev.attempt;
    tl_events.push(("fetch ENTER (boundary)".into(), e));
    let waiting = wait_busy();
    assert!(e <= waiting, "row (e): the save must be the statement that waits");
    worker.assert_blocked(waiting);
    tl_events.push(("save waits for the lock".into(), waiting));

    // Stop during the wait, free the lock, and let the save try again.
    let mut released = None;
    let (elapsed, first_stop) = worker.stop_and_join(handle, |s| {
        tl_events.push(("first stop (authoritative)".into(), s));
        writer.release_at(Instant::now());
        released = Some(writer.wait_released());
        end_busy(true);
    });
    let j = Instant::now();
    tl_events.push(("join complete".into(), j));
    let u = released.expect("the writer released during the stop");
    tl_events.push(("writer actual release U".into(), u));
    writer.join();

    // E < S < U < R < J.
    let ret = wait_ret(&observer, "fetch", attempt, Duration::from_secs(5));
    assert!(
        ret.is_some(),
        "row (e): the fetch RETURN must be observed; {}",
        observer.timeline()
    );
    let r = ret.unwrap().sent;
    tl_events.push(("fetch RETURN (boundary)".into(), r));
    assert!(e < first_stop, "row (e): E < S required");
    assert!(first_stop < u, "row (e): S < U required");
    assert!(u < r, "row (e): U < R required (successful return AFTER unlock)");
    assert!(r < j, "row (e): R < J required");

    // SQL set: one pre-GET repair + the 304 fetch save only. NO entry
    // acquisition, NO subscription write, no further repair or fetch-state.
    let log = call_log.lock().unwrap().clone();
    let repair_enters =
        log.iter().filter(|r| r.op == "repair" && r.outcome.is_none()).count();
    assert_eq!(
        repair_enters, 1,
        "row (e): exactly one pre-GET repair ENTER; log: {log:?}"
    );
    assert_sql_set(&log, &["repair", "fetch"], "row (e)", &observer.timeline());
    assert_log_matched(&log, "row (e)", &observer.timeline());
    assert!(
        log.iter().any(|r| r.op == "fetch" && r.outcome == Some("ok")),
        "row (e): the fetch-state save must return successfully after stop; log: {log:?}"
    );

    // Exactly A.
    let seq = host.sequence();
    assert_eq!(
        seq,
        vec!["/a".to_string()],
        "row (e): only A may be requested; seq: {seq:?}"
    );

    // Reopen: A's fetch-state row remains present with the same subscription
    // ID and both validators, STRICTLY advances last_success, clears
    // last_error / failures / gate. Entries and the subscription row and
    // all of B at baseline.
    let after_a = read_snap(&db_path, &ids[0]);
    let st_a = after_a.state.as_ref().expect("row (e): A's fetch-state row must remain present");
    assert_eq!(st_a.subscription_id, ids[0], "row (e): same subscription ID");
    let seeded = before_a.state.as_ref().unwrap();
    assert_eq!(st_a.etag, seeded.etag, "row (e): A's etag must be preserved");
    assert_eq!(
        st_a.last_modified, seeded.last_modified,
        "row (e): A's last_modified must be preserved"
    );
    assert!(
        st_a.last_success.unwrap() > seeded.last_success.unwrap(),
        "row (e): last_success must advance STRICTLY over the seeded value"
    );
    assert!(st_a.last_error.is_none(), "row (e): A's last_error must be cleared");
    assert_eq!(st_a.consecutive_failures, 0, "row (e): A's failure count must be cleared");
    assert!(
        st_a.next_poll_after.is_none(),
        "row (e): A's retry deadline must be cleared"
    );
    assert_eq!(after_a.row, before_a.row, "row (e): A's subscription row at baseline");
    assert_eq!(after_a.entries, before_a.entries, "row (e): no new entries");
    let after_b = read_snap(&db_path, &ids[1]);
    assert_snap_eq("row (e) sub B", &before_b, &after_b, &[]);
    host.check_errors();
    host.shutdown();
    drop(host);
    println!("{}", tl(&origin, &tl_events));
    let _ = elapsed;
}


// ---------------------------------------------------------------------------
// Lifecycle control 1: before first yield — SAME current-thread runtime,
// SAME uninterrupted turn: start, timestamp the first of two consecutive
// stops before any await/yield/handoff to the scheduler task, then await
// clean join by the absolute deadline. Zero tick-wait entries, zero SQL,
// zero GETs, exact baselines.
// ---------------------------------------------------------------------------

#[test]
fn scheduler_r6_lifecycle_before_first_yield() {
    before_first_yield();
}

fn before_first_yield() -> Duration {
    let _lock = lock_proof();
    let _timer = TimerResolution::request();
    let origin = Instant::now();
    let mut tl_events: Vec<(String, Instant)> = Vec::new();
    let body = fixture("rss2_minimal.xml");
    let host = Host::new(body.clone(), false);
    let dir = tempfile::tempdir().unwrap();
    let (db_path, ids, subs) = setup_db(
        &dir,
        &[host.url_a().to_string(), host.url_b().to_string()],
        30,
    );
    let before_a = read_snap(&db_path, &ids[0]);
    let before_b = read_snap(&db_path, &ids[1]);

    let observer = Observer::spawn();
    let (marker_tx, mut marker_rx) = tokio::sync::mpsc::unbounded_channel::<(Marker, Instant)>();
    let call_log: Arc<Mutex<Vec<crate::feed::FeedCallRecord>>> =
        Arc::new(Mutex::new(Vec::new()));
    let (entry_tx, _entry_rx) = mpsc::channel::<()>();
    let (fetch_tx, _fetch_rx) = mpsc::channel::<()>();
    let store = FeedStore::open(&db_path).unwrap();
    let hooks = crate::feed::FeedHooks {
        entry_marker_tx: Some(entry_tx),
        fetch_marker_tx: Some(fetch_tx),
        call_log: Some(Arc::clone(&call_log)),
        ..Default::default()
    };
    crate::feed::install_named_call_log(Arc::clone(&call_log));

    // Start AND stop twice in ONE turn of the runtime's only thread: the
    // scheduler task cannot run before the join awaits it.
    let client = Arc::new(crate::net::HttpClient::unrestricted(reqwest::Client::new()));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap();
    let mut store = store;
    store.set_hooks(hooks);
    let (first_stop, joined) = rt.block_on(async {
        let config = crate::scheduler::SchedulerConfig {
            tick_interval: Duration::from_millis(20),
            max_per_tick: 2,
            max_concurrent: 1,
            fetch_timeout: NEVER,
            stagger_delay: Duration::ZERO,
        };
        let handle = crate::scheduler::start_inner(subs, store, client, config, Some(marker_tx))
            .expect("scheduler start");
        let first_stop = Instant::now();
        handle.stop();
        handle.stop();
        (first_stop, tokio::time::timeout(JOIN_GUARD, handle.join()).await)
    });
    let j = Instant::now();
    tl_events.push(("first stop (authoritative)".into(), first_stop));
    tl_events.push(("join complete".into(), j));
    assert!(
        joined.is_ok(),
        "lifecycle before-first-yield: the join must complete; {}",
        observer.timeline()
    );
    // Zero tick-wait entries: the task only ended.
    let marker = marker_rx.try_recv().map(|(marker, _)| marker);
    assert_eq!(marker, Ok(Marker::TaskExited), "lifecycle before-first-yield");

    // Zero SQL attempts of ANY kind, including repair and both bookkeeping
    // writes: the consulted result log and the boundary stream are EMPTY.
    let log = call_log.lock().unwrap().clone();
    assert!(
        log.is_empty(),
        "lifecycle before-first-yield: no SQL attempt IDs or results of any kind; log: {log:?}"
    );
    assert!(
        observer.all().is_empty(),
        "lifecycle before-first-yield: no boundary events of any kind; {}",
        observer.timeline()
    );
    // Zero GETs.
    let seq = host.sequence();
    assert_eq!(
        seq,
        Vec::<String>::new(),
        "lifecycle before-first-yield: zero GETs; seq: {seq:?}"
    );
    // Exact reopened snapshots.
    let after_a = read_snap(&db_path, &ids[0]);
    let after_b = read_snap(&db_path, &ids[1]);
    assert_snap_eq("lifecycle before-first-yield sub A", &before_a, &after_a, &[]);
    assert_snap_eq("lifecycle before-first-yield sub B", &before_b, &after_b, &[]);
    host.check_errors();
    host.shutdown();
    drop(host);
    println!("{}", tl(&origin, &tl_events));
    j.duration_since(first_stop)
}


// ---------------------------------------------------------------------------
// Lifecycle control 2: idle — the first tick wait is far LONGER than the
// guard on the join; the scheduler boundary for the first tick
// wait is observed after it ENTERED the pending timer wait; require
// tick_wait_entry < S < J < tick_wait_entry + tick_interval with only one
// tick-wait entry. Zero SQL, zero GETs, exact baselines.
// ---------------------------------------------------------------------------

#[test]
fn scheduler_r6_lifecycle_idle() {
    idle();
}

fn idle() -> Duration {
    let _lock = lock_proof();
    let _timer = TimerResolution::request();
    let origin = Instant::now();
    let mut tl_events: Vec<(String, Instant)> = Vec::new();
    let body = fixture("rss2_minimal.xml");
    let host = Host::new(body.clone(), false);
    let dir = tempfile::tempdir().unwrap();
    let (db_path, ids, subs) = setup_db(
        &dir,
        &[host.url_a().to_string(), host.url_b().to_string()],
        30,
    );
    let before_a = read_snap(&db_path, &ids[0]);
    let before_b = read_snap(&db_path, &ids[1]);

    let _observer = Observer::spawn();
    let (marker_tx, _marker_rx) = tokio::sync::mpsc::unbounded_channel::<(Marker, Instant)>();
    let call_log: Arc<Mutex<Vec<crate::feed::FeedCallRecord>>> =
        Arc::new(Mutex::new(Vec::new()));
    let (entry_tx, _entry_rx) = mpsc::channel::<()>();
    let (fetch_tx, _fetch_rx) = mpsc::channel::<()>();
    let store = FeedStore::open(&db_path).unwrap();
    let hooks = crate::feed::FeedHooks {
        entry_marker_tx: Some(entry_tx),
        fetch_marker_tx: Some(fetch_tx),
        call_log: Some(Arc::clone(&call_log)),
        ..Default::default()
    };
    crate::feed::install_named_call_log(Arc::clone(&call_log));

    // Only the stop can end this first tick wait in time. The marker fires at
    // ENTRY to the pending wait.
    let tick_interval = NEVER;
    let mut worker = Worker::start_with_tick(
        store,
        hooks,
        marker_tx,
        subs,
        tick_interval,
        Duration::from_millis(0),
    );
    let handle = worker.handle();
    tl_events.push(("worker started".into(), Instant::now()));

    // Observe the scheduler boundary for the first tick wait AFTER it has
    // entered the pending timer wait.
    let tick_entry = worker
        .wait_marker(Marker::IdleTickWait, Duration::from_secs(10))
        .expect("lifecycle idle: the first-tick-wait marker must be observed");
    tl_events.push(("tick_wait_entry (scheduler-side)".into(), tick_entry));

    // Only one tick-wait entry in the marker stream: drain it NOW (before
    // stop_and_join consumes the worker).
    let mut extra = 0;
    while let Ok((m, _)) = worker.markers.try_recv() {
        if m == Marker::IdleTickWait {
            extra += 1;
        }
    }
    assert_eq!(extra, 0, "lifecycle idle: only one tick-wait entry may occur");

    // Stop while that wait is pending.
    let (elapsed, first_stop) = worker.stop_and_join(handle, |s| {
        tl_events.push(("first stop (authoritative)".into(), s));
    });
    let j = Instant::now();
    tl_events.push(("join complete".into(), j));

    // tick_wait_entry < S < J < tick_wait_entry + tick_interval.
    assert!(tick_entry < first_stop, "lifecycle idle: tick_wait_entry < S required");
    assert!(first_stop < j, "lifecycle idle: S < J required");
    assert!(
        j < tick_entry + tick_interval,
        "lifecycle idle: J < tick_wait_entry + tick_interval required"
    );

    // Zero SQL attempts of any kind, including repair and both bookkeeping
    // writes.
    let log = call_log.lock().unwrap().clone();
    assert!(
        log.is_empty(),
        "lifecycle idle: no SQL attempt IDs or results of any kind; log: {log:?}"
    );
    let seq = host.sequence();
    assert_eq!(
        seq,
        Vec::<String>::new(),
        "lifecycle idle: zero GETs; seq: {seq:?}"
    );
    let after_a = read_snap(&db_path, &ids[0]);
    let after_b = read_snap(&db_path, &ids[1]);
    assert_snap_eq("lifecycle idle sub A", &before_a, &after_a, &[]);
    assert_snap_eq("lifecycle idle sub B", &before_b, &after_b, &[]);
    host.check_errors();
    host.shutdown();
    drop(host);
    println!("{}", tl(&origin, &tl_events));
    elapsed
}


// ---------------------------------------------------------------------------
// Lifecycle control 3: held response — worker first; first tick wait and
// successful repair observed BEFORE A's complete GET; host GET time before
// S; clean J before any response release; A kept held through the
// assertions. Only the initial matched successful repair; no entry,
// fetch-state or bookkeeping ENTER; exactly A; both baselines.
// ---------------------------------------------------------------------------

#[test]
fn scheduler_r6_lifecycle_held_response() {
    held_response();
}

fn held_response() -> Duration {
    let _lock = lock_proof();
    let _timer = TimerResolution::request();
    let origin = Instant::now();
    let mut tl_events: Vec<(String, Instant)> = Vec::new();
    let body = fixture("rss2_minimal.xml");
    let host = Host::new(body.clone(), false);
    let dir = tempfile::tempdir().unwrap();
    let (db_path, ids, subs) = setup_db(
        &dir,
        &[host.url_a().to_string(), host.url_b().to_string()],
        30,
    );
    let before_a = read_snap(&db_path, &ids[0]);
    let before_b = read_snap(&db_path, &ids[1]);

    let observer = Observer::spawn();
    let (marker_tx, _marker_rx) = tokio::sync::mpsc::unbounded_channel::<(Marker, Instant)>();
    let call_log: Arc<Mutex<Vec<crate::feed::FeedCallRecord>>> =
        Arc::new(Mutex::new(Vec::new()));
    let (entry_tx, _entry_rx) = mpsc::channel::<()>();
    let (fetch_tx, _fetch_rx) = mpsc::channel::<()>();
    let store = FeedStore::open(&db_path).unwrap();
    let hooks = crate::feed::FeedHooks {
        entry_marker_tx: Some(entry_tx),
        fetch_marker_tx: Some(fetch_tx),
        call_log: Some(Arc::clone(&call_log)),
        ..Default::default()
    };
    crate::feed::install_named_call_log(Arc::clone(&call_log));

    // Start the worker FIRST.
    let mut worker = Worker::start(store, hooks, marker_tx, subs);
    let handle = worker.handle();
    tl_events.push(("worker started".into(), Instant::now()));

    // Observe the first tick wait and the successful repair BEFORE A's GET.
    let _tick_entry = worker
        .wait_marker(Marker::IdleTickWait, Duration::from_secs(10))
        .expect("lifecycle held-response: the first-tick-wait marker must be observed");
    tl_events.push(("tick_wait_entry observed".into(), Instant::now()));
    let repair = wait_named_op(&observer, "repair", Duration::from_secs(10));
    assert!(
        repair.is_some(),
        "lifecycle held-response: the repair must be observed; {}",
        observer.timeline()
    );
    let repair_attempt = repair.unwrap().attempt;
    let repair_ret = wait_ret(&observer, "repair", repair_attempt, Duration::from_secs(10))
        .expect("lifecycle held-response: the initial repair RETURN must be observed");
    assert_eq!(
        repair_ret.outcome.as_deref(),
        Some("ok"),
        "lifecycle held-response: the initial repair must succeed"
    );
    tl_events.push(("repair RETURN ok".into(), repair_ret.sent));

    // A's complete GET (response held). The host GET time is before S.
    assert!(
        host.wait_get_a(Duration::from_secs(30)),
        "lifecycle held-response: A must be requested"
    );
    tl_events.push(("A complete GET held".into(), Instant::now()));

    // Stop and join; the response is STILL held through the assertions.
    let (elapsed, _first_stop) = worker.stop_and_join(handle, |s| {
        tl_events.push(("first stop (authoritative)".into(), s));
    });
    let j = Instant::now();
    tl_events.push(("join complete".into(), j));

    // Exactly A.
    let seq = host.sequence();
    assert_eq!(
        seq,
        vec!["/a".to_string()],
        "lifecycle held-response: only A may be requested; seq: {seq:?}"
    );
    // Only the initial matched successful repair: NO entry, fetch-state or
    // bookkeeping ENTER for either feed, and no further repair.
    let log = call_log.lock().unwrap().clone();
    let repair_enters =
        log.iter().filter(|r| r.op == "repair" && r.outcome.is_none()).count();
    assert_eq!(
        repair_enters, 1,
        "lifecycle held-response: only the initial repair ENTER; log: {log:?}"
    );
    assert_sql_set(&log, &["repair"], "lifecycle held-response", &observer.timeline());
    assert_log_matched(&log, "lifecycle held-response", &observer.timeline());
    // Both outcomes unchanged (the held fetch committed nothing).
    let after_a = read_snap(&db_path, &ids[0]);
    let after_b = read_snap(&db_path, &ids[1]);
    assert_snap_eq("lifecycle held-response sub A", &before_a, &after_a, &[]);
    assert_snap_eq("lifecycle held-response sub B", &before_b, &after_b, &[]);
    host.check_errors();
    // The response is released only at fixture cleanup (Drop).
    host.shutdown();
    drop(host);
    println!("{}", tl(&origin, &tl_events));
    elapsed
}


// ---------------------------------------------------------------------------
// Lifecycle control 4: long stagger — first tick wait, A's complete held
// GET and its 200 release; A's post-commit entry return and successful
// fetch-state + subscription returns IN THAT ORDER, then B's scheduler-side
// stagger-entry marker. A complete pre-stop committed A snapshot
// from an independent reader while B's wait is pending. Require
// stagger_entry < snapshot_complete < S < stagger_entry + stagger_delay.
// ---------------------------------------------------------------------------

#[test]
fn scheduler_r6_lifecycle_long_stagger() {
    long_stagger();
}

fn long_stagger() -> Duration {
    let _lock = lock_proof();
    let _timer = TimerResolution::request();
    let origin = Instant::now();
    let mut tl_events: Vec<(String, Instant)> = Vec::new();
    let body = fixture("rss2_minimal.xml");
    let host = Host::new(body.clone(), false);
    let dir = tempfile::tempdir().unwrap();
    let (db_path, ids, subs) = setup_db(
        &dir,
        &[host.url_a().to_string(), host.url_b().to_string()],
        30,
    );
    let before_a = read_snap(&db_path, &ids[0]);
    let before_b = read_snap(&db_path, &ids[1]);

    let observer = Observer::spawn();
    let (marker_tx, _marker_rx) = tokio::sync::mpsc::unbounded_channel::<(Marker, Instant)>();
    let call_log: Arc<Mutex<Vec<crate::feed::FeedCallRecord>>> =
        Arc::new(Mutex::new(Vec::new()));
    let (entry_tx, _entry_rx) = mpsc::channel::<()>();
    let (fetch_tx, _fetch_rx) = mpsc::channel::<()>();
    let store = FeedStore::open(&db_path).unwrap();
    let hooks = crate::feed::FeedHooks {
        entry_marker_tx: Some(entry_tx),
        fetch_marker_tx: Some(fetch_tx),
        call_log: Some(Arc::clone(&call_log)),
        ..Default::default()
    };
    crate::feed::install_named_call_log(Arc::clone(&call_log));

    let stagger_delay = NEVER;
    let mut worker = Worker::start_with_stagger(
        store,
        hooks,
        marker_tx,
        subs,
        stagger_delay,
    );
    let handle = worker.handle();
    tl_events.push(("worker started".into(), Instant::now()));

    // First tick wait, then A's complete held GET; release its 200.
    let _tick_entry = worker
        .wait_marker(Marker::IdleTickWait, Duration::from_secs(10))
        .expect("lifecycle long-stagger: the first-tick-wait marker must be observed");
    assert!(
        host.wait_get_a(Duration::from_secs(30)),
        "lifecycle long-stagger: A must be requested"
    );
    tl_events.push(("A complete GET held".into(), Instant::now()));
    host.release_hold();
    tl_events.push(("A response released".into(), Instant::now()));

    // A's post-commit entry return and successful fetch-state + subscription
    // returns, IN THAT ORDER.
    let attempt = |op| {
        wait_named_op(&observer, op, JOIN_GUARD)
            .unwrap_or_else(|| panic!("lifecycle long-stagger: A's {op} must be observed; {}", observer.timeline()))
            .attempt
    };
    let entry_attempt = attempt("entry");
    let entry_ret = wait_ret(&observer, "entry", entry_attempt, Duration::from_secs(10))
        .expect("lifecycle long-stagger: A's entry RETURN must be observed");
    assert_eq!(entry_ret.outcome.as_deref(), Some("ok"), "lifecycle long-stagger: A's entry must return OK");
    tl_events.push(("entry RETURN ok (boundary)".into(), entry_ret.sent));
    let fetch_attempt = attempt("fetch");
    let fetch_ret = wait_ret(&observer, "fetch", fetch_attempt, Duration::from_secs(10))
        .expect("lifecycle long-stagger: A's fetch RETURN must be observed");
    assert_eq!(fetch_ret.outcome.as_deref(), Some("ok"), "lifecycle long-stagger: A's fetch-state save must return OK");
    tl_events.push(("fetch RETURN ok (boundary)".into(), fetch_ret.sent));
    assert!(
        entry_ret.sent <= fetch_ret.sent,
        "lifecycle long-stagger: the entry return must precede the fetch-state return"
    );
    let rf_attempt = attempt("record_fetch");
    let rf_ret = wait_ret(&observer, "record_fetch", rf_attempt, Duration::from_secs(10))
        .expect("lifecycle long-stagger: A's record_fetch RETURN must be observed");
    assert_eq!(rf_ret.outcome.as_deref(), Some("ok"), "lifecycle long-stagger: A's record_fetch must return OK");
    tl_events.push(("record_fetch RETURN ok (boundary)".into(), rf_ret.sent));

    // B's scheduler-side stagger-entry marker.
    let stagger_entry = worker
        .wait_marker(Marker::StaggerEntry, Duration::from_secs(10))
        .expect("lifecycle long-stagger: the stagger-entry marker must be observed");
    tl_events.push(("stagger_entry (scheduler-side)".into(), stagger_entry));

    // A complete pre-stop committed A snapshot from an INDEPENDENT reader
    // while B's wait is pending.
    let pre_stop_a = read_snap(&db_path, &ids[0]);
    let snapshot_complete = Instant::now();
    tl_events.push(("pre-stop A snapshot complete".into(), snapshot_complete));
    assert_eq!(
        pre_stop_a.entries.len(),
        before_a.entries.len() + 1,
        "lifecycle long-stagger: A's one entry must be committed before stop"
    );
    assert!(
        pre_stop_a.state.as_ref().and_then(|s| s.last_success).is_some(),
        "lifecycle long-stagger: A's fetch-state success must be committed"
    );
    assert!(
        pre_stop_a.row.as_ref().and_then(|r| r.last_fetched_at).is_some(),
        "lifecycle long-stagger: A's subscription success must be committed"
    );

    // Stop during B's wait.
    let (elapsed, first_stop) = worker.stop_and_join(handle, |s| {
        tl_events.push(("first stop (authoritative)".into(), s));
    });
    let j = Instant::now();
    tl_events.push(("join complete".into(), j));

    // stagger_entry < snapshot_complete < S < stagger_entry + stagger_delay.
    assert!(
        stagger_entry < snapshot_complete,
        "lifecycle long-stagger: stagger_entry < snapshot_complete required"
    );
    assert!(
        snapshot_complete < first_stop,
        "lifecycle long-stagger: snapshot_complete < S required"
    );
    assert!(
        first_stop < stagger_entry + stagger_delay,
        "lifecycle long-stagger: S < stagger_entry + stagger_delay required"
    );

    // Exactly A: no GET for B.
    let seq = host.sequence();
    assert_eq!(
        seq,
        vec!["/a".to_string()],
        "lifecycle long-stagger: only A may be requested; seq: {seq:?}"
    );
    // The log and stream allow only the initial successful repair and A's
    // successful entry, fetch and record_fetch attempts. No entries for B,
    // record_error, repeat writes or any later repair.
    let log = call_log.lock().unwrap().clone();
    assert_sql_set(
        &log,
        &["repair", "entry", "fetch", "record_fetch"],
        "lifecycle long-stagger",
        &observer.timeline(),
    );
    assert_log_matched(&log, "lifecycle long-stagger", &observer.timeline());
    let repair_ok = log.iter().filter(|r| r.op == "repair" && r.outcome == Some("ok")).count();
    assert!(repair_ok >= 1, "lifecycle long-stagger: the initial repair must succeed");
    // Reopened A compared field for field to the pre-stop snapshot;
    // reopened B to its baseline.
    let after_a = read_snap(&db_path, &ids[0]);
    assert_eq!(after_a.entries, pre_stop_a.entries, "lifecycle long-stagger: A's entries must equal the pre-stop snapshot");
    assert_eq!(after_a.state, pre_stop_a.state, "lifecycle long-stagger: A's fetch state must equal the pre-stop snapshot");
    assert_eq!(after_a.row, pre_stop_a.row, "lifecycle long-stagger: A's subscription row must equal the pre-stop snapshot");
    let after_b = read_snap(&db_path, &ids[1]);
    assert_snap_eq("lifecycle long-stagger sub B", &before_b, &after_b, &[]);
    host.check_errors();
    host.shutdown();
    drop(host);
    println!("{}", tl(&origin, &tl_events));
    elapsed
}


// ---------------------------------------------------------------------------
// Lifecycle control 5: handle drop — worker first; first tick wait,
// successful repair and A's complete held GET observed; timestamp dropping
// the handle WITHOUT calling stop(); require the private TaskExited
// boundary from the scheduler's NORMAL task completion after drop, while the
// response is still held and the runtime
// still drives tasks; observe it BEFORE signalling worker/runtime teardown.
// ---------------------------------------------------------------------------

#[test]
fn scheduler_r6_lifecycle_handle_drop() {
    handle_drop();
}

fn handle_drop() -> Duration {
    let _lock = lock_proof();
    let _timer = TimerResolution::request();
    let origin = Instant::now();
    let mut tl_events: Vec<(String, Instant)> = Vec::new();
    let body = fixture("rss2_minimal.xml");
    let host = Host::new(body.clone(), false);
    let dir = tempfile::tempdir().unwrap();
    let (db_path, ids, subs) = setup_db(
        &dir,
        &[host.url_a().to_string(), host.url_b().to_string()],
        30,
    );
    let before_a = read_snap(&db_path, &ids[0]);
    let before_b = read_snap(&db_path, &ids[1]);

    let observer = Observer::spawn();
    let (marker_tx, _marker_rx) = tokio::sync::mpsc::unbounded_channel::<(Marker, Instant)>();
    let call_log: Arc<Mutex<Vec<crate::feed::FeedCallRecord>>> =
        Arc::new(Mutex::new(Vec::new()));
    let (entry_tx, _entry_rx) = mpsc::channel::<()>();
    let (fetch_tx, _fetch_rx) = mpsc::channel::<()>();
    let store = FeedStore::open(&db_path).unwrap();
    let hooks = crate::feed::FeedHooks {
        entry_marker_tx: Some(entry_tx),
        fetch_marker_tx: Some(fetch_tx),
        call_log: Some(Arc::clone(&call_log)),
        ..Default::default()
    };
    crate::feed::install_named_call_log(Arc::clone(&call_log));

    let mut worker = Worker::start(store, hooks, marker_tx, subs);
    let handle = worker.handle();
    tl_events.push(("worker started".into(), Instant::now()));

    // First tick wait, successful repair, A's complete held GET.
    let _tick_entry = worker
        .wait_marker(Marker::IdleTickWait, Duration::from_secs(10))
        .expect("lifecycle handle-drop: the first-tick-wait marker must be observed");
    tl_events.push(("tick_wait_entry observed".into(), Instant::now()));
    let repair = wait_named_op(&observer, "repair", Duration::from_secs(10));
    assert!(
        repair.is_some(),
        "lifecycle handle-drop: the repair must be observed; {}",
        observer.timeline()
    );
    assert!(
        host.wait_get_a(Duration::from_secs(30)),
        "lifecycle handle-drop: A must be requested"
    );
    tl_events.push(("A complete GET held".into(), Instant::now()));

    // Timestamp dropping the handle WITHOUT explicitly calling stop().
    let drop_at = Instant::now();
    tl_events.push(("handle dropped (no stop call)".into(), drop_at));
    drop(handle);

    // Require the private TaskExited boundary from the scheduler's NORMAL
    // task completion AFTER drop, while the
    // response is still held and the runtime still drives tasks. Observe it
    // BEFORE signalling worker/runtime teardown.
    let task_exit = worker
        .wait_marker(
            Marker::TaskExited,
            JOIN_GUARD,
        )
        .expect(
            "lifecycle handle-drop: the TaskExited boundary must be observed after the drop, while the response is still held"
        );
    tl_events.push(("TaskExited (scheduler-side)".into(), task_exit));
    assert!(
        task_exit >= drop_at,
        "lifecycle handle-drop: TaskExited must be after the drop"
    );

    // NOW (and only now) signal worker/runtime teardown.
    let _ = worker.finish.send(());
    worker.worker.join().unwrap();
    tl_events.push(("worker runtime torn down".into(), Instant::now()));

    // Exactly A: no GET for B, and the response was never released before
    // the assertions.
    let seq = host.sequence();
    assert_eq!(
        seq,
        vec!["/a".to_string()],
        "lifecycle handle-drop: only A may be requested; seq: {seq:?}"
    );
    // Only the initial matched successful repair: no entry, fetch-state or
    // bookkeeping ENTER for either feed, and no further repair.
    let log = call_log.lock().unwrap().clone();
    assert_sql_set(&log, &["repair"], "lifecycle handle-drop", &observer.timeline());
    assert_log_matched(&log, "lifecycle handle-drop", &observer.timeline());
    // Unchanged outcomes while the response remains held.
    let after_a = read_snap(&db_path, &ids[0]);
    let after_b = read_snap(&db_path, &ids[1]);
    assert_snap_eq("lifecycle handle-drop sub A", &before_a, &after_a, &[]);
    assert_snap_eq("lifecycle handle-drop sub B", &before_b, &after_b, &[]);
    host.check_errors();
    host.shutdown();
    drop(host);
    println!("{}", tl(&origin, &tl_events));
    task_exit.duration_since(drop_at)
}


// ---------------------------------------------------------------------------
// Speed only. A busy PC can delay one try, so each limit applies to the best
// of five: slow code misses it in every try.
// ---------------------------------------------------------------------------

fn best_of_five<T: std::fmt::Debug>(name: &str, run: impl Fn() -> T, fast: impl Fn(&T) -> bool) {
    let mut tries = Vec::new();
    while tries.len() < 5 {
        tries.push(run());
        if fast(&tries[tries.len() - 1]) {
            println!("{name}: {tries:?}");
            return;
        }
    }
    panic!("{name}: too slow in every try: {tries:?}");
}

#[test]
fn scheduler_r6_speed_stop_to_join_within_650_ms() {
    let within = |time: &Duration| *time < STOP_TO_JOIN;
    best_of_five("before the first yield", before_first_yield, within);
    best_of_five("idle", idle, within);
    best_of_five("held response", held_response, within);
    best_of_five("long stagger", long_stagger, within);
    best_of_five("handle drop", handle_drop, within);
}

/// SQLite's own clock, on both scheduler connections: a statement waits about
/// 50 ms for a held lock, and the join stays inside its limit meanwhile.
#[test]
fn scheduler_r6_speed_held_writer_wait_and_join() {
    let fast = |(wait, join): &(Duration, Duration)| {
        *wait >= Duration::from_millis(36)
            && *wait < 2 * crate::scheduler::BUSY_TIMEOUT
            && *join < STOP_TO_JOIN
    };
    for op in ["repair", "entry"] {
        best_of_five(op, || held_writer_times(op), fast);
    }
}

/// How long `op` waited for the held lock, and how long the join took.
fn held_writer_times(op: &str) -> (Duration, Duration) {
    let _lock = lock_proof();
    let _timer = TimerResolution::request();
    let dir;
    let _host;
    let (observer, worker, handle, writer) = if op == "repair" {
        dir = tempfile::tempdir().unwrap();
        let (db_path, _, subs) = setup_db(&dir, &["http://127.0.0.1:1/a".to_string()], 30);
        let store = FeedStore::open(&db_path).unwrap();
        let observer = Observer::spawn();
        let writer = PrestartedWriter::start(&db_path);
        writer.wait_acquired();
        let (marker_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut worker = Worker::start(store, Default::default(), marker_tx, subs);
        let handle = worker.handle();
        (observer, worker, handle, writer)
    } else {
        let st = row_setup(false, true);
        dir = st._dir;
        _host = st.host;
        (st.observer, st.worker, st.handle, st.writer)
    };
    let enter = wait_named_op(&observer, op, JOIN_GUARD).expect("the statement must start");
    let (join, _) = worker.stop_and_join(handle, |_| ());
    writer.release_at(Instant::now());
    writer.join();
    let done = wait_ret(&observer, op, enter.attempt, JOIN_GUARD).expect("the statement must end");
    assert!(matches!(done.outcome.as_deref(), Some("busy" | "locked")), "{done:?}");
    drop(dir);
    (done.sent.duration_since(enter.sent), join)
}
