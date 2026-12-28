//! Before a vault closes in an orderly way (lock by any path, switch, quit, window close, restart),
//! the window is asked to write what it still holds: drafts of open edits, pending canvas changes and
//! the layout. The window answers `flush_done` twice: at once that it heard the question
//! (`writing`), and when the writing is over whether anything is left unwritten.
//!
//! The two answers tell a window that is gone or hangs from one that is alive and still writing. A
//! window that does not say "heard" within [`HEARD`] holds nothing back. A window that heard is
//! waited for while it writes: up to [`WRITE`] when the person asked for the closing, and if the
//! result does not come by then the work counts as unwritten and the vault stays open. A closing that
//! happens whatever the answer (a lock that comes by itself, "Close anyway") waits [`ANYWAY`] at most.
use crate::services::ClipError;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager};

/// How long the window has to say that it heard. Long enough for a busy window, short enough that
/// nobody notices a lock or a Quit that waited for a window that is gone.
pub(crate) const HEARD: Duration = Duration::from_millis(1500);
/// How long a window that heard may write before a closing the person asked for (Quit, lock, switch,
/// closing the window, a restart for a migration). After it the work counts as unwritten.
pub(crate) const WRITE: Duration = Duration::from_secs(30);
/// The same for a closing that goes on whatever the answer: a lock that comes by itself (idle, Win+L,
/// sleep) and "Close anyway". The vault closes at the end of it, written or not.
pub(crate) const ANYWAY: Duration = Duration::from_secs(5);

/// What the window said to "write what is unsaved now".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// Everything is in the vault.
    Written,
    /// Something could not be written. A Quit, lock or switch the person asked for does not go on.
    Unsaved,
    /// The window heard and was still writing when the wait ended. Nothing says that its work is in
    /// the vault, so it counts as unwritten.
    Writing,
    /// The window did not even say that it heard, or there is no window that listens. Nobody is
    /// locked in by a window that hangs: the closing goes on.
    Silent,
}

/// The window's words about one question.
enum Word {
    Heard,
    Done { unsaved: bool },
    /// Not the window's: a lock that comes by itself wants the turn of whoever waits here.
    Hurry,
}

#[derive(Default)]
pub(crate) struct Flush {
    next: AtomicU64,
    waiting: Mutex<HashMap<u64, mpsc::Sender<Word>>>,
    /// The closings the window was told of and that have not ended. The window takes no input while
    /// its closing is here, whatever its own clock says.
    open: Mutex<HashSet<u64>>,
    /// The window said it listens. Before that nothing can be unsaved, and nobody would answer.
    listening: AtomicBool,
}

