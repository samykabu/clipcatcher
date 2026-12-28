//! Foundational manifest-validation integration tests (F11, T009).
//! Covers SC-001: a valid manifest is accepted; an incompatible apiRange is
//! refused with a clear error.

use clipperfeed_plugin_host::manifest::{
    check_api_range, validate_manifest, validate_manifest_full, ManifestError, HOST_API_VERSION,
};

fn valid_manifest_json() -> String {
    serde_json::json!({
        "pluginId": "dev.example.test",
        "publisher": "Example Dev",
        "version": "1.0.0",
        "apiRange": ">=1.0.0 <2.0.0",
        "entryPoint": "plugin.wasm",
        "capabilities": ["events.clip.saved", "commands.item.read"]
    })
    .to_string()
}

#[test]
fn review_bare_versions_are_exact() {
    let cases: std::collections::HashMap<String, bool> = serde_json::from_str(
        include_str!("../../../packages/contracts/api-versions.json")).unwrap();
    let mut m = validate_manifest(&valid_manifest_json()).unwrap();
    for (range, expected) in cases {
        m.api_range = range;
        assert_eq!(check_api_range(&m).is_ok(), expected, "{}", m.api_range);
    }
}

#[test]
fn host_api_version_is_1x() {
    // The hub's API major is 1 for the whole v1 platform; plugins requiring 2.x
    // must be refused (research R8).
    assert!(HOST_API_VERSION.starts_with("1."));
}

#[test]
fn valid_manifest_accepted() {
    let m = validate_manifest(&valid_manifest_json()).expect("valid manifest must be accepted");
    assert_eq!(m.plugin_id, "dev.example.test");
    assert_eq!(m.version, "1.0.0");
    assert_eq!(m.capabilities.len(), 2);
    assert!(check_api_range(&m).is_ok());
}

#[test]
fn each_missing_required_field_rejected_with_field_name() {
    for field in [
        "pluginId",
        "publisher",
        "version",
        "apiRange",
        "entryPoint",
        "capabilities",
    ] {
        let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
        v.as_object_mut().unwrap().remove(field);
        let err = validate_manifest(&v.to_string()).unwrap_err();
        assert!(
            matches!(err, ManifestError::Invalid(ref msg) if msg.contains(field)),
            "missing '{field}' should be named in the error, got: {err:?}"
        );
    }
}

#[test]
fn bad_plugin_id_pattern_rejected() {
    for bad in ["INVALID_ID", "has_underscore", "-leading-dash", "a"] {
        let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
        v["pluginId"] = serde_json::json!(bad);
        let err = validate_manifest(&v.to_string()).unwrap_err();
        assert!(
            matches!(err, ManifestError::Invalid(ref msg) if msg.contains("pluginId")),
            "bad pluginId '{bad}' should be rejected, got: {err:?}"
        );
    }
}

#[test]
fn incompatible_api_range_refused_with_clear_error() {
    // SC-001: plugin requiring >=2.0.0 against hub 1.x is refused.
    let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
    v["apiRange"] = serde_json::json!(">=2.0.0 <3.0.0");
    let err = validate_manifest_full(&v.to_string()).unwrap_err();
    match err {
        ManifestError::IncompatibleApiRange { required, provided } => {
            assert_eq!(required, ">=2.0.0 <3.0.0");
            assert_eq!(provided, HOST_API_VERSION);
            assert!(provided.starts_with("1."));
        }
        other => panic!("expected IncompatibleApiRange, got: {other:?}"),
    }
}

#[test]
fn compatible_api_range_accepted() {
    let m = validate_manifest_full(&valid_manifest_json()).expect("compatible range accepted");
    assert!(check_api_range(&m).is_ok());
}

#[test]
fn unknown_capability_rejected() {
    let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
    v["capabilities"] = serde_json::json!(["events.clip.saved", "fs.read"]);
    let err = validate_manifest(&v.to_string()).unwrap_err();
    assert!(matches!(err, ManifestError::Invalid(msg) if msg.contains("fs.read")));
}

#[test]
fn duplicate_capability_rejected() {
    let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
    v["capabilities"] = serde_json::json!(["events.clip.saved", "events.clip.saved"]);
    let err = validate_manifest(&v.to_string()).unwrap_err();
    assert!(matches!(err, ManifestError::Invalid(msg) if msg.contains("duplicated")));
}

#[test]
fn unknown_top_level_field_rejected() {
    let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
    v["extra"] = serde_json::json!("nope");
    let err = validate_manifest(&v.to_string()).unwrap_err();
    assert!(matches!(err, ManifestError::Invalid(msg) if msg.contains("extra")));
}

