//! Plugin manifest validation (F11, T005/T006).
//!
//! Validates a plugin manifest against the plugin-manifest v1 contract
//! (`packages/contracts/schemas/plugin-manifest/v1.json`) and checks apiRange
//! compatibility against the hub's current API version (research R8).
//!
//! Both peers enforce the schema (constitution Principle III): the TypeScript
//! SDK mirrors these rules in `packages/plugin-sdk/src/validate-manifest.ts`.

use semver::{Version, VersionReq};
use serde_json::Value;

/// The hub's current plugin API version (research R8).
///
/// 1.1.0 adds folder actions, jobs over a list of clips and document output.
/// 1.2.0 adds `host_network_request_with_headers`.
pub const HOST_API_VERSION: &str = "1.3.0";

/// pluginId pattern from the schema: `^[a-z0-9][a-z0-9.-]{1,63}$`.
pub(crate) fn is_valid_plugin_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() < 2 || bytes.len() > 64 {
        return false;
    }
    // first char: [a-z0-9]
    let first = bytes[0] as char;
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    // remaining chars: [a-z0-9.-]
    id[1..]
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
}

/// version pattern from the schema: `^\d+\.\d+\.\d+(?:-[0-9A-Za-z-.]+)?$`.
///
/// Review R15: match the SCHEMA pattern, not the semver crate's parse. The
/// schema forbids build metadata (`+build.1`) and requires at least one digit
/// per component; the semver crate would accept `+build` and reject `01.0.0`
/// (leading zero). We enforce the schema pattern so Rust and the TS validator
/// agree. (Leading-zero components like `01.0.0` satisfy the schema's `\d+` and
/// are accepted here, matching the schema.)
fn is_valid_semver(v: &str) -> bool {
    // Split off an optional prerelease suffix after '-'.
    let (core, prerelease) = match v.find('-') {
        Some(idx) => (&v[..idx], Some(&v[idx + 1..])),
        None => (v, None),
    };
    // Core must be three dot-separated runs of one or more digits, no '+'.
    if core.contains('+') {
        return false;
    }
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return false;
    }
    for p in parts {
        if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
    }
    // Optional prerelease: one or more of [0-9A-Za-z-.].
    if let Some(pre) = prerelease {
        if pre.is_empty() || !pre.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') {
            return false;
        }
    }
    true
}

/// apiRange pattern from the schema:
/// `^[>=~^ ]*\d+\.\d+\.\d+(?:-[0-9A-Za-z-.]+)?(?:\s+<\s*\d+\.\d+\.\d+(?:-[0-9A-Za-z-.]+)?)*$`.
///
/// Review R15: the Rust side must apply this pattern (it previously accepted
/// `*` and `1`, which the schema rejects). The range must contain at least one
/// `X.Y.Z` version; optional leading operators and optional ` < X.Y.Z` upper
/// bounds (with whitespace allowed around `<`) are permitted.
fn is_valid_api_range(r: &str) -> bool {
    // Tokenise into versions and `<` separators, allowing whitespace.
    let mut tokens: Vec<&str> = r.split_whitespace().collect();
    if tokens.is_empty() {
        return false;
    }
    // The first token may carry leading operators (>=, ~, ^, =); strip them and
    // require the remainder to be a version.
    let first = tokens.remove(0);
    let first_ver = first.trim_start_matches(|c| matches!(c, '>' | '=' | '~' | '^'));
    if !version_component_ok(first_ver) {
        return false;
    }
    // Remaining tokens must each be `<` optionally followed by a version, or a
    // version preceded by `<`. Walk pairwise.
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i] == "<" {
            // `<` must be followed by a version.
            if i + 1 >= tokens.len() {
                return false;
            }
            if !version_component_ok(tokens[i + 1]) {
                return false;
            }
            i += 2;
        } else if tokens[i].starts_with('<') {
            // `<X.Y.Z` combined token.
            if !version_component_ok(&tokens[i][1..]) {
                return false;
            }
            i += 1;
        } else {
            // A bare version without `<` is not allowed after the first.
            return false;
        }
    }
    true
}

