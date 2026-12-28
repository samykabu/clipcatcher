//! Event bus: QUEUED fan-out to subscribed plugins (F11 T026/T027; RS-8 T042).
//!
//! `PluginBus.emit(event_type, payload)` pushes onto a bounded per-plugin
//! queue ONLY (RS-8 research R4 / plan D6); one worker thread per subscribed
//! plugin drains its queue in order, applying retry + backoff and wrapping
//! each handler in `catch_unwind` so a panicking plugin cannot take the hub
//! down (FR-011). At-least-once delivery with retry: on handler error/timeout,
//! retry up to 3 times with 100/500/2000 ms backoff, then drop + log (research
//! R3). Per-plugin ordering is preserved by the single worker.
//!
//! Overflow policy (analyze A1, pinned 2026-12-20): each per-plugin queue is
//! a bounded FIFO (`QUEUE_CAPACITY` events). When a stalled plugin's queue is
//! FULL, emit drops the OLDEST queued event and records a
//! `DeliveryRecord { dropped: true, reason: "queue_overflow" }` — matching the
//! existing fire-and-forget semantics. Emit never blocks and a queue never
//! grows unbounded: a plugin that cannot keep up loses old events, not the hub.
//!
//! If no plugins are subscribed to an event type, emit is a no-op (zero
//! overhead, O(1) fast path — F11 FR-006).
//!
//! `emit` is synchronous from the caller's perspective (it only enqueues) and
//! returns the number of records it produced synchronously (queued /
//! overflow-dropped). Tests use `wait_for_deliveries(n)` to await the workers'
//! completed delivery records before asserting.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::types::{PluginEvent, PluginEventType};

/// Max delivery attempts before dropping an event (research R3).
pub const MAX_DELIVERY_ATTEMPTS: u32 = 3;
/// Backoff schedule in milliseconds (research R3): 100, 500, 2000.
pub const RETRY_BACKOFF_MS: [u64; 3] = [100, 500, 2000];
/// Per-plugin queue capacity (analyze A1, pinned): a stalled plugin loses its
/// OLDEST queued events rather than growing without bound or blocking emit.
pub const QUEUE_CAPACITY: usize = 64;

/// A handler invoked for each event delivered to a plugin. Returns `Ok(())` on
/// success or `Err(reason)` to trigger a retry.
pub type EventHandler = Arc<dyn Fn(&PluginEvent) -> Result<(), String> + Send + Sync>;

/// An event queued for delivery: its type, payload, and the emission time
/// stamped ONCE for the whole emit (retries carry the same `emitted_at`,
/// review R18).
#[derive(Clone)]
struct QueuedEvent {
    event_type: PluginEventType,
    payload: serde_json::Value,
    emitted_at: i64,
}

/// The shared per-plugin queue state: a bounded FIFO, a stop flag, and the
/// notify condvar. The condvar is a SIBLING of the data (not inside the
/// guarded struct) so the worker can `notify.wait_timeout(data_guard, ..)`
/// without the two-phase-borrow conflict of a field-access + move.
struct QueueShared {
    events: Mutex<VecDeque<QueuedEvent>>,
    stopped: Mutex<bool>,
    notify: Condvar,
}

/// The handler for each event type a plugin is subscribed to.
type Handlers = Arc<Mutex<HashMap<PluginEventType, EventHandler>>>;

/// A per-plugin worker handle: the shared queue + the plugin's handlers.
struct WorkerEntry {
    queue: Arc<QueueShared>,
    handlers: Handlers,
}

/// The plugin event bus (queued, worker-per-plugin).
pub struct PluginBus {
    /// pluginId -> worker queue + subscribed event types.
    workers: Mutex<HashMap<String, WorkerEntry>>,
    /// Completed delivery records, appended by the workers as handlers finish.
    delivery_log: Arc<Mutex<Vec<DeliveryRecord>>>,
}

/// A record of an event delivery outcome.
#[derive(Debug, Clone)]
pub struct DeliveryRecord {
    pub plugin_id: String,
    pub event_type: PluginEventType,
    pub attempts: u32,
    pub dropped: bool,
    /// Why the event was dropped, if it was: `"queue_overflow"` (analyze A1)
    /// or `None` when the drop came from retry exhaustion / unsubscribe.
    pub reason: Option<String>,
}