#[test]
fn fixture_manifest_is_valid() {
    // The committed echo-plugin fixture manifest must validate (T008).
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/echo-plugin/manifest.json"
    );
    let json = std::fs::read_to_string(path).expect("fixture manifest readable");
    let m = validate_manifest_full(&json).expect("fixture manifest must be valid + compatible");
    assert_eq!(m.plugin_id, "dev.clipperfeed.echo");
}

#[test]
fn entry_point_traversal_rejected() {
    // Review R10: entryPoint must not contain path-traversal segments (`..`,
    // `.`, empty). The schema pattern alone allows them; Rust rejects them.
    for bad in [
        "a/../../../outside.wasm",
        "../plugin.wasm",
        "./plugin.wasm",
        "plugin.wasm/.",
        "dir//plugin.wasm",
        "dir/./plugin.wasm",
    ] {
        let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
        v["entryPoint"] = serde_json::json!(bad);
        let err = validate_manifest(&v.to_string()).unwrap_err();
        assert!(
            matches!(err, ManifestError::Invalid(_)),
            "entryPoint '{bad}' must be rejected, got: {err:?}"
        );
    }
}

#[test]
fn entry_point_clean_paths_accepted() {
    // Clean relative paths (no traversal) are still accepted.
    for good in ["plugin.wasm", "dist/plugin.wasm", "a/b/c.wasm"] {
        let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
        v["entryPoint"] = serde_json::json!(good);
        assert!(
            validate_manifest(&v.to_string()).is_ok(),
            "entryPoint '{good}' should be accepted"
        );
    }
}

// --- Review R15 additions: Rust validator aligned with the schema. ---

#[test]
fn api_range_star_and_bare_version_rejected() {
    // Review R15: the schema's apiRange pattern requires an X.Y.Z version; `*`
    // and `1` are rejected (Rust previously accepted them).
    for bad in ["*", "1", ">=1", "~", ""] {
        let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
        v["apiRange"] = serde_json::json!(bad);
        let err = validate_manifest(&v.to_string()).unwrap_err();
        assert!(
            matches!(err, ManifestError::Invalid(_)),
            "apiRange '{bad}' must be rejected, got: {err:?}"
        );
    }
}

#[test]
fn api_range_space_before_upper_bound_accepted() {
    // Review R15: `>=1.0.0 < 2.0.0` (a space after `<`) is schema-valid and must
    // be accepted AND correctly matched (the old comma-join produced
    // `>=1.0.0,<,2.0.0`). Hub is 1.x, so this range is compatible.
    let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
    v["apiRange"] = serde_json::json!(">=1.0.0 < 2.0.0");
    let m = validate_manifest_full(&v.to_string()).expect("space-before-< range accepted");
    assert!(check_api_range(&m).is_ok(), "hub 1.x must satisfy >=1.0.0 < 2.0.0");
}

#[test]
fn api_range_with_space_upper_bound_incompatible_detected() {
    // The same normalization must still detect incompatibility: a plugin
    // requiring >=2.0.0 < 3.0.0 (space after <) against hub 1.x is refused.
    let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
    v["apiRange"] = serde_json::json!(">=2.0.0 < 3.0.0");
    let err = validate_manifest_full(&v.to_string()).unwrap_err();
    assert!(
        matches!(err, ManifestError::IncompatibleApiRange { .. }),
        "space-before-< incompatible range must be detected, got: {err:?}"
    );
}

#[test]
fn version_build_metadata_rejected() {
    // Review R15: the schema's version pattern forbids build metadata
    // (`+build.1`); Rust previously accepted it via the semver crate.
    let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
    v["version"] = serde_json::json!("1.0.0+build.1");
    let err = validate_manifest(&v.to_string()).unwrap_err();
    assert!(
        matches!(err, ManifestError::Invalid(_)),
        "version with build metadata must be rejected, got: {err:?}"
    );
}

#[test]
fn version_leading_zero_accepted_per_schema() {
    // Review R15: the schema pattern `^\d+\.\d+\.\d+` accepts `01.0.0`
    // (leading zero). Rust now matches the schema rather than the stricter
    // semver-crate parse.
    let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
    v["version"] = serde_json::json!("01.0.0");
    assert!(
        validate_manifest(&v.to_string()).is_ok(),
        "version '01.0.0' satisfies the schema pattern"
    );
}

