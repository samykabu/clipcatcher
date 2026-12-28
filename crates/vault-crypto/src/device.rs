//! A copy of the vault key that only this Windows account can open: DPAPI in the scope of the
//! current user, with no prompt and no window. Whoever is signed in to this account can open the
//! vault with it, so it is made only when the person asks for it and proves the passphrase (the
//! callers see to that). The copy is bound to the vault: its id is part of what DPAPI needs to
//! open it, and the key inside must be the one the vault's own description names.
use sha2::{Digest, Sha256};
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{LocalFree, HLOCAL},
        Security::Cryptography::*,
    },
};
use zeroize::{Zeroize, Zeroizing};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Larger than any copy this makes; nothing longer is handed to Windows.
const MAX: usize = 16384;

fn dpapi(input: &mut [u8], entropy: &mut [u8], protect: bool) -> Result<Zeroizing<Vec<u8>>> {
    let blob = |x: &mut [u8]| CRYPT_INTEGER_BLOB {
        cbData: x.len() as u32,
        pbData: x.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    let data = blob(input);
    let entropy_blob = blob(entropy);
    let salt = Some(&entropy_blob as *const _);
    // SAFETY: DPAPI borrows the two buffers for the call and returns a LocalAlloc buffer, which is
    // copied, wiped and freed here. CRYPTPROTECT_UI_FORBIDDEN: it fails instead of asking.
    unsafe {
        if protect {
            CryptProtectData(&data, PCWSTR::null(), salt, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)?;
        } else {
            CryptUnprotectData(&data, None, salt, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)?;
        }
        if out.pbData.is_null() {
            return Err("No data".into());
        }
        let bytes = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let result = Zeroizing::new(bytes.to_vec());
        bytes.zeroize();
        let _ = LocalFree(Some(HLOCAL(out.pbData.cast())));
        Ok(result)
    }
}

/// What DPAPI needs besides the Windows account: the purpose and the vault. A copy made for one
/// vault does not open under the id of another.
fn entropy(id: uuid::Uuid) -> Zeroizing<[u8; 32]> {
    let mut hash = Sha256::new();
    hash.update(b"clipperfeed/device-unlock/v1/");
    hash.update(id.as_bytes());
    Zeroizing::new(hash.finalize().into())
}

/// The key of `key`, sealed for this Windows account on this computer.
pub fn wrap(key: &super::Vault) -> Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(key.secret.as_bytes().to_vec());
    dpapi(&mut bytes, &mut entropy(key.info.id())[..], true)
}

/// The vault that `info` describes, opened with a copy from [`wrap`]. Fails for a copy that is
/// damaged, was made by another Windows account or on another computer, or holds another key.
pub fn unlock(info: &super::VaultInfo, blob: &[u8]) -> Result<super::Vault> {
    if blob.is_empty() || blob.len() > MAX {
        return Err("Invalid copy".into());
    }
    let mut sealed = blob.to_vec();
    let bytes = dpapi(&mut sealed, &mut entropy(info.id())[..], false)?;
    let identity: super::pq::Identity = std::str::from_utf8(&bytes)?.parse().map_err(|_| "Invalid key")?;
    if identity.to_public().to_string() != info.public_key() {
        return Err("Wrong key".into());
    }
    Ok(super::Vault::new(info.clone(), identity))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Opened, Vault};

    fn same(a: &Vault, b: &Vault) -> bool {
        matches!(b.open(&a.seal(b"sample").unwrap()), Ok(Opened::Verified(v)) if &v[..] == b"sample")
    }

    #[test]
    fn a_copy_opens_its_own_vault_and_no_other() {
        let key = Vault::generate(uuid::Uuid::new_v4()).unwrap();
        let copy = wrap(&key).unwrap();
        // Sealed: the key is not readable in the copy.
        assert!(!copy.windows(16).any(|part| key.secret.as_bytes().windows(16).any(|own| own == part)));
        let opened = unlock(key.info(), &copy).unwrap();
        assert!(same(&key, &opened) && same(&opened, &key));
        // Another vault: its id does not open the copy.
        let other = Vault::generate(uuid::Uuid::new_v4()).unwrap();
        assert!(unlock(other.info(), &copy).is_err());
        // The same id with another key (after a re-encryption): the copy holds the old key and is refused.
        let rekeyed = Vault::generate(key.info().id()).unwrap();
        assert!(unlock(rekeyed.info(), &copy).is_err());
        assert!(unlock(key.info(), &wrap(&rekeyed).unwrap()).is_err());
    }

    #[test]
    fn a_damaged_copy_is_refused() {
        let key = Vault::generate(uuid::Uuid::new_v4()).unwrap();
        let copy = wrap(&key).unwrap();
        assert!(unlock(key.info(), &[]).is_err());
        assert!(unlock(key.info(), &copy[..copy.len() / 2]).is_err());
        assert!(unlock(key.info(), &vec![7; MAX + 1]).is_err());
        let mut flipped = copy.to_vec();
        let at = flipped.len() - 5;
        flipped[at] ^= 1;
        assert!(unlock(key.info(), &flipped).is_err());
        assert!(unlock(key.info(), &copy).is_ok());
    }
}
