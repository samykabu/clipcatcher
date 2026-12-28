//! Runtime validation of the bundled Home v1 wire contract.

use serde_json::Value;
use std::{collections::BTreeMap, sync::LazyLock};
use uuid::Uuid;

const UUID_PATTERN: &str = "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";

type Schemas = BTreeMap<String, Value>;

// Unknown schema keywords fail closed so contract changes cannot silently weaken validation.
fn accepts(schemas: &Schemas, file: &str, schema: &Value, value: &Value) -> bool {
    let check = |child: &Value, data: &Value| accepts(schemas, file, child, data);
    schema
        .as_object()
        .unwrap()
        .iter()
        .all(|(key, rule)| match key.as_str() {
            "$ref" => {
                let (target, pointer) = rule
                    .as_str()
                    .unwrap()
                    .split_once('#')
                    .unwrap_or((rule.as_str().unwrap(), ""));
                let target = if target.is_empty() { file } else { target };
                check_ref(schemas, target, pointer, value)
            }
            "$schema" | "$id" | "$defs" | "$comment" | "title" | "then" | "else" => true,
            "type" => match rule.as_str() {
                Some("object") => value.is_object(),
                Some("array") => value.is_array(),
                Some("string") => value.is_string(),
                Some("integer") => value.as_f64().is_some_and(|n| n.fract() == 0.0),
                Some("boolean") => value.is_boolean(),
                Some("null") => value.is_null(),
                Some(kind) => panic!("unexpected Home schema type {kind}"),
                // A type union ("object" | "null" for an additive nullable
                // field, RS-9 / F20): accept when the value matches ANY member.
                None => rule
                    .as_array()
                    .expect("type union must be an array")
                    .iter()
                    .any(|kind| match kind.as_str() {
                        Some("object") => value.is_object(),
                        Some("array") => value.is_array(),
                        Some("string") => value.is_string(),
                        Some("integer") => value.as_f64().is_some_and(|n| n.fract() == 0.0),
                        Some("boolean") => value.is_boolean(),
                        Some("null") => value.is_null(),
                        Some(other) => panic!("unexpected Home schema type {other}"),
                        None => panic!("non-string member in type union"),
                    }),
            },
            "const" => {
                value == rule
                    || value
                        .as_f64()
                        .zip(rule.as_f64())
                        .is_some_and(|(a, b)| a == b)
            }
            "enum" => rule.as_array().unwrap().contains(value),
            "properties" => rule
                .as_object()
                .unwrap()
                .iter()
                .all(|(key, child)| value.get(key).is_none_or(|data| check(child, data))),
            "required" => value.as_object().is_none_or(|map| {
                rule.as_array()
                    .unwrap()
                    .iter()
                    .all(|key| map.contains_key(key.as_str().unwrap()))
            }),
            "additionalProperties" => {
                assert_eq!(rule, false);
                value.as_object().is_none_or(|map| {
                    map.keys()
                        .all(|key| schema["properties"].get(key).is_some())
                })
            }
            "minimum" => value.as_f64().is_none_or(|n| n >= rule.as_f64().unwrap()),
            "maximum" => value.as_f64().is_none_or(|n| n <= rule.as_f64().unwrap()),
            "minLength" => value
                .as_str()
                .is_none_or(|s| s.chars().count() >= rule.as_u64().unwrap() as usize),
            "maxLength" => value
                .as_str()
                .is_none_or(|s| s.chars().count() <= rule.as_u64().unwrap() as usize),
            "x-maxUtf8Bytes" => value
                .as_str()
                .is_none_or(|s| s.len() <= rule.as_u64().unwrap() as usize),
            "format" => {
                assert_eq!(rule, "uuid");
                value.as_str().is_none_or(|s| Uuid::parse_str(s).is_ok())
            }
            "pattern" => value.as_str().is_none_or(|s| match rule.as_str().unwrap() {
                UUID_PATTERN => Uuid::parse_str(s).is_ok_and(|id| id.hyphenated().to_string() == s),
                r"^[^\u0000]+$" => !s.is_empty() && !s.contains('\0'),
                r"^[^\u0000-\u001f\u007f-\u009f]+$" => {
                    !s.is_empty() && !s.chars().any(char::is_control)
                }
                pattern => panic!("unexpected Home schema pattern {pattern}"),
            }),
            "items" => value
                .as_array()
                .is_none_or(|items| items.iter().all(|item| check(rule, item))),
            "minItems" => value
                .as_array()
                .is_none_or(|items| items.len() >= rule.as_u64().unwrap() as usize),
            "maxItems" => value
                .as_array()
                .is_none_or(|items| items.len() <= rule.as_u64().unwrap() as usize),
            "uniqueItems" => {
                assert_eq!(rule, true);
                value.as_array().is_none_or(|items| {
                    items
                        .iter()
                        .enumerate()
                        .all(|(i, item)| !items[..i].contains(item))
                })
            }
            "allOf" => rule
                .as_array()
                .unwrap()
                .iter()
                .all(|child| check(child, value)),
            "anyOf" => rule
                .as_array()
                .unwrap()
                .iter()
                .any(|child| check(child, value)),
            "oneOf" => {
                rule.as_array()
                    .unwrap()
                    .iter()
                    .filter(|child| check(child, value))
                    .count()
                    == 1
            }
            "not" => !check(rule, value),
            "if" => schema
                .get(if check(rule, value) { "then" } else { "else" })
                .is_none_or(|child| check(child, value)),
            _ => false,
        })
}

fn check_ref(schemas: &Schemas, file: &str, path: &str, value: &Value) -> bool {
    accepts(schemas, file, schemas[file].pointer(path).unwrap(), value)
}

static SCHEMAS: LazyLock<Schemas> = LazyLock::new(|| {
    macro_rules! schemas {
        ($($file:literal),+) => {
            [$((String::from($file), serde_json::from_str(include_str!(concat!(
                "../../../packages/contracts/schemas/home/v1/", $file
            ))).expect("bundled Home schema"))),+].into_iter().collect()
        };
    }
    schemas!(
        "clip-document.json",
        "commands.json",
        "home-batch-rendered.json",
        "home-clip-rendered.json",
        "home-dismissal.json",
        "home-feed-activation.json",
        "home-feed-opened.json",
        "home-interest.json",
        "home-mutation-outcome.json",
        "home-mutation-status.json",
        "home-open-clip.json",
        "home-open-entry.json",
        "home-open-receipt.json",
        "home-recommendation.json",
        "home-snapshot.json",
        "home-window.json"
    )
});

/// Validate a named Home command or event definition.
pub fn accepts_home_wire(definition: &str, value: &Value) -> bool {
    let window = match definition {
        "home_set_window_request" => &value["input"],
        "home_get_window_result" | "home_set_window_result" => &value["result"],
        "home_get_snapshot_result" => &value["result"]["window"],
        _ => &Value::Null,
    };
    let distinct = !window["startMinute"].is_number()
        || window["startMinute"].as_f64() != window["endMinute"].as_f64();
    distinct
        && check_ref(
            &SCHEMAS,
            "commands.json",
            &format!("/$defs/{definition}"),
            value,
        )
}
