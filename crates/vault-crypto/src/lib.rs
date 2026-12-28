//! Binary age v1 files. The caller must cap disk reads before allocating,
//! persist metadata pins separately, and check local inbox receipts.
use age::{pq, scrypt, secrecy::ExposeSecret, Identity, Recipient};
use age_core::format::{FileKey, Stanza};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{cell::Cell, collections::HashSet, io::Read};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

pub const MAX_METADATA: usize = 4096;
pub const MAX_WRAP: usize = 8192;
pub const MAX_CONTENT: usize = 64 * 1024 * 1024;
pub const MAX_FILE: usize = MAX_CONTENT + 64 * 1024;
const AUTH: &str = "clipperfeed-auth";
const COST: u8 = 18;
type Tag = Hmac<Sha256>;
pub type Plaintext = Zeroizing<Vec<u8>>;
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("Size limit exceeded")]
    Limit,
    #[error("Invalid vault metadata")]
    Metadata,
    #[error("Unsupported vault format")]
    Version,
    #[error("Vault identity changed")]
    Mismatch,
    #[error("Use at least five random words")]
    Weak,
    #[error("Could not unlock vault")]
    Unlock,
    #[error("Encryption failed")]
    Encrypt,
    #[error("Invalid or damaged encrypted file")]
    Damaged,
    #[error("Expected a Markdown filename")]
    Name,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Metadata {
    version: u32,
    #[serde(rename = "vaultId", alias = "id")]
    id: Uuid,
    #[serde(rename = "publicKey", alias = "public_key")]
    public_key: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct VaultInfo(Metadata);

impl VaultInfo {
    /// First contact only. Subsequent reads must use check_pin.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        limit(bytes, MAX_METADATA)?;
        let m: Metadata = serde_json::from_slice(bytes).map_err(|_| Error::Metadata)?;
        if m.version != 1 {
            return Err(Error::Version);
        }
        let info = Self(m);
        if info.id().is_nil() || info.recipient()?.to_string() != info.0.public_key {
            return Err(Error::Metadata);
        }
        Ok(info)
    }
    pub fn json(&self) -> Vec<u8> {
        serde_json::to_vec(&self.0).expect("serializable fields")
    }
    pub fn id(&self) -> Uuid {
        self.0.id
    }
    pub fn public_key(&self) -> &str {
        &self.0.public_key
    }
    pub fn check_pin(&self, disk: &[u8]) -> Result<()> {
        if Self::parse(disk)? == *self {
            Ok(())
        } else {
            Err(Error::Mismatch)
        }
    }
    fn recipient(&self) -> Result<pq::Recipient> {
        self.public_key().parse().map_err(|_| Error::Metadata)
    }
    /// Always opens as Unknown. Core must match request ID, vault and hash.
    pub fn seal_inbox(&self, data: &[u8]) -> Result<Vec<u8>> {
        limit(data, MAX_CONTENT)?;
        age::encrypt(&self.recipient()?, data).map_err(|_| Error::Encrypt)
    }
    fn unlock(&self, identity: &impl Identity, wrap: &[u8]) -> Result<Vault> {
        limit(wrap, MAX_WRAP)?;
        let text = decrypt(identity, wrap).map_err(|_| Error::Unlock)?;
        let key: pq::Identity = std::str::from_utf8(&text)
            .map_err(|_| Error::Unlock)?
            .parse()
            .map_err(|_| Error::Unlock)?;
        if key.to_public().to_string() != self.public_key() {
            return Err(Error::Unlock);
        }
        Ok(Vault::new(self.clone(), key))
    }
    pub fn unlock_recovery(&self, recovery: &str, wrap: &[u8]) -> Result<Vault> {
        limit(recovery.as_bytes(), 1024)?;
        let key: pq::Identity = recovery.trim().parse().map_err(|_| Error::Unlock)?;
        self.unlock(&key, wrap)
    }
    pub fn unlock_passphrase(&self, phrase: &str, wrap: &[u8]) -> Result<Vault> {
        limit(phrase.as_bytes(), 1024)?;
        limit(wrap, MAX_WRAP)?;
        let mut identity = scrypt::Identity::new(phrase.to_owned().into());
        identity.set_max_work_factor(COST);
        self.unlock(&identity, wrap)
    }
}

pub enum Opened {
    Verified(Plaintext),
    /// Inspection only until explicitly accepted or matched to a local receipt.
    Unknown(Plaintext),
}

pub struct Vault {
    info: VaultInfo,
    // Stable allocation for best-effort page locking. Never serialize this type.
    secret: Zeroizing<String>,
    #[cfg(windows)]
    locked: bool,
}

