//! Shared helpers for plugin-host integration tests (F11, T004).
//! Provides a temp SQLite path and a temp app-data root.

use std::path::PathBuf;

/// A temporary app-data root + SQLite path for one test.
pub struct TestEnv {
    pub root: PathBuf,
    pub db_path: PathBuf,
}

impl TestEnv {
    /// Create a fresh temp directory with a SQLite database path under it.
    pub fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "clipperfeed-plugin-host-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        let db_path = root.join("plugin-host.db");
        TestEnv { root, db_path }
    }

    /// Path to a fake managed-plugins directory under the temp root.
    pub fn plugins_dir(&self) -> PathBuf {
        self.root.join("plugins")
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Default for TestEnv {
    fn default() -> Self {
        Self::new()
    }
}

/// Allow everything an installed plugin asks for, and leave it turned off, as
/// if the user had approved it earlier. Does nothing without a valid manifest.
#[allow(dead_code)]
pub fn allow_all(store: &clipperfeed_plugin_host::PluginStore, plugin_id: &str) {
    let Ok(Some(instance)) = store.get_instance(plugin_id) else { return };
    if instance.state == clipperfeed_plugin_host::PluginState::Enabled {
        return;
    }
    let path = PathBuf::from(&instance.managed_path).join("manifest.json");
    let Ok(json) = std::fs::read_to_string(path) else { return };
    let Ok(manifest) = clipperfeed_plugin_host::validate_manifest_full(&json) else { return };
    store.enable_with_approval(plugin_id, &manifest.capabilities).unwrap();
    store.disable(plugin_id).unwrap();
}
