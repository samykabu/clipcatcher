//! Host function implementations (F11, T024).
//!
//! The host API bodies a plugin sandbox calls. Each checks the plugin's
//! capability grant and returns typed `PermissionDenied` when not granted
//! (contracts/plugin-host-api.md). State operations delegate to `StateStore`;
//! network operations delegate to the `Broker`.

use std::collections::HashSet;

use crate::broker::{Broker, BrokerRequest};
use crate::state::StateStore;
use crate::types::HostError;

/// The capability strings a host function requires (contracts/plugin-host-api.md).
pub const CAP_ITEM_READ: &str = "commands.item.read";
pub const CAP_VAULT_READ: &str = "vault.read";
pub const CAP_WRITE_PROPOSE: &str = "commands.write.propose";
pub const CAP_VAULT_WRITE: &str = "vault.write";
pub const CAP_NETWORK: &str = "network.request";

/// The host API surface for one plugin, bound to its grants + state + broker.
pub struct HostApi<'a> {
    plugin_id: String,
    granted: HashSet<String>,
    state: StateStore<'a>,
    broker: &'a Broker,
    /// Mediated item read: returns item metadata; body only if vault.read granted.
    item_reader: Box<dyn Fn(&str, bool) -> Result<ItemReadResult, HostError> + 'a>,
}

/// Result of a mediated item read (contracts/plugin-host-api.md §host_read_item).
#[derive(Debug, Clone)]
pub struct ItemReadResult {
    pub item_id: String,
    pub title: String,
    pub url: String,
    /// Origin feed URL, if the item came from a feed (contract: `feedUrl`).
    pub feed_url: Option<String>,
    pub body: Option<String>,
    /// Save time in unix milliseconds (contract: `savedAt`).
    pub saved_at: i64,
}

/// The response returned to a plugin from `host_network_request`
/// (contracts/plugin-host-api.md §host_network_request).
#[derive(Debug, Clone)]
pub struct NetworkResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl<'a> HostApi<'a> {
    pub fn new(
        plugin_id: &str,
        granted: HashSet<String>,
        state: StateStore<'a>,
        broker: &'a Broker,
        item_reader: impl Fn(&str, bool) -> Result<ItemReadResult, HostError> + 'a,
    ) -> Self {
        HostApi {
            plugin_id: plugin_id.to_string(),
            granted,
            state,
            broker,
            item_reader: Box::new(item_reader),
        }
    }

    fn require(&self, cap: &str) -> Result<(), HostError> {
        if self.granted.contains(cap) {
            Ok(())
        } else {
            Err(HostError::PermissionDenied)
        }
    }

    /// `host_read_item(item_id, scope)`. `scope="body"` requires `vault.read`.
    /// Returns metadata always (when `commands.item.read` granted); body only
    /// with `vault.read`. Enforces the Principle II privacy boundary (analyze A2).
    pub fn read_item(&self, item_id: &str, scope: &str) -> Result<ItemReadResult, HostError> {
        self.require(CAP_ITEM_READ)?;
        let want_body = scope == "body";
        if want_body {
            self.require(CAP_VAULT_READ)?;
        }
        let mut result = (self.item_reader)(item_id, want_body)?;
        if !want_body {
            // Never return body text when scope is metadata.
            result.body = None;
        }
        Ok(result)
    }

    /// `host_propose_write(target, path, content)`. `state` target always allowed
    /// (plugin-owned); `vault` target requires `vault.write`.
    ///
    /// Review R5: the `vault` target no longer reports a false
    /// `vault_write_queued` success. This build has no vault-write backend (the
    /// proposal queue is part of the deferred runtime wiring), so a vault
    /// proposal returns the contract's `VaultUnavailable` error rather than
    /// claiming work that did not happen.
    pub fn propose_write(
        &self,
        target: &str,
        path: &str,
        content: &str,
    ) -> Result<WriteOutcomeResult, HostError> {
        self.require(CAP_WRITE_PROPOSE)?;
        match target {
            "state" => {
                // Plugin-owned state: always allowed with the write.propose grant.
                self.state
                    .set(&self.plugin_id, path, content.as_bytes())?;
                Ok(WriteOutcomeResult {
                    applied: true,
                    outcome: "state_updated",
                })
            }
            "vault" => {
                self.require(CAP_VAULT_WRITE)?;
                // No vault-write backend exists in this build; reporting
                // "vault_write_queued" would be a false success (review R5).
                Err(HostError::VaultUnavailable)
            }
            _ => Err(HostError::InvalidTarget),
        }
    }

    /// `host_network_request(url, method, headers, body)`. Requires
    /// `network.request`; delegates to the broker (https-only, size/timeout caps).
    ///
    /// Review R5: returns the broker's response (status/headers/body) instead of
    /// discarding it — US3 AS4 requires the response to reach the plugin.
    pub fn network_request(
        &self,
        url: &str,
        method: &str,
        headers: &[(String, String)],
        body: Option<&str>,
    ) -> Result<NetworkResponse, HostError> {
        self.require(CAP_NETWORK)?;
        let resp = self
            .broker
            .request(BrokerRequest {
                url: url.to_string(),
                method: method.to_string(),
                headers: headers.to_vec(),
                body: body.map(|b| b.to_string()),
            })
            .map_err(HostError::from)?;
        Ok(NetworkResponse {
            status: resp.status,
            headers: resp.headers,
            body: resp.body,
        })
    }

    /// `host_get_state(key)` — plugin-owned, always allowed.
    pub fn get_state(&self, key: &str) -> Result<Vec<u8>, HostError> {
        self.state.get(&self.plugin_id, key)
    }

    /// `host_set_state(key, value)` — plugin-owned, always allowed (quota-enforced).
    pub fn set_state(&self, key: &str, value: &[u8]) -> Result<(), HostError> {
        self.state.set(&self.plugin_id, key, value)
    }
}

/// Result of a write proposal.
#[derive(Debug, Clone)]
pub struct WriteOutcomeResult {
    pub applied: bool,
    pub outcome: &'static str,
}