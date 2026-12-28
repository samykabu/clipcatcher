//! "Never on this computer": a copy of the vault key that this Windows account can open by itself
//! (DPAPI, see `vault_crypto::device`). With it the hub opens the vault when the app starts, with
//! no lock screen. Whoever is signed in to this Windows account can then open the vault.
//!
//! The copy lives in the app's own database on this computer (`app.db`, table `device`), beside
//! the Windows Hello copy and never in the vault folder. It is off until the person turns it on
//! with the passphrase, and it goes when it is turned off, when the vault gets a new key
//! (re-encryption), when the passphrase changes, when the encryption is removed, and when the
//! vault leaves the list. A copy that cannot be read is removed, and the passphrase opens the vault.
use crate::{
    catalog::{failed, Catalog, Entry},
    services::ClipError,
};
use rusqlite::{params, Connection, OptionalExtension};
use vault_crypto::Vault;
type Result<T> = std::result::Result<T, ClipError>;

/// The same answer Windows Hello gives when it cannot be used.
fn unsupported() -> ClipError {
    ClipError::new("unsupported", "This vault does not support that action.")
}

/// Whether this computer holds a copy for the vault.
pub(crate) fn enabled(c: &Catalog, id: &str) -> bool {
    cfg!(windows)
        && c.db.lock().ok().and_then(|db| db.query_row("SELECT 1 FROM device WHERE id=?", [id], |_| Ok(())).ok()).is_some()
}

/// Takes the copy of a vault away: overwritten first, then deleted. Also inside a transaction of
/// the caller (`migration::recover`), so that it goes together with the keys it belonged to.
pub(crate) fn forget(db: &Connection, id: &str) -> rusqlite::Result<()> {
    db.execute("UPDATE device SET blob=zeroblob(length(blob)) WHERE id=?", [id])?;
    db.execute("DELETE FROM device WHERE id=?", [id])?;
    Ok(())
}
pub(crate) fn remove(c: &Catalog, id: &str) -> Result<()> {
    forget(&*c.db.lock().map_err(failed)?, id).map_err(failed)
}

/// Makes the copy for a vault whose key the caller has just proven with the passphrase. It is
/// opened once and compared before it is kept: a copy that does not open is never stored.
pub(crate) fn enable(c: &Catalog, e: &Entry, key: &Vault) -> Result<()> {
    #[cfg(windows)]
    {
        if key.info().id().to_string() != e.vault_id {
            return Err(unsupported());
        }
        let blob = vault_crypto::device::wrap(key).map_err(|_| unsupported())?;
        let opened = vault_crypto::device::unlock(key.info(), &blob).map_err(|_| unsupported())?;
        let plaintext = b"device copy";
        let sample = key.seal(plaintext).map_err(failed)?;
        if !matches!(opened.open(&sample), Ok(vault_crypto::Opened::Verified(v)) if &v[..] == plaintext) {
            return Err(unsupported());
        }
        c.db.lock()
            .map_err(failed)?
            .execute("INSERT OR REPLACE INTO device VALUES(?,?)", params![e.vault_id, &blob[..]])
            .map_err(failed)?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (c, e, key);
        Err(unsupported())
    }
}