impl Drop for Vault {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            let ptr = self.secret.as_ptr();
            let len = self.secret.len();
            self.secret.zeroize();
            if self.locked {
                // SAFETY: String::zeroize retains the allocation until Drop.
                unsafe {
                    windows_sys::Win32::System::Memory::VirtualUnlock(ptr.cast(), len);
                }
            }
        }
    }
}

impl Vault {
    pub fn generate(id: Uuid) -> Result<Self> {
        if id.is_nil() {
            return Err(Error::Metadata);
        }
        let key = pq::Identity::generate();
        let info = VaultInfo(Metadata {
            version: 1,
            id,
            public_key: key.to_public().to_string(),
        });
        Ok(Self::new(info, key))
    }
    fn new(info: VaultInfo, key: pq::Identity) -> Self {
        let secret = Zeroizing::new(key.to_string().expose_secret().to_owned());
        #[cfg(windows)]
        // SAFETY: immutable heap buffer lives until Drop.
        let locked = unsafe {
            windows_sys::Win32::System::Memory::VirtualLock(secret.as_ptr().cast(), secret.len())
                != 0
        };
        Self {
            info,
            secret,
            #[cfg(windows)]
            locked,
        }
    }
    pub fn info(&self) -> &VaultInfo {
        &self.info
    }
    pub fn wrap_passphrase(&self, phrase: &str) -> Result<Vec<u8>> {
        limit(phrase.as_bytes(), 1024)?;
        if phrase.split_whitespace().take(5).count() < 5 {
            return Err(Error::Weak);
        }
        let mut recipient = scrypt::Recipient::new(phrase.to_owned().into());
        recipient.set_work_factor(COST);
        age::encrypt(&recipient, self.secret.as_bytes()).map_err(|_| Error::Encrypt)
    }
    /// Returns the one-time recovery identity and recovery.age, respectively.
    pub fn wrap_recovery(&self) -> Result<(Zeroizing<String>, Vec<u8>)> {
        let recovery = pq::Identity::generate();
        let wrap = age::encrypt(&recovery.to_public(), self.secret.as_bytes())
            .map_err(|_| Error::Encrypt)?;
        Ok((
            Zeroizing::new(recovery.to_string().expose_secret().to_owned()),
            wrap,
        ))
    }
    fn derive(&self, label: &[u8]) -> Zeroizing<[u8; 32]> {
        let mut mac = Tag::new_from_slice(self.secret.as_bytes()).expect("HMAC accepts any length");
        mac.update(label);
        mac.update(self.info.id().as_bytes());
        let mut out = Zeroizing::new([0; 32]);
        out.copy_from_slice(&mac.finalize().into_bytes());
        out
    }
    /// During rotation the new vault can open the old key, never the reverse.
    pub fn carry_previous(&self, old: &Vault) -> Result<Vec<u8>> {
        if self.info.id() != old.info.id() {
            return Err(Error::Metadata);
        }
        self.seal(old.secret.as_bytes())
    }
    pub fn previous(&self, info: VaultInfo, blob: &[u8]) -> Result<Vault> {
        let Opened::Verified(text) = self.open(blob)? else {
            return Err(Error::Unlock);
        };
        let identity: pq::Identity = std::str::from_utf8(&text)
            .map_err(|_| Error::Unlock)?
            .parse()
            .map_err(|_| Error::Unlock)?;
        if info.id() != self.info.id() || identity.to_public().to_string() != info.public_key() {
            return Err(Error::Unlock);
        }
        Ok(Self::new(info, identity))
    }
    pub fn database_key(&self) -> Zeroizing<[u8; 32]> {
        self.derive(b"clipperfeed/v1/database")
    }
    fn origin(&self, key: &FileKey) -> Tag {
        let mut mac =
            Tag::new_from_slice(&*self.derive(b"clipperfeed/v1/origin")).expect("valid key");
        mac.update(key.expose_secret());
        mac.update(self.info.id().as_bytes());
        mac
    }
    pub fn seal(&self, data: &[u8]) -> Result<Vec<u8>> {
        limit(data, MAX_CONTENT)?;
        age::encrypt(&Signer(self, self.info.recipient()?), data).map_err(|_| Error::Encrypt)
    }
    pub fn open(&self, file: &[u8]) -> Result<Opened> {
        let check = Checker {
            vault: self,
            identity: self.secret.parse().map_err(|_| Error::Unlock)?,
            verified: Cell::new(false),
        };
        let data = decrypt(&check, file)?;
        Ok(if check.verified.get() {
            Opened::Verified(data)
        } else {
            Opened::Unknown(data)
        })
    }
}