/// Whether `s` is a well-formed `X.Y.Z[-pre]` version (digits.digits.digits,
/// optional prerelease of [0-9A-Za-z-.]). No build metadata (`+`).
fn version_component_ok(s: &str) -> bool {
    if s.contains('+') {
        return false;
    }
    let (core, pre) = match s.find('-') {
        Some(idx) => (&s[..idx], Some(&s[idx + 1..])),
        None => (s, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return false;
    }
    for p in parts {
        if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
    }
    if let Some(pre) = pre {
        if pre.is_empty()
            || !pre
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        {
            return false;
        }
    }
    true
}

/// entryPoint pattern from the schema: `^[A-Za-z0-9_][A-Za-z0-9._/-]*$`.
///
/// Review R10: beyond the schema pattern, reject path-traversal segments —
/// `..`, `.` and empty segments are not allowed, and the path must not escape
/// the managed directory once joined onto it. The schema pattern alone permits
/// `a/../../../outside.wasm` because it allows `.` and `/`.
fn is_valid_entry_point(p: &str) -> bool {
    let mut chars = p.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphanumeric() || c == '_' => {}
        _ => return false,
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '/' || c == '-') {
        return false;
    }
    // Reject traversal / degenerate segments (review R10).
    for segment in p.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return false;
        }
    }
    true
}

/// Capability enum values from the schema.
const VALID_CAPABILITIES: &[&str] = &[
    "events.clip.saved",
    "events.clip.classified",
    "events.feed.item.upserted",
    "commands.item.read",
    "commands.write.propose",
    "network.request",
    "vault.read",
    "vault.write",
    "ui.contribution",
    "ui.folder.action",
    "jobs.clips.read",
    "jobs.document.write",
    "editor.selection.read",
    "editor.selection.replace",
    "editor.document.read",
    "editor.block.read",
    "editor.codeblock.read",
    "clip.current.read",
    "jobs.file.write",

];

/// Capabilities that are part of the v1 contract but that ClipCatcher does not
/// give to any plugin, and why. A plugin that asks for one is refused, so
/// nobody allows something that would never work.
const REFUSED_CAPABILITIES: &[(&str, &str)] = &[
    ("vault.write", "it wants to change your clips, and only you can do that"),
    ("ui.contribution", "it wants to add its own controls, and ClipCatcher has no place for them"),
];

/// Errors from manifest validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    #[error("invalid manifest: {0}")]
    Invalid(String),
    #[error("incompatible apiRange: plugin requires {required}, hub provides {provided}")]
    IncompatibleApiRange { required: String, provided: String },
    #[error("this plugin can't be used: {reason} ({capability})")]
    CapabilityRefused { capability: String, reason: String },
}

/// An optional command contribution (RS-8 T045, additive within v1). Wires to
/// the guest export `on_<name with underscores>`; `dispatch_command` verifies
/// the export exists (fail-fast).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandContribution {
    pub name: String,
    pub description: Option<String>,
}

/// The guest export name a command contribution wires to: `on_<name with
/// underscores>` (kebab-case `export-pdf` -> `on_export_pdf`).
pub fn command_export_name(command: &str) -> String {
    format!("on_{}", command.replace('-', "_"))
}

/// An action a plugin adds to folders. It runs one of the plugin's commands as
/// a job; `output` says what ClipCatcher makes from the result ("pdf").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderAction {
    pub command: String,
    pub label: String,
    pub output: String,
}

/// A parsed, validated plugin manifest (data-model.md §PluginManifest).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginManifest {
    pub raw: Value,
    pub plugin_id: String,
    pub publisher: String,
    pub version: String,
    pub api_range: String,
    pub entry_point: String,
    pub capabilities: Vec<String>,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub homepage: Option<String>,
    /// Optional command contributions (RS-8 T045). Absent/empty is valid.
    pub commands: Vec<CommandContribution>,
    /// Actions on folders. Needs the `ui.folder.action` capability.
    pub folder_actions: Vec<FolderAction>,
}

fn string_field(
    obj: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<String, ManifestError> {
    obj.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| ManifestError::Invalid(format!("missing or non-string field '{key}'")))
}

