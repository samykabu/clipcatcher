//! Privacy-boundary test (F11, T031b — analyze A2).
//! Covers FR-015: a plugin without `vault.read` calling read_item(scope=body)
//! receives PermissionDenied and no article body text is returned; a plugin
//! WITH `vault.read` receives the body. Asserts the end-to-end Principle II
//! invariant.

mod common;

use std::collections::HashSet;

use clipperfeed_plugin_host::broker::{Broker, BrokerError, BrokerResponse};
use clipperfeed_plugin_host::host_api::{
    HostApi, ItemReadResult, CAP_ITEM_READ, CAP_NETWORK, CAP_VAULT_READ, CAP_VAULT_WRITE,
    CAP_WRITE_PROPOSE,
};
use clipperfeed_plugin_host::state::StateStore;
use clipperfeed_plugin_host::types::HostError;

use common::TestEnv;

fn body_granted_grants() -> HashSet<String> {
    let mut g = HashSet::new();
    g.insert(CAP_ITEM_READ.to_string());
    g.insert(CAP_VAULT_READ.to_string());
    g
}

fn metadata_only_grants() -> HashSet<String> {
    let mut g = HashSet::new();
    g.insert(CAP_ITEM_READ.to_string());
    g
}

fn sample_item_reader(
) -> impl Fn(&str, bool) -> Result<ItemReadResult, HostError> {
    |_id, want_body| {
        Ok(ItemReadResult {
            item_id: "c1".to_string(),
            title: "T".to_string(),
            url: "https://example.com/x".to_string(),
            feed_url: Some("https://example.com/feed.xml".to_string()),
            body: if want_body {
                Some("SECRET-ARTICLE-BODY".to_string())
            } else {
                None
            },
            saved_at: 1_700_000_000_000,
        })
    }
}

#[test]
fn read_body_without_vault_read_denied() {
    let env = TestEnv::new();
    let store = clipperfeed_plugin_host::PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let state = StateStore::new(store.conn());
    let broker = Broker::new(|_| unreachable!("no network in this test"));
    let api = HostApi::new(
        "dev.test.privacy",
        metadata_only_grants(),
        state,
        &broker,
        sample_item_reader(),
    );
    // metadata scope works.
    let meta = api.read_item("c1", "metadata").unwrap();
    assert!(meta.body.is_none(), "metadata scope must not include body");
    // body scope WITHOUT vault.read is denied.
    let err = api.read_item("c1", "body").unwrap_err();
    assert_eq!(err, HostError::PermissionDenied);
}

#[test]
fn read_body_with_vault_read_allowed() {
    let env = TestEnv::new();
    let store = clipperfeed_plugin_host::PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let state = StateStore::new(store.conn());
    let broker = Broker::new(|_| unreachable!("no network in this test"));
    let api = HostApi::new(
        "dev.test.privacy",
        body_granted_grants(),
        state,
        &broker,
        sample_item_reader(),
    );
    let with_body = api.read_item("c1", "body").unwrap();
    assert_eq!(with_body.body.as_deref(), Some("SECRET-ARTICLE-BODY"));
}

#[test]
fn read_item_without_item_read_denied() {
    let env = TestEnv::new();
    let store = clipperfeed_plugin_host::PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let state = StateStore::new(store.conn());
    let broker = Broker::new(|_| unreachable!("no network in this test"));
    // No capabilities granted at all.
    let api = HostApi::new("dev.test.privacy", HashSet::new(), state, &broker, sample_item_reader());
    let err = api.read_item("c1", "metadata").unwrap_err();
    assert_eq!(err, HostError::PermissionDenied);
}

#[test]
fn state_ops_do_not_require_vault_read() {
    // Plugin-owned state is always allowed (no vault.read needed).
    let env = TestEnv::new();
    let store = clipperfeed_plugin_host::PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let state = StateStore::new(store.conn());
    let broker = Broker::new(|_| unreachable!("no network in this test"));
    let api = HostApi::new("dev.test.privacy", HashSet::new(), state, &broker, sample_item_reader());
    api.set_state("k", b"v").unwrap();
    assert_eq!(api.get_state("k").unwrap(), b"v");
}

// --- Review R5 additions: propose_write + network_request grant checks. ---

#[test]
fn propose_write_state_requires_write_propose_grant() {
    // propose_write("state") requires commands.write.propose.
    let env = TestEnv::new();
    let store = clipperfeed_plugin_host::PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let state = StateStore::new(store.conn());
    let broker = Broker::new(|_| unreachable!("no network"));
    // No write.propose grant.
    let api = HostApi::new("dev.test.write", HashSet::new(), state, &broker, sample_item_reader());
    let err = api.propose_write("state", "k", "v").unwrap_err();
    assert_eq!(err, HostError::PermissionDenied);
}