struct Signer<'a>(&'a Vault, pq::Recipient);
impl Recipient for Signer<'_> {
    fn wrap_file_key(
        &self,
        key: &FileKey,
    ) -> std::result::Result<(Vec<Stanza>, HashSet<String>), age::EncryptError> {
        let (mut entries, labels) = self.1.wrap_file_key(key)?;
        entries.push(Stanza {
            tag: AUTH.into(),
            args: vec![],
            body: self.0.origin(key).finalize().into_bytes().to_vec(),
        });
        Ok((entries, labels))
    }
}
struct Checker<'a> {
    vault: &'a Vault,
    identity: pq::Identity,
    verified: Cell<bool>,
}
impl Identity for Checker<'_> {
    fn unwrap_stanza(&self, _: &Stanza) -> Option<std::result::Result<FileKey, age::DecryptError>> {
        None
    }
    fn unwrap_stanzas(
        &self,
        entries: &[Stanza],
    ) -> Option<std::result::Result<FileKey, age::DecryptError>> {
        let result = self.identity.unwrap_stanzas(entries)?;
        if let Ok(key) = &result {
            let mut tags = entries.iter().filter(|e| e.tag == AUTH);
            self.verified.set(
                tags.next().is_some_and(|e| {
                    e.args.is_empty() && self.vault.origin(key).verify_slice(&e.body).is_ok()
                }) && tags.next().is_none(),
            );
        }
        Some(result)
    }
}

fn limit(bytes: &[u8], max: usize) -> Result<()> {
    if bytes.len() > max {
        Err(Error::Limit)
    } else {
        Ok(())
    }
}
fn decrypt(identity: &impl Identity, file: &[u8]) -> Result<Plaintext> {
    limit(file, MAX_FILE)?;
    // Bound header parsing and public-key work before handing data to age.
    let prefix = &file[..file.len().min(MAX_WRAP)];
    let end = prefix
        .windows(5)
        .position(|w| w == b"\n--- ")
        .ok_or(Error::Damaged)?;
    if prefix[..end].windows(4).filter(|w| *w == b"\n-> ").count() > 8 {
        return Err(Error::Limit);
    }
    let mut reader = age::Decryptor::new_buffered(file)
        .map_err(|_| Error::Damaged)?
        .decrypt(std::iter::once(identity as _))
        .map_err(|_| Error::Damaged)?;
    let mut out = Zeroizing::new(Vec::with_capacity(file.len()));
    reader
        .by_ref()
        .take(MAX_CONTENT as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|_| Error::Damaged)?;
    limit(&out, MAX_CONTENT)?;
    Ok(out)
}

pub fn encrypted_name(name: &str) -> Result<String> {
    if name.contains(['/', '\\', ':', '\0']) || !name.ends_with(".md") || name.len() == 3 {
        return Err(Error::Name);
    }
    Ok(format!("{name}.age"))
}
pub fn inbox_name(request: Uuid) -> String {
    format!("{request}.age")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Produce a structurally valid age file with a copied origin entry.
    struct CopiedTag(pq::Recipient, Vec<u8>);
    impl Recipient for CopiedTag {
        fn wrap_file_key(
            &self,
            key: &FileKey,
        ) -> std::result::Result<(Vec<Stanza>, HashSet<String>), age::EncryptError> {
            let (mut entries, labels) = self.0.wrap_file_key(key)?;
            entries.push(Stanza {
                tag: AUTH.into(),
                args: vec![],
                body: self.1.clone(),
            });
            Ok((entries, labels))
        }
    }

    #[test]
    fn transplanted_tag_is_unknown() {
        let v = Vault::generate(Uuid::new_v4()).unwrap();
        let signer = Signer(&v, v.info.recipient().unwrap());
        let key = FileKey::new(Box::new([7; 16]));
        let tag = signer.wrap_file_key(&key).unwrap().0.pop().unwrap().body;
        let file = age::encrypt(&CopiedTag(signer.1, tag), b"sample").unwrap();
        assert!(matches!(v.open(&file), Ok(Opened::Unknown(_))));
    }

    #[test]
    fn uuid_scopes_database_and_origin() {
        let mut v = Vault::generate(Uuid::new_v4()).unwrap();
        let file = v.seal(b"sample").unwrap();
        let db = v.database_key();
        v.info.0.id = Uuid::new_v4();
        assert!(db != v.database_key());
        assert!(matches!(v.open(&file), Ok(Opened::Unknown(_))));
    }

    #[test]
    fn excessive_work_factor_is_rejected() {
        let v = Vault::generate(Uuid::new_v4()).unwrap();
        let mut wrap = std::fs::read("tests/v1/passphrase.age").unwrap();
        let pos = wrap.windows(4).position(|w| w == b" 18\n").unwrap();
        wrap[pos + 1..pos + 3].copy_from_slice(b"63");
        assert!(matches!(
            v.info.unlock_passphrase("test", &wrap),
            Err(Error::Unlock)
        ));
    }
}

#[cfg(windows)]
pub mod device;
pub mod hello;
