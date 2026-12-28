//! Plugins that come with ClipCatcher.
//!
//! They are installed turned off. A newer version replaces the files and keeps
//! the user's on or off choice, unless it asks for more than they allowed: then
//! the old version keeps running until they allow it. A plugin the user removed stays
//! removed.

use std::path::{Path, PathBuf};

use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};

use crate::manifest::{validate_manifest_full, PluginManifest};
use crate::store::{
    copy_dir_recursive, PluginSource, PluginState, PluginStore, StoreError, TrustState,
};

pub const UPDATE_NEEDS_APPROVAL: &str = "Update needs your permission.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundledOutcome {
    Installed,
    Unchanged,
    Updated,
    UpdatedNeedsApproval,
    RemovedByUser,
    /// The user installed a plugin with the same id themselves. It is theirs.
    InstalledFromElsewhere,
}

/// The hash of a bundled plugin: its manifest and its program. Line endings in
/// the manifest are ignored, because git may change them on checkout.
pub fn bundle_hash(folder: &Path) -> Result<String, StoreError> {
    let text = std::fs::read_to_string(folder.join("manifest.json"))?.replace("\r\n", "\n");
    let manifest = validate_manifest_full(&text)?;
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher.update([0]);
    hasher.update(std::fs::read(folder.join(&manifest.entry_point))?);
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

pub(crate) fn covers(granted: &[String], manifest: &PluginManifest) -> bool {
    let wanted = manifest.approval();
    wanted.iter().all(|cap| granted.contains(cap))
        && !(wanted.iter().any(|c| c == "network.request")
            && !wanted.iter().any(|c| c.starts_with("site:"))
            && granted.iter().any(|c| c.starts_with("site:")))
}

impl PluginStore {
    /// Install or update the plugin in `folder`. `expected_hash` is the hash
    /// built into the app, so files changed on disk are refused.
    ///
    /// Call this before the runtime loads plugins.
    pub fn sync_bundled(
        &self,
        folder: &Path,
        expected_hash: &str,
    ) -> Result<BundledOutcome, StoreError> {
        if bundle_hash(folder)? != expected_hash {
            return Err(StoreError::Changed(folder.display().to_string()));
        }
        let manifest =
            validate_manifest_full(&std::fs::read_to_string(folder.join("manifest.json"))?)?;
        let id = &manifest.plugin_id;

        let Some(instance) = self.get_instance(id)? else {
            if self.removed_by_user(id)? {
                return Ok(BundledOutcome::RemovedByUser);
            }
            let managed = self.managed_root().join(id);
            self.replace_files(folder, &managed)?;
            self.insert_instance(
                &manifest,
                folder,
                &managed,
                PluginSource::Bundled,
                TrustState::Verified,
            )?;
            self.verified(id, expected_hash)?;
            self.remember_bundled(id)?;
            return Ok(BundledOutcome::Installed);
        };
        if instance.source != PluginSource::Bundled {
            return Ok(BundledOutcome::InstalledFromElsewhere);
        }

        let managed = PathBuf::from(&instance.managed_path);
        if bundle_hash(&managed).is_ok_and(|hash| hash == expected_hash) {
            self.verified(id, expected_hash)?;
            return Ok(BundledOutcome::Unchanged);
        }
        let needs_approval = instance.state == PluginState::Enabled
            && !covers(&instance.granted_capabilities, &manifest);
        if needs_approval {
            return Ok(BundledOutcome::UpdatedNeedsApproval);
        }
        self.replace_files(folder, &managed)?;
        if instance.state == PluginState::Enabled {
            self.enable_with_approval(id, &manifest.approval())?;
        }
        self.verified(id, expected_hash)?;
        Ok(BundledOutcome::Updated)
    }

    /// Let `sync_bundled` install a plugin the user removed earlier.
    pub fn allow_bundled_again(&self, plugin_id: &str) -> Result<(), StoreError> {
        self.conn().execute(
            "DELETE FROM plugin_bundled WHERE plugin_id = ?1",
            params![plugin_id],
        )?;
        Ok(())
    }

    fn removed_by_user(&self, plugin_id: &str) -> Result<bool, StoreError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT removed FROM plugin_bundled WHERE plugin_id = ?1",
                params![plugin_id],
                |row| row.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    fn remember_bundled(&self, plugin_id: &str) -> Result<(), StoreError> {
        self.conn().execute(
            "INSERT INTO plugin_bundled (plugin_id, removed) VALUES (?1, 0)
             ON CONFLICT(plugin_id) DO UPDATE SET removed = 0",
            params![plugin_id],
        )?;
        Ok(())
    }

    /// Put a complete copy beside the old files, then swap the folders. "~"
    /// can't appear in a plugin id, so the side folders never meet a plugin.
    fn replace_files(&self, from: &Path, managed: &Path) -> Result<(), StoreError> {
        let beside = |suffix: &str| {
            let mut name = managed.file_name().unwrap_or_default().to_os_string();
            name.push(suffix);
            managed.with_file_name(name)
        };
        let (new, old) = (beside("~new"), beside("~old"));
        for leftover in [&new, &old] {
            if leftover.exists() {
                std::fs::remove_dir_all(leftover)?;
            }
        }
        copy_dir_recursive(from, &new)?;
        if managed.exists() {
            std::fs::rename(managed, &old)?;
        }
        if let Err(error) = std::fs::rename(&new, managed) {
            let _ = std::fs::rename(&old, managed);
            return Err(error.into());
        }
        let _ = std::fs::remove_dir_all(&old);
        Ok(())
    }
}