#[test]
fn propose_write_state_succeeds_with_grant() {
    let env = TestEnv::new();
    let store = clipperfeed_plugin_host::PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let state = StateStore::new(store.conn());
    let broker = Broker::new(|_| unreachable!("no network"));
    let mut grants = HashSet::new();
    grants.insert(CAP_WRITE_PROPOSE.to_string());
    let api = HostApi::new("dev.test.write", grants, state, &broker, sample_item_reader());
    let outcome = api.propose_write("state", "k", "v").unwrap();
    assert!(outcome.applied);
    assert_eq!(outcome.outcome, "state_updated");
}

#[test]
fn propose_write_vault_not_faked_as_queued() {
    // Review R5: a vault proposal must NOT report a false "vault_write_queued"
    // success when no vault-write backend exists; it returns VaultUnavailable.
    let env = TestEnv::new();
    let store = clipperfeed_plugin_host::PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let state = StateStore::new(store.conn());
    let broker = Broker::new(|_| unreachable!("no network"));
    let mut grants = HashSet::new();
    grants.insert(CAP_WRITE_PROPOSE.to_string());
    grants.insert(CAP_VAULT_WRITE.to_string());
    let api = HostApi::new("dev.test.write", grants, state, &broker, sample_item_reader());
    let err = api.propose_write("vault", "note.md", "content").unwrap_err();
    assert_eq!(err, HostError::VaultUnavailable);
}

#[test]
fn propose_write_vault_requires_vault_write_grant() {
    // vault target requires vault.write even with write.propose.
    let env = TestEnv::new();
    let store = clipperfeed_plugin_host::PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let state = StateStore::new(store.conn());
    let broker = Broker::new(|_| unreachable!("no network"));
    let mut grants = HashSet::new();
    grants.insert(CAP_WRITE_PROPOSE.to_string());
    // No vault.write.
    let api = HostApi::new("dev.test.write", grants, state, &broker, sample_item_reader());
    let err = api.propose_write("vault", "note.md", "content").unwrap_err();
    assert_eq!(err, HostError::PermissionDenied);
}

#[test]
fn propose_write_unknown_target_invalid() {
    let env = TestEnv::new();
    let store = clipperfeed_plugin_host::PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let state = StateStore::new(store.conn());
    let broker = Broker::new(|_| unreachable!("no network"));
    let mut grants = HashSet::new();
    grants.insert(CAP_WRITE_PROPOSE.to_string());
    let api = HostApi::new("dev.test.write", grants, state, &broker, sample_item_reader());
    let err = api.propose_write("elsewhere", "k", "v").unwrap_err();
    assert_eq!(err, HostError::InvalidTarget);
}

#[test]
fn network_request_requires_network_grant() {
    // Review R5: network.request grant is checked before any broker call.
    let env = TestEnv::new();
    let store = clipperfeed_plugin_host::PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let state = StateStore::new(store.conn());
    let broker = Broker::new(|_| unreachable!("grant check must deny before transport"));
    let api = HostApi::new("dev.test.net", HashSet::new(), state, &broker, sample_item_reader());
    let err = api
        .network_request("https://example.com/x", "GET", &[], None)
        .unwrap_err();
    assert_eq!(err, HostError::PermissionDenied);
}

#[test]
fn network_request_returns_response_with_grant() {
    // Review R5 / US3 AS4: with the grant, the broker response is returned.
    let env = TestEnv::new();
    let store = clipperfeed_plugin_host::PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let state = StateStore::new(store.conn());
    let broker = Broker::new(|_req| {
        Ok(BrokerResponse {
            status: 200,
            headers: vec![("content-type".to_string(), "text/plain".to_string())],
            body: "response-body".to_string(),
        })
    });
    let mut grants = HashSet::new();
    grants.insert(CAP_NETWORK.to_string());
    let api = HostApi::new("dev.test.net", grants, state, &broker, sample_item_reader());
    let resp = api
        .network_request("https://example.com/x", "GET", &[], None)
        .unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, "response-body");
    assert_eq!(resp.headers.len(), 1);
}

#[test]
fn network_request_broker_errors_map_to_host_errors() {
    // Broker UrlNotAllowed / Timeout / ResponseTooLarge / NetworkError map to
    // the matching HostError.
    let env = TestEnv::new();
    let store = clipperfeed_plugin_host::PluginStore::open(&env.db_path, &env.plugins_dir()).unwrap();
    let mut grants = HashSet::new();
    grants.insert(CAP_NETWORK.to_string());

    // http:// is rejected by the broker URL policy -> UrlNotAllowed.
    let broker = Broker::new(|_| Ok(BrokerResponse { status: 200, headers: vec![], body: String::new() }));
    let api = HostApi::new("dev.test.net", grants.clone(), StateStore::new(store.conn()), &broker, sample_item_reader());
    let err = api
        .network_request("http://example.com/x", "GET", &[], None)
        .unwrap_err();
    assert_eq!(err, HostError::UrlNotAllowed);

    // Transport network error -> NetworkError.
    let broker = Broker::new(|_| Err(BrokerError::NetworkError("dns".to_string())));
    let api = HostApi::new("dev.test.net", grants, StateStore::new(store.conn()), &broker, sample_item_reader());
    let err = api
        .network_request("https://example.com/x", "GET", &[], None)
        .unwrap_err();
    assert_eq!(err, HostError::NetworkError);
}