impl Flush {
    /// Asks through `send` and waits: `heard` for the window's word that it heard, and from the
    /// question on `write` for the result. Also answers the token it asked with (0 when nobody was
    /// asked), which names this closing to the window. The closing stays open until [`Flush::end`].
    pub(crate) fn ask(&self, heard: Duration, write: Duration, send: impl FnOnce(u64) -> bool) -> (Answer, u64) {
        if !self.listening.load(Ordering::Acquire) {
            return (Answer::Silent, 0);
        }
        let token = self.next.fetch_add(1, Ordering::AcqRel) + 1;
        let (done, answered) = mpsc::channel();
        self.waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token, done);
        self.open.lock().unwrap_or_else(|e| e.into_inner()).insert(token);
        let asked = Instant::now();
        let answer = if send(token) {
            let mut alive = false;
            loop {
                let limit = if alive { write } else { heard.min(write) };
                match answered.recv_timeout(limit.saturating_sub(asked.elapsed())) {
                    Ok(Word::Done { unsaved: true }) => break Answer::Unsaved,
                    Ok(Word::Done { unsaved: false }) => break Answer::Written,
                    Ok(Word::Heard) => alive = true,
                    // Whoever gives its turn away has not seen the work written.
                    Ok(Word::Hurry) => break Answer::Writing,
                    Err(_) if alive => break Answer::Writing,
                    Err(_) => break Answer::Silent,
                }
            }
        } else {
            Answer::Silent
        };
        self.waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&token);
        (answer, token)
    }
    /// The window's answer. Without a token it says "I have started and listen". `writing`: it heard
    /// the question and writes; the result follows.
    pub(crate) fn done(&self, token: Option<u64>, writing: bool, unsaved: bool) {
        self.listening.store(true, Ordering::Release);
        if let Some(token) = token {
            let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
            if writing {
                if let Some(done) = waiting.get(&token) {
                    let _ = done.send(Word::Heard);
                }
            } else if let Some(done) = waiting.remove(&token) {
                let _ = done.send(Word::Done { unsaved });
            }
        }
    }
    /// The closing is over, with the session changed or not.
    pub(crate) fn end(&self, token: u64) {
        self.open.lock().unwrap_or_else(|e| e.into_inner()).remove(&token);
    }
    /// Whether the closing that was asked with this token still runs.
    pub(crate) fn closing(&self, token: u64) -> bool {
        self.open.lock().unwrap_or_else(|e| e.into_inner()).contains(&token)
    }
    /// A lock that comes by itself found the turn taken by a closing that waits for the window. That
    /// wait ends now, as "still writing": the closing the person asked for does not happen, and the
    /// lock gets its turn within moments instead of after [`WRITE`].
    pub(crate) fn hurry(&self) {
        for done in self.waiting.lock().unwrap_or_else(|e| e.into_inner()).values() {
            let _ = done.send(Word::Hurry);
        }
    }
}

/// A closing that the window was told of. The window takes no input while it lasts. When this value
/// goes, the window is told that the closing has ended, whether the session changed or not, so the
/// freeze lasts exactly as long as the closing and never longer.
pub(crate) struct Closing {
    app: tauri::AppHandle,
    token: u64,
    pub(crate) answer: Answer,
}
/// The window could not write everything, or was still writing when the wait ended, and nobody said
/// "close anyway": a Quit, lock or switch the person asked for does not go on. A window that is
/// silent holds nothing.
pub(crate) fn held(answer: Answer, anyway: bool) -> bool {
    matches!(answer, Answer::Unsaved | Answer::Writing) && !anyway
}
impl Closing {
    pub(crate) fn held(&self, anyway: bool) -> bool {
        held(self.answer, anyway)
    }
    /// The app ends or restarts now and takes the window with it: the window is never told that this
    /// closing ended, and takes no input until it is gone.
    pub(crate) fn keep(mut self) {
        self.token = 0;
    }
}
impl Drop for Closing {
    fn drop(&mut self) {
        if self.token != 0 {
            if let Some(flush) = self.app.try_state::<Flush>() {
                flush.end(self.token);
            }
            let _ = self.app.emit("flush-end", json!({"token":self.token}));
        }
    }
}

/// The last flush before the vault closes: asks the window to write what is unsaved, says why
/// ("lock", "auto", "switch", "quit", "close", "restart") and whether it closes whatever the answer,
/// and waits as the head of this file says. Keep the answer alive until the closing is over. Never
/// call this on the main thread: the window's answer arrives through it. Never call it with the
/// vault's mutex held: the window writes into the vault while this waits.
pub(crate) fn closing(app: &tauri::AppHandle, reason: &str, anyway: bool) -> Closing {
    let (answer, token) = match app.try_state::<Flush>() {
        Some(flush) => flush.ask(HEARD, if anyway { ANYWAY } else { WRITE }, |token| {
            app.emit("flush-now", json!({"token":token,"reason":reason,"anyway":anyway})).is_ok()
        }),
        None => (Answer::Silent, 0),
    };
    Closing { app: app.clone(), token, answer }
}

/// The page stays alive in the tray. Flush before dropping the folder keys.
pub(crate) fn hide(app: &tauri::AppHandle) {
    let _closing = closing(app, "hide", true);
    crate::sealed_folders::hide(app);
}

