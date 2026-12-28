//! Setup-time parity checks using the Rust-serialized Home wire corpus.

#[path = "common/home_scoring.rs"]
mod home_scoring;

use clipperfeed_core::{home_wire::accepts_home_wire, Frontmatter};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{fs, path::Path};
use uuid::Uuid;

const CONTRACTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packages/contracts");

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    name: String,
    definition: String,
    valid: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    reject_type: bool,
    value: Value,
}

fn samples() -> Vec<Case> {
    let mut cases = Vec::new();
    let mut add = |name: &str, definition: &str, value, valid, reject_type| {
        cases.push(Case {
            name: name.into(),
            definition: definition.into(),
            value,
            valid,
            reject_type,
        });
    };
    macro_rules! case {
        ($name:expr, $definition:expr, $value:expr) => {
            add($name, $definition, $value, true, false)
        };
        ($name:expr, $definition:expr, $value:expr, shape) => {
            add($name, $definition, $value, false, true)
        };
        ($name:expr, $definition:expr, $value:expr, bounds) => {
            add($name, $definition, $value, false, false)
        };
    }
    let request = |input| json!({"version": 1, "input": input});
    let result = |body| json!({"version": 1, "result": body});
    let category = Uuid::from_u128(1);
    let subscription = Uuid::from_u128(2);
    let category_name = "\u{1f4da}".repeat(120);
    let reason =
        format!("Confirmed topic \u{2014} {category_name} \u{b7} Opened clips in {category_name}");
    assert_eq!(reason.len(), 1000);
    let unset = json!({"startMinute": null, "endMinute": null});
    let set = json!({"startMinute": 1439, "endMinute": 0});
    let recommendation = json!({
        "kind": "feed_entry", "itemId": "entry", "title": "Local reading",
        "reason": reason, "estimatedMinutes": 2, "estimatedMinutesKnown": false
    });
    let feed = json!({
        "itemId": "entry", "subscriptionId": subscription, "title": "Local reading",
        "publishedAt": -5, "estimatedMinutes": 2, "estimatedMinutesKnown": false
    });
    let group = json!({"categoryId": category, "name": category_name, "clipCount": 1});
    let clip = json!({
        "itemId": "clip", "title": "Saved reading", "capturedAt": null,
        "categoryId": null, "estimatedMinutes": 1, "estimatedMinutesKnown": true
    });
    let ranked = json!({
        "recommended": [recommendation], "newFromFeeds": [feed], "byCategory": [group,
            {"categoryId": null, "name": "Unclassified", "clipCount": 1}],
        "recentClips": [clip], "emptyState": "None", "vaultStatus": "readWrite",
        "window": unset, "suggestedWindow": null, "batchToken": "batch", "generation": 1
    });
    let mut fallback = ranked.clone();
    fallback["recommended"][0]["reason"] = json!("Recent unread item");
    fallback["vaultStatus"] = json!("unavailable");
    fallback["byCategory"] = json!([]);
    fallback["recentClips"] = json!([]);
    fallback["generation"] = json!(2);
    let snapshot = "home_get_snapshot_result";
    case!(
        "ranked-maximum-width-reason",
        snapshot,
        result(ranked.clone())
    );
    case!(
        "ranked-production-maximum-width-reason",
        snapshot,
        home_scoring::maximum_width_case()
    );
    case!("fallback-without-vault", snapshot, result(fallback));
    // RS-9: a present suggestion is a valid snapshot.
    let mut with_suggestion = ranked.clone();
    with_suggestion["suggestedWindow"] =
        json!({"startMinute": 1200, "endMinute": 1260, "evidenceCount": 34});
    case!("suggested-window-present", snapshot, result(with_suggestion));
    // RS-9: an evidence count below the pinned 20-open floor is refused.
    let mut thin_suggestion = ranked.clone();
    thin_suggestion["suggestedWindow"] =
        json!({"startMinute": 1200, "endMinute": 1260, "evidenceCount": 19});
    case!(
        "suggested-window-evidence-too-thin",
        snapshot,
        result(thin_suggestion),
        bounds
    );
    // RS-9: a suggestion missing its end is a shape violation.
    let mut incomplete = ranked.clone();
    incomplete["suggestedWindow"] = json!({"startMinute": 1200, "evidenceCount": 34});
    case!("suggested-window-missing-end", snapshot, result(incomplete), shape);
    // RS-9: the field is required — omitting it is a shape violation.
    let mut missing = ranked.clone();
    missing.as_object_mut().unwrap().remove("suggestedWindow");
    case!("missing-suggested-window", snapshot, result(missing), shape);
    for state in ["AddFeed", "AllCaughtUp", "NothingFitsWindow"] {
        case!(
            state,
            snapshot,
            result(json!({
                "recommended": [], "newFromFeeds": [], "byCategory": [], "recentClips": [],
                "emptyState": state, "vaultStatus": "readOnly", "window": set,
                "suggestedWindow": null, "batchToken": "next-batch", "generation": 3
            }))
        );
    }
    for field in ["batchToken", "generation"] {
        let mut missing = ranked.clone();
        missing.as_object_mut().unwrap().remove(field);
        case!(
            &format!("missing-{field}"),
            snapshot,
            result(missing),
            shape
        );
    }
    let mut oversized = ranked.clone();
    oversized["batchToken"] = json!("\u{1f4da}".repeat(17));
    case!("oversized-batch-token", snapshot, result(oversized), bounds);
    let mut bad_title = ranked.clone();
    bad_title["recommended"][0]["title"] = json!("\u{1f4da}".repeat(129));
    case!("oversized-title", snapshot, result(bad_title), bounds);
    let mut bad_feed = ranked.clone();
    bad_feed["newFromFeeds"][0]["publishedAt"] = json!(-62_135_596_801_i64);
    case!("feed-date-too-early", snapshot, result(bad_feed), bounds);
    let mut bad_group = ranked.clone();
    bad_group["byCategory"][0]["clips"] = json!([]);
    case!("category-clip-array", snapshot, result(bad_group), shape);
    let mut bad_clip = ranked.clone();
    bad_clip["recentClips"][0]
        .as_object_mut()
        .unwrap()
        .remove("capturedAt");
    case!("clip-missing-date", snapshot, result(bad_clip), shape);

    let now = "home_get_snapshot_request";
    case!(
        "now-upper-bound",
        now,
        request(json!({"nowUnix": 253_402_300_799_i64}))
    );
    case!(
        "now-first-above-bound",
        now,
        request(json!({"nowUnix": 253_402_300_800_i64})),
        bounds
    );
    case!(
        "positional-envelope",
        now,
        json!([1, {"nowUnix": 0}]),
        shape
    );
    case!("positional-input", now, request(json!([0])), shape);
    case!(
        "wrong-version",
        now,
        json!({"version": 2, "input": {"nowUnix": 0}}),
        shape
    );

    let interest = json!({"categoryId": category, "name": category_name});
    let interest_mutation = request(json!({"categoryId": category, "mutationId": "mutation"}));
    case!(
        "list-interests",
        "home_list_interests_request",
        request(json!({}))
    );
    case!(
        "listed-interests",
        "home_list_interests_result",
        result(json!([interest]))
    );
    case!(
        "add-interest",
        "home_add_interest_request",
        interest_mutation.clone()
    );
    case!(
        "added-interest",
        "home_add_interest_result",
        result(interest)
    );
    case!(
        "remove-interest",
        "home_remove_interest_request",
        interest_mutation
    );
    case!("get-window", "home_get_window_request", request(json!({})));
    case!("unset-window", "home_get_window_result", result(unset));
    case!("set-window", "home_set_window_result", result(set));
    let window = "home_set_window_request";
    case!(
        "window-midnight",
        window,
        request(json!({"startMinute": 1439, "endMinute": 0, "mutationId": "m"}))
    );
    case!(
        "window-clear",
        window,
        request(json!({"startMinute": null, "endMinute": null, "mutationId": "m"}))
    );
    case!(
        "window-mixed",
        window,
        request(json!({"startMinute": null, "endMinute": 1, "mutationId": "m"})),
        shape
    );
    case!(
        "window-equal",
        window,
        request(json!({"startMinute": 1, "endMinute": 1, "mutationId": "m"})),
        bounds
    );
    case!(
        "window-minute-over",
        window,
        request(json!({"startMinute": 1440, "endMinute": 1, "mutationId": "m"})),
        bounds
    );
    case!(
        "window-omitted-minute",
        window,
        request(json!({"endMinute": null, "mutationId": "m"})),
        shape
    );

    case!(
        "activate-feed",
        "home_activate_feed_entry_request",
        request(json!({"itemId": "entry", "batchToken": "batch", "mutationId": "feed"}))
    );
    case!(
        "activated-feed",
        "home_activate_feed_entry_result",
        result(json!({"activated": true}))
    );
    case!(
        "rendered",
        "home_batch_rendered_request",
        request(json!({"batchToken": "batch"}))
    );
    case!(
        "rendered-no-token",
        "home_batch_rendered_request",
        request(json!({})),
        shape
    );
    let feed_ack = "home_feed_opened_request";
    case!(
        "feed-opened",
        feed_ack,
        request(json!({"itemId": "entry", "mutationId": "feed"}))
    );
    case!(
        "feed-opened-extra-token",
        feed_ack,
        request(json!({"itemId": "entry", "mutationId": "feed", "batchToken": "batch"})),
        shape
    );
    case!(
        "open-entry",
        "home_open_entry_event",
        request(json!({"itemId": "entry", "subscriptionId": subscription, "mutationId": "feed"}))
    );
    case!(
        "open-entry-no-subscription",
        "home_open_entry_event",
        request(json!({"itemId": "entry", "mutationId": "feed"})),
        shape
    );

    let receipt = "receipt";
    let document = json!({
        "clipId": "clip", "relativePath": "clips/clip.md",
        "revision": {"size_bytes": 24, "modified_ms": 10, "content_hash": "hash"},
        "readOnly": true, "title": "Saved reading", "summary": "", "folder": "",
        "markdown": "# Saved reading\n", "frontmatter": Frontmatter {
            title: "Saved reading".into(), tags: vec!["local".into()], ..Frontmatter::default()
        },
        "classifier_key": "\u{1f4da}".repeat(384), "confirmed_category_id": category
    });
    let clip_result = "clip_read_home_result";
    let clip_opened = |doc| result(json!({"clip": doc, "openReceipt": receipt}));
    case!(
        "clip-read",
        "clip_read_home_request",
        request(json!({"id": "clip", "batchToken": "batch", "mutationId": "clip"}))
    );
    case!("clip-opened", clip_result, clip_opened(document.clone()));
    let mut malformed = document.clone();
    malformed["frontmatter"]["custom"] = json!({"value": true});
    case!(
        "clip-unknown-frontmatter",
        clip_result,
        clip_opened(malformed),
        shape
    );
    let mut malformed = document.clone();
    malformed["revision"] = json!("revision");
    case!(
        "clip-flat-revision",
        clip_result,
        clip_opened(malformed),
        shape
    );
    let mut malformed = document.clone();
    malformed["classifier_key"] = json!(format!(
        "{}a",
        malformed["classifier_key"].as_str().unwrap()
    ));
    case!(
        "clip-key-over-bound",
        clip_result,
        clip_opened(malformed),
        bounds
    );
    let mut malformed = document.clone();
    malformed["classifier_key"] = json!("key\0id");
    case!("clip-key-nul", clip_result, clip_opened(malformed), bounds);
    let mut malformed = document.clone();
    malformed["confirmed_category_id"] = json!("bad-id");
    case!(
        "clip-bad-category-id",
        clip_result,
        clip_opened(malformed),
        bounds
    );

    let handoff = "home_open_clip_event";
    let mut without_classifier = document.clone();
    without_classifier
        .as_object_mut()
        .unwrap()
        .remove("classifier_key");
    without_classifier
        .as_object_mut()
        .unwrap()
        .remove("confirmed_category_id");
    case!(
        "open-clip",
        handoff,
        request(json!({"clipId": "clip", "document": without_classifier, "mutationId": "clip"}))
    );
    case!(
        "open-clip-no-document",
        handoff,
        request(json!({"clipId": "clip", "mutationId": "clip"})),
        shape
    );
    let ack = "home_clip_rendered_request";
    case!(
        "clip-rendered",
        ack,
        request(json!({"clipId": "clip", "mutationId": "clip"}))
    );
    case!(
        "clip-rendered-extra-token",
        ack,
        request(json!({"clipId": "clip", "mutationId": "clip", "batchToken": "batch"})),
        shape
    );

    let event = "home_mutation_outcome_event";
    let status = "home_mutation_status_result";
    let mut null_classifier = document.clone();
    null_classifier["classifier_key"] = Value::Null;
    null_classifier["confirmed_category_id"] = Value::Null;
    let clip_outcome = json!({"mutationId": "clip", "outcome": "committed", "openReceipt": receipt, "document": null_classifier});
    let committed = json!({"mutationId": "feed", "outcome": "committed"});
    let rollback = json!({"mutationId": "clip", "outcome": "rolled_back"});
    case!(
        "status-request",
        "home_mutation_status_request",
        request(json!({"mutationId": "clip"}))
    );
    for (label, body) in [
        ("clip-commit", clip_outcome.clone()),
        ("non-clip-commit", committed),
        ("rollback", rollback.clone()),
    ] {
        case!(label, event, request(body.clone()));
        let mut terminal = body;
        terminal["state"] = json!("terminal");
        case!(label, status, result(terminal));
    }
    for state in ["pending", "unavailable"] {
        case!(
            state,
            status,
            result(json!({"mutationId": "clip", "state": state}))
        );
        case!(
            &format!("{state}-with-outcome"),
            status,
            result(json!({"mutationId": "clip", "state": state, "outcome": "committed"})),
            shape
        );
    }
    case!(
        "terminal-no-outcome",
        status,
        result(json!({"mutationId": "clip", "state": "terminal"})),
        shape
    );
    let mut missing_document = clip_outcome.clone();
    missing_document.as_object_mut().unwrap().remove("document");
    case!(
        "commit-receipt-only",
        event,
        request(missing_document),
        shape
    );
    let mut missing_receipt = clip_outcome;
    missing_receipt
        .as_object_mut()
        .unwrap()
        .remove("openReceipt");
    missing_receipt["state"] = json!("terminal");
    case!(
        "terminal-commit-document-only",
        status,
        result(missing_receipt),
        shape
    );
    let mut bad_rollback = rollback;
    bad_rollback["document"] = document;
    bad_rollback["openReceipt"] = json!(receipt);
    case!(
        "rollback-with-document-and-receipt",
        event,
        request(bad_rollback),
        shape
    );

    let dismiss = "home_dismiss_request";
    case!(
        "dismiss-one",
        dismiss,
        request(
            json!({"kind": "clip", "itemId": "clip", "batchToken": "batch", "mutationId": "skip"})
        )
    );
    let batch = "home_dismiss_all_request";
    let dismissal =
        |items| request(json!({"items": items, "batchToken": "batch", "mutationId": "skip-all"}));
    let items: Vec<_> = (0..=200)
        .map(|i| json!({"kind": "feed_entry", "itemId": format!("entry-{i}")}))
        .collect();
    case!("dismiss-at-limit", batch, dismissal(items[..200].to_vec()));
    case!("dismiss-over-limit", batch, dismissal(items), bounds);
    let item = json!({"kind": "clip", "itemId": "clip"});
    case!(
        "dismiss-duplicate",
        batch,
        dismissal(vec![item.clone(), item]),
        bounds
    );
    let redeem = "home_record_opened_request";
    let mut marker =
        json!({"kind": "clip", "itemId": "clip", "openReceipt": receipt, "mutationId": "marker"});
    case!("record-opened", redeem, request(marker.clone()));
    marker["batchToken"] = json!("batch");
    case!("record-opened-extra-token", redeem, request(marker), shape);
    for route in [
        "home_remove_interest",
        "home_feed_opened",
        "home_clip_rendered",
        "home_dismiss",
        "home_dismiss_all",
        "home_record_opened",
    ] {
        case!(route, &format!("{route}_result"), result(Value::Null));
    }
    for outcome in ["not_applied", "unknown"] {
        case!(
            outcome,
            "error",
            json!({"code": "timeout", "message": "Home request timed out", "outcome": outcome})
        );
    }
    case!(
        "ordinary-error",
        "error",
        json!({"code": "invalid_window", "message": "Invalid window"})
    );
    case!(
        "timeout-without-outcome",
        "error",
        json!({"code": "timeout", "message": "Timeout"}),
        shape
    );
    case!(
        "ordinary-error-with-outcome",
        "error",
        json!({"code": "invalid_input", "message": "Invalid input", "outcome": "unknown"}),
        shape
    );
    case!(
        "error-control-character",
        "error",
        json!({"code": "invalid_input", "message": "bad\ninput"}),
        bounds
    );
    cases
}

#[test]
fn home_wire_samples() {
    let fixtures = Path::new(CONTRACTS).join("fixtures/home/wire.json");
    let generated = samples();
    if std::env::var_os("CLIPPERFEED_WRITE_HOME_FIXTURES").is_some() {
        let pretty = serde_json::to_string_pretty(&generated).unwrap();
        fs::write(&fixtures, format!("{}\r\n", pretty.replace('\n', "\r\n"))).unwrap();
    }
    let shared: Vec<Case> = serde_json::from_slice(&fs::read(fixtures).unwrap()).unwrap();
    assert_eq!(
        shared, generated,
        "Home fixtures drifted from Rust serialization"
    );
    for case in &shared {
        let value = &case.value;
        let valid = accepts_home_wire(&case.definition, value);
        assert_eq!(
            valid, case.valid,
            "Rust wire case {} ({})",
            case.name, case.definition
        );
    }
    println!("PASS [Rust Home wire] {} cases", shared.len());
}