#[test]
fn homepage_bare_scheme_and_whitespace_rejected() {
    // Review R15: the schema requires `format: uri` + `^https?://`, so a bare
    // scheme or a URI with whitespace is invalid.
    for bad in ["http://", "https://", "https://a b", "http://exa mple.com"] {
        let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
        v["homepage"] = serde_json::json!(bad);
        let err = validate_manifest(&v.to_string()).unwrap_err();
        assert!(
            matches!(err, ManifestError::Invalid(_)),
            "homepage '{bad}' must be rejected, got: {err:?}"
        );
    }
    // A well-formed URI is still accepted.
    let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
    v["homepage"] = serde_json::json!("https://example.com/docs");
    assert!(validate_manifest(&v.to_string()).is_ok());
}
// --- RS-8 T045 (T008): command contributions in the manifest (additive within v1). ---

fn manifest_with_commands(commands: serde_json::Value) -> String {
    let mut v: serde_json::Value = serde_json::from_str(&valid_manifest_json()).unwrap();
    v.as_object_mut().unwrap().insert("commands".to_string(), commands);
    v.to_string()
}

#[test]
fn commands_absent_is_valid() {
    // Absent commands is valid (the base fixture has none).
    let m = validate_manifest(&valid_manifest_json()).expect("absent commands valid");
    assert!(m.commands.is_empty());
}

#[test]
fn commands_empty_array_is_valid() {
    let m = validate_manifest(&manifest_with_commands(serde_json::json!([]))).expect("empty valid");
    assert!(m.commands.is_empty());
}

#[test]
fn commands_parsed_with_name_and_optional_description() {
    let cmds = serde_json::json!([
        { "name": "export-pdf", "description": "Export to PDF" },
        { "name": "echo" }
    ]);
    let m = validate_manifest(&manifest_with_commands(cmds)).expect("commands valid");
    assert_eq!(m.commands.len(), 2);
    assert_eq!(m.commands[0].name, "export-pdf");
    assert_eq!(m.commands[0].description.as_deref(), Some("Export to PDF"));
    assert_eq!(m.commands[1].name, "echo");
    assert_eq!(m.commands[1].description, None);
}

#[test]
fn command_export_name_maps_kebab_to_underscores() {
    // The contract wires command "export-pdf" to export on_export_pdf.
    assert_eq!(
        clipperfeed_plugin_host::manifest::command_export_name("export-pdf"),
        "on_export_pdf"
    );
    assert_eq!(
        clipperfeed_plugin_host::manifest::command_export_name("echo"),
        "on_echo"
    );
}

#[test]
fn command_invalid_name_rejected() {
    // name must match ^[a-z][a-z0-9-]{0,63}$ (kebab-case, lowercase first).
    for bad in ["Echo", "1echo", "echo_x", "-echo", "echo space", ""] {
        let cmds = serde_json::json!([ { "name": bad } ]);
        let err = validate_manifest(&manifest_with_commands(cmds)).unwrap_err();
        assert!(
            matches!(&err, ManifestError::Invalid(msg) if msg.contains("commands[0].name")),
            "bad name '{bad}' should be rejected, got: {err:?}"
        );
    }
}

#[test]
fn command_duplicate_name_rejected() {
    let cmds = serde_json::json!([ { "name": "echo" }, { "name": "echo" } ]);
    let err = validate_manifest(&manifest_with_commands(cmds)).unwrap_err();
    assert!(
        matches!(&err, ManifestError::Invalid(msg) if msg.contains("duplicated")),
        "duplicate should be rejected, got: {err:?}"
    );
}

#[test]
fn command_missing_name_rejected() {
    let cmds = serde_json::json!([ { "description": "no name" } ]);
    let err = validate_manifest(&manifest_with_commands(cmds)).unwrap_err();
    assert!(matches!(&err, ManifestError::Invalid(msg) if msg.contains("name")));
}

#[test]
fn command_unknown_field_rejected() {
    // Schema additionalProperties:false per command.
    let cmds = serde_json::json!([ { "name": "echo", "extra": 1 } ]);
    let err = validate_manifest(&manifest_with_commands(cmds)).unwrap_err();
    assert!(
        matches!(&err, ManifestError::Invalid(msg) if msg.contains("unknown field")),
        "unknown per-command field should be rejected, got: {err:?}"
    );
}

#[test]
fn commands_non_array_rejected() {
    let err = validate_manifest(&manifest_with_commands(serde_json::json!({ "name": "echo" }))).unwrap_err();
    assert!(matches!(&err, ManifestError::Invalid(msg) if msg.contains("array")));
}