/// Asks without waiting, for the moments when the main thread itself must not stop (Windows is
/// shutting down). Drafts are written anyway while typing; this only shortens what could be lost.
pub(crate) fn hint(app: &tauri::AppHandle) {
    if app
        .try_state::<Flush>()
        .is_some_and(|flush| flush.listening.load(Ordering::Acquire))
    {
        let _ = app.emit("flush-now", json!({"token":0,"reason":"shutdown"}));
    }
}

/// A lock that comes by itself could not get its turn: see [`Flush::hurry`].
pub(crate) fn hurry(app: &tauri::AppHandle) {
    if let Some(flush) = app.try_state::<Flush>() {
        flush.hurry();
    }
}

#[tauri::command]
pub(crate) fn flush_done(flush: tauri::State<'_, Flush>, request: Value) -> Result<Value, ClipError> {
    flush.done(request["token"].as_u64().filter(|token| *token > 0), request["writing"] == true, request["unsaved"] == true);
    Ok(Value::Null)
}

/// The window's last resort after a long time without a word about its closing: does it still run?
/// True also while the app changes the session, whoever asked for that.
#[tauri::command]
pub(crate) fn flush_state(flush: tauri::State<'_, Flush>, catalog: tauri::State<'_, crate::catalog::Catalog>, request: Value) -> Result<Value, ClipError> {
    let closing = request["token"].as_u64().is_some_and(|token| flush.closing(token)) || catalog.switching.load(Ordering::Acquire);
    Ok(json!({"closing":closing}))
}