fn optional_string(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    max: usize,
) -> Result<Option<String>, ManifestError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            if s.chars().count() > max {
                Err(ManifestError::Invalid(format!(
                    "field '{key}' exceeds {max} chars"
                )))
            } else {
                Ok(Some(s.clone()))
            }
        }
        Some(_) => Err(ManifestError::Invalid(format!(
            "field '{key}' must be a string"
        ))),
    }
}

/// Validate a manifest JSON string against the plugin-manifest v1 contract.
/// Returns the parsed manifest on success.
pub fn validate_manifest(json: &str) -> Result<PluginManifest, ManifestError> {
    let value: Value = serde_json::from_str(json)
        .map_err(|e| ManifestError::Invalid(format!("manifest is not valid JSON: {e}")))?;
    let obj = value
        .as_object()
        .ok_or_else(|| ManifestError::Invalid("manifest must be a JSON object".into()))?;

    // Reject unknown top-level fields (schema: additionalProperties: false).
    let allowed = [
        "pluginId",
        "publisher",
        "version",
        "apiRange",
        "entryPoint",
        "capabilities",
        "displayName",
        "description",
        "homepage",
        "commands",
        "folderActions", "settings", "options", "contributes", "network", "previews", "locales", "category",
    ];
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(ManifestError::Invalid(format!("unknown field '{key}'")));
        }
    }

    // Required fields.
    let plugin_id = string_field(obj, "pluginId")?;
    if !is_valid_plugin_id(&plugin_id) {
        return Err(ManifestError::Invalid(
            "field 'pluginId' must match ^[a-z0-9][a-z0-9.-]{1,63}$".into(),
        ));
    }
    let publisher = string_field(obj, "publisher")?;
    if publisher.is_empty() || publisher.chars().count() > 128 {
        return Err(ManifestError::Invalid(
            "field 'publisher' must be 1..128 chars".into(),
        ));
    }
    let version = string_field(obj, "version")?;
    if !is_valid_semver(&version) {
        return Err(ManifestError::Invalid(
            "field 'version' must be semver".into(),
        ));
    }
    let api_range = string_field(obj, "apiRange")?;
    // Review R15: apply the schema's apiRange pattern (rejects `*`, `1`).
    if !is_valid_api_range(&api_range) {
        return Err(ManifestError::Invalid(
            "field 'apiRange' must be a semver range like '>=1.0.0 <2.0.0'".into(),
        ));
    }
    let entry_point = string_field(obj, "entryPoint")?;
    if !is_valid_entry_point(&entry_point) {
        return Err(ManifestError::Invalid(
            "field 'entryPoint' must match ^[A-Za-z0-9_][A-Za-z0-9._/-]*$".into(),
        ));
    }

    // capabilities: array of enum strings, uniqueItems.
    let caps_value = obj
        .get("capabilities")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ManifestError::Invalid("field 'capabilities' must be an array".into()))?;
    let mut capabilities = Vec::with_capacity(caps_value.len());
    for (i, cap) in caps_value.iter().enumerate() {
        let cap_str = cap.as_str().ok_or_else(|| {
            ManifestError::Invalid(format!("capabilities[{i}] must be a string"))
        })?;
        if !VALID_CAPABILITIES.contains(&cap_str) {
            return Err(ManifestError::Invalid(format!(
                "capabilities[{i}] '{cap_str}' is not a valid capability"
            )));
        }
        if capabilities.contains(&cap_str.to_string()) {
            return Err(ManifestError::Invalid(format!(
                "capabilities[{i}] '{cap_str}' is duplicated"
            )));
        }
        capabilities.push(cap_str.to_string());
    }

    // Optional fields.
    let display_name = optional_string(obj, "displayName", 128)?;
    let description = optional_string(obj, "description", 2048)?;
    let homepage = optional_string(obj, "homepage", usize::MAX)?;
    if let Some(hp) = &homepage {
        // Review R15: the schema requires `format: uri` + `^https?://`, so a
        // bare scheme (`http://`) or a URI with whitespace (`https://a b`) is
        // invalid. Require a scheme, a non-empty host, and no whitespace.
        let has_scheme = hp.starts_with("https://") || hp.starts_with("http://");
        let after_scheme = if let Some(rest) = hp.strip_prefix("https://") {
            rest
        } else if let Some(rest) = hp.strip_prefix("http://") {
            rest
        } else {
            ""
        };
        let host = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
        if !has_scheme || host.is_empty() || hp.chars().any(|c| c.is_whitespace()) {
            return Err(ManifestError::Invalid(
                "field 'homepage' must be an http(s) URI with a host".into(),
            ));
        }
    }

    // commands: OPTIONAL array of { name, description? } (RS-8 T045). Absent or
    // empty is valid; a present-but-non-array is rejected. Each command's name
    // must match ^[a-z][a-z0-9-]{0,63}$ and be unique (schema uniqueItems).
    let commands = match obj.get("commands") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => {
            let mut cmds: Vec<CommandContribution> = Vec::with_capacity(arr.len());
            for (i, c) in arr.iter().enumerate() {
                let co = c.as_object().ok_or_else(|| {
                    ManifestError::Invalid(format!("commands[{i}] must be an object"))
                })?;
                // Reject unknown per-command fields (schema additionalProperties:false).
                for key in co.keys() {
                    if !["name","description","title","input","output","options","preview"].contains(&key.as_str()) {
                        return Err(ManifestError::Invalid(format!(
                            "commands[{i}] has unknown field '{key}'"
                        )));
                    }
                }
                let name = co
                    .get("name")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        ManifestError::Invalid(format!("commands[{i}].name must be a string"))
                    })?;
                if !is_valid_command_name(name) {
                    return Err(ManifestError::Invalid(format!(
                        "commands[{i}].name '{name}' must match ^[a-z][a-z0-9-]{{0,63}}$"
                    )));
                }
                if cmds.iter().any(|c| c.name == name) {
                    return Err(ManifestError::Invalid(format!(
                        "commands[{i}].name '{name}' is duplicated"
                    )));
                }
                let description = match co.get("description") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => {
                        if s.chars().count() > 512 {
                            return Err(ManifestError::Invalid(format!(
                                "commands[{i}].description exceeds 512 chars"
                            )));
                        }
                        Some(s.clone())
                    }
                    Some(_) => {
                        return Err(ManifestError::Invalid(format!(
                            "commands[{i}].description must be a string"
                        )));
                    }
                };
                cmds.push(CommandContribution {
                    name: name.to_string(),
                    description,
                });
            }
            cmds
        }
        Some(_) => {
            return Err(ManifestError::Invalid(
                "field 'commands' must be an array".into(),
            ));
        }
    };

    let folder_actions = folder_actions(obj.get("folderActions"), &commands, &capabilities)?;

    crate::declarations::validate(&value)?;
    Ok(PluginManifest {
        raw: value,
        plugin_id,
        publisher,
        version,
        api_range,
        entry_point,
        capabilities,
        display_name,
        description,
        homepage,
        commands,
        folder_actions,
    })
}

