//! Event-delivery tests (F11, T030; RS-8 T042 queued bus).
//! Covers FR-006 (clip.saved/classified/feed.item.upserted delivery) + research
//! R3 (retry, drop-after-max, per-plugin ordering, no-plugin no-op) + the T042
//! queued-bus semantics (emit enqueues; delivery completes on the worker, so
//! tests await `wait_for_deliveries` before asserting).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use clipperfeed_plugin_host::event_bus::{PluginBus, MAX_DELIVERY_ATTEMPTS};
use clipperfeed_plugin_host::types::PluginEventType;

/// Await up to `n` completed delivery records (the T042 workers deliver
/// asynchronously; emit only enqueues).
fn await_deliveries(bus: &PluginBus, n: usize) {
    assert!(
        bus.wait_for_deliveries(n, Duration::from_secs(5)),
        "expected {n} delivery record(s) within 5s"
    );
}

#[test]
fn event_reaches_subscribed_plugin() {
    let bus = PluginBus::new();
    let received = Arc::new(AtomicUsize::new(0));
    let r2 = received.clone();
    bus.subscribe(
        "dev.test.sub",
        PluginEventType::ClipSaved,
        Arc::new(move |_event| {
            r2.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    );
    let delivered = bus.emit(PluginEventType::ClipSaved, serde_json::json!({"clipId": "c1"}));
    assert_eq!(delivered, 1);
    await_deliveries(&bus, 1);
    assert_eq!(received.load(Ordering::SeqCst), 1);
}

#[test]
fn only_subscribed_event_type_received() {
    let bus = PluginBus::new();
    let saved_count = Arc::new(AtomicUsize::new(0));
    let classified_count = Arc::new(AtomicUsize::new(0));
    let s = saved_count.clone();
    let c = classified_count.clone();
    bus.subscribe(
        "dev.test.sub",
        PluginEventType::ClipSaved,
        Arc::new(move |_e| {
            s.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    );
    bus.subscribe(
        "dev.test.sub",
        PluginEventType::ClipClassified,
        Arc::new(move |_e| {
            c.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    );
    bus.emit(PluginEventType::ClipSaved, serde_json::json!({}));
    await_deliveries(&bus, 1);
    assert_eq!(saved_count.load(Ordering::SeqCst), 1);
    assert_eq!(classified_count.load(Ordering::SeqCst), 0);
}

#[test]
fn retry_on_transient_failure_then_success() {
    let bus = PluginBus::new();
    let attempts = Arc::new(AtomicUsize::new(0));
    let a = attempts.clone();
    // Fail twice, succeed on the third attempt.
    bus.subscribe(
        "dev.test.retry",
        PluginEventType::ClipSaved,
        Arc::new(move |_e| {
            let n = a.fetch_add(1, Ordering::SeqCst);
            if n < 2 {
                Err("transient".to_string())
            } else {
                Ok(())
            }
        }),
    );
    bus.emit(PluginEventType::ClipSaved, serde_json::json!({}));
    await_deliveries(&bus, 1);
    assert_eq!(attempts.load(Ordering::SeqCst), 3, "should retry until success");
    let log = bus.take_delivery_log();
    assert_eq!(log.len(), 1);
    assert!(!log[0].dropped);
    assert_eq!(log[0].attempts, 3);
}

#[test]
fn drop_after_max_retries() {
    let bus = PluginBus::new();
    let attempts = Arc::new(AtomicUsize::new(0));
    let a = attempts.clone();
    // Always fail.
    bus.subscribe(
        "dev.test.drop",
        PluginEventType::ClipSaved,
        Arc::new(move |_e| {
            a.fetch_add(1, Ordering::SeqCst);
            Err("permanent".to_string())
        }),
    );
    bus.emit(PluginEventType::ClipSaved, serde_json::json!({}));
    await_deliveries(&bus, 1);
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        MAX_DELIVERY_ATTEMPTS as usize,
        "should stop at max attempts"
    );
    let log = bus.take_delivery_log();
    assert_eq!(log.len(), 1);
    assert!(log[0].dropped, "event should be marked dropped");
}

#[test]
fn per_plugin_ordering_preserved() {
    let bus = PluginBus::new();
    let order = Arc::new(std::sync::Mutex::new(Vec::<i32>::new()));
    let o = order.clone();
    bus.subscribe(
        "dev.test.order",
        PluginEventType::ClipSaved,
        Arc::new(move |event| {
            let id = event.payload["n"].as_i64().unwrap() as i32;
            o.lock().unwrap().push(id);
            Ok(())
        }),
    );
    for n in 1..=5 {
        bus.emit(PluginEventType::ClipSaved, serde_json::json!({"n": n}));
    }
    await_deliveries(&bus, 5);
    assert_eq!(*order.lock().unwrap(), vec![1, 2, 3, 4, 5]);
}

#[test]
fn no_plugin_no_op() {
    // Zero overhead when nothing is subscribed.
    let bus = PluginBus::new();
    assert_eq!(bus.subscription_count(), 0);
    let delivered = bus.emit(PluginEventType::ClipSaved, serde_json::json!({}));
    assert_eq!(delivered, 0);
    assert!(bus.take_delivery_log().is_empty());
}

#[test]
fn unsubscribe_stops_delivery() {
    let bus = PluginBus::new();
    let received = Arc::new(AtomicUsize::new(0));
    let r = received.clone();
    bus.subscribe(
        "dev.test.unsub",
        PluginEventType::ClipSaved,
        Arc::new(move |_e| {
            r.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    );
    bus.emit(PluginEventType::ClipSaved, serde_json::json!({}));
    await_deliveries(&bus, 1);
    assert_eq!(received.load(Ordering::SeqCst), 1);
    bus.unsubscribe_plugin("dev.test.unsub");
    bus.emit(PluginEventType::ClipSaved, serde_json::json!({}));
    // Give the (now-gone) worker a moment, then assert no second delivery.
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(received.load(Ordering::SeqCst), 1, "no delivery after unsubscribe");
}

// --- Review R18 additions ---

#[test]
fn event_type_serialises_to_wire_name() {
    // Review R18: the event type serialises to its wire name (`clip.saved`),
    // not the Rust snake_case variant (`clip_saved`).
    let json = serde_json::to_string(&PluginEventType::ClipSaved).unwrap();
    assert_eq!(json, "\"clip.saved\"");
    let json = serde_json::to_string(&PluginEventType::FeedItemUpserted).unwrap();
    assert_eq!(json, "\"feed.item.upserted\"");
    // Round-trips.
    let back: PluginEventType = serde_json::from_str("\"clip.classified\"").unwrap();
    assert_eq!(back, PluginEventType::ClipClassified);
}

#[test]
fn emitted_at_stable_across_retries() {
    // Review R18: retries of one event carry the same `emitted_at`, so a plugin
    // can distinguish retries of one event from a new event.
    let bus = PluginBus::new();
    let stamps = Arc::new(std::sync::Mutex::new(Vec::<i64>::new()));
    let s = stamps.clone();
    let attempts = Arc::new(AtomicUsize::new(0));
    let a = attempts.clone();
    bus.subscribe(
        "dev.test.stable",
        PluginEventType::ClipSaved,
        Arc::new(move |event| {
            s.lock().unwrap().push(event.emitted_at);
            let n = a.fetch_add(1, Ordering::SeqCst);
            if n < 2 {
                Err("transient".to_string())
            } else {
                Ok(())
            }
        }),
    );
    bus.emit(PluginEventType::ClipSaved, serde_json::json!({}));
    await_deliveries(&bus, 1);
    let stamps = stamps.lock().unwrap();
    assert_eq!(stamps.len(), 3, "three attempts");
    assert!(
        stamps.windows(2).all(|w| w[0] == w[1]),
        "emitted_at must be identical across retries, got: {stamps:?}"
    );
}

#[test]
fn unsubscribe_before_emit_makes_no_attempt() {
    // Review R18 / SC-007: a plugin unsubscribed before emit receives nothing.
    let bus = PluginBus::new();
    let received = Arc::new(AtomicUsize::new(0));
    let r = received.clone();
    bus.subscribe(
        "dev.test.midretry",
        PluginEventType::ClipSaved,
        Arc::new(move |_e| {
            r.fetch_add(1, Ordering::SeqCst);
            Err("fail".to_string())
        }),
    );
    bus.unsubscribe_plugin("dev.test.midretry");
    bus.emit(PluginEventType::ClipSaved, serde_json::json!({}));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
        received.load(Ordering::SeqCst),
        0,
        "no delivery attempt after unsubscribe"
    );
}

// --- RS-8 T042 queued-bus additions (FR-011 / analyze A1) ---

#[test]
fn panicking_handler_is_contained_and_retried() {
    // FR-011: a panicking plugin cannot take the hub down. The worker wraps
    // each handler in catch_unwind; a panic counts as a failed attempt and the
    // bus stays responsive (a later healthy plugin still receives its event).
    let bus = PluginBus::new();
    bus.subscribe(
        "dev.test.panicky",
        PluginEventType::ClipSaved,
        Arc::new(|_e| panic!("plugin exploded")),
    );
    let healthy = Arc::new(AtomicUsize::new(0));
    let h = healthy.clone();
    bus.subscribe(
        "dev.test.healthy",
        PluginEventType::ClipSaved,
        Arc::new(move |_e| {
            h.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    );
    bus.emit(PluginEventType::ClipSaved, serde_json::json!({}));
    // Both plugins get a record (the panicky one dropped after max retries).
    await_deliveries(&bus, 2);
    assert_eq!(healthy.load(Ordering::SeqCst), 1, "healthy plugin still delivered");
    let log = bus.take_delivery_log();
    let panicky = log.iter().find(|r| r.plugin_id == "dev.test.panicky").unwrap();
    assert!(panicky.dropped, "panicky plugin dropped after max retries");
    assert_eq!(panicky.attempts, MAX_DELIVERY_ATTEMPTS);
}

#[test]
fn queue_overflow_drops_oldest() {
    // analyze A1 (pinned): a stalled plugin's bounded queue drops the OLDEST
    // event on overflow with a queue_overflow record; emit never blocks.
    let bus = PluginBus::new();
    // A handler that blocks long enough to let the queue fill: it sleeps per
    // event, so emitting QUEUE_CAPACITY+ events overflows the staging buffer.
    let received = Arc::new(AtomicUsize::new(0));
    let r = received.clone();
    bus.subscribe(
        "dev.test.slow",
        PluginEventType::ClipSaved,
        Arc::new(move |_e| {
            std::thread::sleep(Duration::from_millis(30));
            r.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    );
    // Emit well past the capacity without awaiting delivery (the worker is
    // busy sleeping), forcing the staging buffer to overflow.
    let total = clipperfeed_plugin_host::event_bus::QUEUE_CAPACITY + 10;
    for i in 0..total {
        bus.emit(PluginEventType::ClipSaved, serde_json::json!({"n": i}));
    }
    // Await at least one overflow drop record (the worker evicts oldest).
    assert!(
        bus.wait_for_deliveries(1, Duration::from_secs(5)),
        "expected delivery records after overflow"
    );
    // Drain everything and confirm at least one queue_overflow drop happened.
    std::thread::sleep(Duration::from_millis(300));
    let log = bus.take_delivery_log();
    let overflow = log.iter().filter(|rec| rec.reason.as_deref() == Some("queue_overflow")).count();
    assert!(overflow > 0, "expected at least one queue_overflow drop, log len {}", log.len());
}
