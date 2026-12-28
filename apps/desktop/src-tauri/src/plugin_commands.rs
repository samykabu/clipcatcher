//! Plugin platform state (F11, T019; runtime wiring T040).
//!
//! `clipperfeed_plugin_host::runtime::PluginRuntime` owns the store, the
//! sandboxes and the shared event bus. The runtime is
//! managed as separate Tauri state (opened against the hub's app-data SQLite +
//! a managed plugins directory), kept isolated from the core AppState
//! (constitution Principle IV: core stays plugin-agnostic). The bus Arc the
//! runtime holds is the SAME one `AppState.plugin_bus` emits to (FR-005).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use clipperfeed_plugin_host::broker::Broker;
use clipperfeed_plugin_host::event_bus::PluginBus;
use clipperfeed_plugin_host::runtime::{ClipReader, PluginRuntime};
use clipperfeed_plugin_host::store::PluginStore;

use crate::library::agent_tools::in_clips;

/// Managed plugin-runtime state (initialized in `run`'s setup).
pub struct PluginHostState {
    pub runtime: Arc<PluginRuntime>,
}

/// How plugins read a clip outside a job. The runtime has checked the
/// permission; nothing here can change a clip. The vault also holds the user's
/// own notes and what agents keep in Memory. Those are not clips, so for a
/// plugin they are not there.
pub fn clip_reader(vault: Arc<Mutex<clipperfeed_core::VaultService>>, stop: tokio_util::sync::CancellationToken) -> ClipReader {
    let vault=Arc::downgrade(&vault);
    use clipperfeed_plugin_host::HostError::{NotFound, VaultUnavailable};
    Arc::new(move |id, with_body| {
        let clip = {
            let vault=vault.upgrade().ok_or(VaultUnavailable)?;
            let vault = vault.lock().unwrap_or_else(PoisonError::into_inner);
            if stop.is_cancelled(){return Err(VaultUnavailable)}
            crate::services::vault_root(&vault).map_err(|_| VaultUnavailable)?;
            // Reads only: a note elsewhere that cannot be read does not hide a clip.
            let item = vault.find_by_id_readable(id).map_err(|_| VaultUnavailable)?.ok_or(NotFound)?;
            if crate::sealed_folders::holds(&item.path) || !in_clips(&item.relative_path) {
                return Err(NotFound);
            }
            let saved_at = item.modified_unix.saturating_mul(1000);
            crate::services::document(&vault, item).map(|clip| (clip, saved_at))
        };
        let (clip, saved_at) = clip.map_err(|_| VaultUnavailable)?;
        let mut answer = serde_json::json!({
            "itemId": clip.card.id,
            "title": clip.card.title,
            "url": clip.frontmatter.url,
            "savedAt": saved_at,
        });
        if let Some(feed) = clip.card.feed_source {
            answer["feedUrl"] = feed.into();
        }
        if with_body {
            answer["body"] = clip.markdown.into();
        }
        Ok(answer.to_string())
    })
}

/// The vault and clip ids inside a classifier key, which is
/// `<length of the vault id>:<vault id>:<clip id>`.
pub fn classifier_key_parts(key: &str) -> Option<(&str, &str)> {
    let (length, rest) = key.split_once(':')?;
    let (vault, clip) = rest.split_at_checked(length.parse().ok()?)?;
    Some((vault, clip.strip_prefix(':')?))
}