fn folder_actions(
    value: Option<&Value>,
    commands: &[CommandContribution],
    capabilities: &[String],
) -> Result<Vec<FolderAction>, ManifestError> {
    let invalid = |text: String| Err(ManifestError::Invalid(text));
    let entries = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(entries)) => entries,
        Some(_) => return invalid("field 'folderActions' must be an array".into()),
    };
    let mut actions: Vec<FolderAction> = Vec::with_capacity(entries.len());
    for (i, entry) in entries.iter().enumerate() {
        let at = format!("folderActions[{i}]");
        let Some(entry) = entry.as_object() else {
            return invalid(format!("{at} must be an object"));
        };
        if let Some(key) = entry
            .keys()
            .find(|k| !["command", "label", "output"].contains(&k.as_str()))
        {
            return invalid(format!("{at} has unknown field '{key}'"));
        }
        let text = |key: &str| {
            entry
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| ManifestError::Invalid(format!("{at}.{key} must be a string")))
        };
        let (command, label, output) = (text("command")?, text("label")?, text("output")?);
        if !commands.iter().any(|c| c.name == command) {
            return invalid(format!("{at}.command '{command}' is not one of the commands"));
        }
        if actions.iter().any(|a| a.command == command) {
            return invalid(format!("{at}.command '{command}' is duplicated"));
        }
        if label.trim() != label
            || !(1..=40).contains(&label.chars().count())
            || label.chars().any(char::is_control)
        {
            return invalid(format!("{at}.label must be 1..40 characters on one line"));
        }
        if output != "pdf" {
            return invalid(format!("{at}.output must be 'pdf'"));
        }
        actions.push(FolderAction {
            command,
            label,
            output,
        });
    }
    if !actions.is_empty() && !capabilities.iter().any(|c| c == crate::jobs::CAP_FOLDER_ACTION) {
        return invalid("field 'folderActions' needs the 'ui.folder.action' capability".into());
    }
    Ok(actions)
}

