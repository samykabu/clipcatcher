//! ClipCatcher plugin runtime host (F11).
//!
//! Hub-agnostic plugin infrastructure: manifest validation, Wasmtime sandbox,
//! event bus, credential broker, and namespaced plugin state. Kept separate
//! from `clipperfeed-core` so the core stays free of plugin/Wasmtime concerns
//! (constitution Principle IV). The desktop hub wires this crate in.

pub mod abi;
pub mod broker;
pub mod bundled;
pub mod catalog;
pub mod declarations;
pub mod views;
pub mod event_bus;
pub mod host_api;
pub mod jobs;
pub mod manifest;
pub mod permissions;
pub mod preview;
pub mod runtime;
pub mod registry;
pub mod sandbox;
pub mod state;
pub mod store;
pub mod trust;
pub mod types;

pub use abi::{AbiError, ABI_REVISION};
pub use broker::{
    production_transport, Broker, BrokerError, BrokerLogRecord, BrokerRequest, BrokerResponse,
    MAX_LOG_RECORDS, MAX_RESPONSE_BYTES, REQUEST_TIMEOUT_MS,
};
pub use bundled::{bundle_hash, BundledOutcome, UPDATE_NEEDS_APPROVAL};
pub use catalog::Catalog;
pub use event_bus::{DeliveryRecord, EventHandler, PluginBus, MAX_DELIVERY_ATTEMPTS, RETRY_BACKOFF_MS};
pub use host_api::{
    HostApi, ItemReadResult, NetworkResponse, WriteOutcomeResult, CAP_ITEM_READ, CAP_NETWORK,
    CAP_VAULT_READ, CAP_VAULT_WRITE, CAP_WRITE_PROPOSE,
};
pub use jobs::{
    DocumentSection, JobGrant, JobHost, CAP_FOLDER_ACTION, CAP_JOB_DOCUMENT, CAP_JOB_READ,
    MAX_JOB_DOCUMENT_BYTES, MAX_STEP_DOCUMENT_BYTES,
};
pub use manifest::{
    check_api_range, validate_manifest, validate_manifest_full, FolderAction, ManifestError,
    PluginManifest, HOST_API_VERSION,
};
pub use permissions::Permissions;
pub use runtime::{ClipReader, PluginRuntime, RuntimeError, WasiDenialRecord, MAX_WASI_DENIALS};
pub use sandbox::{
    invoke_handler, HostFunctionSet, Sandbox, SandboxError, StoreContext, FUEL_PER_INVOCATION,
    INVOCATION_TIMEOUT_MS, JOB_STEP_TIMEOUT_MS, MAX_TABLE_ELEMENTS, MAX_WASM_BYTES, MEMORY_LIMIT_BYTES,
};
pub use state::{StateStore, MAX_KEY_BYTES, MAX_KEY_LEN, MAX_PLUGIN_TOTAL_BYTES};
pub use store::{PluginInstance, PluginSource, PluginState, PluginStore, RemovalTimer, StoreError, TrustState};
pub use trust::{
    package_hash, verify_package_trust, verify_signature, RevocationList, TrustError,
    TrustManifest, TRUST_ABI_REVISION,
};
pub use types::{
    ClipClassification, ClipClassifiedPayload, ClipSavedPayload, FeedItemUpsertedPayload, HostError,
    PluginEvent, PluginEventType,
};