/// Quit, asked for from the window (its "Try again" and "Close anyway").
#[tauri::command]
pub(crate) fn app_quit(app: tauri::AppHandle, request: Value) -> Result<Value, ClipError> {
    crate::quit_app(&app, request["unsaved"] == "close");
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const LONG: Duration = Duration::from_secs(30);
    fn listening() -> Arc<Flush> {
        let flush = Arc::new(Flush::default());
        flush.done(None, false, false);
        flush
    }
    /// A window: what it does with the question, on a thread of its own.
    fn window(flush: &Arc<Flush>, act: impl FnOnce(&Flush, u64) + Send + 'static) -> impl FnOnce(u64) -> bool {
        let flush = flush.clone();
        move |token| {
            std::thread::spawn(move || act(&flush, token));
            true
        }
    }

    #[test]
    fn a_window_that_never_answers_holds_nothing_back() {
        let flush = Flush::default();
        // Nobody listens yet: no wait at all, and nothing is sent.
        let started = Instant::now();
        assert_eq!(flush.ask(LONG, LONG, |_| panic!("asked a window that is not there")), (Answer::Silent, 0));
        assert!(started.elapsed() < Duration::from_secs(1));
        // A window that listened once and then hangs: the wait ends when it should have said "heard",
        // however long a window that writes would be waited for.
        flush.done(None, false, false);
        let started = Instant::now();
        assert_eq!(flush.ask(Duration::from_millis(150), LONG, |_| true).0, Answer::Silent);
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(150) && waited < Duration::from_secs(5), "{waited:?}");
        assert!(flush.waiting.lock().unwrap().is_empty());
        // An event that could not be sent is not waited for.
        let started = Instant::now();
        assert_eq!(flush.ask(LONG, LONG, |_| false).0, Answer::Silent);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn the_answer_ends_the_wait_and_only_its_own() {
        let flush = listening();
        let started = Instant::now();
        assert_eq!(flush.ask(LONG, LONG, window(&flush, |flush, token| {
            // An answer to an older question changes nothing.
            flush.done(Some(token + 7), false, true);
            std::thread::sleep(Duration::from_millis(50));
            flush.done(Some(token), false, false);
        })).0, Answer::Written);
        assert!(started.elapsed() < Duration::from_secs(5));
        // A late answer after the wait is over is ignored.
        flush.done(Some(1), false, true);
        assert!(flush.waiting.lock().unwrap().is_empty());
    }

    #[test]
    fn the_answer_says_whether_something_is_unwritten() {
        let flush = listening();
        let (answer, token) = flush.ask(LONG, LONG, window(&flush, |flush, token| flush.done(Some(token), false, true)));
        assert_eq!(answer, Answer::Unsaved);
        assert!(token > 0);
        // A Quit, lock or switch the person asked for is held by it; "close anyway" and a window
        // that is silent are not.
        assert!(held(Answer::Unsaved, false));
        assert!(!held(Answer::Unsaved, true));
        assert!(!held(Answer::Silent, false));
        assert!(!held(Answer::Written, false));
    }

    #[test]
    fn a_window_that_heard_is_waited_for_while_it_writes() {
        let flush = listening();
        let heard = Duration::from_millis(150);
        // The write takes longer than a silent window is waited for, and fails: the answer counts.
        let slow = |unsaved| window(&flush, move |flush: &Flush, token| {
            flush.done(Some(token), true, false);
            std::thread::sleep(Duration::from_millis(600));
            flush.done(Some(token), false, unsaved);
        });
        let started = Instant::now();
        let (answer, _) = flush.ask(heard, LONG, slow(true));
        assert_eq!(answer, Answer::Unsaved);
        assert!(started.elapsed() >= Duration::from_millis(600));
        assert!(held(answer, false));
        // The same write, succeeding late: nothing is held, and nothing was cut short.
        let started = Instant::now();
        assert_eq!(flush.ask(heard, LONG, slow(false)).0, Answer::Written);
        assert!(started.elapsed() >= Duration::from_millis(600));
        // "Heard" a second time changes nothing.
        assert_eq!(flush.ask(heard, LONG, window(&flush, |flush, token| {
            flush.done(Some(token), true, false);
            flush.done(Some(token), true, false);
            std::thread::sleep(Duration::from_millis(300));
            flush.done(Some(token), false, false);
        })).0, Answer::Written);
    }

    #[test]
    fn a_write_that_does_not_come_in_time_counts_as_unwritten() {
        let flush = listening();
        let started = Instant::now();
        let (answer, _) = flush.ask(Duration::from_millis(150), Duration::from_millis(500), window(&flush, |flush, token| flush.done(Some(token), true, false)));
        let waited = started.elapsed();
        assert_eq!(answer, Answer::Writing);
        assert!(waited >= Duration::from_millis(500) && waited < Duration::from_secs(5), "{waited:?}");
        // What the person asked for stays open; what happens whatever the answer goes on.
        assert!(held(answer, false));
        assert!(!held(answer, true));
        // The result after the wait is over is ignored.
        flush.done(Some(1), false, false);
        assert!(flush.waiting.lock().unwrap().is_empty());
        // The whole wait counts from the question: a late "heard" does not start it again.
        let started = Instant::now();
        let (answer, _) = flush.ask(Duration::from_millis(400), Duration::from_millis(500), window(&flush, |flush, token| {
            std::thread::sleep(Duration::from_millis(300));
            flush.done(Some(token), true, false);
        }));
        assert_eq!(answer, Answer::Writing);
        assert!(started.elapsed() < Duration::from_millis(2000), "{:?}", started.elapsed());
    }

    #[test]
    fn a_closing_runs_until_it_is_said_to_have_ended() {
        let flush = listening();
        let (_, token) = flush.ask(LONG, LONG, window(&flush, |flush, token| flush.done(Some(token), false, false)));
        // The window answered, and the app is still closing the session: no clock of the window may
        // give the old editor back.
        assert!(flush.closing(token));
        assert!(!flush.closing(token + 1));
        flush.end(token);
        assert!(!flush.closing(token));
        // Hiding is over at once.
        assert!(flush.open.lock().unwrap().is_empty());
    }

    #[test]
    fn a_lock_that_comes_by_itself_does_not_wait_behind_a_slow_write() {
        let flush = listening();
        let other = flush.clone();
        let started = Instant::now();
        let (answer, _) = flush.ask(LONG, LONG, window(&flush, move |flush, token| {
            flush.done(Some(token), true, false);
            std::thread::sleep(Duration::from_millis(200));
            other.hurry();
        }));
        // The closing the person asked for gives its turn away and does not happen.
        assert_eq!(answer, Answer::Writing);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(held(answer, false));
    }
}