impl PluginBus {
    /// Create an empty bus.
    pub fn new() -> Self {
        PluginBus {
            workers: Mutex::new(HashMap::new()),
            delivery_log: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Subscribe a plugin handler to an event type. Spawns the plugin's drain
    /// worker on its first subscription; later subscriptions for the same
    /// plugin add their handler to the same worker.
    pub fn subscribe(
        &self,
        plugin_id: &str,
        event_type: PluginEventType,
        handler: EventHandler,
    ) {
        let mut workers = self.workers.lock().unwrap();
        let entry = workers.entry(plugin_id.to_string()).or_insert_with(|| {
            let queue = Arc::new(QueueShared {
                events: Mutex::new(VecDeque::new()),
                stopped: Mutex::new(false),
                notify: Condvar::new(),
            });
            let handlers = Handlers::default();
            // One worker thread per plugin: drains in order (FIFO), applies
            // retry + backoff, and wraps each handler in catch_unwind so a
            // panicking plugin cannot take the hub down (FR-011 / research R4).
            let worker_queue = Arc::clone(&queue);
            let worker_handlers = Arc::clone(&handlers);
            let worker_log = Arc::clone(&self.delivery_log);
            let worker_pid = plugin_id.to_string();
            std::thread::spawn(move || {
                drain_loop(worker_pid, worker_queue, worker_handlers, worker_log);
            });
            WorkerEntry {
                queue: Arc::clone(&queue),
                handlers,
            }
        });
        entry.handlers.lock().unwrap().insert(event_type, handler);
    }

    /// Unsubscribe all handlers for a plugin (used on disable/uninstall). The
    /// worker is signalled to stop: its queue is marked stopped, cleared, and
    /// notified; the drain loop exits and queued events are never delivered.
    pub fn unsubscribe_plugin(&self, plugin_id: &str) {
        if let Some(entry) = self.workers.lock().unwrap().remove(plugin_id) {
            *entry.queue.stopped.lock().unwrap() = true;
            entry.queue.events.lock().unwrap().clear();
            entry.queue.notify.notify_all();
        }
    }

    /// Number of active subscriptions: the total (pluginId, event_type) pairs
    /// across all workers (preserves the F11 semantics — a plugin subscribed
    /// to 3 event types counts as 3, review R18 / SC-007).
    pub fn subscription_count(&self) -> usize {
        self.workers
            .lock()
            .unwrap()
            .values()
            .map(|entry| entry.handlers.lock().unwrap().len())
            .sum()
    }

    /// Emit an event to all subscribed plugins. Pushes onto each matching
    /// plugin's bounded queue ONLY — handler work happens on the plugin's
    /// worker thread, never on the emitter's (research R4 / plan D6).
    ///
    /// Returns the number of delivery records produced SYNCHRONOUSLY: one
    /// `queued` record per plugin the event was pushed to, plus one
    /// `queue_overflow` drop record per evicted oldest event (analyze A1).
    /// Completed delivery records (attempts / dropped / reason) are appended
    /// to the delivery log asynchronously by the workers.
    ///
    /// No subscribers of the event type -> immediate return, zero records
    /// (the O(1) no-plugin fast path, F11 FR-006).
    pub fn emit(&self, event_type: PluginEventType, payload: serde_json::Value) -> usize {
        // Stamp the emission time ONCE for the whole emit (review R18):
        // retries of the same event carry the same `emitted_at`.
        let emitted_at = now_millis();
        let queued = QueuedEvent {
            event_type,
            payload,
            emitted_at,
        };

        // Snapshot the matching workers so we don't hold the lock while
        // pushing.
        let matching: Vec<(String, Arc<QueueShared>, Handlers)> = {
            let workers = self.workers.lock().unwrap();
            workers
                .iter()
                .filter(|(_, entry)| entry.handlers.lock().unwrap().contains_key(&event_type))
                .map(|(pid, entry)| {
                    (
                        pid.clone(),
                        Arc::clone(&entry.queue),
                        Arc::clone(&entry.handlers),
                    )
                })
                .collect()
        };

        let mut records = Vec::new();
        let mut queued_count = 0usize;
        for (plugin_id, queue, handlers) in matching {
            // Review R18 / SC-007: re-check the subscription at push time —
            // an unsubscribe between the snapshot and the push drops on the
            // floor (no delivery after unsubscribe).
            if !handlers.lock().unwrap().contains_key(&event_type) {
                continue;
            }
            if *queue.stopped.lock().unwrap() {
                continue;
            }
            // Bounded push with drop-oldest overflow (analyze A1, pinned):
            // when the plugin's queue is full, evict its OLDEST queued event
            // and record the overflow drop. Never block, never grow unbounded.
            let mut evictions = Vec::new();
            {
                let mut events = queue.events.lock().unwrap();
                while events.len() >= QUEUE_CAPACITY {
                    if let Some(old) = events.pop_front() {
                        evictions.push(old.event_type);
                    }
                }
                events.push_back(queued.clone());
            }
            queue.notify.notify_one();
            // Overflow drops are recorded synchronously (analyze A1); the
            // queued event itself is NOT logged here — the worker appends the
            // COMPLETED delivery record (attempts / dropped) when it finishes.
            // `emit` returns the number of plugins it queued to (synchronous).
            for old_type in evictions {
                records.push(DeliveryRecord {
                    plugin_id: plugin_id.clone(),
                    event_type: old_type,
                    attempts: 0,
                    dropped: true,
                    reason: Some("queue_overflow".to_string()),
                });
            }
            queued_count += 1;
        }

        if !records.is_empty() {
            self.delivery_log.lock().unwrap().extend(records);
        }
        queued_count
    }

    /// Take the delivery log (for testing/inspection).
    pub fn take_delivery_log(&self) -> Vec<DeliveryRecord> {
        std::mem::take(&mut *self.delivery_log.lock().unwrap())
    }

    /// Block until the delivery log holds at least `n` records, or `timeout`
    /// elapses. Returns true if the threshold was reached. Test seam for the
    /// asynchronous workers (T042): emit only enqueues; delivery completes on
    /// the worker threads.
    pub fn wait_for_deliveries(&self, n: usize, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if self.delivery_log.lock().unwrap().len() >= n {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The per-plugin drain loop: wait for queued events, deliver each in FIFO
/// order with retry + backoff under `catch_unwind`, and append completed
/// records to the log. Exits when the bus marks the queue stopped
/// (unsubscribe).
fn drain_loop(
    plugin_id: String,
    queue: Arc<QueueShared>,
    handlers: Handlers,
    delivery_log: Arc<Mutex<Vec<DeliveryRecord>>>,
) {
    loop {
        // Wait for one event (or the stop signal). The condvar is a sibling
        // of the data mutex, so `notify.wait_timeout(events_guard, ..)` moves
        // the guard without a two-phase-borrow conflict.
        let event = {
            let mut events = queue.events.lock().unwrap();
            loop {
                if *queue.stopped.lock().unwrap() {
                    return;
                }
                if let Some(event) = events.pop_front() {
                    break event;
                }
                events = queue
                    .notify
                    .wait_timeout(events, Duration::from_millis(50))
                    .unwrap()
                    .0;
            }
        };

        // Review R18 / SC-007: if the plugin was unsubscribed (or its
        // subscription for this type removed) while the event was queued,
        // drop it without a delivery attempt.
        let handler = handlers.lock().unwrap().get(&event.event_type).cloned();
        let Some(handler) = handler else {
            delivery_log.lock().unwrap().push(DeliveryRecord {
                plugin_id: plugin_id.clone(),
                event_type: event.event_type,
                attempts: 0,
                dropped: true,
                reason: None,
            });
            continue;
        };
        if *queue.stopped.lock().unwrap() {
            return;
        }

        let mut attempts = 0u32;
        let mut dropped = false;
        loop {
            attempts += 1;
            let event_for_handler = PluginEvent {
                event_type: event.event_type,
                plugin_id: plugin_id.clone(),
                payload: event.payload.clone(),
                emitted_at: event.emitted_at,
                delivery_attempt: attempts,
            };
            // Wrap the handler in catch_unwind: a panicking plugin cannot
            // take the hub down (FR-011 / research R4). A panic counts as a
            // failed attempt (retry, then drop).
            let handler = Arc::clone(&handler);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                handler(&event_for_handler)
            }));
            match result {
                Ok(Ok(())) => break,
                // A handler error OR a panic both count as a failed attempt
                // (retry, then drop). The reason/panic payload is not surfaced
                // (fire-and-forget semantics, research R3).
                Ok(Err(_)) | Err(_) => {
                    if attempts >= MAX_DELIVERY_ATTEMPTS {
                        dropped = true;
                        break;
                    }
                    // Backoff before retry (research R3).
                    let idx = (attempts - 1) as usize;
                    if idx < RETRY_BACKOFF_MS.len() {
                        std::thread::sleep(Duration::from_millis(RETRY_BACKOFF_MS[idx]));
                    }
                }
            }
        }
        delivery_log.lock().unwrap().push(DeliveryRecord {
            plugin_id: plugin_id.clone(),
            event_type: event.event_type,
            attempts,
            dropped,
            reason: None,
        });
    }
}

impl Default for PluginBus {
    fn default() -> Self {
        Self::new()
    }
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