/// Command-name pattern from the schema: `^[a-z][a-z0-9-]{0,63}$` (kebab-case).
fn is_valid_command_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.len() < 1 || bytes.len() > 64 {
        return false;
    }
    // first char: [a-z]
    let first = bytes[0] as char;
    if !first.is_ascii_lowercase() {
        return false;
    }
    // remaining chars: [a-z0-9-]
    name[1..]
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Normalize an npm-style semver range for the Rust `semver` crate.
///
/// The manifest schema allows space-separated comparators (e.g. `>=1.0.0 <2.0.0`
/// and even `>=1.0.0 < 2.0.0` with a space after `<`, the npm convention). The
/// Rust `semver` crate's `VersionReq` expects comma-separated comparators, so we
/// rebuild the range: each comparator is an operator (`>=`, `>`, `<=`, `<`, `=`,
/// `^`, `~`) optionally followed by a version, and comparators are joined with
/// commas. This correctly re-attaches a `<` that is separated from its version
/// by whitespace (review R15: the naive whitespace-split produced
/// `>=1.0.0,<,2.0.0`). Alternatives (`||`) pass through unchanged.
pub(crate) fn normalize_semver_range(range: &str) -> String {
    // Alternatives (`||`) are handled by the semver crate as-is.
    if range.contains("||") {
        return range.to_string();
    }
    let mut comparators: Vec<String> = Vec::new();
    let mut current_op = String::new();
    let mut current_ver = String::new();
    let mut chars = range.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            // A separator: if we have a pending operator with no version yet
            // (e.g. the `<` in `< 2.0.0`), the next token is its version.
            if !current_op.is_empty() && current_ver.is_empty() {
                // Skip whitespace; the next non-space chars are the version.
                continue;
            }
            // Flush a complete comparator (op + version).
            if !current_op.is_empty() || !current_ver.is_empty() {
                comparators.push(format!("{current_op}{current_ver}"));
                current_op.clear();
                current_ver.clear();
            }
            continue;
        }
        if c == '>' || c == '<' || c == '=' || c == '^' || c == '~' {
            // Start of a new operator. If we already have a version pending,
            // flush the previous comparator first.
            if !current_ver.is_empty() {
                comparators.push(format!("{current_op}{current_ver}"));
                current_op.clear();
                current_ver.clear();
            }
            current_op.push(c);
            // Consume a second operator char (e.g. the `=` in `>=`, `<=`).
            if let Some(&next) = chars.peek() {
                if next == '=' {
                    current_op.push(chars.next().unwrap());
                }
            }
            continue;
        }
        // A version character.
        current_ver.push(c);
    }
    // Flush the last comparator.
    if !current_op.is_empty() || !current_ver.is_empty() {
        comparators.push(format!("{current_op}{current_ver}"));
    }
    // Like the SDK, a bare version is exact. semver otherwise assumes a caret.
    for comparator in &mut comparators {
        if comparator.starts_with(|c: char| c.is_ascii_digit()) {
            comparator.insert(0, '=');
        }
    }
    comparators.join(",")
}

/// Check a manifest's apiRange against the hub's current API version (research R8).
/// Returns `Ok(())` when compatible, or `IncompatibleApiRange` when the plugin's
/// required range excludes `HOST_API_VERSION`.
pub fn check_api_range(manifest: &PluginManifest) -> Result<(), ManifestError> {
    check_range(&manifest.api_range)
}
pub(crate) fn check_range(range: &str) -> Result<(), ManifestError> {
    let hub_version = Version::parse(HOST_API_VERSION)
        .map_err(|e| ManifestError::Invalid(format!("hub API version unparseable: {e}")))?;
    let normalized = normalize_semver_range(range);
    let req = VersionReq::parse(&normalized).map_err(|e| {
        ManifestError::Invalid(format!(
            "field 'apiRange' is not a valid semver range: {e}"
        ))
    })?;
    if req.matches(&hub_version) {
        Ok(())
    } else {
        Err(ManifestError::IncompatibleApiRange {
            required: range.into(),
            provided: HOST_API_VERSION.to_string(),
        })
    }
}

