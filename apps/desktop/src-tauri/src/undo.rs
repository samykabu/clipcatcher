//! Tokens are process-local, short lived and bound to a command and vault.
use crate::services::ClipError;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};
struct Entry {
    vault: String,
    command: &'static str,
    until: Instant,
    value: Option<Value>,
}
static TOKENS: LazyLock<Mutex<HashMap<String, Entry>>> = LazyLock::new(Default::default);
pub(crate) fn clear_vault(id: &str) {
    TOKENS.lock().unwrap().retain(|_, v| v.vault != id);
}
pub(crate) fn keep(vault: &str, command: &'static str, value: Value) -> Result<Value, ClipError> {
    let mut map = TOKENS.lock().map_err(ClipError::other)?;
    let now = Instant::now();
    map.retain(|_, v| v.until > now);
    let token = uuid::Uuid::new_v4().to_string();
    map.insert(
        token.clone(),
        Entry {
            vault: vault.into(),
            command,
            until: now + Duration::from_secs(30),
            value: Some(value),
        },
    );
    Ok(json!({"token":token,"expiresAt":chrono::Utc::now().timestamp()+30}))
}
pub(crate) fn take(vault: &str, command: &str, token: &str) -> Result<Value, ClipError> {
    attempt(vault, command, token, |value| Ok(value.take()))
}

// Reserve the token without holding the map lock during vault I/O. A switch
// may clear it while the work is running, in which case it stays cleared.
pub(crate) fn attempt<T>(vault: &str, command: &str, token: &str,
    work: impl FnOnce(&mut Value) -> Result<T, ClipError>) -> Result<T, ClipError> {
    let mut value = TOKENS.lock().map_err(ClipError::other)?.get_mut(token)
        .filter(|v| v.vault == vault && v.command == command && v.until > Instant::now())
        .and_then(|v| v.value.take())
        .ok_or_else(|| ClipError::new("not_found", "Undo is no longer available."))?;
    let result = work(&mut value);
    let mut map = TOKENS.lock().map_err(ClipError::other)?;
    if result.is_ok() {
        map.remove(token);
    } else if let Some(entry) = map.get_mut(token) {
        entry.value = Some(value);
    }
    result
}
#[test]
fn one_use_in_originating_vault() {
    let t = keep("a", "restore", json!(1)).unwrap();
    let token = t["token"].as_str().unwrap();
    assert!(take("b", "restore", token).is_err());
    assert!(take("a", "other", token).is_err());
    assert_eq!(take("a", "restore", token).unwrap(), 1);
    assert!(take("a", "restore", token).is_err());
}