/// Initialize the plugin host state for the running hub. Builds the plugin
/// store against the hub's app-data SQLite + a managed plugins directory, the
/// shared event bus (the SAME Arc `AppState.plugin_bus` uses, FR-005), a
/// broker, and the `PluginRuntime` that owns them. Returns the runtime plus
/// the bus Arc so the caller can hand it to `build_state`.
pub fn init_plugin_host(
    data_dir: &std::path::Path, db_path: PathBuf,
) -> Result<(PluginHostState, Arc<PluginBus>), String> {

    let managed_root: PathBuf = data_dir.join("plugins");
    let store = PluginStore::open_scoped(&data_dir.join("app.db"), &db_path, &managed_root).map_err(|e| e.to_string())?;
    let bus = Arc::new(PluginBus::new());
    // T047 (RS-8): the broker ships its PRODUCTION transport — reqwest with no
    // redirects, a 30 s timeout, and a streaming abort past 1 MB. Plugin
    // network requests are grant-gated (`network.request`) and URL-validated
    // (https-only, SSRF-blocked) before reaching this transport.
    let broker = Arc::new(Broker::production());
    let runtime = PluginRuntime::new(store, Arc::clone(&bus), broker, db_path);
    // A removal that an earlier run of the app left, and one whose timer ended it but could not
    // uninstall. A removal of this run waits for its own timer, whatever the clock says.
    runtime.finish_left_over_removals().map_err(|e| e.to_string())?;
    Ok((PluginHostState { runtime: Arc::new(runtime) }, bus))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_registry_is_shared_but_grants_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let a = init_plugin_host(root, root.join("a.db")).unwrap().0.runtime;
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../crates/plugin-host/tests/fixtures/echo-plugin");
        let m = a.store().install_from_folder(&folder).unwrap();
        a.approve("a", &m.plugin_id, &m.version, &m.approval()).unwrap();
        let b = init_plugin_host(root, root.join("b.db")).unwrap().0.runtime;
        assert!(b.store().get_instance(&m.plugin_id).unwrap().is_some());
        assert!(!b.store().allowed("b", &m).unwrap());
        assert_eq!(b.store().get_instance(&m.plugin_id).unwrap().unwrap().state,
            clipperfeed_plugin_host::PluginState::Disabled);
        assert!(a.store().allowed("a", &m).unwrap());
        assert!(b.store().install_from_folder(&folder).is_err());
        let mut changed = m.clone();
        changed.publisher = "another".into();
        assert!(!a.store().allowed("a", &changed).unwrap());
        let file = root.join("plugins").join(&m.plugin_id).join(&m.entry_point);
        std::fs::write(file, "different program").unwrap();
        assert!(!a.store().allowed("a", &m).unwrap());
    }

    /// Review 2, finding 3: what another vault allowed and kept for a plugin
    /// ends when the plugin is removed, also when the same files come back.
    #[test]
    fn review_a_removed_plugin_keeps_nothing_in_other_vaults() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let open = |vault: &str| init_plugin_host(root, root.join(format!("{vault}.db"))).unwrap().0.runtime;
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../crates/plugin-host/tests/fixtures/echo-plugin");
        let a = open("a");
        let m = a.store().install_from_folder(&folder).unwrap();
        let id = m.plugin_id.as_str();
        a.approve("a", id, &m.version, &m.approval()).unwrap();
        drop(a);
        let b = open("b");
        b.approve("b", id, &m.version, &m.approval()).unwrap();
        assert!(b.is_loaded(id));
        drop(b);

        let a = open("a");
        a.uninstall(id).unwrap();
        a.store().install_from_folder(&folder).unwrap();
        assert!(!a.store().allowed("a", &m).unwrap());
        drop(a);
        let b = open("b");
        b.reload_enabled().unwrap();
        assert!(!b.is_loaded(id), "the other vault runs it again");
        assert!(!b.store().allowed("b", &m).unwrap(), "the other vault still allows it");
        assert_eq!(b.store().get_instance(id).unwrap().unwrap().state, clipperfeed_plugin_host::PluginState::Disabled);
    }

    /// Review 2, finding 3: a plugin deleted before a vault switch is still
    /// uninstalled, and Undo in time brings it back as it was.
    #[test]
    fn review_a_deleted_plugin_goes_whichever_vault_is_open() {
        use clipperfeed_plugin_host::StoreError;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let open = |vault: &str| init_plugin_host(root, root.join(format!("{vault}.db"))).unwrap().0.runtime;
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../crates/plugin-host/tests/fixtures/echo-plugin");
        let a = open("a");
        let m = a.store().install_from_folder(&folder).unwrap();
        let id = m.plugin_id.as_str();
        a.approve("a", id, &m.version, &m.approval()).unwrap();

        // Deleted: stopped and out of the registry at once, but Undo still works.
        a.remove_later(id, "first", i64::MAX).unwrap();
        assert!(!a.is_loaded(id) && a.store().get_instance(id).unwrap().is_none());
        assert!(a.store().list_instances().unwrap().is_empty());
        assert!(a.enable(id).is_err() && a.approve("a", id, &m.version, &m.approval()).is_err());
        assert!(matches!(a.store().install_from_folder(&folder), Err(StoreError::Duplicate(_))));
        assert!(a.finish_removals(0).unwrap().is_empty(), "removed before its time");
        assert_eq!(a.undo_removal("another").unwrap(), None);
        assert_eq!(a.undo_removal("first").unwrap().as_deref(), Some(id));
        assert!(a.is_loaded(id) && a.store().allowed("a", &m).unwrap());
        assert_eq!(a.undo_removal("first").unwrap(), None);

        // Deleted again, and the vault is switched before the time is up.
        a.remove_later(id, "second", 100).unwrap();
        drop(a);
        let b = open("b");
        assert!(b.store().get_instance(id).unwrap().is_none());
        assert!(!root.join("plugins").join(id).exists(), "the files are still there");
        assert_eq!(b.undo_removal("second").unwrap(), None);
        b.store().install_from_folder(&folder).unwrap();
        b.approve("b", id, &m.version, &m.approval()).unwrap();

        // Still waiting at the switch: it stays out of use in every vault, and
        // any runtime finishes it, also one with no vault.
        let (_, _timer) = b.remove_with_undo(id, "third", 3600).unwrap();
        drop(b);
        let a = open("a");
        a.reload_enabled().unwrap();
        assert!(!a.is_loaded(id) && a.store().get_instance(id).unwrap().is_none());
        drop(a);
        let locked = init_plugin_host(root, root.join("app.db")).unwrap().0.runtime;
        locked.bind_vault(Arc::new(|| None));
        assert_eq!(locked.finish_removals(i64::MAX).unwrap(), [id]);
        assert!(locked.finish_removals(i64::MAX).unwrap().is_empty());
        locked.store().install_from_folder(&folder).unwrap();
        drop(locked);
        for vault in ["a", "b"] {
            let again = open(vault);
            again.reload_enabled().unwrap();
            assert!(!again.is_loaded(id) && !again.store().allowed(vault, &m).unwrap(), "{vault}");
        }
    }

    /// Review 6: opening a vault does not end the Undo of a plugin that this
    /// running app removed, also when the clock was set forward past its end.
    /// A removal that an earlier run left has no timer, and is finished.
    #[test]
    fn review_opening_a_vault_ends_no_undo_by_the_clock() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let open = |vault: &str| init_plugin_host(root, root.join(format!("{vault}.db"))).unwrap().0.runtime;
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../crates/plugin-host/tests/fixtures/echo-plugin");
        let a = open("a");
        let m = a.store().install_from_folder(&folder).unwrap();
        let id = m.plugin_id.as_str();
        a.approve("a", id, &m.version, &m.approval()).unwrap();

        // Removed with 11 s for Undo. Then the clock goes far ahead of that end.
        let (_, _timer) = a.remove_with_undo(id, "this-run", 11).unwrap();
        a.store().conn().execute("UPDATE plugin_removing SET expires_at=1", []).unwrap();
        drop(a);
        let b = open("b");
        assert!(root.join("plugins").join(id).exists(), "opening a vault uninstalled it");
        assert_eq!(b.undo_removal("this-run").unwrap().as_deref(), Some(id), "opening a vault ended the Undo");
        drop(b);

        // Left by an earlier run: no timer of this app will end it, and nobody holds its token.
        let a = open("a");
        assert!(a.store().get_instance(id).unwrap().is_some());
        a.remove_later(id, "earlier-run", i64::MAX - 1).unwrap();
        drop(a);
        let b = open("b");
        assert_eq!(b.undo_removal("earlier-run").unwrap(), None);
        assert!(!root.join("plugins").join(id).exists() && b.store().get_instance(id).unwrap().is_none());
    }

    /// Review 3, finding 3: a vault lets go of what it kept for a plugin that
    /// was removed while another vault was open, as soon as it opens again.
    /// A plugin that still waits for Undo keeps everything.
    #[test]
    fn review_a_vault_lets_go_of_a_plugin_removed_elsewhere() {
        use clipperfeed_plugin_host::StateStore;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let open = |vault: &str| init_plugin_host(root, root.join(format!("{vault}.db"))).unwrap().0.runtime;
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../crates/plugin-host/tests/fixtures/echo-plugin");
        let state = |id: &str| {
            let db = clipperfeed_core::storage::open(&root.join("b.db")).unwrap();
            StateStore::new(&db).get(id, "note").unwrap()
        };
        let keep = |b: &PluginRuntime, m: &clipperfeed_plugin_host::PluginManifest| {
            b.approve("b", &m.plugin_id, &m.version, &m.approval()).unwrap();
            let db = clipperfeed_core::storage::open(&root.join("b.db")).unwrap();
            StateStore::new(&db).set(&format!("{}/b", m.plugin_id), "note", b"kept").unwrap();
            StateStore::new(&db).set(&m.plugin_id, "note", b"kept").unwrap();
        };
        let a = open("a");
        let m = a.store().install_from_folder(&folder).unwrap();
        let id = m.plugin_id.as_str();
        drop(a);
        let b = open("b");
        keep(&b, &m);
        drop(b);

        // Still waiting for Undo: the other vault keeps everything.
        let a = open("a");
        let (_, _timer) = a.remove_with_undo(id, "wait", 3600).unwrap();
        drop(a);
        let b = open("b");
        assert_eq!(b.undo_removal("wait").unwrap().as_deref(), Some(id));
        assert!(b.is_loaded(id) && b.store().allowed("b", &m).unwrap());
        assert_eq!(state(id), b"kept");
        drop(b);

        let a = open("a");
        a.uninstall(id).unwrap();
        drop(a);
        let b = open("b");
        assert_eq!(b.store().preferences("b", id, "approval").unwrap(), serde_json::json!({}), "the permission stayed");
        assert!(state(id).is_empty() && state(&format!("{id}/b")).is_empty(), "the state stayed");

        // Removed while this vault is open, by the timer that ends the wait for
        // Undo: it works on the registry alone. The vault lets go when its
        // plugins are listed next.
        let m = b.store().install_from_folder(&folder).unwrap();
        keep(&b, &m);
        b.remove_later(id, "due", 0).unwrap();
        let registry = PluginStore::open(&root.join("app.db"), &root.join("plugins")).unwrap();
        assert_eq!(registry.due_removals(1).unwrap(), [id]);
        registry.uninstall(id).unwrap();
        assert!(!b.is_loaded(id) && b.store().list_instances().unwrap().is_empty());
        assert_ne!(b.store().preferences("b", id, "approval").unwrap(), serde_json::json!({}));
        b.store().forget_removed().unwrap();
        assert_eq!(b.store().preferences("b", id, "approval").unwrap(), serde_json::json!({}));
        assert!(state(id).is_empty() && state(&format!("{id}/b")).is_empty());
        drop(b);
    }

    #[test]
    fn a_classifier_key_gives_the_ids_plugins_know() {
        assert_eq!(classifier_key_parts("3:v:1:clip:9"), Some(("v:1", "clip:9")));
        for bad in ["", "x:v:c", "9:v:c", "1:vc", "2:é"] {
            assert_eq!(classifier_key_parts(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_plugin_reads_a_clip_and_only_gets_the_text_it_asked_for() {
        let root = std::env::temp_dir().join(format!("clipperfeed-reader-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("vault/clips")).unwrap();
        std::fs::write(
            root.join("vault/clips/a.md"),
            "---\nid: clip-a\ntitle: A\nurl: https://example.com/a\n---\nThe text",
        )
        .unwrap();
        for (file, id) in [("Memory/m.md", "note-m"), ("own.md", "note-o"), ("clips-not/n.md", "note-n")] {
            let file = root.join("vault").join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, format!("---\nid: {id}\ntitle: Private\n---\nPrivate")).unwrap();
        }
        let mut vault = clipperfeed_core::VaultService::new(Some(root.join("config.json").as_path())).unwrap();
        let vault = Arc::new(Mutex::new({
            vault.choose_vault(&root.join("vault"), Some(root.join("config.json").as_path())).unwrap();
            vault
        }));
        let read = clip_reader(Arc::clone(&vault),Default::default());
        let clip = |body| -> serde_json::Value { serde_json::from_str(&read("clip-a", body).unwrap()).unwrap() };
        assert_eq!(clip(false)["url"], "https://example.com/a");
        assert_eq!(clip(false).get("body"), None);
        assert_eq!(clip(true)["body"].as_str().unwrap().trim(), "The text");
        assert_eq!(read("missing", true), Err(clipperfeed_plugin_host::HostError::NotFound));
        for id in ["note-m", "note-o", "note-n"] {
            assert!(vault.lock().unwrap().find_by_id(id).unwrap().is_some(), "{id} is in the vault");
            for body in [false, true] {
                assert_eq!(read(id, body), Err(clipperfeed_plugin_host::HostError::NotFound), "{id}");
            }
        }
        drop((read, vault));
        let _ = std::fs::remove_dir_all(root);
    }
}