/// Validate a manifest JSON string, check apiRange compatibility and refuse
/// what ClipCatcher gives to no plugin.
pub fn validate_manifest_full(json: &str) -> Result<PluginManifest, ManifestError> {
    if let Ok(v) = serde_json::from_str::<Value>(json) {
        if let Some(range) = v["apiRange"].as_str() { check_range(range)?; }
    }
    let manifest = validate_manifest(json)?;
    for (capability, reason) in REFUSED_CAPABILITIES {
        if manifest.capabilities.iter().any(|c| c == capability) {
            return Err(ManifestError::CapabilityRefused {
                capability: capability.to_string(),
                reason: reason.to_string(),
            });
        }
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_manifest() -> String {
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
    fn valid_manifest_passes() {
        let m = validate_manifest(&valid_manifest()).expect("valid");
        assert_eq!(m.plugin_id, "dev.example.test");
        assert_eq!(m.capabilities.len(), 2);
        assert!(check_api_range(&m).is_ok());
    }

    #[test]
    fn missing_required_field_rejected() {
        let mut v: serde_json::Value = serde_json::from_str(&valid_manifest()).unwrap();
        v.as_object_mut().unwrap().remove("publisher");
        let err = validate_manifest(&v.to_string()).unwrap_err();
        assert!(matches!(err, ManifestError::Invalid(msg) if msg.contains("publisher")));
    }

    #[test]
    fn bad_plugin_id_rejected() {
        let mut v: serde_json::Value = serde_json::from_str(&valid_manifest()).unwrap();
        v["pluginId"] = serde_json::json!("INVALID_ID");
        let err = validate_manifest(&v.to_string()).unwrap_err();
        assert!(matches!(err, ManifestError::Invalid(msg) if msg.contains("pluginId")));
    }

    #[test]
    fn incompatible_api_range_refused() {
        let mut v: serde_json::Value = serde_json::from_str(&valid_manifest()).unwrap();
        v["apiRange"] = serde_json::json!(">=2.0.0 <3.0.0");
        let m = validate_manifest(&v.to_string()).unwrap();
        let err = check_api_range(&m).unwrap_err();
        assert!(matches!(err, ManifestError::IncompatibleApiRange { .. }));
    }

    #[test]
    fn compatible_api_range_accepted() {
        let mut v: serde_json::Value = serde_json::from_str(&valid_manifest()).unwrap();
        v["apiRange"] = serde_json::json!(">=1.0.0 <2.0.0");
        let m = validate_manifest(&v.to_string()).unwrap();
        assert!(check_api_range(&m).is_ok());
    }

    #[test]
    fn duplicate_capability_rejected() {
        let mut v: serde_json::Value = serde_json::from_str(&valid_manifest()).unwrap();
        v["capabilities"] = serde_json::json!(["events.clip.saved", "events.clip.saved"]);
        let err = validate_manifest(&v.to_string()).unwrap_err();
        assert!(matches!(err, ManifestError::Invalid(msg) if msg.contains("duplicated")));
    }

    #[test]
    fn unknown_capability_rejected() {
        let mut v: serde_json::Value = serde_json::from_str(&valid_manifest()).unwrap();
        v["capabilities"] = serde_json::json!(["events.clip.saved", "fs.read"]);
        let err = validate_manifest(&v.to_string()).unwrap_err();
        assert!(matches!(err, ManifestError::Invalid(msg) if msg.contains("fs.read")));
    }

    #[test]
    fn unknown_field_rejected() {
        let mut v: serde_json::Value = serde_json::from_str(&valid_manifest()).unwrap();
        v["extra"] = serde_json::json!("nope");
        let err = validate_manifest(&v.to_string()).unwrap_err();
        assert!(matches!(err, ManifestError::Invalid(msg) if msg.contains("extra")));
    }
}