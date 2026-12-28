//! Shared types for the plugin platform (F11).
//! See specs/004-f11-plugin-platform/data-model.md.

use serde::{Deserialize, Serialize};

/// The event types the hub emits to plugins (data-model.md §PluginEvent).
///
/// Serialises to its wire name (`clip.saved`, not `clip_saved`) so the JSON on
/// the bus matches the manifest/dispatch names (review R18).
// `Hash` is required by the queued event bus (T042): per-plugin subscribed
// event types are held in a `HashSet<PluginEventType>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PluginEventType {
    ClipSaved,
    ClipClassified,
    FeedItemUpserted,
}

impl PluginEventType {
    /// Wire name used in manifests and event dispatch.
    pub fn as_str(&self) -> &'static str {
        match self {
            PluginEventType::ClipSaved => "clip.saved",
            PluginEventType::ClipClassified => "clip.classified",
            PluginEventType::FeedItemUpserted => "feed.item.upserted",
        }
    }

    /// Parse a wire name back into a `PluginEventType`.
    pub fn from_wire_name(name: &str) -> Option<PluginEventType> {
        match name {
            "clip.saved" => Some(PluginEventType::ClipSaved),
            "clip.classified" => Some(PluginEventType::ClipClassified),
            "feed.item.upserted" => Some(PluginEventType::FeedItemUpserted),
            _ => None,
        }
    }
}

impl serde::Serialize for PluginEventType {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for PluginEventType {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        PluginEventType::from_wire_name(&name)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown event type: {name}")))
    }
}

/// An event emitted by the hub and delivered to a subscribed plugin.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginEvent {
    pub event_type: PluginEventType,
    pub plugin_id: String,
    /// Event-specific payload (identity + metadata only; never body text).
    pub payload: serde_json::Value,
    /// Emission time in unix milliseconds.
    pub emitted_at: i64,
    /// Current delivery attempt (1-based).
    pub delivery_attempt: u32,
}

// ---------------------------------------------------------------------------
// Unified event payloads (RS-8 / F11 T043).
//
// ONE typed struct per event with ONE id scheme (`itemId`) and ONE timestamp
// unit (unix millis). These are the canonical PLUGIN-FACING payload shapes the
// hub emits; they close the R8/R9 defects (clipId scheme divergence between
// clip.saved/clip.classified, savedAt/publishedAt unit inconsistencies). The
// UI-facing `events/v1.json` envelope keeps ISO-8601 date-time strings; the
// plugin-facing payloads use unix millis (analyze A2, pinned 2026-12-20).
// Identity + metadata only, never body text (Principle II).
// ---------------------------------------------------------------------------

/// `clip.saved` plugin-facing payload: one `itemId` scheme, unix-millis
/// `savedAt`. Identity + metadata only (no body text). Serialises camelCase to
/// match the shared contract fixtures (`itemId`, `vaultId`, `feedSource`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipSavedPayload {
    /// Stable logical clip id — the SAME scheme as `ClipClassifiedPayload.itemId`.
    pub item_id: String,
    /// Stable id of the vault (folder), not its path.
    pub vault_id: String,
    pub title: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feed_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_mode: Option<String>,
    /// Save time in unix milliseconds.
    pub saved_at: i64,
}

/// `clip.classified` plugin-facing payload: the SAME `itemId` scheme as
/// `ClipSavedPayload`, unix-millis `classifiedAt`. camelCase to match the
/// shared contract fixtures.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipClassifiedPayload {
    /// Stable logical clip id — the SAME scheme as `ClipSavedPayload.itemId`.
    pub item_id: String,
    /// Stable id of the vault (folder), not its path.
    pub vault_id: String,
    pub classification: ClipClassification,
    /// Classification time in unix milliseconds.
    pub classified_at: i64,
}

/// The classification sub-object of `clip.classified`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipClassification {
    /// 'user' = confirmed label; 'suggestion-accepted' = user accepted a
    /// suggestion; 'suggestion-auto' = classifier applied without confirmation.
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
}

/// `feed.item.upserted` plugin-facing payload: emitted ONLY for inserted or
/// genuinely changed entries (T043 fixes the R8 re-emit-all defect), unix-millis
/// `publishedAt`. Identity + metadata only (no body text). camelCase to match
/// the shared contract fixtures.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedItemUpsertedPayload {
    /// Stable logical feed-item id (feed-scoped entry id).
    pub entry_id: String,
    /// Stable logical feed id.
    pub feed_id: String,
    pub title: String,
    pub url: String,
    /// Publish time in unix milliseconds, if known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_at: Option<i64>,
}

/// A plugin-initiated request to the hub (read / propose-write / network).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostRequest {
    pub plugin_id: String,
    pub request_type: HostRequestType,
    pub params: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostRequestType {
    ReadItem,
    ProposeWrite,
    NetworkRequest,
}

/// Typed errors returned from host functions (contracts/plugin-host-api.md §Error Types).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostError {
    #[error("permission denied: capability not granted")]
    PermissionDenied,
    #[error("not found: requested resource does not exist")]
    NotFound,
    #[error("vault unavailable: read-only or inaccessible")]
    VaultUnavailable,
    #[error("quota exceeded: state or response limit exceeded")]
    QuotaExceeded,
    #[error("url not allowed: scheme blocked or domain denied")]
    UrlNotAllowed,
    #[error("timeout: operation exceeded time limit")]
    Timeout,
    #[error("response too large: network response exceeds limit")]
    ResponseTooLarge,
    #[error("network error: underlying network failure")]
    NetworkError,
    #[error("state corrupt: plugin state is unreadable")]
    StateCorrupt,
    #[error("invalid target: unknown write target")]
    InvalidTarget,
    #[error("plugin error: {0}")]
    PluginError(String),
    #[error("cancelled: the user stopped the job")]
    Cancelled,
}