/// The key of the vault from its copy. Off, missing, damaged, of another vault or key, or not
/// readable by this Windows account: `unsupported`, and a copy that was there is removed, so the
/// settings say honestly that it is off. The passphrase opens the vault as always.
pub(crate) fn open(c: &Catalog, e: &Entry) -> Result<Vault> {
    #[cfg(windows)]
    {
        let (_, info) = c.checked(e)?;
        let blob: Option<Vec<u8>> = c
            .db
            .lock()
            .map_err(failed)?
            .query_row("SELECT blob FROM device WHERE id=?", [&e.vault_id], |r| r.get(0))
            .optional()
            .map_err(failed)?;
        let blob = blob.ok_or_else(unsupported)?;
        vault_crypto::device::unlock(&info, &blob).map_err(|_| {
            let _ = remove(c, &e.vault_id);
            unsupported()
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (c, e);
        Err(unsupported())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use serde_json::json;
    const PHRASE: &str = "orange green blue violet magenta";

    fn vault(c: &Catalog, name: &str) -> (Entry, String) {
        let e = c.register(&c.base.join(name), None).unwrap();
        let recovery = c.initialize_with_hello(&e, Some(PHRASE), false).unwrap().unwrap();
        (e, recovery.to_string())
    }
    fn same(a: &Vault, b: &Vault) -> bool {
        matches!(b.open(&a.seal(b"sample").unwrap()), Ok(vault_crypto::Opened::Verified(v)) if &v[..] == b"sample")
    }
    fn code(error: ClipError) -> String {
        json!(error)["code"].as_str().unwrap().to_owned()
    }
    fn blob(c: &Catalog, id: &str) -> Option<Vec<u8>> {
        c.db.lock().unwrap().query_row("SELECT blob FROM device WHERE id=?", [id], |r| r.get(0)).optional().unwrap()
    }

    #[test]
    fn off_by_default_on_with_the_passphrase_and_off_again() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let (e, recovery) = vault(&c, "A");
        // Off: nothing is stored, the summary and the settings say so, and it opens nothing.
        assert!(!enabled(&c, &e.vault_id));
        assert_eq!(crate::catalog::summary(&e, &c)["deviceUnlock"], false);
        assert_eq!(code(open(&c, &e).err().unwrap()), "unsupported");
        // On needs the passphrase. Windows Hello, a recovery key, a wrong passphrase or nothing: refused.
        let set = |r: serde_json::Value| crate::privacy::set_device_unlock(&c, &e, &r, || Ok(()));
        for current in [
            json!(null),
            json!({"kind":"hello"}),
            json!({"kind":"device"}),
            json!({"kind":"recovery","recoveryKey":recovery}),
            json!({"kind":"passphrase","passphrase":"not the passphrase at all, sorry"}),
        ] {
            assert_eq!(code(set(json!({"enabled":true,"current":current})).unwrap_err()), "wrong_secret", "{current}");
            assert!(!enabled(&c, &e.vault_id));
        }
        set(json!({"enabled":true,"current":{"kind":"passphrase","passphrase":PHRASE}})).unwrap();
        assert!(enabled(&c, &e.vault_id));
        assert_eq!(crate::catalog::summary(&e, &c)["deviceUnlock"], true);
        // The copy opens the vault: the same key as the passphrase gives.
        let key = c.authenticate(&e, &json!({"kind":"passphrase","passphrase":PHRASE})).unwrap();
        assert!(same(&key, &open(&c, &e).unwrap()));
        // It is no proof of who is there: it does not stand in for the passphrase.
        assert_eq!(code(c.authenticate(&e, &json!({"kind":"device"})).err().unwrap()), "unsupported");
        // Nothing of it is in the vault folder, and the key is not readable in the app's folder.
        let stored = blob(&c, &e.vault_id).unwrap();
        assert!(!stored.windows(15).any(|part| part == b"AGE-SECRET-KEY-"));
        // Off needs no secret, and the copy is gone.
        set(json!({"enabled":false})).unwrap();
        assert!(!enabled(&c, &e.vault_id) && blob(&c, &e.vault_id).is_none());
        assert_eq!(code(open(&c, &e).err().unwrap()), "unsupported");
        assert!(c.authenticate(&e, &json!({"kind":"passphrase","passphrase":PHRASE})).is_ok());
    }

    #[test]
    fn a_damaged_copy_or_one_of_another_vault_is_refused_and_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let (a, _) = vault(&c, "A");
        let (b, _) = vault(&c, "B");
        let phrase = json!({"kind":"passphrase","passphrase":PHRASE});
        let (key_a, key_b) = (c.authenticate(&a, &phrase).unwrap(), c.authenticate(&b, &phrase).unwrap());
        // A key that is not this vault's is not stored for it.
        assert_eq!(code(enable(&c, &a, &key_b).unwrap_err()), "unsupported");
        assert!(!enabled(&c, &a.vault_id));
        enable(&c, &a, &key_a).unwrap();
        enable(&c, &b, &key_b).unwrap();
        // The copy of B, put in the place of A's.
        let other = blob(&c, &b.vault_id).unwrap();
        c.db.lock().unwrap().execute("UPDATE device SET blob=? WHERE id=?", params![other, a.vault_id]).unwrap();
        assert_eq!(code(open(&c, &a).err().unwrap()), "unsupported");
        assert!(!enabled(&c, &a.vault_id), "a copy that cannot be read is removed");
        assert_eq!(crate::catalog::summary(&a, &c)["deviceUnlock"], false);
        // Damaged.
        enable(&c, &a, &key_a).unwrap();
        let mut broken = blob(&c, &a.vault_id).unwrap();
        let at = broken.len() / 2;
        broken[at] ^= 0x55;
        c.db.lock().unwrap().execute("UPDATE device SET blob=? WHERE id=?", params![broken, a.vault_id]).unwrap();
        assert_eq!(code(open(&c, &a).err().unwrap()), "unsupported");
        assert!(!enabled(&c, &a.vault_id));
        // The passphrase opens it as always, and B's own copy is untouched.
        assert!(same(&key_a, &c.authenticate(&a, &phrase).unwrap()));
        assert!(same(&key_b, &open(&c, &b).unwrap()));
    }

    #[test]
    fn the_copy_goes_with_a_passphrase_change_and_with_the_vault() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::open(tmp.path()).unwrap();
        let (a, _) = vault(&c, "A");
        let phrase = json!({"kind":"passphrase","passphrase":PHRASE});
        enable(&c, &a, &c.authenticate(&a, &phrase).unwrap()).unwrap();
        let key = c.authenticate(&a, &phrase).unwrap();
        crate::privacy::change_passphrase(&c, &a, &key, &json!({"next":"hillside copper pencil bicycle orchard"})).unwrap();
        assert!(!enabled(&c, &a.vault_id));
        assert_eq!(crate::catalog::summary(&a, &c)["deviceUnlock"], false);
        assert_eq!(code(c.authenticate(&a, &phrase).err().unwrap()), "wrong_secret");
        let phrase = json!({"kind":"passphrase","passphrase":"hillside copper pencil bicycle orchard"});
        enable(&c, &a, &c.authenticate(&a, &phrase).unwrap()).unwrap();
        assert!(enabled(&c, &a.vault_id));
        // Removed from the list, and listed again (undo): the copy does not come back.
        let undo = crate::catalog::vault_record(&c, "vault_remove", json!({"vaultId":a.vault_id})).unwrap();
        assert!(blob(&c, &a.vault_id).is_none());
        crate::catalog::vault_record(&c, "vault_remove_undo", json!({"token":undo["undo"]["token"]})).unwrap();
        assert!(!enabled(&c, &a.vault_id));
    }
}
